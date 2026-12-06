//! One folder's contents or a search's results, kept here and handed to the
//! UI a page at a time.

use crate::scan::{kind_of, modified_ms, Coverage, Kind, Scan, MAX_PAGE};
use crate::{lock, ops, paths, platform, PathKey, Result};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::fs::{FileType, Metadata};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::UNIX_EPOCH;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SortBy {
    Name,
    Modified,
    Type,
    Size,
    Location,
    Created,
    /// A search's own order, as of what was opened last, folders among files.
    Recent,
}

/// Explorer's "Group by".
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum GroupBy {
    Name,
    Modified,
    Created,
    Type,
    Size,
}

/// `dates` are the starts of today, yesterday, this week, last week, this
/// month, last month and this year, in the user's time zone, as the UI knows it.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupSpec {
    pub by: GroupBy,
    #[serde(default)]
    pub dates: Vec<i64>,
}

/// A run of rows that belong together. The UI names it by its key; `label` is
/// Windows' own name for a file type.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Group {
    pub key: String,
    pub label: Option<String>,
    pub start: usize,
    pub count: usize,
}

/// Which of the hidden items are listed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shown {
    pub hidden: bool,
    /// Windows' own protected files, which also need `hidden`.
    pub system: bool,
}

impl Shown {
    pub const ALL: Self = Self { hidden: true, system: true };

    pub(crate) fn includes(self, name: &OsStr, meta: &Metadata) -> bool {
        !platform::is_hidden(name, meta) || (self.hidden && (self.system || !platform::is_system(meta)))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Mark {
    Compressed,
    Encrypted,
}

/// Where a sync provider such as OneDrive keeps an item, as Explorer's
/// "Status" column shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Cloud {
    /// Only in the cloud; opening it downloads it.
    Online,
    /// On this device, until space is freed.
    Local,
    /// Always kept on this device.
    Pinned,
}

/// An item found by a search.
#[derive(Clone)]
pub struct Hit {
    pub path: PathBuf,
    pub kind: Kind,
    /// Its place in an order of its own, as of what was opened last; 0 if none.
    pub order: u32,
}

struct Entry {
    /// Which of the listing's folders contains it.
    parent: u32,
    name: OsString,
    sort_name: String,
    ext: String,
    kind: Kind,
    /// A link whose target is a folder can still be browsed into.
    folder: bool,
    size: u64,
    modified: Option<i64>,
    created: Option<i64>,
    readable: bool,
    own_icon: bool,
    mark: Option<Mark>,
    cloud: Option<Cloud>,
    synced: bool,
    /// As `Hit::order`.
    order: u32,
}

impl Entry {
    /// `local` is only asked if it matters. `synced` says the item is under a
    /// sync provider's folder.
    fn new(
        name: OsString,
        (kind, folder): (Kind, bool),
        meta: Option<&Metadata>,
        local: impl FnOnce() -> bool,
        synced: bool,
    ) -> Self {
        let lossy = name.to_string_lossy();
        let ext = match Path::new(&name).extension() {
            Some(e) if !folder => e.to_string_lossy().to_lowercase(),
            _ => String::new(),
        };
        Self {
            parent: 0,
            own_icon: meta.is_some_and(|m| own_icon(kind, &ext, m)) && local(),
            mark: meta.and_then(platform::mark),
            cloud: meta.filter(|_| kind != Kind::Link).and_then(|m| platform::cloud(m, synced)),
            synced,
            sort_name: lossy.to_lowercase(),
            ext,
            kind,
            folder,
            size: meta.filter(|_| kind == Kind::File).map_or(0, |m| m.len()),
            modified: meta.map(modified_ms).filter(|t| *t != i64::MIN),
            created: meta.and_then(created_ms),
            readable: meta.is_some(),
            order: 0,
            name,
        }
    }
}

pub struct Listing {
    /// Only the listed folder, or all those that contain a search's results.
    folders: Vec<PathBuf>,
    search: bool,
    entries: Vec<Entry>,
    /// A line about some items, such as what a file found by meaning says.
    notes: HashMap<PathBuf, String>,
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
    pub created: Option<i64>,
    /// The shell's name for this type of file.
    pub type_name: Option<String>,
    /// Whether the item can look different from others of its type.
    pub own_icon: bool,
    pub mark: Option<Mark>,
    pub cloud: Option<Cloud>,
    /// A sync provider looks after it, so it can be kept on this device or
    /// left in the cloud, even if its state is not known, as for a folder.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub synced: bool,
    /// The folder that contains it. Only search results have this.
    pub location: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

type Totals = HashMap<Box<OsStr>, (u64, Coverage)>;

impl Listing {
    pub fn open(dir: &Path, shown: Shown, sort: SortBy, desc: bool, scan: Option<&Scan>) -> Result<Self> {
        let mut entries = Vec::new();
        let local = platform::is_local(dir);
        let synced = local && platform::is_synced(dir);
        for entry in std::fs::read_dir(paths::io(dir))? {
            let entry = entry?;
            let name = entry.file_name();
            if ops::is_own_temp(&name) {
                continue;
            }
            // An item can vanish mid-listing; keep it visible as unreadable.
            let meta = entry.metadata().ok();
            if meta.as_ref().is_some_and(|m| !shown.includes(&name, m)) {
                continue;
            }
            let file_type = meta.as_ref().map(|m| m.file_type()).or_else(|| entry.file_type().ok());
            let shape = file_type.map_or((Kind::File, false), |t| shape(t, || entry.path()));
            entries.push(Entry::new(name, shape, meta.as_ref(), || local, synced));
        }
        let mut listing = Self { folders: vec![dir.to_path_buf()], search: false, entries, notes: HashMap::new() };
        listing.sort(sort, desc, scan);
        Ok(listing)
    }

    /// Lists those hits that still exist, as they are now.
    pub(crate) fn of_hits(mut hits: Vec<Hit>, shown: Shown, sort: SortBy, desc: bool, notes: HashMap<PathBuf, String>) -> Self {
        // An item can be renamed to what another, deleted one was called.
        hits.sort_unstable_by(|a, b| a.path.as_os_str().cmp(b.path.as_os_str()));
        hits.dedup_by(|a, b| a.path.as_os_str() == b.path.as_os_str());
        let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(2, 8);
        let entries: Vec<Option<Entry>> = std::thread::scope(|s| {
            let parts = hits.chunks(hits.len().div_ceil(threads).max(64));
            let parts: Vec<_> = parts.map(|part| s.spawn(move || refresh(part, shown))).collect();
            parts.into_iter().flat_map(|part| part.join().expect("no hit can make this panic")).collect()
        });
        let mut listing = Self { folders: vec![], search: true, entries: vec![], notes };
        let mut indices = HashMap::new();
        for (hit, entry) in hits.iter().zip(entries) {
            let (Some(entry), Some(folder)) = (entry, hit.path.parent()) else { continue };
            let parent = *indices.entry(folder.as_os_str()).or_insert_with(|| {
                listing.folders.push(folder.to_path_buf());
                listing.folders.len() as u32 - 1
            });
            listing.entries.push(Entry { parent, order: hit.order, ..entry });
        }
        listing.sort(sort, desc, None);
        listing
    }

    fn path(&self, e: &Entry) -> PathBuf {
        self.folders[e.parent as usize].join(&e.name)
    }

    /// Totals go by name, which search results can share.
    fn totals(&self, scan: Option<&Scan>) -> Totals {
        scan.filter(|_| !self.search).map(|s| s.child_totals(&self.folders[0])).unwrap_or_default()
    }

    fn sort(&mut self, by: SortBy, desc: bool, scan: Option<&Scan>) {
        let totals = self.totals(scan.filter(|_| by == SortBy::Size));
        let mut folders: Vec<_> = self.folders.iter().map(|f| f.to_string_lossy().to_lowercase()).enumerate().collect();
        folders.sort_by(|a, b| natural(&a.1, &b.1));
        let mut ranks = vec![0; folders.len()];
        for (rank, (folder, _)) in folders.iter().enumerate() {
            ranks[*folder] = rank;
        }
        let rank = |e: &Entry| ranks[e.parent as usize];
        // With folder sizes known, the largest items come first of either kind.
        let mixed = !totals.is_empty() || by == SortBy::Recent;
        let size = |e: &Entry| if e.kind == Kind::Dir { totals.get(&*e.name).map_or(0, |t| t.0) } else { e.size };
        self.entries.sort_by(|a, b| {
            let name = || natural(&a.sort_name, &b.sort_name).then_with(|| a.name.cmp(&b.name));
            let key = match by {
                SortBy::Name => name(),
                SortBy::Modified => a.modified.cmp(&b.modified),
                SortBy::Created => a.created.cmp(&b.created),
                SortBy::Type => a.ext.cmp(&b.ext),
                SortBy::Size => size(a).cmp(&size(b)),
                SortBy::Location => rank(a).cmp(&rank(b)),
                // Those in no order of their own come last.
                SortBy::Recent => a.order.wrapping_sub(1).cmp(&b.order.wrapping_sub(1)),
            };
            let key = if desc { key.reverse() } else { key };
            let kind = if mixed { Ordering::Equal } else { b.folder.cmp(&a.folder) };
            kind.then(key).then_with(name).then_with(|| rank(a).cmp(&rank(b)))
        });
    }

    /// Puts rows of a group next to each other, keeping their order within it,
    /// and returns the groups in the order shown.
    pub fn group(&mut self, spec: &GroupSpec, sort: SortBy, desc: bool) -> Vec<Group> {
        let slots: Vec<Slot> = self.entries.iter().map(|e| slot(e, spec)).collect();
        let mut kinds: Vec<&Slot> = slots.iter().collect();
        kinds.sort_by(|a, b| (a.band, &a.order, &a.key).cmp(&(b.band, &b.order, &b.key)));
        kinds.dedup_by(|a, b| a.key == b.key);
        let reverse = match (spec.by, sort) {
            (GroupBy::Name, SortBy::Name) | (GroupBy::Type, SortBy::Type) | (GroupBy::Size, SortBy::Size) => desc,
            (GroupBy::Modified, SortBy::Modified) | (GroupBy::Created, SortBy::Created) => !desc,
            _ => false,
        };
        if reverse {
            let middle = kinds.iter().filter(|s| s.band == 1).count();
            let first = kinds.iter().position(|s| s.band == 1).unwrap_or(0);
            kinds[first..first + middle].reverse();
        }
        let rank: HashMap<&str, usize> = kinds.iter().enumerate().map(|(i, s)| (s.key.as_str(), i)).collect();
        let entries = std::mem::take(&mut self.entries);
        let mut ranked: Vec<(usize, Entry)> = slots.iter().map(|s| rank[s.key.as_str()]).zip(entries).collect();
        ranked.sort_by_key(|(rank, _)| *rank);
        let mut groups: Vec<Group> = Vec::new();
        for (i, (rank, entry)) in ranked.into_iter().enumerate() {
            match groups.last_mut() {
                Some(g) if g.key == kinds[rank].key => g.count += 1,
                _ => {
                    let Slot { key, label, .. } = kinds[rank];
                    groups.push(Group { key: key.clone(), label: label.clone(), start: i, count: 1 });
                }
            }
            self.entries.push(entry);
        }
        groups
    }

    /// Leaves out the items whose lowercase name `hidden` picks, such as those
    /// a folder comparison found the same.
    pub fn hide(&mut self, hidden: impl Fn(&str) -> bool) {
        self.entries.retain(|e| !hidden(&e.name.to_string_lossy().to_lowercase()));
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
        let path = self.path(e);
        Row {
            index,
            note: self.notes.get(&path).cloned(),
            path: PathKey(path),
            name: e.name.to_string_lossy().into_owned(),
            ext: e.ext.clone(),
            kind: e.kind,
            folder: e.folder,
            size,
            modified: e.modified,
            created: e.created,
            type_name: if e.kind == Kind::File { type_name(&e.ext) } else { None },
            own_icon: e.own_icon,
            mark: e.mark,
            cloud: e.cloud,
            synced: e.synced || e.cloud.is_some(),
            location: self.search.then(|| self.folders[e.parent as usize].to_string_lossy().into_owned()),
        }
    }

    pub fn page(&self, offset: usize, limit: usize, scan: Option<&Scan>) -> Vec<Row> {
        let totals = self.totals(scan);
        let end = offset.saturating_add(limit.min(MAX_PAGE)).min(self.len());
        (offset.min(end)..end).map(|i| self.row(i, &totals)).collect()
    }

    /// Paths for selected rows, so a selection can span unloaded pages.
    pub fn paths(&self, indices: &[usize]) -> Vec<PathKey> {
        indices.iter().filter_map(|i| self.entries.get(*i)).map(|e| PathKey(self.path(e))).collect()
    }

    /// Row positions of the given paths; items inside a listed folder map to
    /// that folder. Among search results, only the items themselves are found.
    pub fn find(&self, wanted: &[PathKey]) -> Vec<usize> {
        if self.search {
            let rows = self.entries.iter().enumerate().map(|(i, e)| (self.path(e).into_os_string(), i));
            let rows: HashMap<OsString, usize> = rows.collect();
            return wanted.iter().filter_map(|p| rows.get(p.0.as_os_str()).copied()).collect();
        }
        let dir = &self.folders[0];
        let names: HashMap<&OsStr, usize> =
            self.entries.iter().enumerate().map(|(i, e)| (e.name.as_os_str(), i)).collect();
        let depth = dir.components().count();
        wanted
            .iter()
            .filter(|p| paths::is_within(&p.0, dir))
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

/// Where an entry goes when grouped. Band 0 (folders) comes first and band 2
/// (no value) last, whichever way the others run.
struct Slot {
    band: u8,
    order: (u32, String),
    key: String,
    label: Option<String>,
}

const SIZES: [(&str, u64); 6] = [
    ("empty", 1),
    ("tiny", 16 << 10),
    ("small", 1 << 20),
    ("medium", 128 << 20),
    ("large", 1 << 30),
    ("huge", 4 << 30),
];

fn slot(e: &Entry, spec: &GroupSpec) -> Slot {
    let plain = |order: u32, key: &str| Slot { band: 1, order: (order, String::new()), key: key.into(), label: None };
    let folder = || Slot { band: 0, order: (0, String::new()), key: "folder".into(), label: None };
    let none = || Slot { band: 2, order: (0, String::new()), key: "none".into(), label: None };
    match spec.by {
        GroupBy::Name => {
            let first = e.sort_name.chars().next().unwrap_or_default();
            let (order, key) = match first {
                '0'..='9' => (0, "0-9"),
                'a'..='h' => (1, "a-h"),
                'i'..='p' => (2, "i-p"),
                'q'..='z' => (3, "q-z"),
                c if is_hangul(c) => (4, "hangul"),
                _ => (5, "other"),
            };
            plain(order, key)
        }
        GroupBy::Modified | GroupBy::Created => {
            let time = if spec.by == GroupBy::Modified { e.modified } else { e.created };
            let Some(time) = time else { return none() };
            let at = spec.dates.iter().take(7).position(|start| time >= *start).unwrap_or(7);
            plain(at as u32, &format!("d{at}"))
        }
        GroupBy::Type if e.folder => folder(),
        GroupBy::Type if e.ext.is_empty() => none(),
        GroupBy::Type => {
            let label = type_name(&e.ext);
            let order = (0, label.as_deref().unwrap_or(&e.ext).to_lowercase());
            Slot { band: 1, order, key: format!(".{}", e.ext), label }
        }
        GroupBy::Size if e.kind != Kind::File => folder(),
        GroupBy::Size => {
            let at = SIZES.iter().position(|(_, below)| e.size < *below).unwrap_or(SIZES.len());
            plain(at as u32, SIZES.get(at).map_or("gigantic", |(key, _)| key))
        }
    }
}

fn is_hangul(c: char) -> bool {
    matches!(c, '\u{1100}'..='\u{11ff}' | '\u{3130}'..='\u{318f}' | '\u{a960}'..='\u{a97f}' | '\u{ac00}'..='\u{d7ff}')
}

/// When the item was made, if the file system knows.
pub(crate) fn created_ms(meta: &Metadata) -> Option<i64> {
    match meta.created().ok()?.duration_since(UNIX_EPOCH) {
        Ok(d) => Some(d.as_millis() as i64),
        Err(e) => Some(-(e.duration().as_millis() as i64)),
    }
}

/// `None` for hits that are gone, or have been hidden.
fn refresh(hits: &[Hit], shown: Shown) -> Vec<Option<Entry>> {
    let mut last = None;
    let entries = hits.iter().map(|Hit { path, kind, .. }| {
        let (name, folder) = (path.file_name()?, path.parent()?);
        let meta = match std::fs::symlink_metadata(paths::io(path)) {
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => return None,
            meta => meta.ok(),
        };
        if meta.as_ref().is_some_and(|m| !shown.includes(name, m)) {
            return None;
        }
        let shape = match &meta {
            Some(m) => shape(m.file_type(), || path.clone()),
            None => (*kind, *kind == Kind::Dir),
        };
        let local = || match last {
            Some((known, local)) if known == folder => local,
            _ => last.insert((folder, platform::is_local(folder))).1,
        };
        Some(Entry::new(name.to_os_string(), shape, meta.as_ref(), local, false))
    });
    entries.collect()
}

/// The kind of an item, and whether it can be browsed into.
pub(crate) fn shape(t: FileType, path: impl FnOnce() -> PathBuf) -> (Kind, bool) {
    let kind = kind_of(t);
    (kind, kind == Kind::Dir || (kind == Kind::Link && link_to_folder(t, path)))
}

#[cfg(windows)]
fn link_to_folder(t: FileType, _: impl FnOnce() -> PathBuf) -> bool {
    use std::os::windows::fs::FileTypeExt;
    t.is_symlink_dir()
}
#[cfg(not(windows))]
fn link_to_folder(_: FileType, path: impl FnOnce() -> PathBuf) -> bool {
    std::fs::metadata(path()).is_ok_and(|m| m.is_dir())
}

/// Finding such an icon means reading the item, so never for one that would
/// have to be downloaded.
fn own_icon(kind: Kind, ext: &str, meta: &Metadata) -> bool {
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
pub(crate) fn natural(a: &str, b: &str) -> Ordering {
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
        let l = Listing::open(dir.path(), Shown::ALL, SortBy::Name, false, None).unwrap();
        assert_eq!(names(&l), ["폴더 📁", "a.md", "파일2.txt", "파일10.txt"]);
        let l = Listing::open(dir.path(), Shown::ALL, SortBy::Name, true, None).unwrap();
        assert_eq!(names(&l), ["폴더 📁", "파일10.txt", "파일2.txt", "a.md"]);
    }

    #[test]
    fn size_column_separates_unknown_from_zero() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("zero"), "").unwrap();
        fs::create_dir(dir.path().join("sub")).unwrap();
        let l = Listing::open(dir.path(), Shown::ALL, SortBy::Name, false, None).unwrap();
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
        let open = |by, scan| names(&Listing::open(dir.path(), Shown::ALL, by, true, scan).unwrap());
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
        let l = Listing::open(dir.path(), Shown::ALL, SortBy::Name, false, None).unwrap();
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
        let l = Listing::open(dir.path(), Shown::ALL, SortBy::Name, false, None).unwrap();
        let deep = PathKey(dir.path().join("sub").join("deep").join("x.bin"));
        assert_eq!(l.find(&[deep]), [0]);
        assert_eq!(l.find(&[PathKey(dir.path().join("gone"))]), Vec::<usize>::new());
        assert_eq!(l.type_ahead("보고", 0), Some(1));
        assert_eq!(l.type_ahead("zzz", 0), None);
    }

    type Grouped = (Vec<(String, usize)>, Vec<String>);

    fn grouped(dir: &Path, by: GroupBy, dates: &[i64], sort: SortBy, desc: bool) -> Grouped {
        let mut l = Listing::open(dir, Shown::ALL, sort, desc, None).unwrap();
        let groups = l.group(&GroupSpec { by, dates: dates.to_vec() }, sort, desc);
        let mut at = 0;
        for g in &groups {
            assert_eq!(g.start, at);
            at += g.count;
        }
        assert_eq!(at, l.len());
        (groups.into_iter().map(|g| (g.key, g.count)).collect(), names(&l))
    }

    fn keys(list: &[(&str, usize)]) -> Vec<(String, usize)> {
        list.iter().map(|(k, n)| (k.to_string(), *n)).collect()
    }

    #[test]
    fn groups_by_name_size_and_type_keep_the_order_within_them() {
        let dir = tempfile::tempdir().unwrap();
        for (f, size) in [("b.txt", 0), ("가.txt", 20_000), ("1.md", 2_000_000), ("Zed", 5), ("_x.txt", 1)] {
            fs::write(dir.path().join(f), vec![0u8; size]).unwrap();
        }
        fs::create_dir(dir.path().join("folder")).unwrap();
        let (groups, order) = grouped(dir.path(), GroupBy::Name, &[], SortBy::Name, false);
        assert_eq!(groups, keys(&[("0-9", 1), ("a-h", 2), ("q-z", 1), ("hangul", 1), ("other", 1)]));
        assert_eq!(order, ["1.md", "folder", "b.txt", "Zed", "가.txt", "_x.txt"]);
        let (groups, _) = grouped(dir.path(), GroupBy::Name, &[], SortBy::Name, true);
        assert_eq!(groups, keys(&[("other", 1), ("hangul", 1), ("q-z", 1), ("a-h", 2), ("0-9", 1)]));

        let (groups, order) = grouped(dir.path(), GroupBy::Size, &[], SortBy::Name, false);
        assert_eq!(groups, keys(&[("folder", 1), ("empty", 1), ("tiny", 2), ("small", 1), ("medium", 1)]));
        assert_eq!(order, ["folder", "b.txt", "_x.txt", "Zed", "가.txt", "1.md"]);
        let (groups, order) = grouped(dir.path(), GroupBy::Size, &[], SortBy::Size, true);
        assert_eq!(groups, keys(&[("folder", 1), ("medium", 1), ("small", 1), ("tiny", 2), ("empty", 1)]));
        assert_eq!(order, ["folder", "1.md", "가.txt", "Zed", "_x.txt", "b.txt"]);

        let (groups, _) = grouped(dir.path(), GroupBy::Type, &[], SortBy::Name, false);
        if cfg!(windows) {
            assert_eq!((groups.first(), groups.last()), (Some(&("folder".into(), 1)), Some(&("none".into(), 1))));
        } else {
            assert_eq!(groups, keys(&[("folder", 1), (".md", 1), (".txt", 3), ("none", 1)]));
        }
    }

    #[test]
    fn groups_by_date_put_the_newest_first_unless_sorted_oldest_first() {
        let dir = tempfile::tempdir().unwrap();
        let at = |ms: u64| UNIX_EPOCH + std::time::Duration::from_millis(ms);
        for (f, ms) in [("a", 1500), ("b", 950), ("c", 450), ("d", 100)] {
            let file = fs::File::create(dir.path().join(f)).unwrap();
            file.set_modified(at(ms)).unwrap();
        }
        let dates = [1000, 900, 800, 700, 600, 500, 400];
        let (groups, order) = grouped(dir.path(), GroupBy::Modified, &dates, SortBy::Name, false);
        assert_eq!(groups, keys(&[("d0", 1), ("d1", 1), ("d6", 1), ("d7", 1)]));
        assert_eq!(order, ["a", "b", "c", "d"]);
        let (groups, _) = grouped(dir.path(), GroupBy::Modified, &dates, SortBy::Modified, true);
        assert_eq!(groups, keys(&[("d0", 1), ("d1", 1), ("d6", 1), ("d7", 1)]));
        let (groups, _) = grouped(dir.path(), GroupBy::Modified, &dates, SortBy::Modified, false);
        assert_eq!(groups, keys(&[("d7", 1), ("d6", 1), ("d1", 1), ("d0", 1)]));

        let l = Listing::open(dir.path(), Shown::ALL, SortBy::Created, false, None).unwrap();
        let row = &l.page(0, 1, None)[0];
        assert_eq!(row.created.is_some(), fs::metadata(dir.path().join("a")).unwrap().created().is_ok());
        assert!(serde_json::to_value(row).unwrap().get("created").is_some());
    }

    /// Outside a sync provider's folder nothing is said about the cloud.
    #[test]
    fn plain_folders_have_no_cloud_state() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.txt"), "a").unwrap();
        fs::create_dir(dir.path().join("b")).unwrap();
        let l = Listing::open(dir.path(), Shown::ALL, SortBy::Name, false, None).unwrap();
        for row in l.page(0, 10, None) {
            assert_eq!((row.cloud, row.synced), (None, false));
            let json = serde_json::to_value(&row).unwrap();
            assert!(json["cloud"].is_null() && json.get("synced").is_none());
        }
    }
}
