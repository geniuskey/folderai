//! What was opened lately: the folders and files the app opened itself, kept
//! in a file in the app's data folder, and those Windows keeps as a shortcut
//! in its Recent folder for each, the one opened last changed last. The app's
//! own list is there even when Windows keeps no recent items.

use crate::{paths, platform};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// As many as Explorer's Recent folder usually keeps.
pub const MAX: usize = 500;
/// As many as the app keeps of its own.
pub const OWN: usize = 30;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Opened {
    pub path: PathBuf,
    /// Milliseconds since 1970.
    pub at: i64,
}

pub struct RecentStore {
    file: PathBuf,
    items: Vec<Opened>,
}

/// Names differ only in case on Windows alone, as in `paths::same_name`.
fn key(path: &Path) -> String {
    let text = path.to_string_lossy();
    if cfg!(windows) { text.to_lowercase() } else { text.into_owned() }
}

impl RecentStore {
    /// A missing or unreadable file means nothing was opened yet.
    pub fn load(file: &Path) -> Self {
        let items = fs::read(file).ok().and_then(|text| serde_json::from_slice(&text).ok()).unwrap_or_default();
        Self { file: file.to_path_buf(), items }
    }

    fn save(&self) -> crate::Result<()> {
        if let Some(dir) = self.file.parent() {
            fs::create_dir_all(dir)?;
        }
        let tmp = self.file.with_extension("json.tmp");
        let mut f = fs::File::create(&tmp)?;
        f.write_all(&serde_json::to_vec(&self.items).map_err(std::io::Error::from)?)?;
        f.sync_all()?;
        drop(f);
        Ok(fs::rename(tmp, &self.file)?)
    }

    /// Puts `path` first, once. Items away from this computer's own drives
    /// are left out, as they are of Windows' list.
    pub fn add(&mut self, path: &Path, at: i64) -> crate::Result<()> {
        if !platform::is_on_local_drive(path) {
            return Ok(());
        }
        let k = key(path);
        self.items.retain(|o| key(&o.path) != k);
        self.items.insert(0, Opened { path: path.to_path_buf(), at });
        self.items.truncate(OWN);
        self.save()
    }

    pub fn items(&self) -> Vec<Opened> {
        self.items.clone()
    }

    /// Takes `paths` off the app's own list.
    pub fn forget(&mut self, paths: &[PathBuf]) -> crate::Result<()> {
        let gone: HashSet<String> = paths.iter().map(|p| key(p)).collect();
        let before = self.items.len();
        self.items.retain(|o| !gone.contains(&key(&o.path)));
        if self.items.len() == before {
            return Ok(());
        }
        self.save()
    }
}

/// Empties both lists: the app's own, and Windows' by deleting every
/// shortcut in its Recent folder, as clearing Explorer's history does.
pub fn clear(own: &mut RecentStore) -> crate::Result<()> {
    own.items.clear();
    own.save()?;
    match platform::recent_folder() {
        Some(dir) => clear_folder(&dir),
        None => Ok(()),
    }
}

fn clear_folder(dir: &Path) -> crate::Result<()> {
    let Ok(entries) = fs::read_dir(paths::io(dir)) else { return Ok(()) };
    for path in entries.filter_map(|e| Some(e.ok()?.path())) {
        if !path.extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk")) {
            continue;
        }
        match fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
    }
    Ok(())
}

/// Takes `paths` off both lists: the app's own, and Windows' by deleting
/// each shortcut in its Recent folder that leads to one of them.
pub fn forget(own: &mut RecentStore, paths: &[PathBuf]) -> crate::Result<()> {
    own.forget(paths)?;
    match platform::recent_folder() {
        Some(dir) => forget_in_folder(&dir, paths),
        None => Ok(()),
    }
}

fn forget_in_folder(dir: &Path, paths: &[PathBuf]) -> crate::Result<()> {
    let Ok(entries) = fs::read_dir(paths::io(dir)) else { return Ok(()) };
    let links: Vec<PathBuf> = entries
        .filter_map(|e| Some(e.ok()?.path()))
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk")))
        .collect();
    // A shortcut may give the long form of a path that was asked for in its 8.3 form.
    let long = |p: &Path| fs::canonicalize(paths::io(p)).map(|c| key(&c)).ok();
    let gone: HashSet<String> = paths.iter().flat_map(|p| [Some(key(p)), long(p)]).flatten().collect();
    for (link, target) in links.iter().zip(platform::shortcut_targets(&links)) {
        let Some(target) = target else { continue };
        if gone.contains(&key(&target)) || long(&target).is_some_and(|k| gone.contains(&k)) {
            match fs::remove_file(link) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                _ => {}
            }
        }
    }
    Ok(())
}

/// Opened last first, from both lists. Only items on this computer's own
/// drives, which can be read without waiting for a network.
pub fn items(own: &[Opened]) -> Vec<PathBuf> {
    let windows = platform::recent_folder().map(|dir| in_folder(&dir, MAX)).unwrap_or_default();
    merged(own, windows, MAX)
}

fn merged(own: &[Opened], windows: Vec<Opened>, limit: usize) -> Vec<PathBuf> {
    let mut all: Vec<Opened> = own
        .iter()
        .filter(|o| platform::is_on_local_drive(&o.path) && fs::symlink_metadata(paths::io(&o.path)).is_ok())
        .cloned()
        .chain(windows)
        .collect();
    all.sort_by_key(|o| std::cmp::Reverse(o.at));
    let mut seen = HashSet::new();
    all.into_iter().filter(|o| seen.insert(key(&o.path))).map(|o| o.path).take(limit).collect()
}

pub(crate) fn in_folder(dir: &Path, limit: usize) -> Vec<Opened> {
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
    let (times, links): (Vec<SystemTime>, Vec<PathBuf>) = links.into_iter().unzip();
    let ms = |t: SystemTime| t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64);
    let mut seen = HashSet::new();
    platform::shortcut_targets(&links)
        .into_iter()
        .zip(times)
        .filter_map(|(target, at)| Some(Opened { path: target?, at: ms(at) }))
        .filter(|o| platform::is_on_local_drive(&o.path))
        .filter(|o| seen.insert(key(&o.path)))
        .filter(|o| fs::symlink_metadata(paths::io(&o.path)).is_ok())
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
        let resolved = |limit| in_folder(&recent, limit).into_iter().map(|o| o.path.canonicalize().unwrap()).collect::<Vec<_>>();
        let expected = [a, c, b].map(|p| p.canonicalize().unwrap());
        assert_eq!(resolved(10), expected);
        assert_eq!(resolved(1), expected[..1]);
        assert!(in_folder(&dir.path().join("none"), 10).is_empty());

        forget_in_folder(&recent, &[expected[0].clone()]).unwrap();
        assert_eq!(resolved(10), expected[1..]);
        assert!(!recent.join("again.LNK").exists());
        assert!(forget_in_folder(&dir.path().join("none"), &[expected[1].clone()]).is_ok());

        clear_folder(&recent).unwrap();
        assert!(resolved(10).is_empty());
        assert!(recent.join("desktop.ini").exists());
        assert!(clear_folder(&dir.path().join("none")).is_ok());
    }

    #[test]
    fn keeps_its_own_list_and_merges_it_with_windows() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("data").join("recent.json");
        let [a, b, c, gone] = ["a.txt", "폴더", "c.txt", "gone.txt"].map(|n| dir.path().join(n));
        fs::write(&a, "a").unwrap();
        fs::create_dir(&b).unwrap();
        fs::write(&c, "c").unwrap();

        let mut store = RecentStore::load(&file);
        assert!(store.items().is_empty());
        store.add(&a, 1).unwrap();
        store.add(&b, 2).unwrap();
        store.add(&gone, 3).unwrap();
        // The same file on Windows; another one, and not there, elsewhere.
        let upper = |p: &Path| if cfg!(windows) { PathBuf::from(p.to_string_lossy().to_uppercase()) } else { p.to_path_buf() };
        store.add(&upper(&a), 4).unwrap();
        let store = RecentStore::load(&file);
        let own = store.items();
        assert_eq!(own.len(), 3);
        assert_eq!(own[0].at, 4);

        let windows = vec![Opened { path: c.clone(), at: 5 }, Opened { path: b.clone(), at: 0 }];
        let names = |limit| merged(&own, windows.clone(), limit).iter().map(|p| key(p)).collect::<Vec<_>>();
        assert_eq!(names(10), [&c, &a, &b].map(|p| key(p)));
        assert_eq!(names(1), [key(&c)]);

        let mut store = RecentStore::load(&file);
        store.forget(&[upper(&b)]).unwrap();
        let own = RecentStore::load(&file).items();
        assert_eq!(own.iter().map(|o| key(&o.path)).collect::<Vec<_>>(), [key(&a), key(&gone)]);

        let mut store = RecentStore::load(&file);
        store.items.clear();
        store.save().unwrap();
        assert!(RecentStore::load(&file).items().is_empty());

        let mut store = RecentStore::load(&file);
        for i in 0..OWN + 5 {
            store.add(&dir.path().join(format!("{i}")), 10 + i as i64).unwrap();
        }
        assert_eq!(store.items().len(), OWN);
        assert!(store.items()[0].path.ends_with(format!("{}", OWN + 4)));
    }
}
