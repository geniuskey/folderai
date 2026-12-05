//! What the details pane shows about one item.

use crate::scan::{kind_of, Kind};
use crate::{paths, platform, PathKey, Result};
use serde::{Deserialize, Serialize};
use std::fs::{self, Metadata};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemInfo {
    pub created: Option<i64>,
    pub accessed: Option<i64>,
    pub modified: Option<i64>,
    /// Files only.
    pub size: Option<u64>,
    pub attributes: Vec<Attribute>,
    /// Where a shortcut file or a link points.
    pub target: Option<PathKey>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Attribute {
    ReadOnly,
    Hidden,
    System,
    Archive,
    Compressed,
    Encrypted,
}

/// One of Windows' own details, already in the user's language and format.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Property {
    pub name: String,
    pub label: String,
    pub value: String,
}

fn ms(time: std::io::Result<SystemTime>) -> Option<i64> {
    match time.ok()?.duration_since(UNIX_EPOCH) {
        Ok(d) => Some(d.as_millis() as i64),
        Err(e) => Some(-(e.duration().as_millis() as i64)),
    }
}

/// About the item itself, not what a link points to. Reads no file contents
/// other than a shortcut's.
pub fn item_info(path: &Path) -> Result<ItemInfo> {
    let meta = fs::symlink_metadata(paths::io(path))?;
    let kind = kind_of(meta.file_type());
    let shortcut = kind == Kind::File && path.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk"));
    let target = match kind {
        Kind::Link => fs::read_link(paths::io(path)).ok().map(plain),
        _ if shortcut => platform::shortcut_target(path),
        _ => None,
    };
    Ok(ItemInfo {
        created: ms(meta.created()),
        accessed: ms(meta.accessed()),
        modified: ms(meta.modified()),
        size: (kind == Kind::File).then_some(meta.len()),
        attributes: attributes(path, &meta),
        target: target.map(PathKey),
    })
}

/// Without the `\\?\` that Windows puts in front of some link targets.
fn plain(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => PathBuf::from(rest),
        Some(rest) if rest.starts_with(r"UNC\") => PathBuf::from(format!(r"\\{}", &rest[4..])),
        _ => path,
    }
}

#[cfg(windows)]
fn attributes(_path: &Path, meta: &Metadata) -> Vec<Attribute> {
    use std::os::windows::fs::MetadataExt;
    let bits = meta.file_attributes();
    [
        (0x1, Attribute::ReadOnly),
        (0x2, Attribute::Hidden),
        (0x4, Attribute::System),
        (0x20, Attribute::Archive),
        (0x800, Attribute::Compressed),
        (0x4000, Attribute::Encrypted),
    ]
    .into_iter()
    .filter(|(bit, _)| bits & bit != 0)
    .map(|(_, a)| a)
    .collect()
}

#[cfg(not(windows))]
fn attributes(path: &Path, meta: &Metadata) -> Vec<Attribute> {
    let mut found = vec![];
    if meta.permissions().readonly() {
        found.push(Attribute::ReadOnly);
    }
    if path.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.')) {
        found.push(Attribute::Hidden);
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_times_size_attributes_and_link_targets() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        fs::write(&file, "hello").unwrap();
        let info = item_info(&file).unwrap();
        assert_eq!(info.size, Some(5));
        assert!(info.modified.is_some() && info.target.is_none());
        let json = serde_json::to_value(&info).unwrap();
        assert!(json.get("accessed").is_some() && json["attributes"].is_array());

        let folder = item_info(dir.path()).unwrap();
        assert_eq!(folder.size, None);
        assert_eq!(item_info(&dir.path().join("gone")).unwrap_err().code, crate::Code::NotFound);

        let mut permissions = fs::metadata(&file).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&file, permissions.clone()).unwrap();
        assert!(item_info(&file).unwrap().attributes.contains(&Attribute::ReadOnly));
        // Windows would not let the folder be cleaned up.
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        fs::set_permissions(&file, permissions).unwrap();
        assert_eq!(serde_json::to_value(Attribute::ReadOnly).unwrap(), "readOnly");

        #[cfg(unix)]
        {
            let link = dir.path().join(".link");
            std::os::unix::fs::symlink(&file, &link).unwrap();
            let info = item_info(&link).unwrap();
            assert_eq!(info.target, Some(PathKey(file.clone())));
            assert!(info.attributes.contains(&Attribute::Hidden) && info.size.is_none());
        }
    }

    #[test]
    fn link_targets_lose_the_verbatim_prefix() {
        assert_eq!(plain(PathBuf::from(r"\\?\C:\Users\a")), PathBuf::from(r"C:\Users\a"));
        assert_eq!(plain(PathBuf::from(r"\\?\UNC\server\share")), PathBuf::from(r"\\server\share"));
        assert_eq!(plain(PathBuf::from(r"\\?\Volume{x}\")), PathBuf::from(r"\\?\Volume{x}\"));
        assert_eq!(plain(PathBuf::from("/a/b")), PathBuf::from("/a/b"));
    }
}
