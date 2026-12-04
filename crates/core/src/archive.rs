//! ZIP files, as Explorer's "Compress to ZIP file" and "Extract all" make and
//! open them. Nothing is ever replaced: the archive or the folder it is
//! extracted to gets a new name if its own is taken.

pub mod entries;
pub mod formats;

use crate::ops::{self, Report};
use crate::{paths, platform, Code, Error, PathKey, Result};
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;
use zip::result::ZipError;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime, ZipArchive, ZipWriter};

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
/// out and reported.
pub fn compress(items: &[PathKey]) -> Result<Report> {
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
    if let Err(e) = write_zip(file, items, &mut report) {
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

fn write_zip(file: File, items: &[PathKey], report: &mut Report) -> Result<()> {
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
    io::copy(&mut source, zip)?;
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
/// be written, or whose names would lead out of that folder, are reported.
pub fn extract(archive: &Path) -> Result<Report> {
    let parent = archive.parent().ok_or_else(|| invalid(archive))?;
    let stem = archive.file_stem().ok_or_else(|| invalid(archive))?;
    if formats::Format::of(archive).is_some_and(|f| f != formats::Format::Zip) {
        return extract_other(archive, &parent.join(stem));
    }
    let file = platform::open_present(archive)?;
    let mut zip = ZipArchive::new(BufReader::new(file)).map_err(|e| zip_error(archive, e))?;
    let (target, ()) = create_new(&parent.join(stem), |path| fs::create_dir(paths::io(path)))?;
    let mut report = Report {
        done: 1,
        ..Report::default()
    };
    for i in 0..zip.len() {
        let mut entry = match zip.by_index(i) {
            Ok(entry) => entry,
            Err(e) => {
                report.fail(archive, zip_error(archive, e));
                continue;
            }
        };
        let Some(relative) = entry_path(entry.name_raw()) else {
            let name = String::from_utf8_lossy(entry.name_raw()).into_owned();
            report.fail(&target.join(&name), Error::new(Code::InvalidName, name));
            continue;
        };
        let path = target.join(relative);
        let written = if entry.is_dir() {
            fs::create_dir_all(paths::io(&path)).map_err(Error::from)
        } else if entry.is_symlink() {
            Err(Error::new(
                Code::LinkUnsupported,
                path.display().to_string(),
            ))
        } else {
            write_entry(&mut entry, &path)
        };
        if let Err(e) = written {
            report.fail(&path, e);
        }
    }
    report.touch(&target);
    report.added(&target);
    report.created.push(PathKey(target));
    Ok(report)
}

/// A 7z or RAR file: all that is in it, entry by entry, into a new folder.
/// Entries that can't be extracted are reported, as for ZIP files.
fn extract_other(archive: &Path, folder: &Path) -> Result<Report> {
    let contents = entries::list(archive)?;
    if contents.truncated {
        return Err(Error::new(Code::TooLarge, archive.display().to_string()));
    }
    let mut tops: Vec<String> = Vec::new();
    for entry in contents.entries.iter().filter(|e| e.problem != Some(entries::Problem::Name)) {
        let top = entry.path.split('/').next().unwrap_or_default().to_owned();
        if !tops.contains(&top) {
            tops.push(top);
        }
    }
    let (target, ()) = create_new(folder, |path| fs::create_dir(paths::io(path)))?;
    let mut report = entries::extract_entries(archive, &tops, &target, &crate::progress::Progress::default())?;
    report.done = 1;
    for entry in contents.entries.iter().filter(|e| e.problem == Some(entries::Problem::Name)) {
        report.fail(&target.join(&entry.path), Error::new(Code::InvalidName, entry.path.clone()));
    }
    report.created = vec![PathKey(target.clone())];
    report.touch(&target);
    report.added(&target);
    Ok(report)
}

fn write_entry(entry: &mut impl io::Read, path: &Path) -> Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(paths::io(dir))?;
    }
    let mut out = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(paths::io(path))?;
    let copied = io::copy(entry, &mut out).and_then(|_| out.flush());
    if let Err(e) = copied {
        drop(out);
        let _ = fs::remove_file(paths::io(path));
        return Err(e.into());
    }
    Ok(())
}

/// Names are UTF-8, CP949 or CP437. None may climb out.
fn entry_path(raw: &[u8]) -> Option<PathBuf> {
    Some(entries::safe_parts(&entries::decode_name(raw))?.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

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

        let report = extract(&root.join("자료.zip")).unwrap();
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
        assert_eq!(
            entry_path(b"a/b.txt"),
            Some(PathBuf::from("a").join("b.txt"))
        );
        assert_eq!(entry_path(b"./a\\b"), Some(PathBuf::from("a").join("b")));
        for bad in [&b"../x"[..], b"a/../../x", b"C:/x", b"", b"/", b"a/b:c"] {
            assert_eq!(entry_path(bad), None, "{}", String::from_utf8_lossy(bad));
        }
    }
}
