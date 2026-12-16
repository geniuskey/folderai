//! Two folders compared item by item, and a sync that makes them alike.
//!
//! The comparison reads names, sizes and times. Only the content mode reads
//! files, and only local ones whose sizes match. A sync is always a plan that
//! the user has seen: each step is checked against what the comparison found
//! before it runs, nothing is overwritten (what a copy replaces and what a
//! mirror removes go to the Recycle Bin), and contents that are only in the
//! cloud are never read.

use crate::dupes::{hash, par_map};
use crate::history::Change;
use crate::listing::Shown;
use crate::ops::{self, Report, Stamp};
use crate::progress::Progress;
use crate::scan::{kind_of, modified_ms, Kind};
use crate::{paths, platform, Code, Error, PathKey, Result};
use serde::{Deserialize, Serialize};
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
enum State {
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

pub struct Comparison {
    roots: [PathBuf; 2],
    options: Options,
    /// Each after its parent.
    folders: Vec<Folder>,
    /// By lowercase path below the roots.
    index: HashMap<String, usize>,
    pub summary: Summary,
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
        let stamp = Stamp { kind, size: if kind == Kind::File { meta.len() } else { 0 }, modified: modified_ms(&meta) };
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

pub fn validate_roots(left: &Path, right: &Path) -> Result<()> {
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
    let mut c = Comparison {
        roots, options, folders: vec![root], index: HashMap::from([(String::new(), 0)]), summary: Summary::default(),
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
            for item in read_items(&dir, shown)? {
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
                        match measure(&self.folders[f].paths[side.i()].join(&a.name), shown, progress) {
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
        let hashed = par_map(&todo, progress, |(_, _, left, right, size)| {
            progress.working_on(left);
            Some(hash(left, *size, progress).ok()? == hash(right, *size, progress).ok()?)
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
        let mirror = mirror && direction != Direction::Both;
        let mut plan = SyncPlan { direction, mirror, steps: vec![], online: 0 };
        for folder in &self.folders {
            for pair in &folder.pairs {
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
                plan.steps.push(Step {
                    path: folder.rel.join(named(Left)).to_string_lossy().into_owned(),
                    folder: source.is_some(),
                    action,
                    to,
                    sizes: pair.items.clone().map(|i| i.map(|i| i.size)),
                    conflict,
                    paths: Side::BOTH.map(|side| folder.paths[side.i()].join(named(side))),
                    stamps: pair.items.clone().map(|i| i.map(|i| i.stamp)),
                });
            }
        }
        plan.steps.sort_by_cached_key(|s| s.path.to_lowercase());
        plan
    }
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
    #[serde(skip)]
    paths: [PathBuf; 2],
    #[serde(skip)]
    stamps: [Option<Stamp>; 2],
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncPlan {
    pub direction: Direction,
    pub mirror: bool,
    pub steps: Vec<Step>,
    /// Items left out because they are only in the cloud.
    pub online: usize,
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
            (Action::Copy, Some(seen), None) => ops::copy_new(source, target.clone(), seen, &mut report, progress),
            (Action::Replace, Some(source_seen), Some(target_seen)) => {
                ops::copy_over(source, target, (source_seen, target_seen), &mut report, progress)
            }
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
    if !ops::stamp(path)?.is_still(&seen) {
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
        Stamp { kind: Kind::File, size, modified }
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
}
