//! One folder's contents, kept here and handed to the UI a page at a time.

use crate::scan::{kind_of, modified_ms, Coverage, Kind, Scan, MAX_PAGE};
use crate::{lock, ops, paths, platform, PathKey, Result};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SortBy {
    Name,
    Modified,
    Type,
    Size,
}

struct Entry {
    name: OsString,
    sort_name: String,
    ext: String,
    kind: Kind,
    /// A link whose target is a folder can still be browsed into.
    folder: bool,
    size: u64,
    modified: Option<i64>,
    readable: bool,
    own_icon: bool,
}

pub struct Listing {
    pub dir: PathBuf,
    entries: Vec<Entry>,
}

/// Size column. A folder without a result is never shown as zero.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum SizeCell {
    Known { bytes: u64 },
    Partial { bytes: u64 },
    Computing { bytes: u64 },
    Uncomputed,
    Denied,
    Skipped,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Row {
    pub index: usize,
    pub path: PathKey,
    pub name: String,
    pub ext: String,
    pub kind: Kind,
    pub folder: bool,
    pub size: SizeCell,
    pub modified: Option<i64>,
    /// The shell's name for this type of file.
    pub type_name: Option<String>,
    /// Whether the item can look different from others of its type.
    pub own_icon: bool,
}

type Totals = HashMap<Box<OsStr>, (u64, Coverage)>;

impl Listing {
    pub fn open(dir: &Path, show_hidden: bool, sort: SortBy, desc: bool, scan: Option<&Scan>) -> Result<Self> {
        let mut entries = Vec::new();
        let local = platform::is_local(dir);
        for entry in std::fs::read_dir(paths::io(dir))? {
            let entry = entry?;
            let name = entry.file_name();
            if ops::is_own_temp(&name) {
                continue;
            }
            // An item can vanish mid-listing; keep it visible as unreadable.
            let meta = entry.metadata().ok();
            if !show_hidden && meta.as_ref().is_some_and(|m| platform::is_hidden(&name, m)) {
                continue;
            }
            let kind = match &meta {
                Some(m) => kind_of(m.file_type()),
                None => entry.file_type().map_or(Kind::File, kind_of),
            };
            let folder = kind == Kind::Dir || (kind == Kind::Link && link_to_folder(&entry));
            let lossy = name.to_string_lossy();
            let ext = match Path::new(&name).extension() {
                Some(e) if !folder => e.to_string_lossy().to_lowercase(),
                _ => String::new(),
            };
            let own_icon = local && meta.as_ref().is_some_and(|m| own_icon(kind, &ext, m));
            entries.push(Entry {
                own_icon,
                sort_name: lossy.to_lowercase(),
                ext,
                kind,
                folder,
                size: meta.as_ref().filter(|_| kind == Kind::File).map_or(0, |m| m.len()),
                modified: meta.as_ref().map(modified_ms).filter(|t| *t != i64::MIN),
                readable: meta.is_some(),
                name,
            });
        }
        let mut listing = Self { dir: dir.to_path_buf(), entries };
        listing.sort(sort, desc, scan);
        Ok(listing)
    }

    fn sort(&mut self, by: SortBy, desc: bool, scan: Option<&Scan>) {
        let totals = match (by, scan) {
            (SortBy::Size, Some(s)) => s.child_totals(&self.dir),
            _ => Totals::new(),
        };
        // With folder sizes known, the largest items come first of either kind.
        let mixed = !totals.is_empty();
        let size = |e: &Entry| if e.kind == Kind::Dir { totals.get(&*e.name).map_or(0, |t| t.0) } else { e.size };
        self.entries.sort_by(|a, b| {
            let name = || natural(&a.sort_name, &b.sort_name).then_with(|| a.name.cmp(&b.name));
            let key = match by {
                SortBy::Name => name(),
                SortBy::Modified => a.modified.cmp(&b.modified),
                SortBy::Type => a.ext.cmp(&b.ext),
                SortBy::Size => size(a).cmp(&size(b)),
            };
            let key = if desc { key.reverse() } else { key };
            let kind = if mixed { Ordering::Equal } else { b.folder.cmp(&a.folder) };
            kind.then(key).then_with(name)
        });
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn row(&self, index: usize, totals: &Totals) -> Row {
        let e = &self.entries[index];
        let size = match (e.kind, totals.get(&*e.name)) {
            _ if !e.readable => SizeCell::Denied,
            (Kind::File, _) => SizeCell::Known { bytes: e.size },
            (Kind::Link, _) => SizeCell::Skipped,
            (Kind::Dir, None) => SizeCell::Uncomputed,
            (Kind::Dir, Some((bytes, coverage))) => match coverage {
                Coverage::Complete => SizeCell::Known { bytes: *bytes },
                Coverage::Partial => SizeCell::Partial { bytes: *bytes },
                Coverage::Computing => SizeCell::Computing { bytes: *bytes },
                Coverage::Denied => SizeCell::Denied,
                Coverage::Skipped => SizeCell::Skipped,
            },
        };
        Row {
            index,
            path: PathKey(self.dir.join(&e.name)),
            name: e.name.to_string_lossy().into_owned(),
            ext: e.ext.clone(),
            kind: e.kind,
            folder: e.folder,
            size,
            modified: e.modified,
            type_name: if e.kind == Kind::File { type_name(&e.ext) } else { None },
            own_icon: e.own_icon,
        }
    }

    pub fn page(&self, offset: usize, limit: usize, scan: Option<&Scan>) -> Vec<Row> {
        let totals = scan.map(|s| s.child_totals(&self.dir)).unwrap_or_default();
        let end = offset.saturating_add(limit.min(MAX_PAGE)).min(self.len());
        (offset.min(end)..end).map(|i| self.row(i, &totals)).collect()
    }

    /// Paths for selected rows, so a selection can span unloaded pages.
    pub fn paths(&self, indices: &[usize]) -> Vec<PathKey> {
        indices.iter().filter_map(|i| self.entries.get(*i)).map(|e| PathKey(self.dir.join(&e.name))).collect()
    }

    /// Row positions of the given paths; items inside a listed folder map to
    /// that folder.
    pub fn find(&self, wanted: &[PathKey]) -> Vec<usize> {
        let names: HashMap<&OsStr, usize> =
            self.entries.iter().enumerate().map(|(i, e)| (e.name.as_os_str(), i)).collect();
        let depth = self.dir.components().count();
        wanted
            .iter()
            .filter(|p| paths::is_within(&p.0, &self.dir))
            .filter_map(|p| p.0.components().nth(depth))
            .filter_map(|c| {
                let exact = names.get(c.as_os_str()).copied();
                exact.or_else(|| self.entries.iter().position(|e| paths::same_name(&e.name, c.as_os_str())))
            })
            .collect()
    }

    /// Next row after `from` whose name starts with `prefix`, wrapping around.
    pub fn type_ahead(&self, prefix: &str, from: usize) -> Option<usize> {
        let prefix = prefix.to_lowercase();
        let n = self.len();
        (0..n).map(|i| (from + i) % n).find(|i| self.entries[*i].sort_name.starts_with(&prefix))
    }
}

#[cfg(windows)]
fn link_to_folder(entry: &std::fs::DirEntry) -> bool {
    use std::os::windows::fs::FileTypeExt;
    entry.file_type().is_ok_and(|t| t.is_symlink_dir())
}
#[cfg(not(windows))]
fn link_to_folder(entry: &std::fs::DirEntry) -> bool {
    std::fs::metadata(entry.path()).is_ok_and(|m| m.is_dir())
}

/// Finding such an icon means reading the item, so never for one that would
/// have to be downloaded.
fn own_icon(kind: Kind, ext: &str, meta: &std::fs::Metadata) -> bool {
    !platform::needs_recall(meta)
        && match kind {
            Kind::File => ["exe", "lnk", "ico", "scr", "cur"].contains(&ext),
            Kind::Dir => platform::may_be_customized(meta),
            Kind::Link => false,
        }
}

fn type_name(ext: &str) -> Option<String> {
    static CACHE: Mutex<Option<HashMap<String, Option<String>>>> = Mutex::new(None);
    if ext.is_empty() {
        return None;
    }
    if let Some(hit) = lock(&CACHE).as_ref().and_then(|c| c.get(ext)) {
        return hit.clone();
    }
    let name = platform::type_name(ext);
    let mut cache = lock(&CACHE);
    let cache = cache.get_or_insert_default();
    // Some programs make up an extension for every file.
    if cache.len() >= 4096 {
        cache.clear();
    }
    cache.insert(ext.into(), name.clone());
    name
}

/// Explorer-like order in which `file2` comes before `file10`.
fn natural(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a, b);
    loop {
        let (Some(x), Some(y)) = (a.chars().next(), b.chars().next()) else {
            return a.len().cmp(&b.len());
        };
        if x.is_ascii_digit() && y.is_ascii_digit() {
            let run = |s: &str| s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
            let (na, nb) = (run(a), run(b));
            let (da, db) = (a[..na].trim_start_matches('0'), b[..nb].trim_start_matches('0'));
            let by_value = da.len().cmp(&db.len()).then_with(|| da.cmp(db));
            if by_value != Ordering::Equal {
                return by_value;
            }
            (a, b) = (&a[na..], &b[nb..]);
        } else if x != y {
            return x.cmp(&y);
        } else {
            (a, b) = (&a[x.len_utf8()..], &b[y.len_utf8()..]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn names(l: &Listing) -> Vec<String> {
        l.page(0, 100, None).into_iter().map(|r| r.name).collect()
    }

    #[test]
    fn sorts_folders_first_and_numbers_naturally() {
        let dir = tempfile::tempdir().unwrap();
        for f in ["파일10.txt", "파일2.txt", "a.md"] {
            fs::write(dir.path().join(f), "x").unwrap();
        }
        fs::create_dir(dir.path().join("폴더 📁")).unwrap();
        let l = Listing::open(dir.path(), true, SortBy::Name, false, None).unwrap();
        assert_eq!(names(&l), ["폴더 📁", "a.md", "파일2.txt", "파일10.txt"]);
        let l = Listing::open(dir.path(), true, SortBy::Name, true, None).unwrap();
        assert_eq!(names(&l), ["폴더 📁", "파일10.txt", "파일2.txt", "a.md"]);
    }

    #[test]
    fn size_column_separates_unknown_from_zero() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("zero"), "").unwrap();
        fs::create_dir(dir.path().join("sub")).unwrap();
        let l = Listing::open(dir.path(), true, SortBy::Name, false, None).unwrap();
        let rows = l.page(0, 10, None);
        assert_eq!(rows[0].size, SizeCell::Uncomputed);
        assert_eq!(rows[1].size, SizeCell::Known { bytes: 0 });

        let scan = Scan::create(1, dir.path().to_path_buf()).unwrap();
        assert_eq!(l.page(0, 10, Some(&scan))[0].size, SizeCell::Uncomputed);
        scan.run(&|_| {});
        assert_eq!(l.page(0, 10, Some(&scan))[0].size, SizeCell::Known { bytes: 0 });
    }

    #[test]
    fn analyzed_folders_are_ranked_among_files() {
        let dir = tempfile::tempdir().unwrap();
        for (name, size) in [("small", 1), ("big", 10)] {
            fs::create_dir(dir.path().join(name)).unwrap();
            fs::write(dir.path().join(name).join("x"), vec![0; size]).unwrap();
        }
        fs::write(dir.path().join("medium"), "12345").unwrap();
        let open = |by, scan| names(&Listing::open(dir.path(), true, by, true, scan).unwrap());
        assert_eq!(open(SortBy::Size, None), ["big", "small", "medium"]);
        let scan = Scan::create(1, dir.path().to_path_buf()).unwrap();
        scan.run(&|_| {});
        assert_eq!(open(SortBy::Size, Some(&scan)), ["big", "medium", "small"]);
        assert_eq!(open(SortBy::Name, Some(&scan)), ["small", "big", "medium"]);
    }

    #[test]
    fn type_names_and_own_icons_follow_the_extension() {
        let dir = tempfile::tempdir().unwrap();
        for f in ["a.txt", "b.EXE", "c.lnk", "d.url", "e", "f.txt"] {
            fs::write(dir.path().join(f), "x").unwrap();
        }
        fs::create_dir(dir.path().join("sub.exe")).unwrap();
        let l = Listing::open(dir.path(), true, SortBy::Name, false, None).unwrap();
        let rows = l.page(0, 10, None);
        let own: Vec<bool> = rows.iter().map(|r| r.own_icon).collect();
        let w = cfg!(windows);
        assert_eq!(own, [false, false, w, w, false, false, false]);
        assert_eq!((&rows[0].type_name, &rows[5].type_name), (&None, &None));
        assert_eq!(rows[1].type_name.is_some(), w);
        assert_eq!(rows[1].type_name, rows[6].type_name);
        let json = serde_json::to_value(&rows[2]).unwrap();
        assert_eq!(json["ownIcon"], w);
        assert_eq!(json["typeName"].is_string(), w);
    }

    #[test]
    fn finds_rows_for_nested_items_and_by_prefix() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("sub")).unwrap();
        fs::write(dir.path().join("보고서.txt"), "x").unwrap();
        let l = Listing::open(dir.path(), true, SortBy::Name, false, None).unwrap();
        let deep = PathKey(dir.path().join("sub").join("deep").join("x.bin"));
        assert_eq!(l.find(&[deep]), [0]);
        assert_eq!(l.find(&[PathKey(dir.path().join("gone"))]), Vec::<usize>::new());
        assert_eq!(l.type_ahead("보고", 0), Some(1));
        assert_eq!(l.type_ahead("zzz", 0), None);
    }
}
