//! Two folders compared item by item, and a sync that makes them alike.
//! Either side may also be a ZIP, 7z or RAR archive, read like a folder
//! without being extracted; nothing is ever synced into or out of one.
//!
//! The comparison reads names, sizes and times. Only the content mode reads
//! files, and only local ones whose sizes match. A sync is always a plan that
//! the user has seen: each step is checked against what the comparison found
//! before it runs, nothing is overwritten (what a copy replaces and what a
//! mirror removes go to the Recycle Bin), and contents that are only in the
//! cloud are never read.

use crate::agent;
use crate::archive::formats::{self, Format, Raw, Sink};
use crate::archive::entries::safe_parts;
use crate::dupes::{hash, par_map};
use crate::history::Change;
use crate::listing::Shown;
use crate::ops::{self, Below, Report, Stamp};
use crate::progress::Progress;
use crate::scan::{kind_of, modified_ms, Kind};
use crate::{paths, platform, Code, Error, PathKey, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

/// FAT and exFAT keep times to two seconds.
const TOLERANCE_MS: i64 = 2_000;
/// What daylight saving time does to the times that FAT keeps in local time.
const HOUR_MS: i64 = 3_600_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum By {
    Time,
    /// Files of the same size are also read and hashed.
    #[default]
    Content,
}

#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Options {
    pub by: By,
    /// Times a whole hour apart count as the same.
    pub ignore_hour: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Side {
    Left,
    Right,
}

impl Side {
    const BOTH: [Side; 2] = [Side::Left, Side::Right];

    fn i(self) -> usize {
        self as usize
    }

    fn other(self) -> Self {
        if self == Side::Left { Side::Right } else { Side::Left }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum State {
    LeftOnly,
    RightOnly,
    LeftNewer,
    RightNewer,
    Same,
    /// The same time but not the same size or contents, or a file and a folder.
    Differs,
    /// A folder on both sides with differences further down.
    Inside,
    /// Links, and folders that could not or must not be read.
    Skipped,
}

/// How an item compares, from the side that shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Mark {
    /// Not on the other side.
    Here,
    Newer,
    Older,
    Same,
    Differs,
    Inside,
    Skipped,
}

#[derive(Clone, Debug)]
struct Item {
    name: OsString,
    stamp: Stamp,
    /// All files below a folder that is only on one side.
    size: u64,
    /// Reading it would make a sync provider fetch it.
    online: bool,
}

struct Pair {
    key: String,
    items: [Option<Item>; 2],
    state: State,
    /// The folder of a pair of folders.
    sub: Option<usize>,
}

struct Folder {
    paths: [PathBuf; 2],
    /// Below the roots, as the left side names it.
    rel: PathBuf,
    pairs: Vec<Pair>,
    /// The pair in its parent folder.
    parent: Option<(usize, usize)>,
}

/// Counts of items that are not folders on both sides.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    pub left_only: usize,
    pub right_only: usize,
    pub left_newer: usize,
    pub right_newer: usize,
    pub differs: usize,
    pub same: usize,
    pub skipped: usize,
}

/// An archive's entries as folders of items, by their lowercase path below it joined with `/`.
struct Packed {
    root: PathBuf,
    format: Format,
    raws: Vec<Raw>,
    folders: HashMap<String, Vec<Item>>,
    /// The raw entry of each file, by the same paths.
    files: HashMap<String, usize>,
}

impl Packed {
    fn open(root: &Path) -> Result<Self> {
        let (format, raws) = formats::entries(root)?;
        let mut packed = Packed { root: root.to_path_buf(), format, raws: vec![], folders: HashMap::new(), files: HashMap::new() };
        packed.folders.insert(String::new(), vec![]);
        for (i, raw) in raws.iter().enumerate() {
            let Some(parts) = safe_parts(&raw.name) else { continue };
            if raw.link {
                continue;
            }
            let modified = raw.modified.unwrap_or(i64::MIN);
            for n in 1..=parts.len() {
                let name = parts[n - 1];
                let implied = n < parts.len();
                let key = parts[..n].join("/").to_lowercase();
                let item = if implied || raw.dir {
                    packed.folders.entry(key).or_default();
                    // A folder only implied by a path has no time of its own.
                    let modified = if implied { i64::MIN } else { modified };
                    Item { name: name.into(), stamp: Stamp { kind: Kind::Dir, size: 0, modified, below: None }, size: 0, online: false }
                } else {
                    packed.files.insert(key, i);
                    // What cannot be read here is never taken to be the same.
                    let online = raw.encrypted || raw.method || raw.bomb;
                    Item { name: name.into(), stamp: Stamp { kind: Kind::File, size: raw.size, modified, below: None }, size: raw.size, online }
                };
                let items = packed.folders.entry(parts[..n - 1].join("/").to_lowercase()).or_default();
                let lower = name.to_lowercase();
                match items.iter().position(|x| x.name.to_string_lossy().to_lowercase() == lower) {
                    // A folder named by its own entry keeps that entry's time.
                    Some(_) if implied => {}
                    Some(at) => items[at] = item,
                    None => items.push(item),
                }
            }
        }
        packed.raws = raws;
        Ok(packed)
    }

    fn key(&self, dir: &Path) -> Option<String> {
        let below = dir.strip_prefix(&self.root).ok()?;
        Some(below.components().map(|c| c.as_os_str().to_string_lossy().to_lowercase()).collect::<Vec<_>>().join("/"))
    }

    fn items(&self, dir: &Path) -> Result<Vec<Item>> {
        let key = self.key(dir).ok_or_else(|| Error::new(Code::NotFound, dir.display().to_string()))?;
        self.folders.get(&key).cloned().ok_or_else(|| Error::new(Code::NotFound, dir.display().to_string()))
    }

    fn measure(&self, dir: &Path) -> (u64, bool) {
        let prefix = self.key(dir).map(|k| k + "/").unwrap_or_default();
        self.files.iter().filter(|(path, _)| path.starts_with(&prefix)).fold((0, false), |(size, online), (_, &i)| {
            let raw = &self.raws[i];
            (size + raw.size, online || raw.encrypted || raw.method || raw.bomb)
        })
    }

    /// Hashes of the files at `paths`, reading the archive once; those that cannot be read are left out.
    fn hashes(&self, paths: &[PathBuf], progress: &Progress) -> Result<HashMap<PathBuf, [u8; 32]>> {
        let mut wanted: Vec<(usize, PathBuf)> =
            paths.iter().filter_map(|p| Some((*self.files.get(&self.key(p)?)?, p.clone()))).collect();
        wanted.sort_by_key(|(i, _)| *i);
        wanted.dedup_by_key(|(i, _)| *i);
        let indexes: Vec<usize> = wanted.iter().map(|(i, _)| *i).collect();
        let mut sink = Hashing { progress, current: None, done: HashMap::new() };
        formats::read(&self.root, self.format, &self.raws, &indexes, &mut sink)?;
        progress.check()?;
        Ok(wanted.into_iter().filter_map(|(i, path)| Some((path, sink.done.remove(&i)?))).collect())
    }
}

struct Hashing<'a> {
    progress: &'a Progress,
    current: Option<Sha256>,
    done: HashMap<usize, [u8; 32]>,
}

impl Sink for Hashing<'_> {
    fn begin(&mut self, _: usize, _: &Raw) -> Result<()> {
        self.current = Some(Sha256::new());
        Ok(())
    }
    fn data(&mut self, bytes: &[u8]) -> Result<()> {
        self.progress.copied(bytes.len() as u64);
        if let Some(h) = &mut self.current {
            h.update(bytes);
        }
        Ok(())
    }
    fn end(&mut self, index: usize, failure: Option<Error>) {
        if let (Some(h), None) = (self.current.take(), failure) {
            self.done.insert(index, h.finalize().into());
        }
    }
    fn stopped(&self) -> bool {
        self.progress.is_cancelled()
    }
}

pub struct Comparison {
    roots: [PathBuf; 2],
    /// The sides that are archives.
    packed: [Option<Packed>; 2],
    options: Options,
    /// Each after its parent.
    folders: Vec<Folder>,
    /// By lowercase path below the roots.
    index: HashMap<String, usize>,
    pub summary: Summary,
}

/// One side of a row of the two folders lined up.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryItem {
    pub name: String,
    pub folder: bool,
    /// All files below, for a folder only on this side; nothing for other folders.
    pub size: Option<u64>,
    pub modified: Option<i64>,
    pub online: bool,
}

/// An item and the one of the same name on the other side, as a two-pane compare lines them up.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub items: [Option<EntryItem>; 2],
    pub state: State,
    /// The pair's folder, to list next, for folders on both sides.
    pub sub: Option<usize>,
    /// Where it is, to ask for a sync of only some items.
    pub at: [usize; 2],
}

/// A folder of the comparison on both sides, with its items lined up.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Rows {
    pub paths: [PathKey; 2],
    pub entries: Vec<Entry>,
}

/// What the comparison says about the items of one folder.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct View {
    pub side: Side,
    /// By lowercase name.
    pub items: HashMap<String, Mark>,
    /// The same folder on the other side.
    pub other: PathKey,
    /// Items only on the other side.
    pub missing: usize,
}

/// A page of the same pairs counted in the summary. Keep the exact native
/// paths on both sides, even where their spelling differs.
#[derive(Serialize)]
pub struct Results {
    total: usize,
    rows: Vec<ResultRow>,
}

#[derive(Serialize)]
struct ResultRow {
    state: State,
    sides: [Option<ResultItem>; 2],
}

#[derive(Serialize)]
struct ResultItem {
    path: PathKey,
    relative: String,
    kind: Kind,
    size: u64,
    modified: Option<i64>,
    online: bool,
}

#[derive(Default, Deserialize)]
pub struct Filter {
    state: Option<State>,
    differences: bool,
    query: String,
    offset: usize,
}

/// Nearest differing byte at or beyond start in the chosen direction.
/// Only read local regular files and keep memory bounded regardless of size.
pub fn byte_difference(left: &Path, right: &Path, start: u64, reverse: bool, progress: &Progress) -> Result<Option<u64>> {
    use std::io::{Read, Seek, SeekFrom};
    let open = |path: &Path| -> Result<_> {
        if !fs::symlink_metadata(paths::io(path))?.is_file() {
            return Err(Code::LinkUnsupported.into());
        }
        Ok(platform::open_present(path)?)
    };
    let (mut a, mut b) = (open(left)?, open(right)?);
    let (la, lb) = (a.metadata()?.len(), b.metadata()?.len());
    progress.check()?;
    let common = la.min(lb);
    let total = la.max(lb);
    if total == 0 || (!reverse && start >= total) {
        return Ok(None);
    }
    let start = start.min(total - 1);
    if start >= common {
        return Ok(Some(start));
    }
    let (mut x, mut y) = (vec![0; 128 * 1024], vec![0; 128 * 1024]);
    let (mut low, mut high) = if reverse { (0, start + 1) } else { (start, common) };
    while low < high {
        progress.check()?;
        let n = (high - low).min(x.len() as u64);
        let offset = if reverse { high - n } else { low };
        if reverse || offset == start {
            a.seek(SeekFrom::Start(offset))?;
            b.seek(SeekFrom::Start(offset))?;
        }
        let len = n as usize;
        a.read_exact(&mut x[..len])?;
        b.read_exact(&mut y[..len])?;
        if x[..len] != y[..len] {
            let mut pairs = x[..len].iter().zip(&y[..len]);
            let at = if reverse { pairs.rposition(|(l, r)| l != r) } else { pairs.position(|(l, r)| l != r) };
            return Ok(at.map(|i| offset + i as u64));
        }
        if reverse {
            high -= n;
        } else {
            low += n;
        }
    }
    Ok((!reverse && la != lb).then_some(common))
}

/// By size and time alone. Times within the tolerance, or a whole hour apart
/// when asked, are the same.
fn by_time(left: &Stamp, right: &Stamp, ignore_hour: bool) -> State {
    let apart = left.modified.abs_diff(right.modified);
    let same_time = apart <= TOLERANCE_MS.unsigned_abs()
        || (ignore_hour && apart.abs_diff(HOUR_MS.unsigned_abs()) <= TOLERANCE_MS.unsigned_abs());
    match (same_time, left.size == right.size) {
        (true, true) => State::Same,
        (true, false) => State::Differs,
        _ if left.modified > right.modified => State::LeftNewer,
        _ => State::RightNewer,
    }
}

fn key_of(name: &OsString) -> String {
    name.to_string_lossy().to_lowercase()
}

fn read_items(dir: &Path, shown: Shown) -> Result<Vec<Item>> {
    let mut items = Vec::new();
    for entry in fs::read_dir(paths::io(dir))? {
        let entry = entry?;
        let name = entry.file_name();
        if ops::is_own_temp(&name) {
            continue;
        }
        // It went away meanwhile.
        let Ok(meta) = entry.metadata() else { continue };
        if !shown.includes(&name, &meta) {
            continue;
        }
        let kind = kind_of(meta.file_type());
        let stamp = Stamp { kind, size: if kind == Kind::File { meta.len() } else { 0 }, modified: modified_ms(&meta), below: None };
        let online = match kind {
            Kind::File => !platform::is_present(&meta),
            Kind::Dir => platform::needs_recall(&meta),
            Kind::Link => false,
        };
        items.push(Item { name, stamp, size: stamp.size, online });
    }
    Ok(items)
}

/// Bytes below a folder, and whether any of it is only in the cloud.
fn measure(dir: &Path, shown: Shown, progress: &Progress) -> Result<(u64, bool)> {
    let (mut size, mut online) = (0, false);
    for item in read_items(dir, shown)? {
        progress.check()?;
        online |= item.online;
        match item.stamp.kind {
            Kind::File => size += item.size,
            Kind::Dir if !item.online => {
                let (s, o) = measure(&dir.join(&item.name), shown, progress)?;
                size += s;
                online |= o;
            }
            _ => {}
        }
    }
    Ok((size, online))
}

/// The archive that `path` is, or that it names a folder in, which a comparison reads like a folder.
pub fn archive_of(path: &Path) -> Option<&Path> {
    path.ancestors()
        .take_while(|p| p.parent().is_some())
        .find(|p| Format::of(p).is_some() && fs::metadata(paths::io(p)).is_ok_and(|m| m.is_file()))
}

pub fn validate_roots(left: &Path, right: &Path) -> Result<()> {
    if archive_of(left).is_some() || archive_of(right).is_some() {
        for root in [left, right] {
            match archive_of(root) {
                Some(archive) if archive != root => {
                    if Packed::open(archive)?.items(root).is_err() {
                        return Err(Error::new(Code::NotADirectory, root.display().to_string()));
                    }
                }
                Some(_) => {}
                None if fs::metadata(paths::io(root))?.is_dir() => {}
                None => return Err(Error::new(Code::NotADirectory, root.display().to_string())),
            }
        }
        return Ok(());
    }
    let mut real = Vec::new();
    for root in [left, right] {
        if !fs::metadata(paths::io(root))?.is_dir() {
            return Err(Error::new(Code::NotADirectory, root.display().to_string()));
        }
        real.push(fs::canonicalize(paths::io(root))?);
    }
    // A sync between them would reach into itself.
    if paths::is_within(&real[0], &real[1]) || paths::is_within(&real[1], &real[0]) {
        return Err(Error::new(Code::IntoItself, right.display().to_string()));
    }
    Ok(())
}

pub fn compare(left: &Path, right: &Path, options: Options, shown: Shown, progress: &Progress) -> Result<Comparison> {
    validate_roots(left, right)?;
    let roots = [left.to_path_buf(), right.to_path_buf()];
    let root = Folder { paths: roots.clone(), rel: PathBuf::new(), pairs: vec![], parent: None };
    let packed = [left, right].map(|root| archive_of(root).map(Packed::open));
    let [a, b] = packed;
    let packed = [a.transpose()?, b.transpose()?];
    let mut c = Comparison {
        roots, packed, options, folders: vec![root], index: HashMap::from([(String::new(), 0)]), summary: Summary::default(),
    };
    let mut keys = vec![String::new()];
    let mut todo = vec![0];
    while let Some(f) = todo.pop() {
        progress.check()?;
        match c.read(f, &keys[f].clone(), shown, progress) {
            Ok(subs) => {
                for (pair, key) in subs {
                    let folder = &c.folders[f];
                    let names = folder.pairs[pair].items.clone().map(|i| i.map(|i| i.name).unwrap_or_default());
                    let paths = [folder.paths[0].join(&names[0]), folder.paths[1].join(&names[1])];
                    let sub = Folder { paths, rel: folder.rel.join(&names[0]), pairs: vec![], parent: Some((f, pair)) };
                    c.folders.push(sub);
                    let at = c.folders.len() - 1;
                    c.folders[f].pairs[pair].sub = Some(at);
                    c.index.insert(key.clone(), at);
                    keys.push(key);
                    todo.push(at);
                }
            }
            Err(e) if e.code == Code::Cancelled || f == 0 => return Err(e),
            Err(_) => c.unreadable(f),
        }
    }
    if options.by == By::Content {
        c.read_contents(progress)?;
    }
    c.settle();
    Ok(c)
}

impl Comparison {
    /// Pairs the items of a folder, and returns the pairs of folders to read next.
    fn read(&mut self, f: usize, key: &str, shown: Shown, progress: &Progress) -> Result<Vec<(usize, String)>> {
        let mut paired: BTreeMap<String, [Option<Item>; 2]> = BTreeMap::new();
        for side in Side::BOTH {
            let dir = self.folders[f].paths[side.i()].clone();
            progress.working_on(&dir);
            let items = match &self.packed[side.i()] {
                Some(packed) => packed.items(&dir)?,
                None => read_items(&dir, shown)?,
            };
            for item in items {
                let key = key_of(&item.name);
                paired.entry(key).or_default()[side.i()] = Some(item);
            }
        }
        let mut subs = Vec::new();
        let mut pairs = Vec::with_capacity(paired.len());
        for (name, mut items) in paired {
            progress.check()?;
            let side = if items[0].is_some() { Side::Left } else { Side::Right };
            let state = match &mut items {
                [Some(a), Some(b)] => match (a.stamp.kind, b.stamp.kind) {
                    (Kind::Link, _) | (_, Kind::Link) => State::Skipped,
                    (Kind::Dir, Kind::Dir) if a.online || b.online => State::Skipped,
                    (Kind::Dir, Kind::Dir) => {
                        subs.push((pairs.len(), if key.is_empty() { name.clone() } else { format!("{key}\\{name}") }));
                        State::Same
                    }
                    (Kind::File, Kind::File) if self.options.by == By::Content && a.size == b.size && a.size == 0 => State::Same,
                    (Kind::File, Kind::File) if self.options.by == By::Content && a.size == b.size && (a.online || b.online) => State::Skipped,
                    (Kind::File, Kind::File) => by_time(&a.stamp, &b.stamp, self.options.ignore_hour),
                    _ => State::Differs,
                },
                [Some(a), None] | [None, Some(a)] => {
                    if a.stamp.kind == Kind::Dir && !a.online {
                        // What cannot be read is reported by the copy, if it comes to that.
                        let dir = self.folders[f].paths[side.i()].join(&a.name);
                        let measured = match &self.packed[side.i()] {
                            Some(packed) => Ok(packed.measure(&dir)),
                            None => measure(&dir, shown, progress),
                        };
                        match measured {
                            Ok(measured) => (a.size, a.online) = measured,
                            Err(e) if e.code == Code::Cancelled => return Err(e),
                            Err(_) => {}
                        }
                    }
                    match (a.stamp.kind, side) {
                        (Kind::Link, _) => State::Skipped,
                        (_, Side::Left) => State::LeftOnly,
                        (_, Side::Right) => State::RightOnly,
                    }
                }
                [None, None] => unreachable!("each pair has an item"),
            };
            progress.item_done();
            pairs.push(Pair { key: name, items, state, sub: None });
        }
        self.folders[f].pairs = pairs;
        Ok(subs)
    }

    /// A folder that went away or could not be read is not compared.
    fn unreadable(&mut self, f: usize) {
        if let Some((parent, pair)) = self.folders[f].parent {
            self.folders[parent].pairs[pair].state = State::Skipped;
        }
    }

    /// Files of the same size that both are on this device are the same only
    /// if their contents are.
    fn read_contents(&mut self, progress: &Progress) -> Result<()> {
        let mut todo = Vec::new();
        for (f, folder) in self.folders.iter().enumerate() {
            for (p, pair) in folder.pairs.iter().enumerate() {
                if let [Some(a), Some(b)] = &pair.items {
                    let files = a.stamp.kind == Kind::File && b.stamp.kind == Kind::File;
                    if files && a.size == b.size && a.size > 0 && !a.online && !b.online {
                        todo.push((f, p, folder.paths[0].join(&a.name), folder.paths[1].join(&b.name), a.size));
                    }
                }
            }
        }
        progress.expect(todo.iter().map(|x| x.4 * 2).sum());
        let mut read = [None, None];
        for (side, packed) in self.packed.iter().enumerate() {
            if let Some(packed) = packed {
                progress.working_on(&packed.root);
                let paths: Vec<PathBuf> = todo.iter().map(|x| if side == 0 { x.2.clone() } else { x.3.clone() }).collect();
                read[side] = Some(packed.hashes(&paths, progress)?);
            }
        }
        let digest = |side: usize, path: &PathBuf, size: u64| match &read[side] {
            Some(read) => read.get(path).copied(),
            None => hash(path, size, progress).ok(),
        };
        let hashed = par_map(&todo, progress, |(_, _, left, right, size)| {
            progress.working_on(left);
            Some(digest(0, left, *size)? == digest(1, right, *size)?)
        });
        progress.check()?;
        for ((f, p, ..), same) in todo.iter().zip(hashed) {
            let pair = &mut self.folders[*f].pairs[*p];
            match same.flatten() {
                Some(true) => pair.state = State::Same,
                Some(false) if pair.state == State::Same => pair.state = State::Differs,
                // An unreadable file must not appear verified or be synced.
                None => pair.state = State::Skipped,
                Some(false) => {}
            }
        }
        Ok(())
    }

    /// Marks folders with differences below them, from the deepest up, and counts.
    fn settle(&mut self) {
        for f in (1..self.folders.len()).rev() {
            let changed = self.folders[f].pairs.iter().any(|p| p.state != State::Same);
            if let Some((parent, pair)) = self.folders[f].parent {
                let state = &mut self.folders[parent].pairs[pair].state;
                if *state == State::Same && changed {
                    *state = State::Inside;
                }
            }
        }
        let mut s = Summary::default();
        for pair in self.folders.iter().flat_map(|f| &f.pairs) {
            match pair.state {
                State::LeftOnly => s.left_only += 1,
                State::RightOnly => s.right_only += 1,
                State::LeftNewer => s.left_newer += 1,
                State::RightNewer => s.right_newer += 1,
                State::Differs => s.differs += 1,
                State::Same if pair.sub.is_none() => s.same += 1,
                State::Skipped => s.skipped += 1,
                State::Same | State::Inside => {}
            }
        }
        self.summary = s;
    }

    /// The folder of either side that `path` is, if both sides have it.
    fn locate(&self, path: &Path) -> Option<(Side, usize)> {
        Side::BOTH.into_iter().find_map(|side| {
            let root = &self.roots[side.i()];
            if !paths::is_within(path, root) {
                return None;
            }
            let below = path.components().skip(root.components().count());
            let key = below.map(|c| c.as_os_str().to_string_lossy().to_lowercase()).collect::<Vec<_>>().join("\\");
            self.index.get(&key).map(|f| (side, *f))
        })
    }

    pub fn view(&self, path: &Path) -> Option<View> {
        let (side, f) = self.locate(path)?;
        let folder = &self.folders[f];
        let mut view = View { side, items: HashMap::new(), other: PathKey(folder.paths[side.other().i()].clone()), missing: 0 };
        for pair in &folder.pairs {
            if pair.items[side.i()].is_none() {
                view.missing += 1;
                continue;
            }
            let mark = match (pair.state, side) {
                (State::LeftOnly | State::RightOnly, _) => Mark::Here,
                (State::LeftNewer, Side::Left) | (State::RightNewer, Side::Right) => Mark::Newer,
                (State::LeftNewer | State::RightNewer, _) => Mark::Older,
                (State::Same, _) => Mark::Same,
                (State::Differs, _) => Mark::Differs,
                (State::Inside, _) => Mark::Inside,
                (State::Skipped, _) => Mark::Skipped,
            };
            view.items.insert(pair.key.clone(), mark);
        }
        Some(view)
    }

    /// The items of folder `f` of the comparison lined up, 0 for the roots.
    /// The archive each side is in, which is only read.
    pub fn archives(&self) -> [Option<PathKey>; 2] {
        self.packed.each_ref().map(|p| p.as_ref().map(|p| PathKey(p.root.clone())))
    }

    pub fn rows(&self, f: usize) -> Option<Rows> {
        let folder = self.folders.get(f)?;
        let entries = folder.pairs.iter().enumerate().map(|(p, pair)| Entry {
            items: pair.items.clone().map(|i| i.map(|i| {
                let folder = i.stamp.kind == Kind::Dir;
                EntryItem {
                    name: i.name.to_string_lossy().into_owned(),
                    folder,
                    size: (!folder || pair.items.iter().flatten().count() == 1).then_some(i.size),
                    modified: (i.stamp.modified != i64::MIN).then_some(i.stamp.modified),
                    online: i.online,
                }
            })),
            state: pair.state,
            sub: pair.sub,
            at: [f, p],
        });
        Some(Rows { paths: folder.paths.clone().map(PathKey), entries: entries.collect() })
    }

    pub fn results(&self, filter: Filter) -> Results {
        let query = filter.query.to_lowercase().replace(std::path::MAIN_SEPARATOR, "/");
        let mut page = Results { total: 0, rows: vec![] };
        for folder in &self.folders {
            let prefix = if query.is_empty() || folder.rel.as_os_str().is_empty() {
                String::new()
            } else {
                folder.rel.to_string_lossy().to_lowercase().replace(std::path::MAIN_SEPARATOR, "/") + "/"
            };
            for pair in &folder.pairs {
                if (pair.sub.is_some() && pair.state != State::Skipped)
                    || filter.state.is_some_and(|state| state != pair.state)
                    || (filter.differences && pair.state == State::Same)
                    || (!query.is_empty() && !format!("{prefix}{}", pair.key).contains(&query))
                {
                    continue;
                }
                page.total += 1;
                if page.total <= filter.offset || page.rows.len() >= 200 {
                    continue;
                }
                let sides = [0, 1].map(|i| {
                    let item = pair.items[i].as_ref()?;
                    let path = folder.paths[i].join(&item.name);
                    Some(ResultItem {
                        relative: path.strip_prefix(&self.roots[i]).ok()?.to_string_lossy().into_owned(),
                        path: PathKey(path),
                        kind: item.stamp.kind,
                        size: item.size,
                        modified: (item.stamp.modified != i64::MIN).then_some(item.stamp.modified),
                        online: item.online,
                    })
                });
                page.rows.push(ResultRow { state: pair.state, sides });
            }
        }
        page
    }

    pub fn plan(&self, direction: Direction, mirror: bool) -> SyncPlan {
        self.plan_for(direction, mirror, None, None)
    }

    /// A plan for the items at `only`, given as [folder, pair], and all below them, or for all.
    /// With `names`, only for what they let through, also inside folders that are only on one side.
    pub fn plan_for(&self, direction: Direction, mirror: bool, only: Option<&[[usize; 2]]>, names: Option<&Names>) -> SyncPlan {
        let only: Option<HashSet<[usize; 2]>> = only.map(|only| only.iter().copied().collect());
        let passes = |pair: &Pair| {
            names.is_none_or(|names| {
                let mut items = pair.items.iter().flatten();
                let name = items.clone().next().map(|i| i.name.to_string_lossy()).unwrap_or_default();
                names.pass(&name, items.any(|i| i.stamp.kind == Kind::Dir))
            })
        };
        // Folders come after their parents, so each knows whether one above it was picked or left out.
        let mut picked_above = vec![only.is_none(); self.folders.len()];
        let mut shown = vec![true; self.folders.len()];
        for (f, folder) in self.folders.iter().enumerate() {
            if let Some((parent, pair)) = folder.parent {
                picked_above[f] = picked_above[parent] || only.as_ref().is_some_and(|only| only.contains(&[parent, pair]));
                shown[f] = shown[parent] && passes(&self.folders[parent].pairs[pair]);
            }
        }
        let mirror = mirror && direction != Direction::Both;
        let mut plan = SyncPlan { direction, mirror, steps: vec![], online: 0, left_out: vec![] };
        for (f, folder) in self.folders.iter().enumerate() {
            for (p, pair) in folder.pairs.iter().enumerate() {
                if !shown[f] || !passes(pair) || (!picked_above[f] && !only.as_ref().is_some_and(|only| only.contains(&[f, p]))) {
                    continue;
                }
                use {Action::*, Direction::*, Side::*, State::*};
                let (action, mut to, conflict) = match (pair.state, direction) {
                    (Same | Inside | Skipped, _) => continue,
                    (LeftOnly, ToRight | Both) => (Copy, vec![Right], false),
                    (RightOnly, ToLeft | Both) => (Copy, vec![Left], false),
                    (LeftOnly, ToLeft) if mirror => (Remove, vec![Left], false),
                    (RightOnly, ToRight) if mirror => (Remove, vec![Right], false),
                    (LeftOnly | RightOnly, _) => continue,
                    (LeftNewer, ToRight | Both) => (Replace, vec![Right], false),
                    (RightNewer, ToLeft | Both) => (Replace, vec![Left], false),
                    // The target is newer: only if the user says so.
                    (LeftNewer, ToLeft) | (Differs, ToLeft) => (Replace, vec![Left], true),
                    (RightNewer, ToRight) | (Differs, ToRight) => (Replace, vec![Right], true),
                    (Differs, Both) => (Replace, vec![Right, Left], true),
                };
                if action != Remove {
                    to.retain(|t| pair.items[t.other().i()].as_ref().is_some_and(|i| !i.online));
                    if to.is_empty() {
                        plan.online += 1;
                        continue;
                    }
                }
                let name = pair.items.iter().flatten().next().map(|i| i.name.clone()).unwrap_or_default();
                let named = |side: Side| pair.items[side.i()].as_ref().map_or(&name, |i| &i.name);
                let source = pair.items.iter().flatten().find(|i| i.stamp.kind == Kind::Dir);
                let paths = Side::BOTH.map(|side| folder.paths[side.i()].join(named(side)));
                let path = folder.rel.join(named(Left));
                let shown_path = |rel: &Path| {
                    if rel.as_os_str().is_empty() { path.to_string_lossy().into_owned() } else { path.join(rel).to_string_lossy().into_owned() }
                };
                let mut sizes = pair.items.clone().map(|i| i.map(|i| i.size));
                let (mut parts, mut whole) = (None, None);
                if let (Some(names), Some(_)) = (names, source) {
                    // The side of the folder: what is copied, or what goes to the Recycle Bin.
                    let side = match action {
                        Copy => to[0].other(),
                        Remove => to[0],
                        Replace if pair.items[0].as_ref().is_some_and(|i| i.stamp.kind == Kind::Dir) => Left,
                        Replace => Right,
                    };
                    let (mut found, mut unread) = (vec![], vec![]);
                    let taken = take(&paths[side.i()], Path::new(""), names, &mut found, &mut unread);
                    if taken.whole {
                        whole = Some((side, taken.below));
                    } else {
                        if action == Replace && to.contains(&side) {
                            // A file does not take the place of a folder that holds what the names leave out.
                            to.retain(|t| *t != side);
                            plan.left_out.push(shown_path(Path::new("")));
                        }
                        if to.is_empty() {
                            continue;
                        }
                        plan.left_out.extend(unread.iter().map(|rel| shown_path(rel)));
                        if action == Replace {
                            sizes[side.i()] = Some(taken.size);
                            parts = Some(found.into_iter().map(|part| (part.rel, part.stamp)).collect());
                        } else {
                            // Only what the names let through, item by item, into folders made as needed.
                            let base = (action == Copy).then(|| folder.paths[to[0].i()].clone());
                            for part in found {
                                let (mut sizes, mut stamps) = ([None, None], [None, None]);
                                sizes[side.i()] = Some(part.size);
                                stamps[side.i()] = Some(part.stamp);
                                plan.steps.push(Step {
                                    path: shown_path(&part.rel),
                                    folder: part.folder,
                                    action,
                                    to: to.clone(),
                                    sizes,
                                    conflict,
                                    partial: false,
                                    paths: paths.clone().map(|p| p.join(&part.rel)),
                                    stamps,
                                    base: base.clone(),
                                    parts: None,
                                });
                            }
                            continue;
                        }
                    }
                }
                let mut stamps = pair.items.clone().map(|i| i.map(|i| i.stamp));
                // With names, a folder taken whole is held to just what they let through, so
                // that nothing they leave out comes in meanwhile.
                if let Some((side, below)) = whole {
                    stamps[side.i()] = stamps[side.i()].map(|s| Stamp { below: Some(below), ..s });
                }
                // A folder that goes to the Recycle Bin is held to all it has now.
                for side in &to {
                    if stamps[side.i()].is_some_and(|s| s.kind == Kind::Dir && s.below.is_none()) {
                        stamps[side.i()] = ops::stamp_all(&paths[side.i()]).ok().filter(|s| s.kind == Kind::Dir);
                    }
                }
                plan.steps.push(Step {
                    path: shown_path(Path::new("")),
                    folder: source.is_some(),
                    action,
                    to,
                    sizes,
                    conflict,
                    partial: parts.is_some(),
                    paths,
                    stamps,
                    base: None,
                    parts,
                });
            }
        }
        plan.left_out.sort_by_cached_key(|p| p.to_lowercase());
        plan.left_out.dedup();
        plan.steps.sort_by_cached_key(|s| s.path.to_lowercase());
        plan
    }
}

/// Names a sync takes, as the results tab filters them: patterns such as `*.ts`
/// split by `;`, commas or spaces take only those files, and those that start
/// with `-` leave out files and folders, with all that is in them. Each pattern
/// is a whole name with `*` and `?`, in any case.
#[derive(Debug)]
pub struct Names {
    out: Vec<Vec<char>>,
    only: Vec<Vec<char>>,
}

impl Names {
    /// None when there is nothing to filter by.
    pub fn parse(text: &str) -> Option<Self> {
        let glob = |p: &str| p.to_lowercase().chars().collect::<Vec<_>>();
        let (mut out, mut only) = (vec![], vec![]);
        // As the results tab splits it: JavaScript's `\s`, which has U+FEFF, and U+0085.
        let parts = text.split(|c: char| matches!(c, ';' | ',' | '\u{feff}') || c.is_whitespace());
        for part in parts.filter(|p| !matches!(*p, "" | "*" | "*.*")) {
            match part.strip_prefix('-') {
                Some("") => {}
                Some(rest) => out.push(glob(rest)),
                None => only.push(glob(part)),
            }
        }
        (!out.is_empty() || !only.is_empty()).then_some(Self { out, only })
    }

    pub fn pass(&self, name: &str, folder: bool) -> bool {
        let name: Vec<char> = name.to_lowercase().chars().collect();
        !self.out.iter().any(|g| glob_matches(g, &name)) && (folder || self.only.is_empty() || self.only.iter().any(|g| glob_matches(g, &name)))
    }
}

fn glob_matches(glob: &[char], name: &[char]) -> bool {
    let (mut g, mut n, mut star) = (0, 0, None);
    while n < name.len() {
        match glob.get(g) {
            Some('*') => {
                star = Some((g, n));
                g += 1;
            }
            Some(&c) if c == '?' || c == name[n] => {
                g += 1;
                n += 1;
            }
            _ => match star {
                Some((s, at)) => {
                    star = Some((s, at + 1));
                    (g, n) = (s + 1, at + 1);
                }
                None => return false,
            },
        }
    }
    glob[g..].iter().all(|&c| c == '*')
}

/// An item below a folder only on one side that a sync takes by itself.
struct Part {
    rel: PathBuf,
    folder: bool,
    /// Of all files below a folder.
    size: u64,
    stamp: Stamp,
}

/// What `take` found below a folder.
struct Taken {
    /// The names left out nothing.
    whole: bool,
    /// Of the files taken.
    size: u64,
    /// All that the folder holds, read in the same pass as what was judged.
    below: Below,
}

/// Adds the items below `dir` that `names` let through to `parts`, a folder as
/// a whole where they leave out nothing below it, and the folders that could not
/// be read to `unread`. A folder taken whole is held to just what was judged.
fn take(dir: &Path, rel: &Path, names: &Names, parts: &mut Vec<Part>, unread: &mut Vec<PathBuf>) -> Taken {
    let mut taken = Taken { whole: true, size: 0, below: Below::default() };
    // What cannot be read could hold what the names leave out, so it is left alone.
    let Ok(entries) = fs::read_dir(paths::io(dir)) else {
        unread.push(rel.to_path_buf());
        return Taken { whole: false, ..taken };
    };
    for entry in entries {
        let Ok(entry) = entry else {
            unread.push(rel.to_path_buf());
            taken.whole = false;
            continue;
        };
        // It went away meanwhile.
        let Ok(meta) = entry.metadata() else { continue };
        taken.below.add(&meta);
        let name = entry.file_name();
        if ops::is_own_temp(&name) {
            continue;
        }
        let kind = kind_of(meta.file_type());
        let mut stamp = Stamp { kind, size: if kind == Kind::File { meta.len() } else { 0 }, modified: modified_ms(&meta), below: None };
        let folder = kind == Kind::Dir;
        if !names.pass(&name.to_string_lossy(), folder) {
            taken.whole = false;
            continue;
        }
        let rel = rel.join(&name);
        if !folder {
            taken.size += stamp.size;
            parts.push(Part { rel, folder, size: stamp.size, stamp });
            continue;
        }
        let at = parts.len();
        let inside = take(&dir.join(&name), &rel, names, parts, unread);
        taken.size += inside.size;
        taken.below.absorb(inside.below);
        if inside.whole {
            parts.truncate(at);
            stamp.below = Some(inside.below);
            parts.push(Part { rel, folder, size: inside.size, stamp });
        } else {
            taken.whole = false;
        }
    }
    taken
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Direction {
    ToRight,
    ToLeft,
    /// The newer one wins.
    Both,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Action {
    Copy,
    /// The item it replaces goes to the Recycle Bin.
    Replace,
    /// Only on the target side, in a mirror. It goes to the Recycle Bin.
    Remove,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Step {
    /// Below the compared folders.
    pub path: String,
    pub folder: bool,
    pub action: Action,
    /// The side it changes; both for a conflict that the user settles.
    pub to: Vec<Side>,
    /// Bytes on each side, of all files below a folder that is only on one.
    pub sizes: [Option<u64>; 2],
    /// Both changed, or the target is newer, so it is only done if picked.
    pub conflict: bool,
    /// A folder that replaces a file with only what the name filter lets through.
    pub partial: bool,
    #[serde(skip)]
    paths: [PathBuf; 2],
    #[serde(skip)]
    stamps: [Option<Stamp>; 2],
    /// For an item from inside a folder only on one side: the folder on the target
    /// side that holds that, below which the copy makes the folders it needs.
    #[serde(skip)]
    base: Option<PathBuf>,
    /// Of a partial folder, the items below it to copy, each as it was seen.
    #[serde(skip)]
    parts: Option<Vec<(PathBuf, Stamp)>>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncPlan {
    pub direction: Direction,
    pub mirror: bool,
    pub steps: Vec<Step>,
    /// Items left out because they are only in the cloud.
    pub online: usize,
    /// Below the compared folders, what the name filter could not be held to and
    /// is left alone: folders that could not be read, and folders a file would
    /// replace while they hold what the filter leaves out.
    pub left_out: Vec<String>,
}

/// A step the user kept, and the side it changes.
#[derive(Clone, Copy, Debug, Deserialize)]
pub struct Pick {
    pub step: usize,
    pub to: Side,
}

/// Runs the picked steps of a plan the user has seen. Each is done once, and
/// only to a side the plan offers for it.
pub fn run(plan: &SyncPlan, picks: &[Pick], progress: &Progress) -> Report {
    let mut seen = HashSet::new();
    let chosen: Vec<(&Step, Side)> = picks
        .iter()
        .filter(|p| seen.insert(p.step))
        .filter_map(|p| plan.steps.get(p.step).filter(|s| s.to.contains(&p.to)).map(|s| (s, p.to)))
        .collect();
    let mut report = Report::default();
    progress.start(chosen.len());
    let copied = chosen.iter().filter(|(s, _)| s.action != Action::Remove);
    progress.expect(copied.map(|(s, to)| s.sizes[to.other().i()].unwrap_or(0)).sum());
    for (step, to) in chosen {
        if progress.is_cancelled() {
            report.cancelled = true;
            break;
        }
        let (source, target) = (&step.paths[to.other().i()], &step.paths[to.i()]);
        let before = report.failures.len();
        progress.working_on(target);
        let done = match (step.action, step.stamps[to.other().i()], step.stamps[to.i()]) {
            (Action::Remove, _, Some(seen)) => remove(target, seen, &mut report),
            (Action::Copy, Some(seen), None) => {
                let made = report.chains.len();
                let parent = target.parent().zip(step.base.as_deref());
                let copied = parent
                    .map_or(Ok(()), |(parent, base)| agent::make_dir(parent, base, &mut report))
                    .and_then(|()| ops::copy_new(source, target.clone(), seen, &mut report, progress));
                if copied.is_err() {
                    agent::unmake(&mut report, made);
                }
                copied
            }
            (Action::Replace, Some(source_seen), Some(target_seen)) => match &step.parts {
                Some(parts) => ops::copy_parts_over(source, parts, target, (source_seen, target_seen), &mut report, progress),
                None => ops::copy_over(source, target, (source_seen, target_seen), &mut report, progress),
            },
            _ => Err(Code::Expired.into()),
        };
        match done {
            Ok(Some(path)) => {
                report.touch(&path);
                report.done += usize::from(report.failures.len() == before);
            }
            Ok(None) => report.skipped += 1,
            Err(e) if e.code == Code::Cancelled => {
                report.cancelled = true;
                break;
            }
            Err(e) => report.fail(target, e),
        }
        progress.item_done();
    }
    report
}

fn remove(path: &Path, seen: Stamp, report: &mut Report) -> Result<Option<PathBuf>> {
    if !ops::stamp_all(path)?.is_still(&seen) {
        return Err(Error::new(Code::Changed, path.display().to_string()));
    }
    let item = platform::recycle(path)?;
    report.chains.push(vec![Change::Recycled { original: path.to_path_buf(), item }]);
    Ok(Some(path.to_path_buf()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    const T0: u64 = 1_700_000_000;

    fn write(path: &Path, text: &str, secs: u64) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
        let file = fs::File::options().write(true).open(path).unwrap();
        file.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(secs)).unwrap();
    }

    fn compared(left: &Path, right: &Path, options: Options) -> Comparison {
        compare(left, right, options, Shown::ALL, &Progress::default()).unwrap()
    }

    fn marks(c: &Comparison, dir: &Path) -> Vec<(String, Mark)> {
        let mut items: Vec<_> = c.view(dir).unwrap().items.into_iter().collect();
        items.sort_by(|a, b| a.0.cmp(&b.0));
        items
    }

    fn stamp(modified: i64, size: u64) -> Stamp {
        Stamp { kind: Kind::File, size, modified, below: None }
    }

    fn two() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let (l, r) = (tmp.path().join("left"), tmp.path().join("right"));
        fs::create_dir_all(&l).unwrap();
        fs::create_dir_all(&r).unwrap();
        (tmp, l, r)
    }

    #[test]
    fn results_align_real_paths_and_filter_across_folders() {
        let (_tmp, l, r) = two();
        write(&l.join("Sub/One.txt"), "1", T0);
        write(&r.join("sub/ONE.txt"), "22", T0);
        write(&l.join("alone"), "x", T0);
        write(&l.join("equal"), "a", T0);
        write(&r.join("equal"), "a", T0);
        let c = compared(&l, &r, Options::default());
        let all = c.results(Filter::default());
        assert_eq!(all.total, 3);
        assert!(all.rows[0].sides[1].is_none());
        let page = c.results(Filter { differences: true, offset: 1, ..Filter::default() });
        assert_eq!((page.total, page.rows.len()), (2, 1));
        let found = c.results(Filter { query: "SUB/on".into(), state: Some(State::Differs), ..Filter::default() });
        assert_eq!(found.total, 1);
        let [Some(a), Some(b)] = &found.rows[0].sides else { panic!() };
        assert_eq!(a.path.0, l.join("Sub/One.txt"));
        assert_eq!(b.path.0, r.join("sub/ONE.txt"));
        assert_eq!((a.size, b.size), (1, 2));
    }

    #[test]
    fn bytes_compare_across_buffers_and_at_eof() {
        let (_tmp, l, r) = two();
        let (a, b) = (l.join("a"), r.join("b"));
        let progress = Progress::default();
        let mut data = vec![0; 140_000];
        fs::write(&a, &data).unwrap();
        fs::write(&b, &data).unwrap();
        assert_eq!(byte_difference(&a, &b, 0, false, &progress).unwrap(), None);
        data.push(1);
        fs::write(&b, &data).unwrap();
        assert_eq!(byte_difference(&a, &b, 0, false, &progress).unwrap(), Some(140_000));
        data[135_123] = 9;
        fs::write(&b, &data).unwrap();
        assert_eq!(byte_difference(&a, &b, 0, false, &progress).unwrap(), Some(135_123));
        assert_eq!(byte_difference(&a, &b, 135_124, false, &progress).unwrap(), Some(140_000));
        assert_eq!(byte_difference(&a, &b, 140_001, false, &progress).unwrap(), None);
        assert_eq!(byte_difference(&a, &b, 139_999, true, &progress).unwrap(), Some(135_123));
        assert_eq!(byte_difference(&a, &b, 135_122, true, &progress).unwrap(), None);
        data[0] = 2;
        fs::write(&b, &data).unwrap();
        assert_eq!(byte_difference(&a, &b, 135_122, true, &progress).unwrap(), Some(0));
        assert_eq!(byte_difference(&a, &b, 0, true, &progress).unwrap(), Some(0));
        progress.cancel();
        assert_eq!(byte_difference(&a, &b, 0, false, &progress).unwrap_err().code, Code::Cancelled);
    }

    #[test]
    fn times_allow_for_fat_and_optionally_for_daylight_saving() {
        let at = 1_000_000_000;
        assert_eq!(by_time(&stamp(at, 5), &stamp(at + 2_000, 5), false), State::Same);
        assert_eq!(by_time(&stamp(at, 5), &stamp(at + 2_001, 5), false), State::RightNewer);
        assert_eq!(by_time(&stamp(at + 5_000, 5), &stamp(at, 6), false), State::LeftNewer);
        assert_eq!(by_time(&stamp(at, 5), &stamp(at + 1_000, 6), false), State::Differs);
        assert_eq!(by_time(&stamp(at, 5), &stamp(at + HOUR_MS, 5), false), State::RightNewer);
        assert_eq!(by_time(&stamp(at, 5), &stamp(at + HOUR_MS + 1_500, 5), true), State::Same);
        assert_eq!(by_time(&stamp(at + HOUR_MS, 5), &stamp(at, 5), true), State::Same);
        assert_eq!(by_time(&stamp(at, 5), &stamp(at + 2 * HOUR_MS, 5), true), State::RightNewer);
    }

    #[test]
    fn marks_each_side_and_folders_with_differences_inside() {
        let (_tmp, l, r) = two();
        write(&l.join("same.txt"), "a", T0);
        write(&r.join("SAME.txt"), "a", T0 + 1);
        write(&l.join("new.txt"), "new", T0 + 100);
        write(&r.join("new.txt"), "old", T0);
        write(&l.join("clash.txt"), "aa", T0);
        write(&r.join("clash.txt"), "b", T0);
        write(&l.join("only/inside.txt"), "12345", T0);
        write(&r.join("theirs.txt"), "x", T0);
        write(&l.join("sub/deep.txt"), "1", T0);
        write(&r.join("sub/deep.txt"), "1", T0 + 60);
        write(&l.join("calm/a.txt"), "1", T0);
        write(&r.join("calm/a.txt"), "1", T0);
        let c = compared(&l, &r, Options { by: By::Time, ignore_hour: false });
        use Mark::*;
        let left = [("calm", Same), ("clash.txt", Differs), ("new.txt", Newer), ("only", Here), ("same.txt", Same), ("sub", Inside)];
        assert_eq!(marks(&c, &l), left.map(|(n, m)| (n.to_owned(), m)));
        let right = [("calm", Same), ("clash.txt", Differs), ("new.txt", Older), ("same.txt", Same), ("sub", Inside), ("theirs.txt", Here)];
        assert_eq!(marks(&c, &r), right.map(|(n, m)| (n.to_owned(), m)));
        assert_eq!(c.view(&l).unwrap().missing, 1);
        let sub = c.view(&r.join("SUB")).unwrap();
        assert_eq!((sub.side, sub.other), (Side::Right, PathKey(l.join("sub"))));
        assert_eq!(sub.items["deep.txt"], Newer);
        // Only folders on both sides have a view.
        assert!(c.view(&l.join("only")).is_none());
        assert!(c.view(l.parent().unwrap()).is_none());
        let s = &c.summary;
        assert_eq!((s.left_only, s.right_only, s.left_newer, s.right_newer, s.differs, s.same), (1, 1, 1, 1, 1, 2));
    }

    #[test]
    fn default_comparison_reads_files_of_the_same_size() {
        let (_tmp, l, r) = two();
        write(&l.join("empty"), "", T0 + 500);
        write(&r.join("empty"), "", T0);
        write(&l.join("touched.txt"), "same", T0 + 500);
        write(&r.join("touched.txt"), "same", T0);
        write(&l.join("edited.txt"), "abcd", T0);
        write(&r.join("edited.txt"), "abce", T0);
        write(&l.join("grew.txt"), "abcd", T0 + 500);
        write(&r.join("grew.txt"), "abc", T0);
        let c = compared(&l, &r, Options::default());
        let found = marks(&c, &l);
        assert_eq!(found, [("edited.txt", Mark::Differs), ("empty", Mark::Same), ("grew.txt", Mark::Newer), ("touched.txt", Mark::Same)].map(|(n, m)| (n.to_owned(), m)));
        let by_time = compared(&l, &r, Options { by: By::Time, ignore_hour: false });
        assert_eq!(by_time.view(&l).unwrap().items["touched.txt"], Mark::Newer);
        assert_eq!(by_time.view(&l).unwrap().items["edited.txt"], Mark::Same);
    }

    #[test]
    fn folders_inside_each_other_are_not_compared() {
        let (_tmp, l, _) = two();
        fs::create_dir(l.join("inner")).unwrap();
        let e = compare(&l, &l.join("inner"), Options::default(), Shown::ALL, &Progress::default()).err().unwrap();
        assert_eq!(e.code, Code::IntoItself);
        assert!(compare(&l, &l, Options::default(), Shown::ALL, &Progress::default()).is_err());
    }

    #[test]
    fn rows_line_up_both_sides_and_a_plan_can_take_only_some() {
        let (_tmp, l, r) = two();
        write(&l.join("new.txt"), "new", T0 + 100);
        write(&r.join("new.txt"), "old", T0);
        write(&l.join("only/inside.txt"), "12345", T0);
        write(&r.join("theirs.txt"), "x", T0);
        write(&l.join("sub/deep.txt"), "12", T0 + 60);
        write(&r.join("sub/deep.txt"), "1", T0);
        let c = compared(&l, &r, Options::default());
        let rows = c.rows(0).unwrap();
        assert_eq!(rows.paths, [PathKey(l.clone()), PathKey(r.clone())]);
        let line = |e: &Entry| (e.items.clone().map(|i| i.map(|i| i.name)), e.state);
        let names = |a: Option<&str>, b: Option<&str>| [a.map(str::to_owned), b.map(str::to_owned)];
        assert_eq!(rows.entries.iter().map(line).collect::<Vec<_>>(), [
            (names(Some("new.txt"), Some("new.txt")), State::LeftNewer),
            (names(Some("only"), None), State::LeftOnly),
            (names(Some("sub"), Some("sub")), State::Inside),
            (names(None, Some("theirs.txt")), State::RightOnly),
        ]);
        let only = &rows.entries[1].items[0].as_ref().unwrap();
        assert_eq!((only.folder, only.size), (true, Some(5)));
        assert_eq!(rows.entries[2].items[0].as_ref().unwrap().size, None);
        assert!(rows.entries[0].items[0].as_ref().unwrap().modified.is_some());
        let sub = c.rows(rows.entries[2].sub.unwrap()).unwrap();
        assert_eq!(sub.entries[0].state, State::LeftNewer);
        assert!(c.rows(99).is_none());

        let picked = c.plan_for(Direction::ToRight, false, Some(&[rows.entries[2].at, rows.entries[1].at]), None);
        assert_eq!(steps(&picked).iter().map(|s| s.0.as_str()).collect::<Vec<_>>(), ["only", "sub/deep.txt"]);
        assert_eq!(steps(&c.plan_for(Direction::ToRight, false, Some(&[]), None)), []);
    }

    fn zip_of(path: &Path, files: &[(&str, &str)]) {
        use std::io::Write;
        use zip::write::SimpleFileOptions;
        let mut zip = zip::ZipWriter::new(fs::File::create(path).unwrap());
        let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        for (name, text) in files {
            match name.strip_suffix('/') {
                Some(dir) => zip.add_directory(dir, options).unwrap(),
                None => {
                    zip.start_file(*name, options).unwrap();
                    zip.write_all(text.as_bytes()).unwrap();
                }
            }
        }
        zip.finish().unwrap();
    }

    #[test]
    fn an_archive_compares_like_a_folder_by_contents() {
        let (_tmp, l, r) = two();
        let zip = l.parent().unwrap().join("pack.zip");
        zip_of(&zip, &[("same.txt", "1"), ("changed.txt", "aa"), ("docs/", ""), ("docs/only.md", "x"), ("deep/a/b.txt", "b")]);
        write(&r.join("same.txt"), "1", T0);
        write(&r.join("changed.txt"), "ab", T0);
        write(&r.join("deep/a/b.txt"), "b", T0);
        write(&r.join("mine.txt"), "m", T0);
        let c = compared(&zip, &r, Options::default());
        assert_eq!(c.archives(), [Some(PathKey(zip.clone())), None]);
        let rows = c.rows(0).unwrap();
        let states: Vec<_> = rows.entries.iter().map(|e| (e.items.clone().map(|i| i.map(|i| i.name)), e.state)).collect();
        let name = |s: &str| Some(s.to_owned());
        assert_eq!(states, [
            ([name("changed.txt"), name("changed.txt")], State::RightNewer),
            ([name("deep"), name("deep")], State::Same),
            ([name("docs"), None], State::LeftOnly),
            ([None, name("mine.txt")], State::RightOnly),
            ([name("same.txt"), name("same.txt")], State::Same),
        ]);
        assert_eq!(rows.entries[2].items[0].as_ref().unwrap().size, Some(1));
        let deep = c.rows(rows.entries[1].sub.unwrap()).unwrap();
        assert_eq!(deep.paths[0].0, zip.join("deep"));
        assert_eq!(c.summary.same, 2);

        let other = l.parent().unwrap().join("other.zip");
        zip_of(&other, &[("same.txt", "1"), ("changed.txt", "ac")]);
        let both = compared(&zip, &other, Options::default());
        assert!(both.archives().iter().all(Option::is_some));
        assert_eq!((both.summary.same, both.summary.differs, both.summary.left_only), (1, 1, 2));
        assert!(validate_roots(&zip, &l.join("missing")).is_err());

        // A folder inside an archive compares like any other.
        write(&r.join("sub/only.md"), "x", T0);
        let inner = compared(&zip.join("docs"), &r.join("sub"), Options::default());
        assert_eq!(inner.summary.same, 1);
        assert_eq!(inner.rows(0).unwrap().paths[0].0, zip.join("docs"));
        assert!(validate_roots(&zip.join("docs"), &r).is_ok());
        assert!(validate_roots(&zip.join("nothing"), &r).is_err());
    }

    fn steps(plan: &SyncPlan) -> Vec<(String, Action, Vec<Side>, bool)> {
        plan.steps.iter().map(|s| (s.path.replace('\\', "/"), s.action, s.to.clone(), s.conflict)).collect()
    }

    fn sample() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let (tmp, l, r) = two();
        write(&l.join("mine.txt"), "m", T0);
        write(&r.join("theirs.txt"), "t", T0);
        write(&l.join("a/newer.txt"), "new", T0 + 100);
        write(&r.join("a/newer.txt"), "old", T0);
        write(&l.join("older.txt"), "old", T0);
        write(&r.join("older.txt"), "new", T0 + 100);
        write(&l.join("clash.txt"), "aa", T0);
        write(&r.join("clash.txt"), "b", T0);
        (tmp, l, r)
    }

    #[test]
    fn plans_follow_the_direction_and_leave_conflicts_to_the_user() {
        use {Action::*, Side::*};
        let (_tmp, l, r) = sample();
        let c = compared(&l, &r, Options::default());
        let s = |p: &str, a, to: &[Side], conflict| (p.to_owned(), a, to.to_vec(), conflict);
        assert_eq!(steps(&c.plan(Direction::ToRight, false)), [
            s("a/newer.txt", Replace, &[Right], false),
            s("clash.txt", Replace, &[Right], true),
            s("mine.txt", Copy, &[Right], false),
            s("older.txt", Replace, &[Right], true),
        ]);
        assert_eq!(steps(&c.plan(Direction::ToRight, true)).last().unwrap(), &s("theirs.txt", Remove, &[Right], false));
        assert_eq!(steps(&c.plan(Direction::Both, true)), [
            s("a/newer.txt", Replace, &[Right], false),
            s("clash.txt", Replace, &[Right, Left], true),
            s("mine.txt", Copy, &[Right], false),
            s("older.txt", Replace, &[Left], false),
            s("theirs.txt", Copy, &[Left], false),
        ]);
        let plan = c.plan(Direction::ToLeft, false);
        let mine = plan.steps.iter().find(|s| s.path == "theirs.txt").unwrap();
        assert_eq!(mine.sizes, [None, Some(1)]);
    }

    #[test]
    fn a_sync_copies_what_was_picked_and_changes_nothing_that_moved_on() {
        let (_tmp, l, r) = sample();
        let c = compared(&l, &r, Options::default());
        let plan = c.plan(Direction::Both, false);
        let at = |p: &str| plan.steps.iter().position(|s| s.path.replace('\\', "/") == p).unwrap();
        // The other side changed after the comparison.
        write(&l.join("theirs.txt"), "late", T0);
        let picks = [
            Pick { step: at("mine.txt"), to: Side::Right },
            Pick { step: at("mine.txt"), to: Side::Right },
            Pick { step: at("theirs.txt"), to: Side::Left },
            // Not offered: the plan copies it to the right.
            Pick { step: at("a/newer.txt"), to: Side::Left },
        ];
        let report = run(&plan, &picks, &Progress::default());
        assert_eq!((report.done, report.failures.len()), (1, 1));
        assert_eq!(report.failures[0].error.code, Code::AlreadyExists);
        assert_eq!(fs::read_to_string(r.join("mine.txt")).unwrap(), "m");
        assert_eq!(fs::read_to_string(l.join("theirs.txt")).unwrap(), "late");
        assert_eq!(fs::read_to_string(l.join("a/newer.txt")).unwrap(), "new");
        assert_eq!(report.chains.len(), 1);
    }

    #[test]
    fn a_mirrored_folder_that_got_new_files_is_kept() {
        let (_tmp, l, r) = two();
        write(&r.join("old/deep/x.txt"), "x", T0);
        let plan = compared(&l, &r, Options::default()).plan(Direction::ToRight, true);
        assert_eq!(steps(&plan), [("old".into(), Action::Remove, vec![Side::Right], false)]);
        write(&r.join("old/deep/new.txt"), "new", T0);
        let report = run(&plan, &[Pick { step: 0, to: Side::Right }], &Progress::default());
        assert_eq!(report.failures[0].error.code, Code::Changed);
        assert!(r.join("old/deep/new.txt").exists() && r.join("old/deep/x.txt").exists());
    }

    // Replacing recycles the target, which tests leave to Windows.
    #[cfg(windows)]
    #[test]
    fn a_folder_replaces_a_file_of_its_name_both_ways_unless_it_changed_inside() {
        let (_tmp, l, r) = two();
        write(&l.join("x/a.txt"), "a", T0);
        write(&r.join("x"), "file", T0);
        let plan = compared(&l, &r, Options::default()).plan(Direction::Both, false);
        assert_eq!(steps(&plan), [("x".into(), Action::Replace, vec![Side::Right, Side::Left], true)]);
        let report = run(&plan, &[Pick { step: 0, to: Side::Right }], &Progress::default());
        assert_eq!((report.done, report.failures.len()), (1, 0), "{report:?}");
        assert_eq!(fs::read_to_string(r.join("x/a.txt")).unwrap(), "a");

        fs::remove_dir_all(r.join("x")).unwrap();
        write(&r.join("x"), "file", T0);
        let plan = compared(&l, &r, Options::default()).plan(Direction::Both, false);
        write(&l.join("x/new.txt"), "new", T0);
        let report = run(&plan, &[Pick { step: 0, to: Side::Right }], &Progress::default());
        assert_eq!(report.failures[0].error.code, Code::Changed);
        assert_eq!(fs::read_to_string(r.join("x")).unwrap(), "file");
    }

    #[cfg(windows)]
    #[test]
    fn replaced_and_mirrored_items_go_to_the_recycle_bin_and_come_back_on_undo() {
        use crate::history::{reverse, History, Kind as Done};
        let (_tmp, l, r) = sample();
        let c = compared(&l, &r, Options::default());
        let plan = c.plan(Direction::ToRight, true);
        let at = |end: &str| plan.steps.iter().position(|s| s.path.ends_with(end)).unwrap();
        let picks = [Pick { step: at("newer.txt"), to: Side::Right }, Pick { step: at("theirs.txt"), to: Side::Right }];
        let mut report = run(&plan, &picks, &Progress::default());
        assert_eq!((report.done, report.failures.len()), (2, 0));
        assert_eq!(fs::read_to_string(r.join("a/newer.txt")).unwrap(), "new");
        assert!(!r.join("theirs.txt").exists());
        let mut history = History::default();
        history.record(1, Done::Sync, &mut report);
        let preview = history.preview(false).unwrap();
        let (undone, _) = reverse(history.take(preview.id, false).unwrap(), &Progress::default());
        assert_eq!(undone.failures.len(), 0);
        assert_eq!(fs::read_to_string(r.join("a/newer.txt")).unwrap(), "old");
        assert_eq!(fs::read_to_string(r.join("theirs.txt")).unwrap(), "t");
    }

    #[test]
    fn names_filter_as_the_results_tab_does() {
        assert!(Names::parse("").is_none());
        assert!(Names::parse(" *.* ; * , -").is_none());
        let names = Names::parse("*.ts; *.MD -node_modules, -*.test.ts").unwrap();
        // The same as the results tab, which lowercases both sides alike.
        assert!(Names::parse("-*Σ").unwrap().pass("ΟΔΟΣ", false));
        assert!(!Names::parse("-*ς").unwrap().pass("ΟΔΟΣ", false));
        assert!(Names::parse("µ.txt").unwrap().pass("µ.TXT", false) && !Names::parse("µ.txt").unwrap().pass("μ.txt", false));
        assert!(Names::parse("?.txt").unwrap().pass("😀.txt", false) && !Names::parse("??.txt").unwrap().pass("😀.txt", false));
        assert!(Names::parse("a.txt\u{feff}b.txt\u{85}c.txt").unwrap().pass("c.txt", false));
        assert!(!Names::parse("a.txt\u{feff}b.txt\u{85}c.txt").unwrap().pass("a.txt\u{feff}b.txt", false));
        assert!(Names::parse("a?b").unwrap().pass("a\nb", false));
        let files = ["a.ts", "README.md", "a.test.ts", "b.js"].map(|n| names.pass(n, false));
        assert_eq!(files, [true, true, false, false]);
        assert!(names.pass("src", true) && !names.pass("Node_Modules", true));
        assert!(Names::parse("file?.txt").unwrap().pass("file1.txt", false));
        assert!(!Names::parse("file?.txt").unwrap().pass("file10.txt", false));
        assert!(Names::parse("a+b.txt").unwrap().pass("A+B.TXT", false));
        assert!(Names::parse("*a*b").unwrap().pass("xaab", false));
        assert!(!Names::parse("*a*b").unwrap().pass("xaabc", false));
        assert!(!Names::parse("-*").unwrap().pass("x", true));
    }

    fn named(c: &Comparison, direction: Direction, mirror: bool, names: &str) -> SyncPlan {
        c.plan_for(direction, mirror, None, Names::parse(names).as_ref())
    }

    #[test]
    fn without_names_or_with_names_that_hide_nothing_a_folder_is_one_step() {
        let (_tmp, l, r) = sample();
        write(&l.join("app/src/a.ts"), "a", T0);
        write(&r.join("gone/x.txt"), "x", T0);
        let c = compared(&l, &r, Options::default());
        for (direction, mirror) in [(Direction::ToRight, true), (Direction::Both, false), (Direction::ToLeft, true)] {
            let plan = c.plan(direction, mirror);
            let sizes = |p: &SyncPlan| p.steps.iter().map(|s| s.sizes).collect::<Vec<_>>();
            for unfiltered in [c.plan_for(direction, mirror, None, None), named(&c, direction, mirror, "*.* ;")] {
                assert_eq!((steps(&unfiltered), sizes(&unfiltered)), (steps(&plan), sizes(&plan)));
            }
        }
        let plan = named(&c, Direction::ToRight, true, "-node_modules");
        assert_eq!(steps(&plan).iter().map(|s| s.0.as_str()).collect::<Vec<_>>(), ["a/newer.txt", "app", "clash.txt", "gone", "mine.txt", "older.txt", "theirs.txt"]);
    }

    #[test]
    fn a_folder_on_one_side_is_copied_without_what_the_names_leave_out() {
        let (_tmp, l, r) = two();
        write(&l.join("app/readme.md"), "read", T0);
        write(&l.join("app/src/a.ts"), "aa", T0);
        write(&l.join("app/node_modules/x/y.js"), "y", T0);
        write(&l.join("app/src/deep/node_modules/z.js"), "z", T0);
        write(&l.join("app/src/deep/b.ts"), "bbb", T0);
        write(&l.join("node_modules/top.js"), "t", T0);
        let c = compared(&l, &r, Options::default());
        assert_eq!(steps(&c.plan(Direction::ToRight, false)).len(), 2);
        let plan = named(&c, Direction::ToRight, false, "-node_modules");
        let s = |p: &str| (p.to_owned(), Action::Copy, vec![Side::Right], false);
        assert_eq!(steps(&plan), [s("app/readme.md"), s("app/src/a.ts"), s("app/src/deep/b.ts")]);
        assert_eq!(plan.steps.iter().map(|s| s.sizes).collect::<Vec<_>>(), [[Some(4), None], [Some(2), None], [Some(3), None]]);
        let all: Vec<Pick> = (0..plan.steps.len()).map(|step| Pick { step, to: Side::Right }).collect();
        let report = run(&plan, &all, &Progress::default());
        assert_eq!((report.done, report.failures.len()), (3, 0), "{report:?}");
        assert_eq!(fs::read_to_string(r.join("app/src/deep/b.ts")).unwrap(), "bbb");
        assert!(r.join("app/readme.md").exists() && r.join("app/src/a.ts").exists());
        assert!(!r.join("app/node_modules").exists() && !r.join("app/src/deep/node_modules").exists() && !r.join("node_modules").exists());

        // A folder taken whole is held to what it had, so nothing left out comes along.
        fs::remove_dir_all(r.join("app")).unwrap();
        fs::remove_dir_all(l.join("app/node_modules")).unwrap();
        fs::remove_dir_all(l.join("app/src/deep/node_modules")).unwrap();
        write(&l.join("app/src/x.txt"), "x", T0);
        let c = compared(&l, &r, Options::default());
        let plan = named(&c, Direction::ToRight, false, "-node_modules");
        assert_eq!(steps(&plan), [s("app")]);
        write(&l.join("app/src/node_modules/late.js"), "late", T0);
        let report = run(&plan, &[Pick { step: 0, to: Side::Right }], &Progress::default());
        assert_eq!(report.failures[0].error.code, Code::Changed);
        assert!(!r.join("app").exists());
    }

    #[test]
    fn only_patterns_take_matching_files_and_walk_every_folder() {
        let (_tmp, l, r) = two();
        write(&l.join("docs/a.txt"), "a", T0);
        write(&l.join("docs/b.png"), "png", T0);
        write(&l.join("docs/deep/c.txt"), "cc", T0);
        write(&l.join("docs/pics/d.png"), "d", T0);
        write(&l.join("top.png"), "p", T0);
        let c = compared(&l, &r, Options::default());
        let plan = named(&c, Direction::ToRight, false, "*.txt");
        let s = |p: &str| (p.to_owned(), Action::Copy, vec![Side::Right], false);
        assert_eq!(steps(&plan), [s("docs/a.txt"), s("docs/deep")]);
        assert!(plan.steps[1].folder);
        assert_eq!(plan.steps[1].sizes, [Some(2), None]);
        // Held to what was judged, read in the same pass, which is what a later look finds.
        assert!(ops::stamp_all(&l.join("docs/deep")).unwrap().is_still(&plan.steps[1].stamps[0].unwrap()));
        let report = run(&plan, &[Pick { step: 1, to: Side::Right }, Pick { step: 0, to: Side::Right }], &Progress::default());
        assert_eq!((report.done, report.failures.len()), (2, 0), "{report:?}");
        assert_eq!(fs::read_to_string(r.join("docs/deep/c.txt")).unwrap(), "cc");
        assert!(r.join("docs/a.txt").exists() && !r.join("docs/b.png").exists() && !r.join("docs/pics").exists());
    }

    #[cfg(windows)]
    #[test]
    fn a_mirror_keeps_what_the_names_leave_out_and_the_folders_it_is_in() {
        use crate::history::{reverse, History, Kind as Done};
        let (_tmp, l, r) = two();
        write(&r.join("old/a.txt"), "a", T0);
        write(&r.join("old/node_modules/m.js"), "m", T0);
        write(&r.join("old/sub/b.txt"), "bb", T0);
        write(&r.join("old/keep/node_modules/k.js"), "k", T0);
        write(&r.join("old/moved/c.txt"), "c", T0);
        let c = compared(&l, &r, Options::default());
        let plan = named(&c, Direction::ToRight, true, "-node_modules");
        let s = |p: &str| (p.to_owned(), Action::Remove, vec![Side::Right], false);
        assert_eq!(steps(&plan), [s("old/a.txt"), s("old/moved"), s("old/sub")]);
        assert_eq!(plan.steps[2].sizes, [None, Some(2)]);
        write(&r.join("old/moved/new.txt"), "new", T0);
        let all: Vec<Pick> = (0..plan.steps.len()).map(|step| Pick { step, to: Side::Right }).collect();
        let mut report = run(&plan, &all, &Progress::default());
        assert_eq!((report.done, report.failures.len()), (2, 1), "{report:?}");
        assert_eq!(report.failures[0].error.code, Code::Changed);
        assert!(!r.join("old/a.txt").exists() && !r.join("old/sub").exists());
        assert!(r.join("old/node_modules/m.js").exists() && r.join("old/keep/node_modules/k.js").exists());
        assert!(r.join("old/moved/c.txt").exists());
        let mut history = History::default();
        history.record(1, Done::Sync, &mut report);
        let preview = history.preview(false).unwrap();
        let (undone, _) = reverse(history.take(preview.id, false).unwrap(), &Progress::default());
        assert_eq!(undone.failures.len(), 0);
        assert_eq!(fs::read_to_string(r.join("old/sub/b.txt")).unwrap(), "bb");
        assert_eq!(fs::read_to_string(r.join("old/a.txt")).unwrap(), "a");
    }

    #[test]
    fn a_file_does_not_replace_a_folder_holding_what_the_names_leave_out() {
        let (_tmp, l, r) = two();
        write(&l.join("y"), "file", T0);
        write(&r.join("y/b.txt"), "b", T0);
        write(&r.join("y/node_modules/m.js"), "m", T0);
        write(&l.join("z"), "file", T0);
        write(&r.join("z/c.txt"), "c", T0);
        let c = compared(&l, &r, Options::default());
        let plan = named(&c, Direction::ToRight, false, "-node_modules");
        assert_eq!(steps(&plan), [("z".into(), Action::Replace, vec![Side::Right], true)]);
        assert_eq!(plan.left_out, ["y"]);
        let both = named(&c, Direction::Both, false, "-node_modules");
        assert_eq!(steps(&both), [
            ("y".into(), Action::Replace, vec![Side::Left], true),
            ("z".into(), Action::Replace, vec![Side::Right, Side::Left], true),
        ]);
        assert!(both.steps[0].partial && !both.steps[1].partial);
        assert_eq!(both.steps[0].sizes, [Some(4), Some(1)]);
        assert_eq!(both.left_out, ["y"]);
        assert!(c.plan(Direction::Both, false).left_out.is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn a_folder_replaces_a_file_with_only_what_the_names_let_through_and_undo_brings_the_file_back() {
        use crate::history::{reverse, History, Kind as Done};
        let (_tmp, l, r) = two();
        write(&l.join("x/a.txt"), "a", T0);
        write(&l.join("x/node_modules/m.js"), "m", T0);
        write(&l.join("x/src/node_modules/n.js"), "n", T0);
        write(&l.join("x/src/s.txt"), "s", T0);
        write(&r.join("x"), "file", T0);
        let plan = named(&compared(&l, &r, Options::default()), Direction::ToRight, false, "-node_modules");
        assert_eq!(steps(&plan), [("x".into(), Action::Replace, vec![Side::Right], true)]);
        assert!(plan.steps[0].partial);
        let mut report = run(&plan, &[Pick { step: 0, to: Side::Right }], &Progress::default());
        assert_eq!((report.done, report.failures.len()), (1, 0), "{report:?}");
        assert_eq!(fs::read_to_string(r.join("x/src/s.txt")).unwrap(), "s");
        assert!(r.join("x/a.txt").exists() && !r.join("x/node_modules").exists() && !r.join("x/src/node_modules").exists());
        let mut history = History::default();
        history.record(1, Done::Sync, &mut report);
        let preview = history.preview(false).unwrap();
        let (undone, _) = reverse(history.take(preview.id, false).unwrap(), &Progress::default());
        assert_eq!(undone.failures.len(), 0);
        assert_eq!(fs::read_to_string(r.join("x")).unwrap(), "file");

        // A part that changed meanwhile stops it.
        let plan = named(&compared(&l, &r, Options::default()), Direction::ToRight, false, "-node_modules");
        write(&l.join("x/src/s.txt"), "changed", T0);
        let report = run(&plan, &[Pick { step: 0, to: Side::Right }], &Progress::default());
        assert_eq!(report.failures[0].error.code, Code::Changed);
        assert_eq!(fs::read_to_string(r.join("x")).unwrap(), "file");
    }

    #[cfg(windows)]
    #[test]
    fn undoing_a_filtered_copy_takes_away_the_copies_and_the_folders_it_made_and_redo_brings_them_back() {
        use crate::history::{reverse, History, Kind as Done};
        let (_tmp, l, r) = two();
        write(&l.join("app/src/deep/a.ts"), "a", T0);
        write(&l.join("app/src/b.ts"), "b", T0);
        write(&l.join("app/src/deep/node_modules/m.js"), "m", T0);
        write(&r.join("app2/kept.txt"), "k", T0);
        let plan = named(&compared(&l, &r, Options::default()), Direction::ToRight, false, "-node_modules");
        assert_eq!(steps(&plan).iter().map(|s| s.0.as_str()).collect::<Vec<_>>(), ["app/src/b.ts", "app/src/deep/a.ts"]);
        let all: Vec<Pick> = (0..plan.steps.len()).map(|step| Pick { step, to: Side::Right }).collect();
        let mut report = run(&plan, &all, &Progress::default());
        assert_eq!((report.done, report.failures.len()), (2, 0), "{report:?}");
        let mut history = History::default();
        history.record(1, Done::Sync, &mut report);
        let mut ids = 1..;
        for redo in [false, true] {
            let preview = history.preview(redo).unwrap();
            let (done, outcome) = reverse(history.take(preview.id, redo).unwrap(), &Progress::default());
            assert_eq!(done.failures.len(), 0, "{done:?}");
            history.put(redo, outcome, || ids.next().unwrap() + 10);
            if redo {
                assert_eq!(fs::read_to_string(r.join("app/src/deep/a.ts")).unwrap(), "a");
                assert_eq!(fs::read_to_string(r.join("app/src/b.ts")).unwrap(), "b");
            } else {
                assert!(!r.join("app").exists());
                assert!(r.join("app2/kept.txt").exists());
            }
        }
        assert!(!r.join("app/src/deep/node_modules").exists());
    }
}
