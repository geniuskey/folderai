//! Saved analyses, so that a folder analyzed before shows at once.
//!
//! Each folder keeps a few copies from different times to compare with. A
//! copy is a zip file with a short header and the tree, names and numbers
//! packed tightly. When all copies together pass a size limit, the oldest
//! copies of the folders used least recently are removed first.

use crate::scan::{Issue, Kind, SnapNode, Snapshot};
use crate::{lock, paths, Result};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::ffi::OsString;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const MAGIC: &[u8; 4] = b"FASC";
const VERSION: u8 = 1;
const EXT: &str = "scan";

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedScan {
    pub saved_ms: i64,
    pub size: u64,
    pub files: u64,
    pub dirs: u64,
    /// For a daily size record rather than an analysis: its day, `YYYY-MM-DD`.
    pub day: Option<String>,
}

pub struct ScanCache {
    dir: PathBuf,
    /// Bytes on disk for all copies together.
    limit: u64,
    /// Copies kept for each folder.
    keep: usize,
    /// A copy newer than this replaces the newest one instead of adding one.
    gap_ms: i64,
    busy: Mutex<()>,
}

impl ScanCache {
    pub fn new(dir: PathBuf) -> Self {
        Self::with_limits(dir, 256 << 20, 5, 60 * 60 * 1000)
    }

    pub fn with_limits(dir: PathBuf, limit: u64, keep: usize, gap_ms: i64) -> Self {
        Self { dir, limit, keep: keep.max(1), gap_ms, busy: Mutex::default() }
    }

    fn folder(&self, root: &Path) -> PathBuf {
        // Windows names are case-insensitive, so the key is too.
        let text = root.to_string_lossy().trim_end_matches(['\\', '/']).to_lowercase();
        let hash = Sha256::digest(text.as_bytes());
        let key: String = hash[..12].iter().map(|b| format!("{b:02x}")).collect();
        self.dir.join(key)
    }

    /// Saves a copy and makes room for it.
    pub fn save(&self, snap: &Snapshot) -> Result<()> {
        let _busy = lock(&self.busy);
        let folder = self.folder(&snap.root);
        fs::create_dir_all(&folder)?;
        let mut older = self.copies(&folder, &snap.root);
        if let Some(newest) = older.last() {
            if snap.saved_ms - newest.0 < self.gap_ms {
                let _ = fs::remove_file(&newest.1);
                older.pop();
            }
        }
        let file = folder.join(format!("{}.{EXT}", snap.saved_ms));
        let tmp = file.with_extension("tmp");
        write(&tmp, snap)?;
        fs::rename(&tmp, &file)?;
        older.retain(|(_, f)| *f != file);
        let extra = (older.len() + 1).saturating_sub(self.keep);
        for (_, old) in older.iter().take(extra) {
            let _ = fs::remove_file(old);
        }
        touch(&folder);
        self.trim(&file);
        Ok(())
    }

    /// The newest copy, if any.
    pub fn latest(&self, root: &Path) -> Option<Snapshot> {
        let folder = self.folder(root);
        let newest = self.copies(&folder, root).pop()?;
        touch(&folder);
        read(&newest.1).filter(|s| paths::same_name(s.root.as_os_str(), root.as_os_str()))
    }

    pub fn load(&self, root: &Path, saved_ms: i64) -> Option<Snapshot> {
        let file = self.folder(root).join(format!("{saved_ms}.{EXT}"));
        read(&file).filter(|s| paths::same_name(s.root.as_os_str(), root.as_os_str()))
    }

    /// Saved copies, newest first.
    pub fn list(&self, root: &Path) -> Vec<SavedScan> {
        let folder = self.folder(root);
        let mut out: Vec<_> = self.copies(&folder, root).iter().filter_map(|(_, f)| read_head(f).map(|h| h.1)).collect();
        out.reverse();
        out
    }

    /// Copies of one folder, oldest first.
    fn copies(&self, folder: &Path, root: &Path) -> Vec<(i64, PathBuf)> {
        let Ok(entries) = fs::read_dir(folder) else { return vec![] };
        let mut out: Vec<_> = entries
            .flatten()
            .filter_map(|e| {
                let path = e.path();
                let saved = path.extension().filter(|x| *x == EXT).and(path.file_stem())?.to_str()?.parse().ok()?;
                Some((saved, path))
            })
            .filter(|(_, path)| read_head(path).is_some_and(|(r, _)| paths::same_name(r.as_os_str(), root.as_os_str())))
            .collect();
        out.sort();
        out
    }

    /// Removes the oldest copies of the folders used least recently until
    /// everything fits, but never `keep`.
    fn trim(&self, keep: &Path) {
        let Ok(folders) = fs::read_dir(&self.dir) else { return };
        let mut all = Vec::new();
        let mut total = 0u64;
        for folder in folders.flatten().map(|e| e.path()) {
            let used = fs::read_to_string(folder.join("used")).ok().and_then(|t| t.trim().parse::<i64>().ok());
            let Ok(files) = fs::read_dir(&folder) else { continue };
            for file in files.flatten() {
                let path = file.path();
                if path.extension().is_none_or(|x| x != EXT) {
                    continue;
                }
                let bytes = file.metadata().map_or(0, |m| m.len());
                let saved = path.file_stem().and_then(|s| s.to_str()?.parse::<i64>().ok()).unwrap_or(0);
                total += bytes;
                all.push((used.unwrap_or(0), saved, bytes, path));
            }
        }
        all.sort();
        for (_, _, bytes, path) in all {
            if total <= self.limit {
                break;
            }
            if path != keep && fs::remove_file(&path).is_ok() {
                total -= bytes;
                if let Some(folder) = path.parent() {
                    let empty = fs::read_dir(folder).is_ok_and(|mut e| {
                        e.all(|f| f.is_ok_and(|f| f.path().extension().is_none_or(|x| x != EXT)))
                    });
                    if empty {
                        let _ = fs::remove_dir_all(folder);
                    }
                }
            }
        }
    }
}

fn touch(folder: &Path) {
    let _ = fs::write(folder.join("used"), crate::scan_live::now_ms().to_string());
}

fn write(file: &Path, snap: &Snapshot) -> Result<()> {
    let mut head = Vec::new();
    head.extend_from_slice(MAGIC);
    head.push(VERSION);
    put_i64(&mut head, snap.saved_ms);
    put(&mut head, snap.size());
    put(&mut head, snap.files());
    put(&mut head, snap.dirs);
    put_name(&mut head, snap.root.as_os_str());

    let mut tree = Vec::with_capacity(snap.nodes.len() * 24);
    put(&mut tree, snap.nodes.len() as u64);
    for n in &snap.nodes {
        put_name(&mut tree, &n.name);
        tree.push(kind_code(n.kind) | issue_code(n.issue) << 2 | u8::from(n.incomplete) << 5);
        put(&mut tree, n.size);
        if n.kind == Kind::Dir {
            put(&mut tree, n.files);
        }
        put_i64(&mut tree, n.modified);
        put(&mut tree, u64::from(n.below));
    }

    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .large_file(tree.len() > u32::MAX as usize / 2);
    let mut zip = zip::ZipWriter::new(std::io::BufWriter::new(fs::File::create(file)?));
    let failed = |e: zip::result::ZipError| std::io::Error::other(e.to_string());
    zip.start_file("head", options).map_err(failed)?;
    zip.write_all(&head)?;
    zip.start_file("tree", options).map_err(failed)?;
    zip.write_all(&tree)?;
    let out = zip.finish().map_err(failed)?;
    out.into_inner().map_err(|e| e.into_error())?.sync_all()?;
    Ok(())
}

pub(crate) fn entry(file: &Path, name: &str) -> Option<Vec<u8>> {
    let mut zip = zip::ZipArchive::new(std::io::BufReader::new(fs::File::open(file).ok()?)).ok()?;
    let mut part = zip.by_name(name).ok()?;
    let mut out = Vec::with_capacity(part.size().min(1 << 30) as usize);
    part.read_to_end(&mut out).ok()?;
    Some(out)
}

fn read_head(file: &Path) -> Option<(PathBuf, SavedScan)> {
    let bytes = entry(file, "head")?;
    let mut r = Reader(&bytes);
    if r.take(4)? != MAGIC || r.take(1)?[0] != VERSION {
        return None;
    }
    let saved = SavedScan { saved_ms: r.i64()?, size: r.u64()?, files: r.u64()?, dirs: r.u64()?, day: None };
    Some((PathBuf::from(r.name()?), saved))
}

fn read(file: &Path) -> Option<Snapshot> {
    let (root, head) = read_head(file)?;
    let bytes = entry(file, "tree")?;
    let mut r = Reader(&bytes);
    let count = r.u64()? as usize;
    // Every item takes at least a few bytes, so a count beyond that is damage.
    if count > bytes.len() {
        return None;
    }
    let mut nodes = Vec::with_capacity(count);
    for _ in 0..count {
        let name = r.name()?;
        let flags = r.take(1)?[0];
        let kind = kind_from(flags & 3)?;
        let size = r.u64()?;
        let files = if kind == Kind::Dir { r.u64()? } else { u64::from(kind == Kind::File) };
        nodes.push(SnapNode {
            name,
            kind,
            issue: issue_from(flags >> 2 & 7)?,
            size,
            files,
            modified: r.i64()?,
            incomplete: flags >> 5 & 1 == 1,
            below: u32::try_from(r.u64()?).ok()?,
        });
    }
    let snap = Snapshot { root, saved_ms: head.saved_ms, dirs: head.dirs, nodes };
    snap.is_valid().then_some(snap)
}

fn kind_code(k: Kind) -> u8 {
    match k {
        Kind::Dir => 0,
        Kind::File => 1,
        Kind::Link => 2,
    }
}

fn kind_from(c: u8) -> Option<Kind> {
    [Kind::Dir, Kind::File, Kind::Link].get(c as usize).copied()
}

fn issue_code(i: Option<Issue>) -> u8 {
    match i {
        None => 0,
        Some(Issue::Denied) => 1,
        Some(Issue::Vanished) => 2,
        Some(Issue::Link) => 3,
        Some(Issue::Cloud) => 4,
        Some(Issue::Other) => 5,
    }
}

fn issue_from(c: u8) -> Option<Option<Issue>> {
    [None, Some(Issue::Denied), Some(Issue::Vanished), Some(Issue::Link), Some(Issue::Cloud), Some(Issue::Other)]
        .get(c as usize)
        .copied()
}

pub(crate) fn put(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push(v as u8 | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

pub(crate) fn put_i64(out: &mut Vec<u8>, v: i64) {
    put(out, ((v << 1) ^ (v >> 63)) as u64);
}

#[cfg(windows)]
pub(crate) fn put_name(out: &mut Vec<u8>, name: &std::ffi::OsStr) {
    use std::os::windows::ffi::OsStrExt;
    let wide: Vec<u16> = name.encode_wide().collect();
    put(out, wide.len() as u64);
    out.extend(wide.iter().flat_map(|u| u.to_le_bytes()));
}

#[cfg(not(windows))]
pub(crate) fn put_name(out: &mut Vec<u8>, name: &std::ffi::OsStr) {
    use std::os::unix::ffi::OsStrExt;
    put(out, name.len() as u64);
    out.extend_from_slice(name.as_bytes());
}

pub(crate) struct Reader<'a>(pub(crate) &'a [u8]);

impl<'a> Reader<'a> {
    pub(crate) fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (head, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(head)
    }

    pub(crate) fn u64(&mut self) -> Option<u64> {
        let mut v = 0u64;
        for shift in (0..64).step_by(7) {
            let b = self.take(1)?[0];
            v |= u64::from(b & 0x7f) << shift;
            if b < 0x80 {
                return Some(v);
            }
        }
        None
    }

    pub(crate) fn i64(&mut self) -> Option<i64> {
        let v = self.u64()?;
        Some((v >> 1) as i64 ^ -((v & 1) as i64))
    }

    #[cfg(windows)]
    pub(crate) fn name(&mut self) -> Option<OsString> {
        use std::os::windows::ffi::OsStringExt;
        let len = usize::try_from(self.u64()?).ok()?;
        let bytes = self.take(len.checked_mul(2)?)?;
        let wide: Vec<u16> = bytes.as_chunks::<2>().0.iter().map(|&c| u16::from_le_bytes(c)).collect();
        Some(OsString::from_wide(&wide))
    }

    #[cfg(not(windows))]
    pub(crate) fn name(&mut self) -> Option<OsString> {
        use std::os::unix::ffi::OsStringExt;
        let len = usize::try_from(self.u64()?).ok()?;
        Some(OsString::from_vec(self.take(len)?.to_vec()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan::Scan;
    use std::sync::Arc;

    fn scanned(root: &Path) -> Arc<Scan> {
        let s = Scan::create(1, root.to_path_buf()).unwrap();
        s.run(&|_| {});
        s
    }

    fn sample(root: &Path) {
        fs::create_dir_all(root.join("사진/2024")).unwrap();
        fs::create_dir_all(root.join("empty")).unwrap();
        fs::write(root.join("a.bin"), vec![0u8; 300]).unwrap();
        fs::write(root.join("사진/2024/b ⭐.jpg"), vec![0u8; 1_000]).unwrap();
        fs::write(root.join("사진/c.txt"), b"hello").unwrap();
    }

    #[test]
    fn saved_results_come_back_the_same() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("root");
        sample(&root);
        let cache = ScanCache::new(tmp.path().join("cache"));
        assert!(cache.latest(&root).is_none());
        let snap = scanned(&root).export(1_000);
        cache.save(&snap).unwrap();
        let back = cache.latest(&root).unwrap();
        assert_eq!(back, snap);
        assert_eq!(back.size(), 1_305);
        assert_eq!(back.files(), 3);
        assert_eq!(back.dirs, 3);

        let restored = Scan::restore(7, &back).unwrap();
        let sum = restored.summary();
        assert_eq!((sum.size, sum.files, sum.dirs, sum.freshness.cached), (1_305, 3, 3, Some(1_000)));
        assert_eq!(restored.export(1_000), snap);
        let photos = restored.locate(&root.join("사진")).unwrap();
        assert_eq!(restored.node(photos).unwrap().view.size, 1_005);

        // Another spelling of the same folder finds it too.
        let upper = PathBuf::from(root.to_string_lossy().to_uppercase());
        if cfg!(windows) {
            assert_eq!(cache.latest(&upper).unwrap().size(), 1_305);
        }
        assert_eq!(cache.list(&root), [SavedScan { saved_ms: 1_000, size: 1_305, files: 3, dirs: 3, day: None }]);
    }

    #[test]
    fn copies_are_spaced_bounded_and_trimmed() {
        let tmp = tempfile::tempdir().unwrap();
        let a = tmp.path().join("a");
        let b = tmp.path().join("b");
        sample(&a);
        sample(&b);
        let cache = ScanCache::with_limits(tmp.path().join("cache"), u64::MAX, 3, 100);
        let snap = scanned(&a).export(0);
        for saved in [1_000, 1_050, 2_000, 3_000, 4_000] {
            cache.save(&Snapshot { saved_ms: saved, ..snap.clone() }).unwrap();
        }
        // 1_050 replaced 1_000, and only the three newest are kept.
        let kept: Vec<_> = cache.list(&a).iter().map(|s| s.saved_ms).collect();
        assert_eq!(kept, [4_000, 3_000, 2_000]);
        assert_eq!(cache.load(&a, 3_000).unwrap().saved_ms, 3_000);
        assert!(cache.load(&a, 1_050).is_none());

        // With room for little more than one copy, the other folder's go first.
        let one = fs::metadata(cache.folder(&a).join("4000.scan")).unwrap().len();
        let small = ScanCache::with_limits(tmp.path().join("cache"), one * 3 + one / 2, 3, 100);
        small.save(&scanned(&b).export(5_000)).unwrap();
        assert_eq!(small.list(&b).len(), 1);
        assert_eq!(small.list(&a).len(), 2);
    }

    #[test]
    fn damaged_copies_are_ignored() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("root");
        sample(&root);
        let cache = ScanCache::new(tmp.path().join("cache"));
        cache.save(&scanned(&root).export(10)).unwrap();
        let file = cache.folder(&root).join("10.scan");
        let len = fs::metadata(&file).unwrap().len();
        let mut bytes = fs::read(&file).unwrap();
        bytes.truncate(len as usize / 2);
        fs::write(&file, bytes).unwrap();
        assert!(cache.latest(&root).is_none());
    }
}
