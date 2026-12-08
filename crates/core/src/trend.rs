//! Folder sizes recorded once a day from the search index, so that what
//! grew can be told later without an analysis made back then.
//!
//! Each drive keeps one record a day: its size and free space, and the
//! folders a few levels down that are big enough to matter. A folder that
//! stops mattering is recorded once more with what it holds then, so that a
//! missing folder never hides that it shrank or went. Older records are
//! thinned to one a week, then one a month. See
//! `docs/decisions/0002-size-trend.md`.

use crate::index::Index;
use crate::nlsearch::Day;
use crate::scan_cache::{entry, put, put_i64, put_name, Reader};
use crate::search::lower;
use crate::{lock, paths, platform, Result};
use sha2::{Digest, Sha256};
use std::cmp::Reverse;
use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

/// Levels below the drive's root that are recorded.
pub const DEPTH: u8 = 4;
/// Folders recorded for one drive at most.
pub const MOST: usize = 3_000;
/// The smallest a folder may be to be recorded, whatever the drive.
const LEAST: u64 = 256 << 20;
/// Days kept one by one, then weeks kept one a week, then months one a month.
const DAILY: i64 = 35;
const WEEKLY: i64 = 26;
const MONTHLY: i64 = 24;
const CHECK_EVERY: Duration = Duration::from_secs(60);
/// Free space lost in a week that is told about, at least.
const ALERT_LOST: u64 = 10 << 30;
const ALERT_DAYS: i64 = 7;

const MAGIC: &[u8; 4] = b"FATR";
const VERSION: u8 = 1;
const EXT: &str = "trend";

/// A folder with everything inside it. The first in a list is the root,
/// and each folder comes before its contents.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Folder {
    /// Position of the folder it is in; the root's own is 0.
    pub parent: u32,
    /// Empty for the root.
    pub name: String,
    pub size: u64,
    pub files: u64,
    /// Something inside was left out, such as an excluded folder or one
    /// that is only in the cloud.
    pub partial: bool,
    /// Recorded for the last time: it went, or became too small to follow.
    pub ended: bool,
}

/// One day's record of a drive.
#[derive(Clone, Debug, PartialEq)]
pub struct Sample {
    pub root: PathBuf,
    pub day: Day,
    pub saved_ms: i64,
    /// The volume's size and free space, when known.
    pub total: Option<u64>,
    pub free: Option<u64>,
    /// Changes when the index is told to leave other contents out.
    pub rules: u64,
    pub folders: Vec<Folder>,
}

impl Sample {
    /// What the index saw on the whole drive.
    pub fn indexed(&self) -> u64 {
        self.folders.first().map_or(0, |f| f.size)
    }

    pub fn path(&self, mut at: usize) -> PathBuf {
        let mut names = Vec::new();
        while at != 0 {
            names.push(self.folders[at].name.as_str());
            at = self.folders[at].parent as usize;
        }
        let mut path = self.root.clone();
        path.extend(names.iter().rev());
        path
    }

    /// Positions of the folders directly in the one at `at`.
    pub fn children(&self, at: usize) -> impl Iterator<Item = usize> + '_ {
        (at + 1..self.folders.len()).filter(move |i| self.folders[*i].parent as usize == at)
    }

    /// The recorded folder at `path`, if there is one.
    pub fn find(&self, path: &Path) -> Option<usize> {
        if !paths::is_within(path, &self.root) || self.folders.is_empty() {
            return None;
        }
        path.components().skip(self.root.components().count()).try_fold(0, |at, part| {
            self.children(at).find(|c| paths::same_name(OsStr::new(&self.folders[*c].name), part.as_os_str()))
        })
    }

    fn is_valid(&self) -> bool {
        self.folders.first().is_some_and(|r| r.parent == 0 && r.name.is_empty())
            && self.folders.iter().enumerate().skip(1).all(|(i, f)| (f.parent as usize) < i)
    }
}

/// A record that holds a given folder, with what the folder held then.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Covered {
    pub day: Day,
    pub saved_ms: i64,
    pub size: u64,
    pub files: u64,
}

/// What a folder held on one recorded day, and the folders recorded in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Point {
    pub day: Day,
    pub size: u64,
    pub partial: bool,
    pub rules: u64,
    /// The drive's free space.
    pub free: Option<u64>,
    pub children: Vec<Child>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Child {
    pub name: String,
    pub size: u64,
    pub ended: bool,
}

/// How a folder in the one asked about changed over some records. A size
/// is `None` where it was not recorded: too small to follow then.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Delta {
    pub name: String,
    pub then: Option<u64>,
    pub now: Option<u64>,
    /// It went: recorded for the last time as empty.
    pub gone: bool,
}

impl Delta {
    pub fn change(&self) -> i128 {
        i128::from(self.now.unwrap_or(0)) - i128::from(self.then.unwrap_or(0))
    }
}

/// How each folder in the one asked about changed from the first point to
/// the last, biggest change first. One that stopped being recorded keeps
/// what it held the last time.
pub fn deltas(points: &[Point]) -> Vec<Delta> {
    let mut out: Vec<Delta> = Vec::new();
    let mut at: HashMap<String, usize> = HashMap::new();
    for (i, p) in points.iter().enumerate() {
        for c in &p.children {
            let key = lower(&c.name);
            let n = *at.entry(key).or_insert_with(|| {
                out.push(Delta { name: c.name.clone(), then: None, now: None, gone: false });
                out.len() - 1
            });
            let d = &mut out[n];
            if i == 0 {
                d.then = Some(c.size);
            }
            d.now = Some(c.size);
            d.gone = c.ended && c.size == 0;
            d.name.clone_from(&c.name);
        }
    }
    out.retain(|d| d.change() != 0 || d.then.is_none() != d.now.is_none());
    out.sort_by_key(|d| (Reverse(d.change().unsigned_abs()), lower(&d.name)));
    out
}

/// What a folder in the one asked about held over the last records, for a
/// column in the list.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Recent {
    pub name: String,
    /// One for each point; `None` where it was not recorded.
    pub sizes: Vec<Option<u64>>,
    /// The day of each point, as `2026-12-01`.
    pub days: Vec<String>,
    /// Since the newest record a week or more before the last one.
    pub week: Option<i64>,
}

/// The folders that the last point still follows, with their sizes in
/// every point and how they changed in a week.
pub fn recent(points: &[Point]) -> Vec<Recent> {
    let Some(last) = points.last() else { return vec![] };
    let week_ago = points.iter().rposition(|p| p.day <= last.day.plus(-7));
    let size_in = |p: &Point, key: &str| p.children.iter().find(|c| lower(&c.name) == key).map(|c| c.size);
    let live = last.children.iter().filter(|c| !c.ended);
    let days: Vec<String> = points.iter().map(|p| p.day.to_string()).collect();
    live.map(|c| {
        let key = lower(&c.name);
        let sizes: Vec<Option<u64>> = points.iter().map(|p| size_in(p, &key)).collect();
        let then = week_ago.and_then(|i| sizes[i]);
        let week = then.map(|t| i64::try_from(c.size).unwrap_or(i64::MAX) - i64::try_from(t).unwrap_or(i64::MAX));
        Recent { name: c.name.clone(), sizes, days: days.clone(), week }
    })
    .collect()
}

/// Free space that went fast or ran low within a week.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Alert {
    pub root: PathBuf,
    /// The record it is measured from, to compare with.
    pub since: String,
    pub lost: u64,
    pub free: u64,
    pub total: u64,
    /// The folder where most of the growth is, if one explains it.
    pub cause: Option<PathBuf>,
}

/// Tells whether free space shrank by the larger of 10 GB and 5% of the
/// drive since `before`, or fell under 10%. The cause is followed down as
/// long as one folder holds at least half of what its parent grew.
pub fn alert(before: &Sample, now: &Sample) -> Option<Alert> {
    let (Some(total), Some(was), Some(free)) = (now.total, before.free, now.free) else { return None };
    let lost = was.saturating_sub(free);
    let fell_low = free < total / 10 && was >= total / 10;
    if lost == 0 || lost < ALERT_LOST.max(total / 20) && !fell_low {
        return None;
    }
    let then: HashMap<String, u64> = keys(&before.folders).into_iter().zip(before.folders.iter().map(|f| f.size)).collect();
    let now_keys = keys(&now.folders);
    let grew = |i: usize| now.folders[i].size.saturating_sub(then.get(&now_keys[i]).copied().unwrap_or(0));
    let mut at = 0;
    while let Some(c) = now.children(at).filter(|c| !now.folders[*c].ended).max_by_key(|c| grew(*c)) {
        if grew(c) == 0 || grew(c) < grew(at).div_ceil(2) {
            break;
        }
        at = c;
    }
    let cause = (at != 0).then(|| now.path(at));
    Some(Alert { root: now.root.clone(), since: before.day.to_string(), lost, free, total, cause })
}

/// A folder that grew between two records.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Grown {
    pub path: PathBuf,
    pub size: u64,
    pub grew: u64,
}

/// Folders that grew by `least` or more, largest growth first. As with an
/// alert's cause, a folder gives way to those inside that grew by `least`
/// when one of them holds at least half of its growth.
pub fn grown(before: &Sample, now: &Sample, least: u64) -> Vec<Grown> {
    let then: HashMap<String, u64> = keys(&before.folders).into_iter().zip(before.folders.iter().map(|f| f.size)).collect();
    let now_keys = keys(&now.folders);
    let grew = |i: usize| now.folders[i].size.saturating_sub(then.get(&now_keys[i]).copied().unwrap_or(0));
    let mut out = Vec::new();
    let mut stack = vec![0];
    while let Some(at) = stack.pop() {
        let big: Vec<usize> = now.children(at).filter(|c| !now.folders[*c].ended && grew(*c) >= least).collect();
        if at != 0 && !big.iter().any(|c| grew(*c) >= grew(at).div_ceil(2)) {
            out.push(Grown { path: now.path(at), size: now.folders[at].size, grew: grew(at) });
        } else {
            stack.extend(big);
        }
    }
    out.sort_by_key(|g| Reverse(g.grew));
    out
}

/// A record without its folders.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SampleHead {
    pub day: Day,
    pub saved_ms: i64,
    pub total: Option<u64>,
    pub free: Option<u64>,
    pub indexed: u64,
    pub rules: u64,
}

/// How big a folder must be to be recorded, for a drive with this much in use.
pub fn floor(used: u64) -> u64 {
    LEAST.max(used / 1000)
}

/// Chooses what to record from every folder `DEPTH` levels down: the root,
/// folders of at least `floor`, and folders recorded last time that still
/// hold a quarter of that. When there are more than `most`, the deepest and
/// then the smallest go. Folders followed last time and not now are added
/// once more as ended, with what they hold now or nothing if they went.
pub fn select(all: &[Folder], before: Option<&Sample>, floor: u64, most: usize) -> Vec<Folder> {
    let now_keys = keys(all);
    let before_keys = before.map(|b| keys(&b.folders)).unwrap_or_default();
    let followed: HashMap<&str, usize> = before
        .map(|b| {
            let live = b.folders.iter().enumerate().filter(|(_, f)| !f.ended);
            live.map(|(i, _)| (before_keys[i].as_str(), i)).collect()
        })
        .unwrap_or_default();

    let mut keep = vec![false; all.len()];
    let mut depth = vec![0u8; all.len()];
    for (i, f) in all.iter().enumerate() {
        if i == 0 {
            keep[0] = true;
            continue;
        }
        let p = f.parent as usize;
        depth[i] = depth[p].saturating_add(1);
        let big = f.size >= floor || followed.contains_key(now_keys[i].as_str()) && f.size >= floor / 4;
        keep[i] = keep[p] && big;
    }
    let mut chosen: Vec<usize> = (0..all.len()).filter(|i| keep[*i]).collect();
    if chosen.len() > most {
        // Shallower first, so whatever is kept still has its parents.
        chosen.sort_by_key(|&i| (depth[i], Reverse(all[i].size), i));
        chosen.truncate(most.max(1));
        chosen.sort_unstable();
    }

    let mut out = Vec::with_capacity(chosen.len());
    let mut placed: HashMap<String, u32> = HashMap::with_capacity(chosen.len());
    let mut new_at = vec![0u32; all.len()];
    for i in chosen {
        new_at[i] = out.len() as u32;
        out.push(Folder { parent: new_at[all[i].parent as usize], ended: false, ..all[i].clone() });
        placed.insert(now_keys[i].clone(), new_at[i]);
    }
    if let Some(b) = before {
        let now: HashMap<&str, usize> = now_keys.iter().enumerate().map(|(i, k)| (k.as_str(), i)).collect();
        for (j, f) in b.folders.iter().enumerate().skip(1) {
            let key = &before_keys[j];
            if f.ended || placed.contains_key(key) {
                continue;
            }
            // Parents come first, so the folder it was in is placed by now.
            let Some(&parent) = placed.get(&before_keys[f.parent as usize]) else { continue };
            let ended = match now.get(key.as_str()) {
                Some(&i) => Folder { parent, ended: true, ..all[i].clone() },
                None => Folder { parent, name: f.name.clone(), size: 0, files: 0, partial: false, ended: true },
            };
            placed.insert(key.clone(), out.len() as u32);
            out.push(ended);
        }
    }
    out
}

/// Each folder's path below the root in lowercase, for matching.
fn keys(folders: &[Folder]) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(folders.len());
    for (i, f) in folders.iter().enumerate() {
        let key = if i == 0 { String::new() } else { format!("{}\\{}", out[f.parent as usize], lower(&f.name)) };
        out.push(key);
    }
    out
}

/// Which of these days, oldest first, are still kept on `today`.
fn kept(days: &[Day], today: Day) -> Vec<bool> {
    let daily = today.plus(1 - DAILY);
    let weekly = daily.plus(-WEEKLY * 7);
    let monthly = weekly.months_back(MONTHLY);
    let week = |d: Day| (d.number() + 3).div_euclid(7);
    let month = |d: Day| {
        let (y, m, _) = d.ymd();
        (y, m)
    };
    days.iter()
        .enumerate()
        .map(|(i, &d)| {
            let next = days.get(i + 1).copied();
            if d >= daily {
                true
            } else if d >= weekly {
                next.is_none_or(|n| n >= daily || week(n) != week(d))
            } else if d >= monthly {
                next.is_none_or(|n| n >= weekly || month(n) != month(d))
            } else {
                false
            }
        })
        .collect()
}

/// Records on disk, one folder for each drive.
pub struct TrendStore {
    dir: PathBuf,
    busy: Mutex<()>,
}

impl TrendStore {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir, busy: Mutex::default() }
    }

    fn folder(&self, root: &Path) -> PathBuf {
        let text = root.to_string_lossy().trim_end_matches(['\\', '/']).to_lowercase();
        let hash = Sha256::digest(text.as_bytes());
        self.dir.join(hash[..12].iter().map(|b| format!("{b:02x}")).collect::<String>())
    }

    fn file(&self, root: &Path, day: Day) -> PathBuf {
        self.folder(root).join(format!("{day}.{EXT}"))
    }

    /// Saves a record, replacing one of the same day, and thins older ones.
    pub fn save(&self, s: &Sample) -> Result<()> {
        let _busy = lock(&self.busy);
        let file = self.file(&s.root, s.day);
        fs::create_dir_all(file.parent().expect("in a folder"))?;
        let tmp = file.with_extension("tmp");
        write(&tmp, s)?;
        fs::rename(&tmp, &file)?;
        let days = self.days(&s.root);
        for (day, keep) in days.iter().zip(kept(&days, s.day)) {
            if !keep {
                let _ = fs::remove_file(self.file(&s.root, *day));
            }
        }
        Ok(())
    }

    /// Days with a record, oldest first.
    pub fn days(&self, root: &Path) -> Vec<Day> {
        let Ok(entries) = fs::read_dir(self.folder(root)) else { return vec![] };
        let mut out: Vec<Day> = entries
            .flatten()
            .filter_map(|e| {
                let path = e.path();
                path.extension().filter(|x| *x == EXT)?;
                Day::parse(path.file_stem()?.to_str()?)
            })
            .collect();
        out.sort();
        out
    }

    pub fn has(&self, root: &Path, day: Day) -> bool {
        self.file(root, day).is_file()
    }

    /// Records without their folders, newest first.
    pub fn list(&self, root: &Path) -> Vec<SampleHead> {
        let mut out: Vec<_> =
            self.days(root).into_iter().filter_map(|d| read_head(&self.file(root, d)).filter(|h| paths::same_name(h.0.as_os_str(), root.as_os_str())).map(|h| h.1)).collect();
        out.reverse();
        out
    }

    pub fn load(&self, root: &Path, day: Day) -> Option<Sample> {
        read(&self.file(root, day)).filter(|s| paths::same_name(s.root.as_os_str(), root.as_os_str()))
    }

    /// The newest record from before `day`.
    pub fn before(&self, root: &Path, day: Day) -> Option<Sample> {
        self.days(root).into_iter().rev().filter(|d| *d < day).find_map(|d| self.load(root, d))
    }

    /// The drive, or indexed folder, whose records would hold `folder`.
    fn owner(&self, folder: &Path) -> Option<PathBuf> {
        folder.ancestors().find(|a| self.folder(a).is_dir()).map(Path::to_path_buf)
    }

    /// Records that hold `folder`, newest first.
    pub fn covering(&self, folder: &Path) -> Vec<Covered> {
        let Some(root) = self.owner(folder) else { return vec![] };
        let mut out: Vec<Covered> = self
            .days(&root)
            .into_iter()
            .filter_map(|d| {
                let s = self.load(&root, d)?;
                let f = &s.folders[s.find(folder)?];
                Some(Covered { day: d, saved_ms: s.saved_ms, size: f.size, files: f.files })
            })
            .collect();
        out.reverse();
        out
    }

    /// Records from `since` on that hold `folder`, oldest first.
    pub fn series(&self, folder: &Path, since: Day) -> Vec<Point> {
        let Some(root) = self.owner(folder) else { return vec![] };
        let days = self.days(&root).into_iter().filter(|d| *d >= since);
        days.filter_map(|day| {
            let s = self.load(&root, day)?;
            let at = s.find(folder)?;
            let f = &s.folders[at];
            let children = s.children(at).map(|c| &s.folders[c]).map(|c| Child { name: c.name.clone(), size: c.size, ended: c.ended });
            Some(Point { day, size: f.size, partial: f.partial, rules: s.rules, free: s.free, children: children.collect() })
        })
        .collect()
    }

    /// The deepest folder at or above `folder` that the newest record holds.
    pub fn nearest(&self, folder: &Path) -> Option<PathBuf> {
        let root = self.owner(folder)?;
        let s = self.load(&root, *self.days(&root).last()?)?;
        folder.ancestors().find(|a| s.find(a).is_some()).map(Path::to_path_buf)
    }

    /// Whether an alert for `root` was given on one of the last `days` days,
    /// and if not, notes that one is given on `day`.
    fn may_alert(&self, root: &Path, day: Day, days: i64) -> bool {
        let file = self.folder(root).join("alerted");
        let last = fs::read_to_string(&file).ok().and_then(|t| Day::parse(t.trim()));
        if last.is_some_and(|l| l > day.plus(-days) && l <= day) {
            return false;
        }
        fs::write(&file, day.to_string()).is_ok()
    }

    /// The newest record at least a week older than `now`, and the alert
    /// it gives, at most once a week for each drive.
    pub fn alert_for(&self, now: &Sample) -> Option<Alert> {
        let before = self.days(&now.root).into_iter().rev().filter(|d| *d <= now.day.plus(-ALERT_DAYS)).find_map(|d| self.load(&now.root, d))?;
        let found = alert(&before, now)?;
        self.may_alert(&now.root, now.day, ALERT_DAYS).then_some(found)
    }

    /// The newest record of `root` and the newest one at least a week older.
    pub fn last_week(&self, root: &Path) -> Option<(Sample, Sample)> {
        let days = self.days(root);
        let now = self.load(root, *days.last()?)?;
        let before = days.iter().rev().filter(|d| **d <= now.day.plus(-ALERT_DAYS)).find_map(|d| self.load(root, *d))?;
        Some((before, now))
    }

    /// The record of `day` from the drive that holds `folder`.
    pub fn load_covering(&self, folder: &Path, day: Day) -> Option<Sample> {
        self.load(&self.owner(folder)?, day)
    }

    /// Forgets every record.
    pub fn clear(&self) -> Result<()> {
        let _busy = lock(&self.busy);
        match fs::remove_dir_all(&self.dir) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }
}

/// Makes today's record of a ready `root`, if the index can give one.
pub fn record(index: &Index, store: &TrendStore, root: &Path, now_ms: i64) -> Result<Option<Sample>> {
    let day = Day::local_of_ms(now_ms);
    let Some((all, rules)) = index.totals(root, DEPTH) else { return Ok(None) };
    let space = platform::disk_space(root);
    let used = space.map_or_else(|| all.first().map_or(0, |r| r.size), |(total, free)| total.saturating_sub(free));
    let before = store.before(root, day);
    let folders = select(&all, before.as_ref(), floor(used), MOST);
    let sample = Sample {
        root: root.to_path_buf(),
        day,
        saved_ms: now_ms,
        total: space.map(|s| s.0),
        free: space.map(|s| s.1),
        rules,
        folders,
    };
    store.save(&sample)?;
    Ok(Some(sample))
}

/// Records each ready drive once a day, while the app runs.
type OnAlert = Box<dyn Fn(Alert) + Send + Sync>;

pub struct Recorder {
    store: Arc<TrendStore>,
    on: AtomicBool,
    /// Told when a new record shows free space going fast.
    on_alert: Mutex<Option<OnAlert>>,
    /// The last day recorded, or found recorded, for each root.
    done: Mutex<HashMap<PathBuf, Day>>,
}

impl Recorder {
    /// Checks every minute until the index goes.
    pub fn start(store: Arc<TrendStore>, index: &Arc<Index>, on: bool) -> Arc<Self> {
        let me = Arc::new(Self { store, on: AtomicBool::new(on), on_alert: Mutex::default(), done: Mutex::default() });
        let (weak_me, weak_index): (Weak<Self>, Weak<Index>) = (Arc::downgrade(&me), Arc::downgrade(index));
        let _ = std::thread::Builder::new().name("trend".into()).spawn(move || loop {
            let (Some(me), Some(index)) = (weak_me.upgrade(), weak_index.upgrade()) else { return };
            if me.on.load(Ordering::Relaxed) {
                me.record_due(&index, crate::scan_live::now_ms());
            }
            drop((me, index));
            std::thread::sleep(CHECK_EVERY);
        });
        me
    }

    pub fn set_enabled(&self, on: bool) {
        self.on.store(on, Ordering::Relaxed);
    }

    /// Alerts are given to `tell`, or to no one with `None`.
    pub fn on_alert(&self, tell: Option<OnAlert>) {
        *lock(&self.on_alert) = tell;
    }

    pub fn store(&self) -> &TrendStore {
        &self.store
    }

    /// Records the ready roots that have no record for today yet, and
    /// returns those recorded.
    pub fn record_due(&self, index: &Index, now_ms: i64) -> Vec<PathBuf> {
        let today = Day::local_of_ms(now_ms);
        let mut out = Vec::new();
        for root in index.ready() {
            if lock(&self.done).get(&root) == Some(&today) {
                continue;
            }
            let done = self.store.has(&root, today)
                || match record(index, &self.store, &root, now_ms) {
                    Ok(Some(sample)) => {
                        if let Some(tell) = lock(&self.on_alert).as_ref() {
                            if let Some(alert) = self.store.alert_for(&sample) {
                                tell(alert);
                            }
                        }
                        true
                    }
                    _ => false,
                };
            if done {
                lock(&self.done).insert(root.clone(), today);
                out.push(root);
            }
        }
        out
    }

    /// Forgets every record, including today's, so that it is made again.
    pub fn clear(&self) -> Result<()> {
        lock(&self.done).clear();
        self.store.clear()
    }
}

fn write(file: &Path, s: &Sample) -> Result<()> {
    let mut head = Vec::new();
    head.extend_from_slice(MAGIC);
    head.push(VERSION);
    put_i64(&mut head, s.day.number());
    put_i64(&mut head, s.saved_ms);
    head.push(u8::from(s.total.is_some()) | u8::from(s.free.is_some()) << 1);
    put(&mut head, s.total.unwrap_or(0));
    put(&mut head, s.free.unwrap_or(0));
    put(&mut head, s.indexed());
    head.extend_from_slice(&s.rules.to_le_bytes());
    put_name(&mut head, s.root.as_os_str());

    let mut tree = Vec::with_capacity(s.folders.len() * 24);
    put(&mut tree, s.folders.len() as u64);
    for f in &s.folders {
        put(&mut tree, u64::from(f.parent));
        put(&mut tree, f.name.len() as u64);
        tree.extend_from_slice(f.name.as_bytes());
        put(&mut tree, f.size);
        put(&mut tree, f.files);
        tree.push(u8::from(f.partial) | u8::from(f.ended) << 1);
    }

    let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    let mut zip = zip::ZipWriter::new(std::io::BufWriter::new(fs::File::create(file)?));
    let failed = |e: zip::result::ZipError| std::io::Error::other(e.to_string());
    zip.start_file("head", options).map_err(failed)?;
    zip.write_all(&head)?;
    zip.start_file("tree", options).map_err(failed)?;
    zip.write_all(&tree)?;
    let out = zip.finish().map_err(failed)?;
    out.into_inner().map_err(|e| e.into_error())?.sync_all()?;
    Ok(())
}

fn read_head(file: &Path) -> Option<(PathBuf, SampleHead)> {
    let bytes = entry(file, "head")?;
    let mut r = Reader(&bytes);
    if r.take(4)? != MAGIC || r.take(1)?[0] != VERSION {
        return None;
    }
    let day = Day::from_number(r.i64()?);
    let saved_ms = r.i64()?;
    let has = r.take(1)?[0];
    let (total, free, indexed) = (r.u64()?, r.u64()?, r.u64()?);
    let rules = u64::from_le_bytes(r.take(8)?.try_into().ok()?);
    let root = PathBuf::from(r.name()?);
    let head = SampleHead {
        day,
        saved_ms,
        total: (has & 1 != 0).then_some(total),
        free: (has & 2 != 0).then_some(free),
        indexed,
        rules,
    };
    Some((root, head))
}

fn read(file: &Path) -> Option<Sample> {
    let (root, head) = read_head(file)?;
    let bytes = entry(file, "tree")?;
    let mut r = Reader(&bytes);
    let count = usize::try_from(r.u64()?).ok()?;
    // Every folder takes a few bytes, so a count beyond that is damage.
    if count > bytes.len() {
        return None;
    }
    let mut folders = Vec::with_capacity(count);
    for _ in 0..count {
        let parent = u32::try_from(r.u64()?).ok()?;
        let len = usize::try_from(r.u64()?).ok()?;
        let name = String::from_utf8(r.take(len)?.to_vec()).ok()?;
        let (size, files) = (r.u64()?, r.u64()?);
        let flags = r.take(1)?[0];
        folders.push(Folder { parent, name, size, files, partial: flags & 1 != 0, ended: flags & 2 != 0 });
    }
    let s = Sample { root, day: head.day, saved_ms: head.saved_ms, total: head.total, free: head.free, rules: head.rules, folders };
    s.is_valid().then_some(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: u64 = 1 << 20;

    fn f(parent: u32, name: &str, size: u64) -> Folder {
        Folder { parent, name: name.into(), size, files: size / MB, partial: false, ended: false }
    }

    fn names(s: &[Folder]) -> Vec<(String, u64, bool)> {
        let keys = keys(s);
        s.iter().zip(keys).map(|(f, k)| (k, f.size, f.ended)).collect()
    }

    fn day(text: &str) -> Day {
        Day::parse(text).unwrap()
    }

    fn sample(day_text: &str, folders: Vec<Folder>) -> Sample {
        Sample {
            root: PathBuf::from("C:\\"),
            day: day(day_text),
            saved_ms: 1_000,
            total: Some(1_000 * MB),
            free: Some(400 * MB),
            rules: 7,
            folders,
        }
    }

    /// C:\ 1000, Users 700 > me 600 > Videos 500, Windows 250, Temp 30.
    fn drive(videos: u64, temp: Option<u64>) -> Vec<Folder> {
        let mut out = vec![f(0, "", 0), f(0, "Users", 100 + videos), f(1, "me", videos + 100), f(2, "Videos", videos), f(0, "Windows", 250)];
        if let Some(t) = temp {
            out.push(f(0, "Temp", t));
        }
        let total = out[1].size + out[4].size + temp.unwrap_or(0);
        out[0].size = total;
        out
    }

    #[test]
    fn big_folders_are_chosen_with_their_parents() {
        let all = drive(500, Some(30));
        let got = select(&all, None, 200, MOST);
        let keys: Vec<_> = names(&got).into_iter().map(|n| n.0).collect();
        assert_eq!(keys, ["", "\\users", "\\users\\me", "\\users\\me\\videos", "\\windows"]);
        // A big folder inside a small one is not reached.
        let mut odd = vec![f(0, "", 900), f(0, "small", 10), f(1, "big", 300)];
        odd[1].size = 10;
        assert_eq!(select(&odd, None, 200, MOST).len(), 1);
    }

    #[test]
    fn followed_folders_stay_until_a_quarter_then_end_once() {
        let before = sample("2026-12-01", select(&drive(500, None), None, 200, MOST));
        // Videos shrank to 60: under the floor but above a quarter of it.
        let now = select(&drive(60, None), Some(&before), 200, MOST);
        assert!(names(&now).iter().any(|n| n.0 == "\\users\\me\\videos" && n.1 == 60 && !n.2));

        // At 40 it is recorded one last time; its parents, still above a
        // quarter, are followed on.
        let s2 = sample("2026-12-02", now);
        let end = select(&drive(40, None), Some(&s2), 200, MOST);
        let n = names(&end);
        assert!(n.contains(&("\\users\\me\\videos".into(), 40, true)), "{n:?}");
        assert!(n.contains(&("\\users".into(), 140, false)), "{n:?}");
        // Each comes after the folder it is in.
        assert!(end.iter().enumerate().skip(1).all(|(i, f)| (f.parent as usize) < i));

        // The day after, ended folders are not followed any more.
        let s3 = sample("2026-12-03", end);
        let after = select(&drive(40, None), Some(&s3), 200, MOST);
        assert_eq!(names(&after).iter().map(|n| n.0.as_str()).collect::<Vec<_>>(), ["", "\\users", "\\users\\me", "\\windows"]);
    }

    #[test]
    fn folders_that_went_are_recorded_as_empty() {
        let before = sample("2026-12-01", select(&drive(500, None), None, 200, MOST));
        let mut gone = drive(500, None);
        gone.truncate(1);
        gone.push(f(0, "Windows", 250));
        gone[0].size = 250;
        let n = names(&select(&gone, Some(&before), 200, MOST));
        assert!(n.contains(&("\\users".into(), 0, true)));
        assert!(n.contains(&("\\users\\me\\videos".into(), 0, true)));
    }

    #[test]
    fn too_many_folders_drop_the_deepest_and_smallest_first() {
        let all = drive(500, Some(300));
        let got = select(&all, None, 200, 4);
        let keys: Vec<_> = names(&got).into_iter().map(|n| n.0).collect();
        // Depth 1 all fit (Users 600, Temp 300, Windows 250), then nothing deeper.
        assert_eq!(keys, ["", "\\users", "\\windows", "\\temp"]);
    }

    #[test]
    fn records_thin_to_weeks_then_months() {
        let today = day("2026-12-05");
        let all: Vec<Day> = (0..1200).map(|i| today.plus(-1199 + i)).collect();
        let keep = kept(&all, today);
        let left: Vec<Day> = all.iter().zip(&keep).filter(|(_, k)| **k).map(|(d, _)| *d).collect();
        // The last 35 days, one a week for 26 weeks, then one a month for 24 months.
        assert!(left.ends_with(&all[all.len() - 35..]));
        let older = &left[..left.len() - 35];
        assert!((26..=27).contains(&older.iter().filter(|d| **d >= today.plus(-34 - 26 * 7)).count()), "{older:?}");
        let monthly = older.iter().filter(|d| **d < today.plus(-34 - 26 * 7)).count();
        assert!((24..=25).contains(&monthly), "{monthly}");
        assert!(left[0] >= today.plus(-34 - 26 * 7).months_back(24));
        // Nothing to thin in a short history.
        assert!(kept(&all[1190..], today).iter().all(|k| *k));
    }

    #[test]
    fn records_round_trip_and_are_listed_newest_first() {
        let tmp = tempfile::tempdir().unwrap();
        let store = TrendStore::new(tmp.path().join("trend"));
        let mut a = sample("2026-12-01", select(&drive(500, None), None, 200, MOST));
        a.folders[1].name = "사용자 ⭐".into();
        a.folders[1].partial = true;
        store.save(&a).unwrap();
        let b = Sample { day: day("2026-12-02"), total: None, ..a.clone() };
        store.save(&b).unwrap();
        assert_eq!(store.load(&a.root, a.day).unwrap(), a);
        assert_eq!(store.before(&a.root, day("2026-12-02")).unwrap(), a);
        assert!(store.before(&a.root, day("2026-12-01")).is_none());
        let heads = store.list(&a.root);
        assert_eq!(heads.iter().map(|h| h.day).collect::<Vec<_>>(), [b.day, a.day]);
        assert_eq!((heads[0].total, heads[0].free, heads[0].indexed, heads[0].rules), (None, Some(400 * MB), a.indexed(), 7));

        // The same day again replaces it.
        let again = Sample { saved_ms: 2_000, ..b.clone() };
        store.save(&again).unwrap();
        assert_eq!(store.days(&a.root).len(), 2);
        assert_eq!(store.load(&a.root, b.day).unwrap().saved_ms, 2_000);

        // Damage is ignored.
        let file = store.file(&a.root, a.day);
        let bytes = fs::read(&file).unwrap();
        fs::write(&file, &bytes[..bytes.len() / 2]).unwrap();
        assert!(store.load(&a.root, a.day).is_none());

        store.clear().unwrap();
        assert!(store.days(&a.root).is_empty());
        store.clear().unwrap();
    }

    #[test]
    fn records_holding_a_folder_are_found_from_inside_it() {
        let tmp = tempfile::tempdir().unwrap();
        let store = TrendStore::new(tmp.path().join("trend"));
        let root = tmp.path().join("drive");
        let first = Sample { root: root.clone(), ..sample("2026-12-01", drive(500, None)) };
        let second = Sample { root: root.clone(), saved_ms: 2_000, ..sample("2026-12-02", drive(700, None)) };
        store.save(&first).unwrap();
        store.save(&second).unwrap();
        let videos = root.join("Users").join("me").join("Videos");
        assert_eq!(first.find(&videos), Some(3));
        let got: Vec<_> = store.covering(&videos).iter().map(|c| (c.day, c.saved_ms, c.size)).collect();
        assert_eq!(got, [(second.day, 2_000, 700), (first.day, 1_000, 500)]);
        assert!(store.covering(&videos.join("2024")).is_empty(), "too deep to be recorded");
        assert!(store.covering(&tmp.path().join("elsewhere")).is_empty());
        assert_eq!(store.load_covering(&videos, first.day).unwrap(), first);
    }

    #[test]
    fn series_tell_what_grew_inside_a_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let store = TrendStore::new(tmp.path().join("trend"));
        let root = tmp.path().join("drive");
        let mut first = Sample { root: root.clone(), ..sample("2026-12-01", drive(500, Some(300))) };
        first.folders.push(f(1, "Old", 40));
        let mut last = Sample { root: root.clone(), ..sample("2026-12-03", drive(800, None)) };
        last.folders.push(Folder { ended: true, ..f(1, "Old", 0) });
        store.save(&first).unwrap();
        store.save(&Sample { root: root.clone(), ..sample("2026-12-02", drive(600, Some(300))) }).unwrap();
        store.save(&last).unwrap();

        let users = root.join("Users");
        let points = store.series(&users, day("2026-12-02"));
        assert_eq!(points.iter().map(|p| (p.day, p.size)).collect::<Vec<_>>(), [(day("2026-12-02"), 700), (day("2026-12-03"), 900)]);
        let all = store.series(&users, day("2026-11-01"));
        let got = deltas(&all);
        assert_eq!(got[0], Delta { name: "me".into(), then: Some(600), now: Some(900), gone: false });
        assert_eq!(got[1], Delta { name: "Old".into(), then: Some(40), now: Some(0), gone: true });

        let rows = recent(&all);
        assert_eq!(rows.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(), ["me"], "what went is left out");
        assert_eq!(rows[0].sizes, [Some(600), Some(700), Some(900)]);
        assert_eq!(rows[0].days, ["2026-12-01", "2026-12-02", "2026-12-03"]);
        assert_eq!(rows[0].week, None, "no record a week before");
        let mut weekly = all.clone();
        weekly[0].day = day("2026-11-20");
        assert_eq!(recent(&weekly)[0].week, Some(300));
        assert_eq!(recent(&weekly[1..])[0].week, None);

        // Temp was last recorded the second day, and so stays as it was then.
        assert!(deltas(&store.series(&root, day("2026-11-01"))).iter().all(|d| d.name != "Temp"));

        let deep = users.join("me").join("Videos").join("2024");
        assert_eq!(store.nearest(&deep), Some(users.join("me").join("Videos")));
        assert!(store.series(&deep, day("2026-11-01")).is_empty());
    }

    #[test]
    fn free_space_going_fast_is_told_once_a_week_with_its_cause() {
        const GB: u64 = 1 << 30;
        let at = |day_text: &str, videos: u64, free: u64| {
            let folders = vec![f(0, "", 300 * GB + videos), f(0, "Users", 100 * GB + videos), f(1, "me", 100 * GB + videos), f(2, "Videos", videos), f(0, "Windows", 200 * GB)];
            Sample { total: Some(1000 * GB), free: Some(free), ..sample(day_text, folders) }
        };
        let before = at("2026-11-24", 10 * GB, 300 * GB);
        assert_eq!(alert(&before, &at("2026-12-01", 15 * GB, 295 * GB)), None, "under 10 GB and 5%");
        let got = alert(&before, &at("2026-12-01", 70 * GB, 240 * GB)).unwrap();
        assert_eq!((got.lost, got.since.as_str()), (60 * GB, "2026-11-24"));
        assert_eq!(got.cause, Some(Path::new("C:\\").join("Users").join("me").join("Videos")));
        // Falling under a tenth tells even when little was lost.
        let low = alert(&at("2026-11-24", 10 * GB, 105 * GB), &at("2026-12-01", 12 * GB, 99 * GB)).unwrap();
        assert_eq!(low.cause, Some(Path::new("C:\\").join("Users").join("me").join("Videos")));
        assert_eq!(alert(&at("2026-11-24", 10 * GB, 99 * GB), &at("2026-12-01", 12 * GB, 97 * GB)), None, "already low");

        let tmp = tempfile::tempdir().unwrap();
        let store = TrendStore::new(tmp.path().join("trend"));
        store.save(&before).unwrap();
        let soon = at("2026-11-28", 70 * GB, 240 * GB);
        store.save(&soon).unwrap();
        assert_eq!(store.alert_for(&soon), None, "not a week yet");
        let now = at("2026-12-01", 70 * GB, 240 * GB);
        store.save(&now).unwrap();
        assert!(store.alert_for(&now).is_some());
        let next = at("2026-12-03", 90 * GB, 220 * GB);
        assert_eq!(store.alert_for(&next), None, "once a week");
        assert!(store.alert_for(&at("2026-12-08", 120 * GB, 190 * GB)).is_some());
    }

    #[test]
    fn growth_is_told_where_it_happened() {
        const GB: u64 = 1 << 30;
        let at = |day_text: &str, videos: u64, games: u64| {
            let folders = vec![
                f(0, "", 300 * GB + videos + games),
                f(0, "Users", 100 * GB + videos),
                f(1, "me", 100 * GB + videos),
                f(2, "Videos", videos),
                f(0, "Games", games),
                f(4, "A", games / 3),
                f(4, "B", games / 3),
                f(4, "C", games / 3),
                f(0, "Windows", 200 * GB),
            ];
            sample(day_text, folders)
        };
        let before = at("2026-11-24", 10 * GB, 20 * GB);
        let now = at("2026-12-01", 25 * GB, 26 * GB);
        let got = grown(&before, &now, GB);
        let c = Path::new("C:\\");
        assert_eq!(
            got,
            [
                Grown { path: c.join("Users").join("me").join("Videos"), size: 25 * GB, grew: 15 * GB },
                Grown { path: c.join("Games"), size: 26 * GB, grew: 6 * GB },
            ],
            "no folder in Games holds half of what it grew"
        );
        assert!(grown(&before, &now, 20 * GB).is_empty());

        let tmp = tempfile::tempdir().unwrap();
        let store = TrendStore::new(tmp.path().join("trend"));
        store.save(&before).unwrap();
        store.save(&at("2026-11-28", 20 * GB, 20 * GB)).unwrap();
        assert!(store.last_week(c).is_none(), "not a week apart yet");
        store.save(&now).unwrap();
        let (then, last) = store.last_week(c).unwrap();
        assert_eq!((then.day, last.day), (day("2026-11-24"), day("2026-12-01")));
    }

    #[test]
    fn paths_are_put_back_together() {
        let s = sample("2026-12-01", drive(500, None));
        assert_eq!(s.path(3), Path::new("C:\\").join("Users").join("me").join("Videos"));
        assert_eq!(s.path(0), Path::new("C:\\"));
    }
}
