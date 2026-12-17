//! Saving an image that was edited in the preview pane. The original is never
//! lost: a copy gets a free name, and a replaced file goes to the Recycle Bin,
//! where undo can bring it back.

use crate::history::Change;
use crate::ops::{self, Report, Stamp};
use crate::scan::Kind;
use crate::{paths, platform, Code, Error, PathKey, Result};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

/// Images larger than this are not written.
pub const LIMIT: usize = 256 << 20;

fn check(bytes: &[u8]) -> Result<()> {
    if bytes.is_empty() || bytes.len() > LIMIT {
        return Err(Error::new(Code::TooMany, bytes.len().to_string()));
    }
    Ok(())
}

fn write_new(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut file = fs::OpenOptions::new().write(true).create_new(true).open(paths::io(path))?;
    let written = file.write_all(bytes).and_then(|()| file.sync_all());
    if written.is_err() {
        drop(file);
        let _ = fs::remove_file(paths::io(path));
    }
    written
}

/// Writes `bytes` once at `path`, or at the first free numbered name.
fn write_free(path: &Path, bytes: &[u8]) -> Result<PathBuf> {
    match write_new(path, bytes) {
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            let free = ops::free_name(path)?;
            write_new(&free, bytes)?;
            Ok(free)
        }
        written => written.map(|()| path.to_path_buf()).map_err(Into::into),
    }
}

/// `photo (edited).png` next to `photo.jpg`, numbered if the name is taken.
pub fn save_copy(path: &Path, bytes: &[u8], ext: &str, label: &str) -> Result<Report> {
    check(bytes)?;
    let bad = || Error::new(Code::InvalidPath, path.display().to_string());
    let stem = path.file_stem().ok_or_else(bad)?.to_string_lossy();
    let name = format!("{stem} ({label}).{ext}");
    paths::validate_name(&name)?;
    let target = write_free(&path.with_file_name(name), bytes)?;
    let mut report = Report { done: 1, ..Report::default() };
    report.touch(&target);
    report.added(&target);
    report.created.push(PathKey(target));
    Ok(report)
}

/// Replaces the file, unless it changed since it was loaded (`size` and
/// `modified` as listed). The new contents are written in full first.
pub fn replace(path: &Path, bytes: &[u8], size: u64, modified: i64) -> Result<Report> {
    check(bytes)?;
    let seen = ops::stamp(path)?;
    if seen.kind != Kind::File || seen.size != size || seen.modified != modified {
        return Err(Error::new(Code::Changed, path.display().to_string()));
    }
    swap(path, bytes, seen)
}

/// Puts `bytes` in place of the file as it was `seen`, which goes to the
/// Recycle Bin, so that undo brings it back. Where it cannot go there, or the
/// file changed, nothing does.
pub(crate) fn swap(path: &Path, bytes: &[u8], seen: Stamp) -> Result<Report> {
    let changed = || Error::new(Code::Changed, path.display().to_string());
    let name = path.file_name().ok_or_else(changed)?.to_string_lossy();
    let temp = write_free(&path.with_file_name(format!("~{name}.folderai")), bytes)?;
    let recycled = ops::stamp(path).and_then(|now| {
        if now == seen { platform::recycle(path) } else { Err(changed()) }
    });
    let item = match recycled {
        Ok(item) => item,
        Err(e) => {
            let _ = fs::remove_file(paths::io(&temp));
            return Err(e);
        }
    };
    if let Err(e) = platform::rename_noreplace(&paths::io(&temp), &paths::io(path)) {
        if platform::restore(&item, path).is_ok() {
            let _ = fs::remove_file(paths::io(&temp));
        }
        return Err(e.into());
    }
    let stamp = ops::stamp(path)?;
    let mut report = Report { done: 1, ..Report::default() };
    report.touch(path);
    report.chains.push(vec![
        Change::Recycled { original: path.to_path_buf(), item },
        Change::Added { path: path.to_path_buf(), stamp },
    ]);
    report.created.push(PathKey(path.to_path_buf()));
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_get_a_free_name() {
        let tmp = tempfile::tempdir().unwrap();
        let photo = tmp.path().join("사진.jpg");
        fs::write(&photo, "original").unwrap();
        for name in ["사진 (편집됨).png", "사진 (편집됨) (2).png"] {
            let report = save_copy(&photo, b"new", "png", "편집됨").unwrap();
            assert_eq!(report.created, [PathKey(tmp.path().join(name))]);
            assert_eq!(fs::read(tmp.path().join(name)).unwrap(), b"new");
        }
        assert_eq!(fs::read(&photo).unwrap(), b"original");
        assert_eq!(save_copy(&photo, b"new", "png", "a/b").unwrap_err().code, Code::InvalidName);
        assert_eq!(save_copy(&photo, b"", "png", "x").unwrap_err().code, Code::TooMany);
    }

    #[test]
    fn a_changed_file_is_not_replaced() {
        let tmp = tempfile::tempdir().unwrap();
        let photo = tmp.path().join("photo.png");
        fs::write(&photo, "original").unwrap();
        let seen = ops::stamp(&photo).unwrap();
        let err = replace(&photo, b"new", seen.size + 1, seen.modified).unwrap_err();
        assert_eq!(err.code, Code::Changed);
        assert_eq!(fs::read(&photo).unwrap(), b"original");
        assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 1);
    }
}
