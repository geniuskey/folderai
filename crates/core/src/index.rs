//! An always-on index of the names on every fixed local drive, so that a
//! search there answers at once instead of reading the disk.
//!
//! Each drive is read in full in the background, then kept current from its
//! change notifications. A saved copy answers from the start, until the new
//! reading replaces it; copies are saved again while the index changes.

use crate::listing::{Hit, Shown};
use crate::scan::Kind;
use crate::search::lower;
use crate::trend::Folder;
use crate::watch::{TreeChange, TreeWatcher};
use crate::{lock, paths, platform};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError, RwLock, RwLockReadGuard, Weak};
use std::time::{Duration, Instant};

mod table;
use table::{kept_time, lower_in, Found, Table, NO_TIME, ROOT};

/// Quiet time after a change before it is taken in.
const SETTLE: Duration = Duration::from_millis(500);
/// Changes that keep coming are taken in at least this often.
const MOST: Duration = Duration::from_secs(3);
/// A changed index is saved at most this often.
const SAVE_EVERY: Duration = Duration::from_secs(5 * 60);
/// After the app starts, how long drives with a saved copy wait before they
/// are read again, so that starting up has the disk and processors.
const QUIET_START: Duration = Duration::from_secs(20);
/// Held while a drive is read in full.
static READING: Mutex<()> = Mutex::new(());
/// More changed items than this at once are read again from the root.
const MANY: usize = 100_000;
/// Removed items kept before the table is packed again.
const TOMBSTONES: usize = 50_000;

const ATTR_HIDDEN: u32 = 0x2;
const ATTR_SYSTEM: u32 = 0x4;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum DriveState {
    /// Reading the saved copy.
    Loading,
    /// Reading the drive; a saved copy may answer meanwhile.
    Building,
    Ready,
    Failed,
    /// Left out by the user.
    Off,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DriveStatus {
    pub root: String,
    pub state: DriveState,
    pub entries: u64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexStatus {
    pub enabled: bool,
    pub drives: Vec<DriveStatus>,
}

pub struct Index {
    dir: PathBuf,
    /// Folders indexed in place of the fixed drives.
    roots: Option<Vec<PathBuf>>,
    drives: Mutex<Vec<Arc<Drive>>>,
    /// Drives that would be indexed but are left out.
    off: Mutex<Vec<PathBuf>>,
    exclude: Mutex<Exclude>,
    enabled: AtomicBool,
    /// Until when drives wait before they are read again.
    quiet: Option<Instant>,
}

/// What the index leaves out.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Exclude {
    /// Drives, or indexed folders, not indexed at all.
    roots: Vec<PathBuf>,
    /// Folders whose contents are left out, by full path.
    paths: Vec<PathBuf>,
    /// Names of folders whose contents are left out wherever they are.
    names: Vec<String>,
}

impl Exclude {
    /// Each folder is a full path, or else a name that counts anywhere.
    pub fn new(roots: Vec<PathBuf>, folders: &[String]) -> Self {
        let (mut paths, mut names) = (Vec::new(), Vec::new());
        for f in folders.iter().map(|f| f.trim()).filter(|f| !f.is_empty()) {
            if f.contains(['\\', '/', ':']) {
                paths.push(PathBuf::from(f));
            } else {
                names.push(lower(f));
            }
        }
        Self { roots, paths, names }
    }

    /// The same for the same rules, whatever their order or case.
    pub fn fingerprint(&self) -> u64 {
        let mut rules: Vec<String> = self.roots.iter().chain(&self.paths).map(|p| format!("p{}", lower(&p.to_string_lossy()))).collect();
        rules.extend(self.names.iter().map(|n| format!("n{n}")));
        rules.sort();
        rules.dedup();
        let hash = Sha256::digest(rules.join("\n").as_bytes());
        u64::from_le_bytes(hash[..8].try_into().expect("eight bytes"))
    }

    fn skips_root(&self, root: &Path) -> bool {
        self.roots.iter().any(|r| same_path(r, root))
    }

    /// The rules that matter below `root`.
    fn below(&self, root: &Path) -> Self {
        let paths = self.paths.iter().filter(|p| paths::is_within(p, root)).cloned().collect();
        Self { roots: Vec::new(), paths, names: self.names.clone() }
    }

    /// Whether what is inside this folder is left out.
    pub(crate) fn skips(&self, folder: &Path) -> bool {
        folder.file_name().and_then(|n| n.to_str()).is_some_and(|n| self.names.contains(&lower(n)))
            || self.paths.iter().any(|p| paths::is_within(folder, p))
    }

    /// Whether the index leaves `path` out, or what is inside it: it is on a
    /// drive left out, or is or lies in a folder whose contents are left out.
    pub fn leaves_out(&self, path: &Path) -> bool {
        self.roots.iter().any(|r| paths::is_within(path, r)) || path.ancestors().any(|a| self.skips(a))
    }

    /// Whether `path` lies inside a folder below `root` whose contents are
    /// left out. The folder itself is still indexed.
    fn hides(&self, path: &Path, root: &Path) -> bool {
        path.ancestors()
            .skip(1)
            .take_while(|a| paths::is_within(a, root) && !paths::is_within(root, a))
            .any(|a| self.skips(a))
    }

    /// Leaves the contents of the item at `path` out if it is excluded.
    fn close(&self, path: &Path, f: &mut Found) {
        if descends(f) && self.skips(path) {
            f.descend = false;
        }
    }

    /// Leaves the contents of excluded folders in `dir` out.
    fn shut(&self, dir: &Path, mut found: Vec<Found>) -> Vec<Found> {
        if self.paths.is_empty() && self.names.is_empty() {
            return found;
        }
        for f in found.iter_mut().filter(|f| descends(f)) {
            self.close(&dir.join(&f.name), f);
        }
        found
    }
}

fn same_path(a: &Path, b: &Path) -> bool {
    paths::is_within(a, b) && paths::is_within(b, a)
}

impl Drop for Index {
    fn drop(&mut self) {
        for d in lock(&self.drives).drain(..) {
            d.close();
        }
    }
}

impl Index {
    /// Nothing is read until enabled. `dir` holds the saved copies, which are
    /// searched at once but read again only once the app has had time to start.
    pub fn new(dir: PathBuf) -> Arc<Index> {
        Self::with(dir, None, Some(Instant::now() + QUIET_START))
    }

    /// Indexes the given folders instead of the fixed drives. Each must be on
    /// a fixed local drive, where changes can be followed.
    pub fn for_roots(dir: PathBuf, roots: Vec<PathBuf>) -> Arc<Index> {
        Self::with(dir, Some(roots), None)
    }

    fn with(dir: PathBuf, roots: Option<Vec<PathBuf>>, quiet: Option<Instant>) -> Arc<Index> {
        let (drives, off, exclude) = (Mutex::default(), Mutex::default(), Mutex::default());
        Arc::new(Self { dir, roots, drives, off, exclude, enabled: AtomicBool::new(false), quiet })
    }

    /// Takes effect at the next `set_enabled(true)`, which reads drives
    /// whose rules changed again from the start.
    pub fn set_exclude(&self, exclude: Exclude) {
        *lock(&self.exclude) = exclude;
    }

    /// A drive, or indexed folder, that the user left out.
    pub fn skips(&self, root: &Path) -> bool {
        lock(&self.off).iter().any(|r| same_path(r, root))
    }

    /// On: loads saved copies at once (searchable immediately), then reads
    /// every fixed local drive again in the background and follows changes.
    /// Off: stops and frees the memory, keeping the saved copies. Turning it
    /// on again also picks up drives that were added, removed or had failed.
    pub fn set_enabled(self: &Arc<Self>, on: bool) {
        let mut drives = lock(&self.drives);
        self.enabled.store(on, Ordering::SeqCst);
        if !on {
            for d in drives.drain(..) {
                d.close();
            }
            lock(&self.off).clear();
            return;
        }
        let exclude = lock(&self.exclude).clone();
        let (off, wanted): (Vec<_>, Vec<_>) =
            self.roots.clone().unwrap_or_else(sys::fixed_drives).into_iter().partition(|r| exclude.skips_root(r));
        *lock(&self.off) = off;
        drives.retain(|d| {
            let keep = wanted.contains(&d.root) && d.state() != DriveState::Failed && d.exclude == exclude.below(&d.root);
            if !keep {
                d.close();
            }
            keep
        });
        for root in wanted {
            if !drives.iter().any(|d| d.root == root) {
                let rules = exclude.below(&root);
                drives.extend(Drive::start(root, &self.dir, rules, self.quiet));
            }
        }
    }

    pub fn status(&self) -> IndexStatus {
        let drives = lock(&self.drives);
        IndexStatus {
            enabled: self.enabled.load(Ordering::SeqCst),
            drives: drives
                .iter()
                .map(|d| DriveStatus {
                    root: d.root.to_string_lossy().into_owned(),
                    state: d.state(),
                    entries: d.read().as_ref().map_or(d.progress.load(Ordering::Relaxed), |t| t.live() as u64),
                })
                .chain(lock(&self.off).iter().map(|r| DriveStatus {
                    root: r.to_string_lossy().into_owned(),
                    state: DriveState::Off,
                    entries: 0,
                }))
                .collect(),
        }
    }

    /// Drives, or indexed folders, read in full and kept current now.
    pub fn ready(&self) -> Vec<PathBuf> {
        lock(&self.drives).iter().filter(|d| d.state() == DriveState::Ready).map(|d| d.root.clone()).collect()
    }

    /// The folders at most `depth` below a ready root with what is inside
    /// them, and a fingerprint of the rules that left contents out.
    pub fn totals(&self, root: &Path, depth: u8) -> Option<(Vec<Folder>, u64)> {
        let drive = lock(&self.drives).iter().find(|d| same_path(&d.root, root)).cloned()?;
        if drive.state() != DriveState::Ready {
            return None;
        }
        let table = drive.read();
        Some((table.as_ref()?.totals(depth), drive.exclude.fingerprint()))
    }

    /// Every root lies on a drive whose index can answer now, loaded from
    /// disk or read, and is a folder whose contents it holds.
    pub fn covers(&self, roots: &[PathBuf]) -> bool {
        let drives = lock(&self.drives).clone();
        roots.iter().all(|root| {
            owner(&drives, root).is_some_and(|d| {
                let table = d.read();
                table.as_ref().is_some_and(|t| t.locate(root).is_some_and(|id| t.is_whole_dir(id)))
            })
        })
    }

    /// Visits the items below `roots` (only what is directly inside them
    /// unless `subfolders`; never the roots themselves) on several threads,
    /// stopping early once `stop` is set. `visit` returns true to keep an
    /// item. Returns at most `limit` hits, and whether there were more.
    pub fn find(
        &self,
        roots: &[PathBuf],
        subfolders: bool,
        stop: &AtomicBool,
        limit: usize,
        visit: impl Fn(&Entry<'_>) -> bool + Sync,
    ) -> (Vec<Hit>, bool) {
        let drives = lock(&self.drives).clone();
        let found = Shared { count: AtomicUsize::new(0), full: AtomicBool::new(false), limit, stop };
        let mut hits = Vec::new();
        for d in &drives {
            let mine: Vec<&PathBuf> =
                roots.iter().filter(|r| owner(&drives, r).is_some_and(|o| Arc::ptr_eq(o, d))).collect();
            let table = d.read();
            let Some(t) = table.as_ref() else { continue };
            let ids: Vec<u32> =
                mine.iter().filter_map(|r| t.locate(r)).filter(|id| t.is_whole_dir(*id)).collect();
            if !ids.is_empty() {
                hits.extend(search(t, &ids, subfolders, &found, &visit));
            }
        }
        (hits, found.full.load(Ordering::Relaxed))
    }
}

/// What all threads of one `find` share.
struct Shared<'a> {
    count: AtomicUsize,
    full: AtomicBool,
    limit: usize,
    stop: &'a AtomicBool,
}

fn search(
    t: &Table,
    roots: &[u32],
    subfolders: bool,
    found: &Shared,
    visit: &(impl Fn(&Entry<'_>) -> bool + Sync),
) -> Vec<Hit> {
    let n = t.len();
    let everything = subfolders && roots.contains(&ROOT);
    let mut inside = vec![false; if everything { 0 } else { n }];
    if !everything {
        for r in roots {
            inside[*r as usize] = true;
        }
        if subfolders {
            // Parents come before what is inside them.
            for (ids, up) in t.runs(0..n) {
                if inside[up as usize] {
                    inside[ids.start.max(1)..ids.end].fill(true);
                }
            }
        }
    }
    let inside = &inside;
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(1, 16);
    let part = (n - 1).div_ceil(threads).max(4096);
    std::thread::scope(|s| {
        let parts: Vec<_> = (1..n)
            .step_by(part)
            .map(|start| {
                let end = (start + part).min(n);
                s.spawn(move || {
                    let (mut hits, mut buf) = (Vec::new(), String::new());
                    let ended = || found.stop.load(Ordering::Relaxed) || found.full.load(Ordering::Relaxed);
                    let mut seen = 0usize;
                    // Runs outside the chosen folders are passed over whole.
                    'runs: for (ids, up) in t.runs(start..end) {
                        if !everything && !inside[up as usize] {
                            continue;
                        }
                        for id in ids.start as u32..ids.end as u32 {
                            if seen.is_multiple_of(4096) && ended() {
                                break 'runs;
                            }
                            seen += 1;
                            if t.is_dead(id) {
                                continue;
                            }
                            let name = t.name(id);
                            let lower = if t.is_lower(id) { name } else { lower_in(name, &mut buf) };
                            if !visit(&Entry { table: t, id, name, lower }) {
                                continue;
                            }
                            if found.count.fetch_add(1, Ordering::Relaxed) >= found.limit {
                                found.full.store(true, Ordering::Relaxed);
                                break 'runs;
                            }
                            hits.push(Hit { path: t.path(id), kind: t.kind(id), order: 0 });
                        }
                    }
                    hits
                })
            })
            .collect();
        parts.into_iter().flat_map(|p| p.join().expect("visiting an entry does not panic")).collect()
    })
}

/// Roots of the local hard drives that the index reads, before any are left out.
pub fn fixed_drives() -> Vec<PathBuf> {
    sys::fixed_drives()
}

/// The drive, or indexed folder, that holds `path`.
fn owner<'a>(drives: &'a [Arc<Drive>], path: &Path) -> Option<&'a Arc<Drive>> {
    drives.iter().filter(|d| paths::is_within(path, &d.root)).max_by_key(|d| d.root.components().count())
}

/// An indexed item, as `Index::find` shows it.
pub struct Entry<'a> {
    table: &'a Table,
    id: u32,
    name: &'a str,
    lower: &'a str,
}

impl<'a> Entry<'a> {
    /// As written on disk.
    pub fn name(&self) -> &'a str {
        self.name
    }

    /// `search::lower` of the name.
    pub fn lower(&self) -> &'a str {
        self.lower
    }

    pub fn kind(&self) -> Kind {
        self.table.kind(self.id)
    }

    /// Files only.
    pub fn size(&self) -> Option<u64> {
        (self.kind() == Kind::File).then(|| self.table.size(self.id))
    }

    pub fn modified_ms(&self) -> Option<i64> {
        Some(self.table.modified(self.id)).filter(|t| *t != NO_TIME)
    }

    pub fn created_ms(&self) -> Option<i64> {
        Some(self.table.created(self.id)).filter(|t| *t != NO_TIME)
    }

    /// Windows' `FILE_ATTRIBUTE_*` bits; elsewhere only hidden and folder.
    pub fn attributes(&self) -> u32 {
        self.table.attributes(self.id)
    }

    /// Put together from the names of the folders above; costs more.
    pub fn path(&self) -> PathBuf {
        self.table.path(self.id)
    }

    /// Whether a listing with these options would show the item.
    pub fn shown(&self, shown: Shown) -> bool {
        let a = self.attributes();
        a & ATTR_HIDDEN == 0 || (shown.hidden && (shown.system || a & ATTR_SYSTEM == 0))
    }
}

#[derive(Default)]
struct Changes {
    paths: HashSet<PathBuf>,
    overflow: bool,
    first: Option<Instant>,
    last: Option<Instant>,
}

enum Next {
    Stop,
    Overflow,
    Paths(Vec<PathBuf>),
    Idle,
}

/// One indexed drive and the thread that keeps it current.
struct Drive {
    root: PathBuf,
    file: PathBuf,
    /// The index's own folder, whose changes are not followed.
    own: PathBuf,
    table: RwLock<Option<Table>>,
    state: AtomicU8,
    /// Items read so far while there is no table yet.
    progress: AtomicU64,
    stop: AtomicBool,
    changes: Mutex<Changes>,
    wake: Condvar,
    watcher: OnceLock<TreeWatcher>,
    exclude: Exclude,
    quiet: Option<Instant>,
}

impl Drive {
    /// `None` where changes cannot be followed.
    fn start(root: PathBuf, dir: &Path, exclude: Exclude, quiet: Option<Instant>) -> Option<Arc<Self>> {
        let text = root.to_string_lossy().trim_end_matches(['\\', '/']).to_lowercase();
        let key: String = Sha256::digest(text.as_bytes())[..12].iter().map(|b| format!("{b:02x}")).collect();
        let drive = Arc::new(Self {
            file: dir.join(format!("{key}.idx")),
            own: dir.to_path_buf(),
            root,
            table: RwLock::new(None),
            state: AtomicU8::new(DriveState::Loading as u8),
            progress: AtomicU64::new(0),
            stop: AtomicBool::new(false),
            changes: Mutex::default(),
            wake: Condvar::new(),
            watcher: OnceLock::new(),
            exclude,
            quiet,
        });
        let sink: Weak<Self> = Arc::downgrade(&drive);
        let watcher = TreeWatcher::new(&drive.root, move |change| {
            if let Some(d) = sink.upgrade() {
                d.add(change);
            }
        })?;
        let _ = drive.watcher.set(watcher);
        let keep = Arc::clone(&drive);
        let name = format!("index-{}", paths::display_name(&drive.root).trim_end_matches(['\\', ':']));
        std::thread::Builder::new().name(name).spawn(move || keep.follow()).ok()?;
        Some(drive)
    }

    fn close(&self) {
        self.stop.store(true, Ordering::SeqCst);
        let _guard = lock(&self.changes);
        self.wake.notify_all();
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    fn state(&self) -> DriveState {
        match self.state.load(Ordering::SeqCst) {
            0 => DriveState::Loading,
            1 => DriveState::Building,
            2 => DriveState::Ready,
            _ => DriveState::Failed,
        }
    }

    fn set_state(&self, s: DriveState) {
        self.state.store(s as u8, Ordering::SeqCst);
    }

    fn read(&self) -> RwLockReadGuard<'_, Option<Table>> {
        self.table.read().unwrap_or_else(PoisonError::into_inner)
    }

    fn replace(&self, table: Option<Table>) {
        *self.table.write().unwrap_or_else(PoisonError::into_inner) = table;
    }

    fn add(&self, change: TreeChange) {
        let mut c = lock(&self.changes);
        match change {
            TreeChange::Overflow => c.overflow = true,
            TreeChange::Paths(items) => {
                let before = c.paths.len();
                c.paths.extend(items.into_iter().filter(|p| {
                    !paths::is_within(p, &self.own)
                        && !p.file_name().is_some_and(crate::ops::is_own_temp)
                        && !self.exclude.hides(p, &self.root)
                }));
                if c.paths.len() == before {
                    return;
                }
                if c.paths.len() > MANY {
                    c.overflow = true;
                    c.paths.clear();
                }
            }
        }
        let now = Instant::now();
        c.first.get_or_insert(now);
        c.last = Some(now);
        self.wake.notify_all();
    }

    /// Waits until changes have settled, or for a while without any.
    fn next(&self) -> Next {
        let mut c = lock(&self.changes);
        let until = Instant::now() + Duration::from_secs(1);
        loop {
            if self.stopped() {
                return Next::Stop;
            }
            let now = Instant::now();
            let due = match (c.first, c.last) {
                (Some(first), Some(last)) => (last + SETTLE).min(first + MOST),
                _ => until,
            };
            if due <= now {
                let taken = std::mem::take(&mut *c);
                return match (taken.overflow, taken.paths.is_empty()) {
                    (true, _) => Next::Overflow,
                    (false, true) => Next::Idle,
                    (false, false) => Next::Paths(taken.paths.into_iter().collect()),
                };
            }
            c = self.wake.wait_timeout(c, due - now).unwrap_or_else(PoisonError::into_inner).0;
        }
    }

    fn follow(&self) {
        // Saved copies are read and written while the app starts, which must not wait for them.
        sys::background();
        platform::no_disk_prompts();
        let saved = std::fs::File::open(&self.file).ok();
        if let Some(mut t) = saved.and_then(|f| Table::decode_from(std::io::BufReader::with_capacity(1 << 16, f))) {
            if paths::same_name(t.root.as_os_str(), self.root.as_os_str()) {
                // The drive as asked for, which may be spelled differently.
                t.root.clone_from(&self.root);
                self.replace(Some(t));
            }
        }
        if self.read().is_some() {
            self.set_state(DriveState::Building);
            if let Some(left) = self.quiet.and_then(|until| until.checked_duration_since(Instant::now())) {
                let c = lock(&self.changes);
                drop(self.wake.wait_timeout_while(c, left, |_| !self.stopped()));
            }
        }
        loop {
            self.set_state(DriveState::Building);
            // What changes from here on is seen by the reading itself.
            *lock(&self.changes) = Changes::default();
            // A table at hand is brought up to date in place; only a first
            // reading builds one, a drive at a time.
            let one = lock(&READING);
            let refreshed = self.read().as_ref().map(|t| refresh(t, &self.exclude, &self.stop));
            let changed = match refreshed {
                Some(Some(ops)) => {
                    let any = !ops.is_empty();
                    self.take(ops);
                    Some(any)
                }
                Some(None) => None,
                None => build(Table::new(self.root.clone()), &self.exclude, &self.stop, &self.progress).map(|table| {
                    self.replace(Some(table));
                    true
                }),
            };
            drop(one);
            let Some(changed) = changed else {
                if !self.stopped() {
                    self.replace(None);
                    self.set_state(DriveState::Failed);
                }
                return;
            };
            self.set_state(DriveState::Ready);
            // The saved copy is still the drive as it is.
            if changed {
                self.save();
            }
            let (mut saved, mut unsaved) = (Instant::now(), false);
            loop {
                match self.next() {
                    Next::Stop => {
                        if unsaved {
                            self.save();
                        }
                        return;
                    }
                    Next::Overflow => break,
                    Next::Paths(changed) => {
                        self.apply(changed);
                        unsaved = true;
                    }
                    Next::Idle => {}
                }
                if unsaved && saved.elapsed() >= SAVE_EVERY {
                    self.save();
                    (saved, unsaved) = (Instant::now(), false);
                }
            }
        }
    }

    /// Writes a copy next to the old one, then puts it in its place.
    fn save(&self) {
        let table = self.read();
        let Some(table) = table.as_ref() else { return };
        let tmp = self.file.with_extension("tmp");
        let written = std::fs::create_dir_all(&self.own).and_then(|()| {
            let f = std::fs::File::create(&tmp)?;
            let f = table.encode_to(std::io::BufWriter::with_capacity(1 << 16, f))?;
            f.into_inner().map_err(std::io::IntoInnerError::into_error)?.sync_all()
        });
        if written.and_then(|()| std::fs::rename(&tmp, &self.file)).is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
    }

    /// Reads the changed items again and takes them in under a brief lock.
    /// This thread is the only one that changes the table.
    fn apply(&self, changed: Vec<PathBuf>) {
        let ops = match self.read().as_ref() {
            Some(t) => plan(t, changed, &self.exclude, &self.stop),
            None => return,
        };
        if ops.is_empty() {
            return;
        }
        self.take(ops);
    }

    /// Takes in changes under a brief lock, then packs the table if they
    /// left too many tombstones.
    fn take(&self, ops: Vec<Op>) {
        let mut guard = self.table.write().unwrap_or_else(PoisonError::into_inner);
        let Some(t) = guard.as_mut() else { return };
        take_in(t, ops);
        drop(guard);
        let packed = self.read().as_ref().filter(|t| t.dead() > TOMBSTONES.max(t.live() / 4)).map(Table::compacted);
        if packed.is_some() {
            self.replace(packed);
        }
    }
}

enum Op {
    Update(u32, Found),
    Remove(u32),
    /// Items with the position of their folder among them; the first is
    /// inside the given folder.
    Add(u32, Vec<(usize, Found)>),
}

fn take_in(t: &mut Table, ops: Vec<Op>) {
    for op in ops {
        match op {
            Op::Update(id, found) => t.update(id, &found),
            Op::Remove(id) => t.remove(id),
            Op::Add(parent, items) => {
                let mut ids: Vec<u32> = Vec::with_capacity(items.len());
                for (up, found) in items {
                    let at = ids.get(up).copied().unwrap_or(parent);
                    ids.push(t.push(at, &found));
                }
            }
        }
    }
}

/// What the changed items mean for the table. Folders nearer the root come
/// first; a folder added or removed as a whole covers everything inside it.
fn plan(t: &Table, changed: Vec<PathBuf>, ex: &Exclude, stop: &AtomicBool) -> Vec<Op> {
    let mut names = Lookup { t, large: HashMap::new() };
    let work: HashSet<(PathBuf, bool)> = changed.into_iter().map(|p| spelled(t, p)).collect();
    let mut work = crowded(&mut names, work.into_iter().collect());
    work.sort_by_cached_key(|(p, folder)| (p.components().count(), *folder));
    let mut p = Planner { t, ex, stop, names, whole: HashSet::new(), ops: Vec::new() };
    for (path, folder) in work {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let key = fold(&path);
        if p.covered(&key) {
            continue;
        }
        if let Some(dir) = folder.then(|| p.names.locate(&path)).flatten().filter(|id| t.is_whole_dir(*id)) {
            p.reread(dir, &path);
        } else {
            p.item(&path, key);
        }
    }
    p.ops
}

/// More changed items than this in one folder, and more than a small share
/// of what it holds, are taken in by reading the folder once instead.
const CROWD: usize = 256;

/// The changed items with crowded folders marked to be read again in place
/// of the items in them.
fn crowded(names: &mut Lookup<'_>, mut work: Vec<(PathBuf, bool)>) -> Vec<(PathBuf, bool)> {
    let mut per: HashMap<&Path, usize> = HashMap::new();
    for up in work.iter().filter(|(_, folder)| !folder).filter_map(|(p, _)| p.parent()) {
        *per.entry(up).or_default() += 1;
    }
    let busy: HashSet<PathBuf> = per
        .into_iter()
        .filter(|(up, n)| *n > CROWD && names.locate(up).is_some_and(|id| names.t.held(id) <= n * 64))
        .map(|(up, _)| up.to_path_buf())
        .collect();
    if busy.is_empty() {
        return work;
    }
    work.retain(|(p, folder)| *folder || !p.parent().is_some_and(|up| busy.contains(up)));
    work.extend(busy.into_iter().map(|up| (up, true)));
    work
}

/// `path` in lowercase with one kind of separator, for comparing.
fn fold(path: &Path) -> String {
    let key = lower(&path.to_string_lossy());
    if cfg!(windows) && key.contains('/') { key.replace('/', "\\") } else { key }
}

/// Whether a name may be a short 8.3 alias, such as `PROGRA~1`.
fn short(name: &std::ffi::OsStr) -> bool {
    cfg!(windows) && name.len() <= 12 && name.as_encoded_bytes().windows(2).any(|w| w[0] == b'~' && w[1].is_ascii_digit())
}

/// The changed item with any short 8.3 names in its path spelled in full,
/// as the table has them; change notices may use either. When the item is
/// no longer there to spell out, the deepest folder above it that is comes
/// instead, marked to be read again.
fn spelled(t: &Table, path: PathBuf) -> (PathBuf, bool) {
    let below = t.root.components().count();
    if !path.components().skip(below).any(|c| short(c.as_os_str())) || !paths::is_within(&path, &t.root) {
        return (path, false);
    }
    let parts: Vec<_> = path.components().collect();
    for (up, at) in path.ancestors().enumerate().take_while(|(up, _)| parts.len() - up >= below) {
        let Some(long) = platform::long_path(at) else { continue };
        let mut out = t.root.clone();
        out.extend(long.components().skip(below));
        let rest = &parts[parts.len() - up..];
        if rest.iter().any(|c| short(c.as_os_str())) {
            return (out, true);
        }
        out.extend(rest);
        return (out, false);
    }
    (path, false)
}

/// Folders holding more items than this have their names gathered once for
/// a batch of changes instead of looked through for each.
const LARGE: usize = 64;

/// Finds items in the table for one batch of changes.
struct Lookup<'a> {
    t: &'a Table,
    large: HashMap<u32, HashMap<Cow<'a, str>, u32>>,
}

impl<'a> Lookup<'a> {
    fn child(&mut self, dir: u32, low: &str) -> Option<u32> {
        let t = self.t;
        if t.held(dir) <= LARGE {
            return t.child(dir, low);
        }
        let names = self.large.entry(dir).or_insert_with(|| {
            let mut names = HashMap::new();
            for c in t.children(dir) {
                names.entry(t.lower(c)).or_insert(c);
            }
            names
        });
        names.get(low).copied()
    }

    fn locate(&mut self, path: &Path) -> Option<u32> {
        if !paths::is_within(path, &self.t.root) {
            return None;
        }
        path.components()
            .skip(self.t.root.components().count())
            .try_fold(ROOT, |at, part| self.child(at, &lower(part.as_os_str().to_str()?)))
    }
}

struct Planner<'a> {
    t: &'a Table,
    ex: &'a Exclude,
    stop: &'a AtomicBool,
    names: Lookup<'a>,
    /// `fold`ed paths of items added or removed with everything inside.
    whole: HashSet<String>,
    ops: Vec<Op>,
}

impl Planner<'_> {
    fn covered(&self, key: &str) -> bool {
        !self.whole.is_empty()
            && (self.whole.contains(key)
                || key.match_indices(std::path::MAIN_SEPARATOR).any(|(i, _)| self.whole.contains(&key[..i])))
    }

    fn item(&mut self, path: &Path, key: String) {
        let (Some(up), Some(name)) = (path.parent(), path.file_name().and_then(|n| n.to_str())) else { return };
        let Some(parent) = self.names.locate(up).filter(|id| self.t.is_whole_dir(*id)) else { return };
        let existing = self.names.child(parent, &lower(name));
        let Ok(now) = sys::stat(path) else { return };
        self.judge(parent, existing, now, path, key);
    }

    /// Takes in what a folder holds now, item by item.
    fn reread(&mut self, dir: u32, path: &Path) {
        let t = self.t;
        let Some(found) = sys::read_dir(path) else { return };
        let mut left: HashMap<Cow<'_, str>, u32> = t.children(dir).map(|c| (t.lower(c), c)).collect();
        for f in found {
            let existing = left.remove(lower(&f.name).as_str());
            let at = path.join(&f.name);
            let key = fold(&at);
            if !self.covered(&key) {
                self.judge(dir, existing, Some(f), &at, key);
            }
        }
        for id in left.into_values() {
            let at = path.join(t.name(id));
            let key = fold(&at);
            if !self.covered(&key) {
                self.judge(dir, Some(id), None, &at, key);
            }
        }
    }

    /// Like `reread`, for a whole tree read again: returns the folders that
    /// are still there and still indexed, to be read again in turn.
    fn again(&mut self, dir: u32, path: &Path) -> Vec<(u32, PathBuf)> {
        let t = self.t;
        let found = sys::read_dir(path).unwrap_or_default();
        let mut left: HashMap<Cow<'_, str>, u32> = t.children(dir).map(|c| (t.lower(c), c)).collect();
        let mut deeper = Vec::new();
        for f in found {
            let existing = left.remove(lower(&f.name).as_str());
            let at = path.join(&f.name);
            let before = self.ops.len();
            self.judge(dir, existing, Some(f), &at, String::new());
            let stays = self.ops[before..].iter().all(|op| matches!(op, Op::Update(..)));
            if let Some(id) = existing.filter(|id| stays && t.is_whole_dir(*id)) {
                deeper.push((id, at));
            }
        }
        self.ops.extend(left.into_values().map(Op::Remove));
        deeper
    }

    fn judge(&mut self, parent: u32, existing: Option<u32>, now: Option<Found>, path: &Path, key: String) {
        let t = self.t;
        let now = now.map(|mut f| {
            self.ex.close(path, &mut f);
            f
        });
        match (existing, now) {
            (None, None) => {}
            (Some(id), None) => {
                self.ops.push(Op::Remove(id));
                self.whole.insert(key);
            }
            (Some(id), Some(f)) if same(t, id, &f) => {
                if !t.holds(id, &f) {
                    self.ops.push(Op::Update(id, f));
                }
            }
            (existing, Some(f)) => {
                self.ops.extend(existing.map(Op::Remove));
                self.ops.push(Op::Add(parent, subtree(path, f, self.ex, self.stop)));
                self.whole.insert(key);
            }
        }
    }
}

/// Whether the item read again is the one in the table, so that only what
/// is known about it changes. A folder created at another time, or with
/// another file id, has taken the place of the indexed one, by a rename or
/// a move, and holds other things; Windows carries creation times over to
/// files that replace others, but not to folders. Two folders made in the
/// same clock tick, or one copied with its times, differ only by file id.
fn same(t: &Table, id: u32, f: &Found) -> bool {
    let (was, now) = (t.created(id), kept_time(f.created, f.kind == Kind::Dir));
    let (was_id, now_id) = (t.file_id(id), f.id);
    t.kind(id) == f.kind
        && t.is_whole_dir(id) == descends(f)
        && (!descends(f)
            || (was == now || was == NO_TIME || now == NO_TIME) && (was_id == now_id || was_id == 0 || now_id == 0))
}

fn descends(f: &Found) -> bool {
    f.kind == Kind::Dir && f.descend
}

/// An added item and, for a folder, everything inside it.
fn subtree(path: &Path, top: Found, ex: &Exclude, stop: &AtomicBool) -> Vec<(usize, Found)> {
    let mut queue = std::collections::VecDeque::new();
    if descends(&top) {
        queue.push_back((0, path.to_path_buf()));
    }
    let mut items = vec![(usize::MAX, top)];
    while let Some((at, dir)) = queue.pop_front() {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        for f in ex.shut(&dir, sys::read_dir(&dir).unwrap_or_default()) {
            if descends(&f) {
                queue.push_back((items.len(), dir.join(&f.name)));
            }
            items.push((at, f));
        }
    }
    items
}

struct Queue {
    dirs: Vec<(u32, PathBuf)>,
    active: usize,
}

/// Reads everything below the root of the empty `table` on several
/// threads. `None` if the root cannot be read or `stop` is set.
fn build(table: Table, ex: &Exclude, stop: &AtomicBool, progress: &AtomicU64) -> Option<Table> {
    let root = table.root.clone();
    let first = sys::read_dir(&root)?;
    let table = Mutex::new(table);
    let take_in = |dir: u32, path: &Path, found: Vec<Found>| {
        let found = ex.shut(path, found);
        let ids: Vec<u32> = {
            let mut t = lock(&table);
            let ids = found.iter().map(|f| t.push(dir, f)).collect();
            progress.store(t.len() as u64, Ordering::Relaxed);
            ids
        };
        found.iter().zip(ids).filter(|(f, _)| descends(f)).map(|(f, id)| (id, path.join(&f.name))).collect()
    };
    let start = take_in(ROOT, &root, first);
    // In the background like any other reading: it takes no longer on an idle
    // computer, and does not slow down what the user, or a test, does meanwhile.
    crawl(start, stop, true, |dir, path| take_in(dir, path, sys::read_dir(path).unwrap_or_default()));
    progress.store(0, Ordering::Relaxed);
    if stop.load(Ordering::Relaxed) {
        return None;
    }
    let mut table = table.into_inner().unwrap_or_else(PoisonError::into_inner);
    table.shrink();
    Some(table)
}

/// What reading every folder again would change in the table, worked out
/// without a second copy of it. `None` when the drive cannot be read.
fn refresh(t: &Table, ex: &Exclude, stop: &AtomicBool) -> Option<Vec<Op>> {
    sys::read_dir(&t.root)?;
    let ops = Mutex::new(Vec::new());
    crawl(vec![(ROOT, t.root.clone())], stop, true, |dir, path| {
        let mut p = Planner { t, ex, stop, names: Lookup { t, large: HashMap::new() }, whole: HashSet::new(), ops: Vec::new() };
        let deeper = p.again(dir, path);
        lock(&ops).append(&mut p.ops);
        deeper
    });
    (!stop.load(Ordering::Relaxed)).then(|| ops.into_inner().unwrap_or_else(PoisonError::into_inner))
}

/// Reads folders on several threads, starting with `start`; `visit` reads
/// one and returns the folders inside it to read next. `quiet` lowers the
/// threads' priority, so that the disk stays free for what the user does.
fn crawl(start: Vec<(u32, PathBuf)>, stop: &AtomicBool, quiet: bool, visit: impl Fn(u32, &Path) -> Vec<(u32, PathBuf)> + Sync) {
    let queue = Mutex::new(Queue { dirs: start, active: 0 });
    let wake = Condvar::new();
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(2, 8);
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                if quiet {
                    sys::background();
                }
                platform::no_disk_prompts();
                loop {
                    let (dir, path) = {
                        let mut q = lock(&queue);
                        loop {
                            if stop.load(Ordering::Relaxed) || (q.dirs.is_empty() && q.active == 0) {
                                wake.notify_all();
                                return;
                            }
                            if let Some(d) = q.dirs.pop() {
                                q.active += 1;
                                break d;
                            }
                            let waited = wake.wait_timeout(q, Duration::from_millis(100));
                            q = waited.unwrap_or_else(PoisonError::into_inner).0;
                        }
                    };
                    let deeper = visit(dir, &path);
                    let mut q = lock(&queue);
                    q.dirs.extend(deeper);
                    q.active -= 1;
                    drop(q);
                    wake.notify_all();
                }
            });
        }
    });
}

/// Reading the disk. Windows gives everything needed with the listing, so
/// only a folder looked up on its own is opened, for its file id, and
/// nothing is downloaded.
#[cfg(windows)]
mod sys {
    use super::table::{id_digest, Found, NO_TIME};
    use crate::scan::sys::{file_id, with_ids};
    use crate::scan::Kind;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use std::path::{Path, PathBuf};
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, FILETIME, HANDLE};
    use windows::Win32::Storage::FileSystem::*;
    use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN};

    const DIRECTORY: u32 = 0x10;
    const REPARSE_POINT: u32 = 0x400;
    const RECALL: u32 = 0x0004_0000 | 0x0040_0000;
    /// Symbolic links, junctions and mount points.
    const NAME_SURROGATE: u32 = 0x2000_0000;
    const FIXED: u32 = 3;

    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain([0]).collect()
    }

    /// Lists `pattern`; `Ok(None)` when nothing matches.
    fn find(pattern: &Path, mut each: impl FnMut(&WIN32_FIND_DATAW)) -> std::io::Result<Option<()>> {
        let pattern = wide(pattern);
        let mut data = WIN32_FIND_DATAW::default();
        let first = unsafe {
            FindFirstFileExW(
                PCWSTR(pattern.as_ptr()),
                FindExInfoBasic,
                (&raw mut data).cast(),
                FindExSearchNameMatch,
                None,
                FIND_FIRST_EX_LARGE_FETCH,
            )
        };
        let handle: HANDLE = match first {
            Ok(h) => h,
            Err(e) if [ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND].iter().any(|c| e.code() == c.to_hresult()) => {
                return Ok(None)
            }
            Err(e) => return Err(std::io::Error::other(e)),
        };
        loop {
            each(&data);
            if unsafe { FindNextFileW(handle, &mut data) }.is_err() {
                break;
            }
        }
        let _ = unsafe { FindClose(handle) };
        Ok(Some(()))
    }

    fn ms(ticks: i64) -> i64 {
        if ticks == 0 { NO_TIME } else { (ticks - 116_444_736_000_000_000).div_euclid(10_000) }
    }

    fn ticks(t: FILETIME) -> i64 {
        (u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime)) as i64
    }

    /// `None` for `.` and `..`, names that are not valid Unicode, and this
    /// process's own unfinished copies.
    fn found(d: &FILE_ID_EXTD_DIR_INFO, wide: &[u16]) -> Option<Found> {
        let name = String::from_utf16(wide).ok()?;
        if name == "." || name == ".." || crate::ops::is_own_temp(name.as_ref()) {
            return None;
        }
        let a = d.FileAttributes;
        let kind = if a & REPARSE_POINT != 0 && d.ReparsePointTag & NAME_SURROGATE != 0 {
            Kind::Link
        } else if a & DIRECTORY != 0 {
            Kind::Dir
        } else {
            Kind::File
        };
        let descend = a & RECALL == 0;
        Some(Found {
            name,
            kind,
            size: d.EndOfFile as u64,
            modified: ms(d.LastWriteTime),
            created: ms(d.CreationTime),
            attributes: a,
            descend,
            id: if kind == Kind::Dir && descend { id_digest(file_id(d.FileId)) } else { 0 },
        })
    }

    /// As `found`, without a file id.
    fn found_by_find(d: &WIN32_FIND_DATAW) -> Option<Found> {
        let len = d.cFileName.iter().position(|c| *c == 0).unwrap_or(d.cFileName.len());
        let info = FILE_ID_EXTD_DIR_INFO {
            CreationTime: ticks(d.ftCreationTime),
            LastWriteTime: ticks(d.ftLastWriteTime),
            EndOfFile: (u64::from(d.nFileSizeHigh) << 32 | u64::from(d.nFileSizeLow)) as i64,
            FileAttributes: d.dwFileAttributes,
            ReparsePointTag: d.dwReserved0,
            ..Default::default()
        };
        found(&info, &d.cFileName[..len])
    }

    pub fn read_dir(path: &Path) -> Option<Vec<Found>> {
        let path = crate::paths::io(path);
        let mut out = Vec::new();
        if with_ids(&path, &mut |d, wide| {
            out.extend(found(d, wide));
            true
        })
        .is_none()
        {
            find(&path.join("*"), |d| out.extend(found_by_find(d))).ok()?;
        }
        Some(out)
    }

    /// `Ok(None)` when the item is not there.
    pub fn stat(path: &Path) -> std::io::Result<Option<Found>> {
        let path = crate::paths::io(path);
        let mut out = None;
        find(&path, |d| out = found_by_find(d))?;
        // A short 8.3 name also matches; only the item itself counts.
        let name = path.file_name().and_then(|n| n.to_str()).map(crate::search::lower);
        let mut out = out.filter(|f| Some(crate::search::lower(&f.name)) == name);
        if let Some(f) = out.as_mut().filter(|f| f.kind == Kind::Dir && f.descend) {
            f.id = id_digest(folder_id(&path));
        }
        Ok(out)
    }

    /// The file id of the folder at `path`, as its parent's listing gives it;
    /// 0 when it cannot be read.
    fn folder_id(path: &Path) -> u64 {
        let flags = FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_OPEN_NO_RECALL;
        let Ok(dir) = std::fs::OpenOptions::new().access_mode(FILE_READ_ATTRIBUTES.0).custom_flags(flags.0).open(path)
        else {
            return 0;
        };
        let mut info = FILE_ID_INFO::default();
        let size = size_of_val(&info) as u32;
        let read = unsafe { GetFileInformationByHandleEx(HANDLE(dir.as_raw_handle()), FileIdInfo, (&raw mut info).cast(), size) };
        read.map_or(0, |()| file_id(info.FileId))
    }

    /// Roots of the local hard drives, without substituted or network ones.
    pub fn fixed_drives() -> Vec<PathBuf> {
        crate::platform::no_disk_prompts();
        let mask = unsafe { GetLogicalDrives() };
        (0..26u8)
            .filter(|i| mask >> i & 1 == 1)
            .map(|i| (b'A' + i) as char)
            .filter(|letter| {
                let root = wide(Path::new(&format!("{letter}:\\")));
                if unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) } != FIXED {
                    return false;
                }
                let device = wide(Path::new(&format!("{letter}:")));
                let mut target = [0u16; 1024];
                unsafe { QueryDosDeviceW(PCWSTR(device.as_ptr()), Some(&mut target)) };
                let len = target.iter().position(|c| *c == 0).unwrap_or(0);
                crate::icon_source::is_local_device(&String::from_utf16_lossy(&target[..len]))
            })
            .map(|letter| PathBuf::from(format!("{letter}:\\")))
            .collect()
    }

    /// Lowers this thread's CPU and disk priority, so reading whole drives
    /// does not slow down what the user is doing.
    pub fn background() {
        let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN) };
    }
}

#[cfg(not(windows))]
mod sys {
    use super::table::{id_digest, Found, NO_TIME};
    use crate::scan::{kind_of, modified_ms, Kind};
    use std::os::unix::fs::MetadataExt;
    use std::path::{Path, PathBuf};

    fn found(name: &std::ffi::OsStr, meta: &std::fs::Metadata) -> Option<Found> {
        if crate::ops::is_own_temp(name) {
            return None;
        }
        let name = name.to_str()?.to_owned();
        let kind = kind_of(meta.file_type());
        let created = meta.created().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
        let attributes = (u32::from(name.starts_with('.')) * super::ATTR_HIDDEN) | (u32::from(kind == Kind::Dir) * 0x10);
        Some(Found {
            kind,
            size: meta.len(),
            modified: modified_ms(meta),
            created: created.map_or(NO_TIME, |d| d.as_millis() as i64),
            attributes,
            descend: true,
            id: if kind == Kind::Dir { id_digest(meta.ino()) } else { 0 },
            name,
        })
    }

    pub fn read_dir(path: &Path) -> Option<Vec<Found>> {
        let entries = std::fs::read_dir(path).ok()?;
        Some(entries.flatten().filter_map(|e| found(&e.file_name(), &e.metadata().ok()?)).collect())
    }

    pub fn stat(path: &Path) -> std::io::Result<Option<Found>> {
        match std::fs::symlink_metadata(path) {
            Ok(meta) => Ok(path.file_name().and_then(|n| found(n, &meta))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub fn fixed_drives() -> Vec<PathBuf> {
        vec![]
    }

    pub fn background() {}
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn folders_made_at_the_same_time_are_told_apart_by_file_id() {
        use std::os::windows::fs::{FileTimesExt, OpenOptionsExt};
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        std::fs::create_dir(&a).unwrap();
        std::fs::create_dir(&b).unwrap();
        let born = std::fs::metadata(&a).unwrap().created().unwrap();
        let open = std::fs::OpenOptions::new().access_mode(0x100).custom_flags(0x0200_0000).open(&b).unwrap();
        open.set_times(std::fs::FileTimes::new().set_created(born)).unwrap();
        drop(open);

        let listed = sys::read_dir(dir.path()).unwrap();
        let by = |n: &str| listed.iter().find(|f| f.name == n).unwrap().clone();
        let (a_found, b_found) = (by("a"), by("b"));
        assert_eq!(a_found.created, b_found.created);
        assert!(a_found.id != 0 && a_found.id != b_found.id);
        assert_eq!(sys::stat(&a).unwrap().unwrap().id, a_found.id);

        let mut t = Table::new(dir.path().to_path_buf());
        let id = t.push(ROOT, &a_found);
        let moved_in = Found { name: "a".into(), ..b_found };
        assert!(same(&t, id, &a_found) && !same(&t, id, &moved_in));
        // Where either has none, the creation time decides, as it did before.
        assert!(same(&t, id, &Found { id: 0, ..moved_in }));
    }

    #[test]
    #[ignore = "writes 70,000 files"]
    fn many_new_files_in_one_large_folder_are_taken_in_quickly() {
        const OLD: usize = 20_000;
        const NEW: usize = 50_000;
        let dir = tempfile::tempdir().unwrap();
        let big = dir.path().join("big");
        std::fs::create_dir(&big).unwrap();
        for i in 0..OLD {
            std::fs::write(big.join(format!("old{i}.txt")), "").unwrap();
        }
        let stop = AtomicBool::new(false);
        let mut t = build(Table::new(dir.path().to_path_buf()), &Exclude::default(), &stop, &AtomicU64::new(0)).unwrap();
        let changed: Vec<PathBuf> = (0..NEW).map(|i| big.join(format!("new{i}.txt"))).collect();
        for p in &changed {
            std::fs::write(p, "").unwrap();
        }
        let start = Instant::now();
        let ops = plan(&t, changed, &Exclude::default(), &stop);
        let planned = start.elapsed();
        take_in(&mut t, ops);
        let took = start.elapsed();
        println!("{NEW} new files beside {OLD}: planned in {planned:?}, taken in after {took:?}");
        assert_eq!(t.live(), 1 + OLD + NEW);
        assert!(t.locate(&big.join("NEW49999.txt")).is_some());
        assert!(took < Duration::from_secs(20), "{took:?}");
    }

    /// `path` below `root` as Windows' short 8.3 names spell it.
    fn short_below(root: &Path, path: &Path) -> PathBuf {
        use std::os::windows::ffi::{OsStrExt, OsStringExt};
        use windows::core::PCWSTR;
        use windows::Win32::Storage::FileSystem::GetShortPathNameW;
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        let mut buf = vec![0u16; 1024];
        let n = unsafe { GetShortPathNameW(PCWSTR(wide.as_ptr()), Some(&mut buf)) } as usize;
        assert!(n > 0 && n < buf.len());
        let short = PathBuf::from(std::ffi::OsString::from_wide(&buf[..n]));
        root.join(short.components().skip(root.components().count()).collect::<PathBuf>())
    }

    #[test]
    fn changes_named_by_short_names_are_taken_in() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let folder = root.join("A folder with a long name");
        std::fs::create_dir(&folder).unwrap();
        let [kept, gone, plain, added] =
            ["a file kept for long.txt", "a file deleted soon.txt", "plain.txt", "a file added later.txt"]
                .map(|n| folder.join(n));
        for f in [&kept, &gone, &plain] {
            std::fs::write(f, "").unwrap();
        }
        if short_below(root, &folder) == folder {
            println!("skipped: no short names on this volume");
            return;
        }
        let stop = AtomicBool::new(false);
        let mut t = build(Table::new(root.to_path_buf()), &Exclude::default(), &stop, &AtomicU64::new(0)).unwrap();
        let changed = vec![short_below(root, &gone), short_below(root, &plain)];
        std::fs::write(&added, "").unwrap();
        let changed = [changed, vec![short_below(root, &added)]].concat();
        assert!(changed.iter().all(|p| p.to_string_lossy().contains('~')), "{changed:?}");
        std::fs::remove_file(&gone).unwrap();
        std::fs::remove_file(&plain).unwrap();
        let ops = plan(&t, changed, &Exclude::default(), &stop);
        take_in(&mut t, ops);
        assert!(t.locate(&gone).is_none() && t.locate(&plain).is_none());
        assert!(t.locate(&added).is_some() && t.locate(&kept).is_some());
        assert_eq!(t.live(), 3);
    }

    #[test]
    #[ignore = "reads all of C:"]
    fn a_whole_drive_is_read_and_searched_quickly() {
        let start = Instant::now();
        let t = build(Table::new(PathBuf::from("C:\\")), &Exclude::default(), &AtomicBool::new(false), &AtomicU64::new(0)).unwrap();
        let built = start.elapsed();
        let stop = AtomicBool::new(false);
        let shared =
            || Shared { count: AtomicUsize::new(0), full: AtomicBool::new(false), limit: usize::MAX, stop: &stop };
        let start = Instant::now();
        let hits = search(&t, &[ROOT], true, &shared(), &|e: &Entry| e.lower().contains("report"));
        let found = start.elapsed();
        let windows = t.locate(Path::new(r"C:\Windows")).unwrap();
        let start = Instant::now();
        let below = search(&t, &[windows], true, &shared(), &|e: &Entry| e.lower().contains("report"));
        let found_below = start.elapsed();
        let start = Instant::now();
        let bytes = t.encode().unwrap();
        let encoded = start.elapsed();
        let start = Instant::now();
        let back = Table::decode(&bytes).unwrap();
        let decoded = start.elapsed();
        assert_eq!(back.live(), t.live());
        println!(
            "{} entries read in {built:?}, {} MB in memory; find over all: {} hits in {found:?}, \
             below Windows: {} hits in {found_below:?}; saved copy {} MB, encoded in {encoded:?}, \
             loaded in {decoded:?}",
            t.live(),
            t.bytes() >> 20,
            hits.len(),
            below.len(),
            bytes.len() >> 20,
        );
    }
}
