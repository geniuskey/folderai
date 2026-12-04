//! Completions for a path being typed in the address bar.

use crate::listing::{natural, shape, Shown};
use crate::{ops, paths, PathKey};
use serde::Serialize;
use std::path::{Path, PathBuf};

const LIMIT: usize = 30;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Completion {
    /// What the address bar shows once it is chosen.
    pub text: String,
    pub path: PathKey,
    pub folder: bool,
}

fn is_separator(c: char) -> bool {
    c == '/' || (cfg!(windows) && c == '\\')
}

/// Items whose names start with what follows the last separator, in the folder
/// before it. Without a separator, items in `dir`. Folders first.
pub fn complete(text: &str, dir: Option<&Path>, shown: Shown) -> Vec<Completion> {
    let (typed, prefix) = match text.rfind(is_separator) {
        Some(at) => text.split_at(at + 1),
        None => ("", text),
    };
    let Some(folder) = folder_of(typed, dir) else { return vec![] };
    let Ok(read) = std::fs::read_dir(paths::io(&folder)) else { return vec![] };
    let prefix = prefix.to_lowercase();
    let mut found: Vec<(bool, String, String)> = read
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            if ops::is_own_temp(&name) {
                return None;
            }
            let lower = name.to_string_lossy().to_lowercase();
            if !lower.starts_with(&prefix) {
                return None;
            }
            let meta = entry.metadata().ok();
            if meta.as_ref().is_some_and(|m| !shown.includes(&name, m)) {
                return None;
            }
            let file_type = meta.map(|m| m.file_type()).or_else(|| entry.file_type().ok())?;
            let (_, is_folder) = shape(file_type, || entry.path());
            Some((is_folder, lower, name.to_string_lossy().into_owned()))
        })
        .collect();
    found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| natural(&a.1, &b.1)).then_with(|| a.2.cmp(&b.2)));
    found
        .into_iter()
        .take(LIMIT)
        .map(|(is_folder, _, name)| Completion {
            text: format!("{typed}{name}"),
            path: PathKey(folder.join(&name)),
            folder: is_folder,
        })
        .collect()
}

/// The folder that `typed` names, which ends with a separator. A relative one
/// is taken from `dir`.
fn folder_of(typed: &str, dir: Option<&Path>) -> Option<PathBuf> {
    if typed.is_empty() {
        return dir.map(Path::to_path_buf);
    }
    if let Ok(path) = paths::parse_user_path(typed) {
        return Some(path);
    }
    let relative = Path::new(typed.trim());
    if typed.starts_with(is_separator) || !relative.is_relative() {
        return None;
    }
    // Verbatim paths on Windows keep `/` and `..` as they are, so they are
    // resolved first, as typed absolute paths are.
    std::path::absolute(dir?.join(relative)).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn completes_names_after_the_last_separator_folders_first() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir(root.join("Docs 2")).unwrap();
        fs::create_dir(root.join("docs 10")).unwrap();
        fs::write(root.join("doc.txt"), "x").unwrap();
        fs::write(root.join(".docs-hidden"), "x").unwrap();
        fs::write(root.join("other"), "x").unwrap();
        let shown = Shown { hidden: false, system: false };
        let typed = format!("{}/DO", root.display());
        let found = complete(&typed, None, shown);
        let texts: Vec<_> = found.iter().map(|c| c.text.clone()).collect();
        let base = format!("{}/", root.display());
        assert_eq!(texts, [format!("{base}Docs 2"), format!("{base}docs 10"), format!("{base}doc.txt")]);
        assert_eq!(found.iter().map(|c| c.folder).collect::<Vec<_>>(), [true, true, false]);
        assert_eq!(found[2].path, PathKey(root.join("doc.txt")));
        // Only a dot hides it outside Windows.
        assert_eq!(complete(&format!("{base}."), None, shown).len(), cfg!(windows) as usize);
        assert_eq!(complete(&format!("{base}."), None, Shown::ALL).len(), 1);
    }

    #[test]
    fn bare_names_and_relative_folders_complete_in_the_open_folder() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("sub").join("inner")).unwrap();
        let found = complete("s", Some(dir.path()), Shown::ALL);
        assert_eq!((found[0].text.as_str(), found[0].folder), ("sub", true));
        let found = complete("sub/in", Some(dir.path()), Shown::ALL);
        assert_eq!(found[0].text, "sub/inner");
        assert_eq!(found[0].path, PathKey(dir.path().join("sub").join("inner")));
        let found = complete("sub/../sub/in", Some(dir.path()), Shown::ALL);
        assert_eq!(found[0].text, "sub/../sub/inner");
        assert!(complete("s", None, Shown::ALL).is_empty());
        assert!(complete("/no/such/folder/x", None, Shown::ALL).is_empty());
    }
}
