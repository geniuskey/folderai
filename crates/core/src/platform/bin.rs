//! The trash outside Windows, and taking items back out of it.

use crate::{Code, Error, Result};
use std::path::Path;
#[cfg(target_os = "macos")]
use std::path::PathBuf;

/// An item in the trash, as far as it can be found again.
#[derive(Clone, Debug)]
pub struct Recycled(Option<Trashed>);

/// Where the item went, and which file it was, so that a later item of the
/// same name is never taken for it.
#[cfg(target_os = "macos")]
#[derive(Clone, Debug)]
struct Trashed {
    content: PathBuf,
    id: (u64, u64),
}

/// The freedesktop trash's own record of the item.
#[cfg(not(target_os = "macos"))]
#[derive(Clone, Debug)]
struct Trashed {
    id: std::ffi::OsString,
}

fn unavailable(e: impl std::fmt::Display) -> Error {
    Error::new(Code::RecycleUnavailable, e.to_string())
}

#[cfg(target_os = "macos")]
fn file_id(path: &Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    path.symlink_metadata().ok().map(|m| (m.dev(), m.ino()))
}

/// NSFileManager moves it into the trash of its volume and says where;
/// unlike asking Finder, it needs no permission to control another app.
#[cfg(target_os = "macos")]
pub fn recycle(path: &Path) -> Result<Recycled> {
    use objc2_foundation::{NSFileManager, NSString, NSURL};
    let id = file_id(path).ok_or_else(|| Error::new(Code::NotFound, path.display().to_string()))?;
    let url = NSURL::fileURLWithPath(&NSString::from_str(path.to_str().ok_or_else(|| unavailable("name"))?));
    let mut moved = None;
    NSFileManager::defaultManager()
        .trashItemAtURL_resultingItemURL_error(&url, Some(&mut moved))
        .map_err(|e| unavailable(e.localizedDescription()))?;
    let content = moved.and_then(|u| u.path()).map(|p| PathBuf::from(p.to_string()));
    Ok(Recycled(content.map(|content| Trashed { content, id })))
}

#[cfg(target_os = "macos")]
pub fn restore(item: &Recycled, original: &Path) -> Result<()> {
    let entry = item.0.as_ref().ok_or(Code::RecycleUnavailable)?;
    if file_id(&entry.content) != Some(entry.id) {
        return Err(Error::new(Code::NotFound, entry.content.display().to_string()));
    }
    Ok(super::rename_noreplace(&entry.content, original)?)
}

/// The newest record of an item of this name from this folder.
#[cfg(not(target_os = "macos"))]
pub fn recycle(path: &Path) -> Result<Recycled> {
    use trash::os_limited::list;
    trash::delete(path).map_err(unavailable)?;
    let (parent, name) = (path.parent(), path.file_name());
    let found = list().ok().and_then(|items| {
        items
            .into_iter()
            .filter(|i| Some(i.original_parent.as_path()) == parent && Some(i.name.as_os_str()) == name)
            .max_by_key(|i| i.time_deleted)
    });
    Ok(Recycled(found.map(|i| Trashed { id: i.id })))
}

/// Refuses to replace an item that has taken its place meanwhile.
#[cfg(not(target_os = "macos"))]
pub fn restore(item: &Recycled, original: &Path) -> Result<()> {
    use trash::os_limited::{list, restore_all};
    let entry = item.0.as_ref().ok_or(Code::RecycleUnavailable)?;
    let gone = || Error::new(Code::NotFound, original.display().to_string());
    let found = list().map_err(unavailable)?.into_iter().find(|i| i.id == entry.id).ok_or_else(gone)?;
    if original.symlink_metadata().is_ok() {
        return Err(Error::new(Code::AlreadyExists, original.display().to_string()));
    }
    restore_all([found]).map_err(unavailable)
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    /// In a folder under the home folder, so that its trash is the user's own.
    #[test]
    fn a_trashed_file_comes_back_unless_its_place_is_taken() {
        let home = std::env::var_os("HOME").unwrap();
        let tmp = tempfile::tempdir_in(home).unwrap();
        let file = tmp.path().join("trash me.txt");
        std::fs::write(&file, "first").unwrap();
        let item = recycle(&file).unwrap();
        assert!(!file.exists());

        std::fs::write(&file, "second").unwrap();
        assert!(restore(&item, &file).is_err(), "never replaces");
        std::fs::remove_file(&file).unwrap();

        restore(&item, &file).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "first");
        assert!(restore(&item, &file).is_err(), "only once");
    }
}
