//! ZIP files, as Explorer's "Compress to ZIP file" and "Extract all" make and
//! open them. Nothing is ever replaced: the archive or the folder it is
//! extracted to gets a new name if its own is taken.

pub mod entries;
pub mod formats;

use crate::ops::{self, Report};
use crate::progress::Progress;
use crate::{paths, platform, Code, Error, PathKey, Result};
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, BufWriter, Read};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;
use zip::result::ZipError;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime, ZipWriter};

fn zip_error(path: &Path, e: ZipError) -> Error {
    match e {
        ZipError::Io(e) => e.into(),
        e => Error::new(Code::Io, format!("{}: {e}", path.display())),
    }
}

fn invalid(path: &Path) -> Error {
    Error::new(Code::InvalidPath, path.display().to_string())
}

/// Next to the first item, named after it. Items that can't be read are left
/// out and reported. An item inside another one, as search results can have, is
/// in the archive with that one, and the archive is never inside any of them.
pub fn compress(items: &[PathKey]) -> Result<Report> {
    let inside = |a: &Path, b: &Path| paths::is_within(a, b) && !paths::is_within(b, a);
    let items: Vec<&PathKey> = items.iter().filter(|item| !items.iter().any(|other| inside(&item.0, &other.0))).collect();
    let first = &items.first().ok_or(Code::InvalidPath)?.0;
    let parent = first.parent().ok_or_else(|| invalid(first))?;
    let stem = if fs::metadata(paths::io(first))?.is_dir() {
        first.file_name()
    } else {
        first.file_stem()
    };
    let mut name = stem.ok_or_else(|| invalid(first))?.to_os_string();
    name.push(".zip");
    let (target, file) = create_new(&parent.join(name), |path| {
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(paths::io(path))
    })?;
    let mut report = Report {
        done: 1,
        ..Report::default()
    };
    if let Err(e) = write_zip(file, &items, &mut report) {
        let _ = fs::remove_file(paths::io(&target));
        return Err(e);
    }
    report.touch(&target);
    report.added(&target);
    report.created.push(PathKey(target));
    Ok(report)
}

/// Creates `path`, or the first numbered name that is free.
fn create_new<T>(path: &Path, create: impl Fn(&Path) -> io::Result<T>) -> Result<(PathBuf, T)> {
    match create(path) {
        Ok(made) => Ok((path.to_path_buf(), made)),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            let path = ops::free_name(path)?;
            let made = create(&path)?;
            Ok((path, made))
        }
        Err(e) => Err(e.into()),
    }
}

fn write_zip(file: File, items: &[&PathKey], report: &mut Report) -> Result<()> {
    let mut zip = ZipWriter::new(BufWriter::new(file));
    for item in items {
        let name = item.0.file_name().ok_or_else(|| invalid(&item.0))?;
        add(&mut zip, &item.0, &name.to_string_lossy(), report)?;
    }
    let file = zip.finish().map_err(|e| zip_error(&items[0].0, e))?;
    file.into_inner().map_err(|e| e.into_error())?.sync_all()?;
    Ok(())
}

fn add(
    zip: &mut ZipWriter<BufWriter<File>>,
    path: &Path,
    name: &str,
    report: &mut Report,
) -> Result<()> {
    let meta = match fs::symlink_metadata(paths::io(path)) {
        Ok(meta) => meta,
        Err(e) => {
            report.fail(path, e.into());
            return Ok(());
        }
    };
    if meta.file_type().is_symlink() {
        report.fail(
            path,
            Error::new(Code::LinkUnsupported, path.display().to_string()),
        );
        return Ok(());
    }
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .last_modified_time(zip_time(&meta))
        .large_file(meta.len() > u64::from(u32::MAX));
    if meta.is_dir() {
        let children = match fs::read_dir(paths::io(path)) {
            Ok(entries) => entries
                .filter_map(|e| Some(e.ok()?.file_name()))
                .collect::<Vec<_>>(),
            Err(e) => {
                report.fail(path, e.into());
                return Ok(());
            }
        };
        zip.add_directory(format!("{name}/"), options)
            .map_err(|e| zip_error(path, e))?;
        let mut children = children;
        children.sort();
        for child in children {
            add(
                zip,
                &path.join(&child),
                &format!("{name}/{}", child.to_string_lossy()),
                report,
            )?;
        }
        return Ok(());
    }
    let mut source = match platform::open_present(path) {
        Ok(file) => file,
        Err(e) => {
            report.fail(path, e.into());
            return Ok(());
        }
    };
    zip.start_file(name, options)
        .map_err(|e| zip_error(path, e))?;
    // No more than it had, or a file that grows meanwhile might never end.
    io::copy(&mut source.by_ref().take(meta.len()), zip)?;
    Ok(())
}

/// ZIP keeps the local time, to two seconds.
fn zip_time(meta: &fs::Metadata) -> DateTime {
    let clock = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .and_then(|d| platform::local_clock(i64::try_from(d.as_millis()).ok()?));
    clock
        .and_then(|[y, mo, d, h, mi, s]| {
            DateTime::from_date_and_time(y, mo as u8, d as u8, h as u8, mi as u8, s as u8).ok()
        })
        .unwrap_or_default()
}

/// Into a new folder next to the archive, named after it. Entries that can't
/// be extracted, or whose names would lead out of that folder, are reported.
pub fn extract(archive: &Path, progress: &Progress) -> Result<Report> {
    let parent = archive.parent().ok_or_else(|| invalid(archive))?;
    let stem = archive.file_stem().ok_or_else(|| invalid(archive))?;
    let (_, raws) = formats::entries(archive)?;
    let (mut tops, mut seen, mut unsafe_names) = (Vec::new(), HashSet::new(), Vec::new());
    for raw in &raws {
        match entries::safe_parts(&raw.name) {
            Some(parts) if seen.insert(parts[0]) => tops.push(parts[0].to_owned()),
            Some(_) => {}
            None => unsafe_names.push(&raw.name),
        }
    }
    let (target, ()) = create_new(&parent.join(stem), |path| fs::create_dir(paths::io(path)))?;
    let mut report = match entries::extract_entries(archive, &tops, &target, progress) {
        Ok(report) => report,
        Err(e) => {
            let _ = fs::remove_dir(paths::io(&target));
            return Err(e);
        }
    };
    report.done = 1;
    for name in unsafe_names {
        report.fail(&target.join(name), Error::new(Code::InvalidName, name.clone()));
    }
    report.created = vec![PathKey(target.clone())];
    report.touch(&target);
    report.added(&target);
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_archive_never_holds_itself() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("big/sub")).unwrap();
        fs::write(root.join("big/sub/report.bin"), vec![7; 100_000]).unwrap();
        fs::write(root.join("big.txt"), "x").unwrap();
        let items = ["big/sub/report.bin", "big/sub", "big", "big.txt"].map(|p| PathKey(root.join(p)));
        let report = compress(&items).unwrap();
        assert!(report.failures.is_empty());
        assert_eq!(report.created, [PathKey(root.join("big.zip"))]);
        assert_eq!(fs::read_dir(root.join("big/sub")).unwrap().count(), 1);
        let zip = zip::ZipArchive::new(File::open(root.join("big.zip")).unwrap()).unwrap();
        let mut names: Vec<String> = zip.file_names().map(|n| n.unwrap().into_owned()).collect();
        names.sort();
        assert_eq!(names, ["big.txt", "big/", "big/sub/", "big/sub/report.bin"]);
    }

    #[test]
    fn compress_then_extract_keeps_names_and_contents() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("자료/하위")).unwrap();
        fs::write(root.join("자료/하위/메모.txt"), "안녕하세요").unwrap();
        fs::write(root.join("a.txt"), "a").unwrap();
        let items = [PathKey(root.join("자료")), PathKey(root.join("a.txt"))];

        let report = compress(&items).unwrap();
        assert_eq!(report.created, [PathKey(root.join("자료.zip"))]);
        assert!(report.failures.is_empty());
        assert_eq!(
            compress(&items).unwrap().created,
            [PathKey(root.join("자료 (2).zip"))]
        );

        let report = extract(&root.join("자료.zip"), &Progress::default()).unwrap();
        assert!(report.failures.is_empty());
        assert_eq!(report.created, [PathKey(root.join("자료 (2)"))]);
        let out = root.join("자료 (2)");
        assert_eq!(
            fs::read_to_string(out.join("자료/하위/메모.txt")).unwrap(),
            "안녕하세요"
        );
        assert_eq!(fs::read_to_string(out.join("a.txt")).unwrap(), "a");
    }

    #[test]
    fn names_never_lead_out_of_the_folder() {
        assert_eq!(entries::safe_parts("a/b.txt"), Some(vec!["a", "b.txt"]));
        assert_eq!(entries::safe_parts("./a\\b"), Some(vec!["a", "b"]));
        for bad in ["../x", "a/../../x", "", "/"] {
            assert_eq!(entries::safe_parts(bad), None, "{bad}");
        }
        // Windows takes these for a drive and a stream; elsewhere they are names.
        for name in ["C:/x", "a/b:c"] {
            assert_eq!(entries::safe_parts(name).is_none(), cfg!(windows), "{name}");
        }
        assert_eq!(entries::safe_parts("/etc/x"), Some(vec!["etc", "x"]), "inside the folder");
    }

    /// A ZIP whose second entry says it unpacks to far more than it takes up.
    fn bomb_zip(path: &Path) {
        let mut zip = ZipWriter::new(io::Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        zip.start_file("ok.txt", options).unwrap();
        io::Write::write_all(&mut zip, b"fine").unwrap();
        zip.start_file("bomb.bin", options).unwrap();
        io::Write::write_all(&mut zip, b"zero").unwrap();
        let mut bytes = zip.finish().unwrap().into_inner();
        let huge = (1u32 << 30).to_le_bytes();
        // The name follows the local header after 30 bytes, the central one after 46.
        let local = bytes.windows(8).position(|w| w == b"bomb.bin").unwrap() - 30;
        bytes[local + 22..local + 26].copy_from_slice(&huge);
        let central = bytes.windows(8).rposition(|w| w == b"bomb.bin").unwrap() - 46;
        bytes[central + 24..central + 28].copy_from_slice(&huge);
        fs::write(path, bytes).unwrap();
    }

    #[test]
    fn zip_bombs_are_refused_on_extract_all() {
        let dir = tempfile::tempdir().unwrap();
        let zip = dir.path().join("a.zip");
        bomb_zip(&zip);
        assert!(entries::list(&zip).unwrap().entries[1].problem == Some(entries::Problem::Bomb));
        let progress = Progress::default();
        let report = extract(&zip, &progress).unwrap();
        let out = dir.path().join("a");
        assert_eq!(report.created, [PathKey(out.clone())]);
        assert_eq!(report.failures.len(), 1);
        assert_eq!(report.failures[0].error.code, Code::TooLarge);
        assert_eq!(fs::read_to_string(out.join("ok.txt")).unwrap(), "fine");
        assert!(!out.join("bomb.bin").exists());
        let status = progress.status();
        assert_eq!((status.done, status.items), (2, 2));
    }

    #[test]
    fn a_cancelled_extract_all_writes_nothing_more() {
        let dir = tempfile::tempdir().unwrap();
        let zip = dir.path().join("a.zip");
        fs::write(dir.path().join("x.txt"), "x").unwrap();
        compress(&[PathKey(dir.path().join("x.txt"))]).unwrap();
        fs::rename(dir.path().join("x.zip"), &zip).unwrap();
        let progress = Progress::default();
        progress.cancel();
        let report = extract(&zip, &progress).unwrap();
        assert!(report.cancelled);
        assert_eq!(report.created, [PathKey(dir.path().join("a"))]);
        assert!(!dir.path().join("a/x.txt").exists());
    }
}
