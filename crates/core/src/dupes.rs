//! Files with the same contents below an analyzed folder.
//!
//! Files are compared by size, then by a hash of their first and last
//! chunks, and only then by a hash of all their contents. Names of one file
//! (hard links) count once, links are not followed, empty files are left
//! out and contents that are only in the cloud are never read.
//!
//! A cancelled search still tells the groups that it is sure of: files that
//! were read completely and found the same as some other one.
//!
//! SHA-256 is already a dependency, and reading the disk is slower than
//! hashing on any CPU with SHA extensions, so no other hash is needed.

use crate::progress::Progress;
use crate::scan::{Kind, NodeId, Scan};
use crate::{lock, paths, platform, PathKey, Result};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

/// Bytes read from each end of a file before reading all of it.
const CHUNK: u64 = 64 * 1024;
const BUFFER: usize = 1 << 20;
/// The largest groups are kept when there are more.
const MAX_GROUPS: usize = 5000;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Twin {
    pub id: NodeId,
    pub path: PathKey,
    pub modified: Option<i64>,
    /// Other names of this same file in the folder. Removing one frees nothing.
    pub links: usize,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Group {
    pub size: u64,
    /// Oldest first.
    pub copies: Vec<Twin>,
    /// What keeping only one copy would free.
    pub wasted: u64,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Duplicates {
    pub scan: u64,
    pub focus: NodeId,
    /// Most wasted space first.
    pub groups: Vec<Group>,
    pub wasted: u64,
    /// Files that had to be read because another file has the same size.
    pub compared: u64,
    /// Files that could not be read, had changed or are only in the cloud.
    pub unread: u64,
    pub truncated: bool,
    /// Cancelled: the groups are those found until then.
    pub stopped: bool,
    /// Files that were not read, or not completely, because of that.
    pub skipped: u64,
}

#[derive(Clone)]
struct Found {
    id: NodeId,
    path: PathBuf,
    size: u64,
    modified: Option<i64>,
}

type Digest32 = [u8; 32];

/// Identifies a file regardless of its name.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct FileId(u64, u64);

pub fn find(scan: &Scan, focus: NodeId, progress: &Progress) -> Result<Duplicates> {
    find_with(scan, focus, progress, || {})
}

/// `sampled` runs once the ends of all files have been read.
fn find_with(scan: &Scan, focus: NodeId, progress: &Progress, sampled: impl FnOnce()) -> Result<Duplicates> {
    let mut by_size: HashMap<u64, Vec<Found>> = HashMap::new();
    scan.walk(focus, &mut |e| {
        if e.kind == Kind::File && e.size > 0 {
            let found = Found { id: e.id, path: e.path.clone(), size: e.size, modified: e.modified };
            by_size.entry(e.size).or_default().push(found);
        }
        true
    })?;
    let same_size: Vec<Found> = by_size.into_values().filter(|v| v.len() > 1).flatten().collect();
    progress.start(same_size.len());
    let mut out = Duplicates { scan: scan.id, focus, compared: same_size.len() as u64, ..Duplicates::default() };

    let samples = par_map(&same_size, progress, |f| {
        progress.working_on(&f.path);
        let r = sample(&f.path, f.size);
        progress.item_done();
        r
    });
    sampled();
    out.stopped = progress.is_cancelled();

    // Names of one file are merged before anything is compared.
    let mut files: HashMap<(u64, FileId), Read1> = HashMap::new();
    for (f, r) in same_size.into_iter().zip(samples) {
        match r {
            Some(Ok(Sample { id, ends, whole })) => {
                files.entry((f.size, id)).and_modify(|k| k.links += 1).or_insert(Read1 { f, ends, whole, links: 0 });
            }
            Some(Err(_)) => out.unread += 1,
            None => out.skipped += 1,
        }
    }
    let mut by_ends: HashMap<(u64, Digest32), Vec<Read1>> = HashMap::new();
    for ((size, _), read) in files {
        by_ends.entry((size, read.ends)).or_default().push(read);
    }
    let alike: Vec<Read1> = by_ends.into_values().filter(|v| v.len() > 1).flatten().collect();

    let left: Vec<&Found> = alike.iter().filter(|r| r.whole.is_none()).map(|r| &r.f).collect();
    progress.expect(left.iter().map(|f| f.size).sum());
    // After a cancel, par_map hashes nothing.
    let hashed = par_map(&left, progress, |f| {
        progress.working_on(&f.path);
        hash(&f.path, f.size, progress)
    });
    out.stopped |= progress.is_cancelled();
    let mut full: HashMap<PathBuf, Digest32> = HashMap::new();
    for (f, r) in left.iter().zip(hashed) {
        match r {
            Some(Ok(d)) => {
                full.insert(f.path.clone(), d);
            }
            Some(Err(e)) if e.kind() != std::io::ErrorKind::Interrupted => out.unread += 1,
            _ => out.skipped += 1,
        }
    }

    let mut groups: HashMap<(u64, Digest32), Vec<Twin>> = HashMap::new();
    for Read1 { f, whole, links, .. } in alike {
        let Some(digest) = whole.or_else(|| full.get(&f.path).copied()) else { continue };
        let twin = Twin { id: f.id, path: PathKey(f.path), modified: f.modified, links };
        groups.entry((f.size, digest)).or_default().push(twin);
    }
    out.groups = groups
        .into_iter()
        .filter(|(_, copies)| copies.len() > 1)
        .map(|((size, _), mut copies)| {
            copies.sort_by(|a, b| a.modified.cmp(&b.modified).then_with(|| a.path.0.cmp(&b.path.0)));
            Group { size, wasted: size * (copies.len() as u64 - 1), copies }
        })
        .collect();
    out.groups.sort_by(|a, b| b.wasted.cmp(&a.wasted).then_with(|| a.copies[0].path.0.cmp(&b.copies[0].path.0)));
    out.wasted = out.groups.iter().map(|g| g.wasted).sum();
    out.truncated = out.groups.len() > MAX_GROUPS;
    out.groups.truncate(MAX_GROUPS);
    Ok(out)
}

/// A file whose ends have been read, with how many other names it has.
struct Read1 {
    f: Found,
    ends: Digest32,
    whole: Option<Digest32>,
    links: usize,
}

struct Sample {
    id: FileId,
    ends: Digest32,
    /// Small files are read completely at once.
    whole: Option<Digest32>,
}

/// Opens a file only if it is still the regular, local file that was scanned.
pub(crate) fn open(path: &Path, size: u64) -> std::io::Result<File> {
    let changed = || std::io::Error::other("changed");
    let meta = std::fs::symlink_metadata(paths::io(path))?;
    if !meta.is_file() || !platform::is_present(&meta) || meta.len() != size {
        return Err(changed());
    }
    let file = platform::open_present(path)?;
    if file.metadata()?.len() != size {
        return Err(changed());
    }
    Ok(file)
}

fn sample(path: &Path, size: u64) -> std::io::Result<Sample> {
    let mut file = open(path, size)?;
    let id = file_id(&file)?;
    let mut hasher = Sha256::new();
    if size <= CHUNK * 2 {
        let mut all = Vec::with_capacity(size as usize);
        (&mut file).take(size + 1).read_to_end(&mut all)?;
        if all.len() as u64 != size {
            return Err(std::io::Error::other("changed"));
        }
        hasher.update(&all);
        let d: Digest32 = hasher.finalize().into();
        return Ok(Sample { id, ends: d, whole: Some(d) });
    }
    let mut buf = vec![0u8; CHUNK as usize];
    file.read_exact(&mut buf)?;
    hasher.update(&buf);
    file.seek(SeekFrom::Start(size - CHUNK))?;
    file.read_exact(&mut buf)?;
    hasher.update(&buf);
    Ok(Sample { id, ends: hasher.finalize().into(), whole: None })
}

pub(crate) fn hash(path: &Path, size: u64, progress: &Progress) -> std::io::Result<Digest32> {
    let mut file = open(path, size)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; BUFFER];
    let mut total = 0u64;
    loop {
        if progress.is_cancelled() {
            return Err(std::io::ErrorKind::Interrupted.into());
        }
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total += n as u64;
        progress.copied(n as u64);
    }
    if total != size {
        return Err(std::io::Error::other("changed"));
    }
    Ok(hasher.finalize().into())
}

#[cfg(windows)]
fn file_id(file: &File) -> std::io::Result<FileId> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION};
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info) }
        .map_err(|e| std::io::Error::from_raw_os_error(e.code().0 & 0xFFFF))?;
    let index = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
    Ok(FileId(u64::from(info.dwVolumeSerialNumber), index))
}

#[cfg(not(windows))]
fn file_id(file: &File) -> std::io::Result<FileId> {
    use std::os::unix::fs::MetadataExt;
    let meta = file.metadata()?;
    Ok(FileId(meta.dev(), meta.ino()))
}

/// Runs `f` on a few threads; nothing is returned for items left after a cancel.
pub(crate) fn par_map<T: Sync, R: Send>(items: &[T], progress: &Progress, f: impl Fn(&T) -> R + Sync) -> Vec<Option<R>> {
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get()).clamp(1, 4);
    let next = AtomicUsize::new(0);
    let done = Mutex::new(Vec::with_capacity(items.len()));
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                if i >= items.len() || progress.is_cancelled() {
                    break;
                }
                let r = f(&items[i]);
                lock(&done).push((i, r));
            });
        }
    });
    let mut out: Vec<Option<R>> = (0..items.len()).map(|_| None).collect();
    for (i, r) in done.into_inner().unwrap_or_else(std::sync::PoisonError::into_inner) {
        out[i] = Some(r);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn scanned(dir: &Path) -> std::sync::Arc<Scan> {
        let scan = Scan::create(1, dir.to_path_buf()).unwrap();
        scan.run(&|_| {});
        scan
    }

    fn names(g: &Group) -> Vec<String> {
        let mut v: Vec<_> = g.copies.iter().map(|c| paths::display_name(&c.path.0)).collect();
        v.sort();
        v
    }

    #[test]
    fn groups_files_with_the_same_contents() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        fs::create_dir(d.join("sub")).unwrap();
        fs::write(d.join("a.txt"), b"hello").unwrap();
        fs::write(d.join("sub").join("b.txt"), b"hello").unwrap();
        fs::write(d.join("c.txt"), b"world").unwrap(); // same size, other contents
        fs::write(d.join("e1"), b"").unwrap();
        fs::write(d.join("e2"), b"").unwrap();
        let progress = Progress::default();
        let found = find(&scanned(d), crate::scan::ROOT, &progress).unwrap();
        assert_eq!(found.groups.len(), 1);
        assert_eq!(names(&found.groups[0]), ["a.txt", "b.txt"]);
        assert_eq!(found.groups[0].wasted, 5);
        assert_eq!(found.wasted, 5);
        assert_eq!(found.compared, 3);
        assert_eq!(progress.status().done, 3);
    }

    #[test]
    fn large_files_differing_only_in_the_middle_are_not_duplicates() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        let size = (CHUNK * 3) as usize;
        let a = vec![7u8; size];
        let mut b = a.clone();
        b[size / 2] = 8;
        fs::write(d.join("a.bin"), &a).unwrap();
        fs::write(d.join("b.bin"), &b).unwrap();
        fs::write(d.join("c.bin"), &a).unwrap();
        let progress = Progress::default();
        let found = find(&scanned(d), crate::scan::ROOT, &progress).unwrap();
        assert_eq!(found.groups.len(), 1);
        assert_eq!(names(&found.groups[0]), ["a.bin", "c.bin"]);
        // All three share their ends, so all were read completely.
        assert_eq!(progress.status().bytes, Some(size as u64 * 3));
        assert_eq!(progress.status().copied, size as u64 * 3);
    }

    #[test]
    fn hard_links_of_one_file_are_not_duplicates() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        fs::write(d.join("a.txt"), b"same").unwrap();
        fs::hard_link(d.join("a.txt"), d.join("link.txt")).unwrap();
        let found = find(&scanned(d), crate::scan::ROOT, &Progress::default()).unwrap();
        assert!(found.groups.is_empty());

        fs::write(d.join("copy.txt"), b"same").unwrap();
        let found = find(&scanned(d), crate::scan::ROOT, &Progress::default()).unwrap();
        assert_eq!(found.groups.len(), 1);
        let g = &found.groups[0];
        assert_eq!(g.copies.len(), 2);
        assert_eq!(g.copies.iter().map(|c| c.links).sum::<usize>(), 1);
        assert_eq!(g.wasted, 4);
    }

    #[test]
    fn changed_files_are_left_out() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        fs::write(d.join("a.txt"), b"one").unwrap();
        fs::write(d.join("b.txt"), b"one").unwrap();
        let scan = scanned(d);
        fs::write(d.join("b.txt"), b"longer").unwrap();
        let found = find(&scan, crate::scan::ROOT, &Progress::default()).unwrap();
        assert!(found.groups.is_empty());
        assert_eq!(found.unread, 1);
    }

    #[test]
    fn only_the_focus_is_searched() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        fs::create_dir(d.join("in")).unwrap();
        fs::write(d.join("in").join("a"), b"x1").unwrap();
        fs::write(d.join("b"), b"x1").unwrap();
        let scan = scanned(d);
        let focus = scan.locate(&d.join("in")).unwrap();
        assert!(find(&scan, focus, &Progress::default()).unwrap().groups.is_empty());
        assert_eq!(find(&scan, crate::scan::ROOT, &Progress::default()).unwrap().groups.len(), 1);
    }

    #[test]
    fn cancelling_keeps_the_groups_found_until_then() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        fs::write(d.join("a"), b"x").unwrap();
        fs::write(d.join("b"), b"x").unwrap();
        let big = vec![7u8; (CHUNK * 3) as usize];
        fs::write(d.join("big1"), &big).unwrap();
        fs::write(d.join("big2"), &big).unwrap();
        let scan = scanned(d);

        let progress = Progress::default();
        progress.cancel();
        let found = find(&scan, crate::scan::ROOT, &progress).unwrap();
        assert!(found.stopped && found.groups.is_empty());
        assert_eq!((found.skipped, found.unread), (4, 0));

        // Small files are read whole at first, large ones only later.
        let progress = Progress::default();
        let found = find_with(&scan, crate::scan::ROOT, &progress, || progress.cancel()).unwrap();
        assert!(found.stopped);
        assert_eq!(found.groups.len(), 1);
        assert_eq!(names(&found.groups[0]), ["a", "b"]);
        assert_eq!((found.skipped, found.unread, found.wasted), (2, 0, 1));

        let found = find(&scan, crate::scan::ROOT, &Progress::default()).unwrap();
        assert!(!found.stopped && found.skipped == 0);
        assert_eq!(found.groups.len(), 2);
    }

    #[cfg(windows)]
    #[test]
    fn links_are_not_followed() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        fs::create_dir(d.join("real")).unwrap();
        fs::write(d.join("real").join("a"), b"data").unwrap();
        let ok = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(d.join("junction"))
            .arg(d.join("real"))
            .output()
            .is_ok_and(|o| o.status.success());
        assert!(ok);
        let found = find(&scanned(d), crate::scan::ROOT, &Progress::default()).unwrap();
        assert!(found.groups.is_empty());
    }
}
