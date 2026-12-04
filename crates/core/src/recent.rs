//! What was opened lately, as Windows keeps it: a shortcut in the Recent
//! folder for each file and folder, the one opened last changed last.

use crate::{paths, platform};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// As many as Explorer's Recent folder usually keeps.
pub const MAX: usize = 500;

/// Opened last first. Only items on this computer's own drives, which can
/// be read without waiting for a network.
pub fn items() -> Vec<PathBuf> {
    platform::recent_folder().map(|dir| in_folder(&dir, MAX)).unwrap_or_default()
}

pub(crate) fn in_folder(dir: &Path, limit: usize) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(paths::io(dir)) else { return Vec::new() };
    let mut links: Vec<(SystemTime, PathBuf)> = entries
        .filter_map(|e| {
            let e = e.ok()?;
            let path = e.path();
            let is_link = path.extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk"));
            let changed = fs::symlink_metadata(&path).and_then(|m| m.modified()).ok()?;
            is_link.then_some((changed, path))
        })
        .collect();
    links.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    // Shortcuts to items that are gone are kept by Windows for a while.
    links.truncate(limit * 2);
    let links: Vec<PathBuf> = links.into_iter().map(|(_, p)| p).collect();
    let mut seen = HashSet::new();
    platform::shortcut_targets(&links)
        .into_iter()
        .flatten()
        .filter(|target| platform::is_on_local_drive(target))
        .filter(|target| seen.insert(target.to_string_lossy().to_lowercase()))
        .filter(|target| fs::symlink_metadata(paths::io(target)).is_ok())
        .take(limit)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn opened_last_comes_first() {
        let dir = tempfile::tempdir().unwrap();
        let recent = dir.path().join("Recent");
        fs::create_dir(&recent).unwrap();
        let [a, b, c] = ["보고서.docx", "b.txt", "사진"].map(|n| dir.path().join(n));
        fs::write(&a, "a").unwrap();
        fs::write(&b, "b").unwrap();
        fs::create_dir(&c).unwrap();
        for (target, link) in [(&b, "b.lnk"), (&a, "보고서.docx.lnk"), (&c, "사진.lnk"), (&a, "again.LNK")] {
            platform::create_shortcut(target, &recent.join(link)).unwrap();
            std::thread::sleep(Duration::from_millis(20));
        }
        // Not a shortcut, and one to something gone since.
        fs::write(recent.join("desktop.ini"), "x").unwrap();
        let gone = dir.path().join("gone.txt");
        fs::write(&gone, "x").unwrap();
        platform::create_shortcut(&gone, &recent.join("gone.lnk")).unwrap();
        fs::remove_file(&gone).unwrap();

        // Windows may expand an 8.3 path when it resolves a shortcut.
        let resolved = |limit| in_folder(&recent, limit).into_iter().map(|p| p.canonicalize().unwrap()).collect::<Vec<_>>();
        let expected = [a, c, b].map(|p| p.canonicalize().unwrap());
        assert_eq!(resolved(10), expected);
        assert_eq!(resolved(1), expected[..1]);
        assert!(in_folder(&dir.path().join("none"), 10).is_empty());
    }
}
