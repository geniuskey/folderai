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
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError, RwLock, RwLockReadGuard, Weak};
use std::time::{Duration, Instant};

mod table;
use table::{Found, Table, NO_TIME, ROOT};

/// Quiet time after a change before it is taken in.
const SETTLE: Duration = Duration::from_millis(500);
/// Changes that keep coming are taken in at least this often.
const MOST: Duration = Duration::from_secs(3);
/// A changed index is saved at most this often.
const SAVE_EVERY: Duration = Duration::from_secs(5 * 60);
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
    fn skips(&self, folder: &Path) -> bool {
        folder.file_name().and_then(|n| n.to_str()).is_some_and(|n| self.names.contains(&lower(n)))
            || self.paths.iter().any(|p| paths::is_within(folder, p))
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
        for f in &mut found {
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
    /// Nothing is read until enabled. `dir` holds the saved copies.
    pub fn new(dir: PathBuf) -> Arc<Index> {
        Self::with(dir, None)
    }

    /// Indexes the given folders instead of the fixed drives. Each must be on
    /// a fixed local drive, where changes can be followed.
    pub fn for_roots(dir: PathBuf, roots: Vec<PathBuf>) -> Arc<Index> {
        Self::with(dir, Some(roots))
    }

    fn with(dir: PathBuf, roots: Option<Vec<PathBuf>>) -> Arc<Index> {
        let (drives, off, exclude) = (Mutex::default(), Mutex::default(), Mutex::default());
        Arc::new(Self { dir, roots, drives, off, exclude, enabled: AtomicBool::new(false) })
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
                drives.extend(Drive::start(root, &self.dir, rules));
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
            for id in 1..n {
                if inside[t.parent(id as u32) as usize] {
                    inside[id] = true;
                }
            }
        }
    }
    let wanted = |id: u32| !t.is_dead(id) && (everything || inside[t.parent(id) as usize]);
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(1, 16);
    let part = (n - 1).div_ceil(threads).max(4096);
    std::thread::scope(|s| {
        let parts: Vec<_> = (1..n)
            .step_by(part)
            .map(|start| {
                let end = (start + part).min(n);
                s.spawn(move || {
                    let mut hits = Vec::new();
                    for id in start as u32..end as u32 {
                        let ended = || found.stop.load(Ordering::Relaxed) || found.full.load(Ordering::Relaxed);
                        if (id as usize - start).is_multiple_of(4096) && ended() {
                            break;
                        }
                        if !wanted(id) || !visit(&Entry { table: t, id }) {
                            continue;
                        }
                        if found.count.fetch_add(1, Ordering::Relaxed) >= found.limit {
                            found.full.store(true, Ordering::Relaxed);
                            break;
                        }
                        hits.push(Hit { path: t.path(id), kind: t.kind(id), order: 0 });
                    }
                    hits
                })
            })
            .collect();
        parts.into_iter().flat_map(|p| p.join().expect("visiting an entry does not panic")).collect()
    })
}

/// The drive, or indexed folder, that holds `path`.
fn owner<'a>(drives: &'a [Arc<Drive>], path: &Path) -> Option<&'a Arc<Drive>> {
    drives.iter().filter(|d| paths::is_within(path, &d.root)).max_by_key(|d| d.root.components().count())
}

/// An indexed item, as `Index::find` shows it.
pub struct Entry<'a> {
    table: &'a Table,
    id: u32,
}

impl<'a> Entry<'a> {
    /// As written on disk.
    pub fn name(&self) -> &'a str {
        self.table.name(self.id)
    }

    /// `search::lower` of the name.
    pub fn lower(&self) -> &'a str {
        self.table.lower(self.id)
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
}

impl Drive {
    /// `None` where changes cannot be followed.
    fn start(root: PathBuf, dir: &Path, exclude: Exclude) -> Option<Arc<Self>> {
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
        platform::no_disk_prompts();
        if let Some(mut t) = std::fs::read(&self.file).ok().and_then(|b| Table::decode(&b)) {
            if paths::same_name(t.root.as_os_str(), self.root.as_os_str()) {
                // The drive as asked for, which may be spelled differently.
                t.root.clone_from(&self.root);
                self.replace(Some(t));
            }
        }
        loop {
            self.set_state(DriveState::Building);
            // What changes from here on is seen by the reading itself.
            *lock(&self.changes) = Changes::default();
            let Some(table) = build(&self.root, &self.exclude, &self.stop, &self.progress) else {
                if !self.stopped() {
                    self.replace(None);
                    self.set_state(DriveState::Failed);
                }
                return;
            };
            self.replace(Some(table));
            self.set_state(DriveState::Ready);
            self.save();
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
        let Some(Ok(bytes)) = self.read().as_ref().map(Table::encode) else { return };
        let tmp = self.file.with_extension("tmp");
        let written = std::fs::create_dir_all(&self.own).and_then(|()| {
            use std::io::Write;
            let mut f = std::fs::File::create(&tmp)?;
            f.write_all(&bytes)?;
            f.sync_all()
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
        let mut guard = self.table.write().unwrap_or_else(PoisonError::into_inner);
        let Some(t) = guard.as_mut() else { return };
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

/// What the changed items mean for the table. Folders nearer the root come
/// first; a folder added or removed as a whole covers everything inside it.
fn plan(t: &Table, mut changed: Vec<PathBuf>, ex: &Exclude, stop: &AtomicBool) -> Vec<Op> {
    changed.sort_by_key(|p| p.components().count());
    let mut whole: Vec<PathBuf> = Vec::new();
    let mut ops = Vec::new();
    for path in changed {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        if whole.iter().any(|w| paths::is_within(&path, w)) {
            continue;
        }
        let (Some(up), Some(name)) = (path.parent(), path.file_name().and_then(|n| n.to_str())) else { continue };
        let Some(parent) = t.locate(up).filter(|id| t.is_whole_dir(*id)) else { continue };
        let existing = t.child(parent, &lower(name));
        let Ok(now) = sys::stat(&path) else { continue };
        let now = now.map(|mut f| {
            ex.close(&path, &mut f);
            f
        });
        match (existing, now) {
            (None, None) => {}
            (Some(id), None) => {
                ops.push(Op::Remove(id));
                whole.push(path);
            }
            (Some(id), Some(f)) if t.kind(id) == f.kind && t.is_whole_dir(id) == descends(&f) => {
                ops.push(Op::Update(id, f));
            }
            (existing, Some(f)) => {
                ops.extend(existing.map(Op::Remove));
                ops.push(Op::Add(parent, subtree(&path, f, ex, stop)));
                whole.push(path);
            }
        }
    }
    ops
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

/// Reads everything below `root` on several threads. `None` if the root
/// cannot be read or `stop` is set.
fn build(root: &Path, ex: &Exclude, stop: &AtomicBool, progress: &AtomicU64) -> Option<Table> {
    let first = sys::read_dir(root)?;
    let table = Mutex::new(Table::new(root.to_path_buf()));
    let queue = Mutex::new(Queue { dirs: vec![], active: 0 });
    let wake = Condvar::new();
    let take_in = |dir: u32, path: &Path, found: Vec<Found>| {
        let found = ex.shut(path, found);
        let lows: Vec<String> = found.iter().map(|f| lower(&f.name)).collect();
        let ids: Vec<u32> = {
            let mut t = lock(&table);
            let ids = found.iter().zip(&lows).map(|(f, low)| t.append(dir, f, low)).collect();
            progress.store(t.len() as u64, Ordering::Relaxed);
            ids
        };
        let deeper = found.iter().zip(ids).filter(|(f, _)| descends(f)).map(|(f, id)| (id, path.join(&f.name)));
        lock(&queue).dirs.extend(deeper);
    };
    take_in(ROOT, root, first);
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(2, 8);
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                sys::background();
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
                    take_in(dir, &path, sys::read_dir(&path).unwrap_or_default());
                    lock(&queue).active -= 1;
                    wake.notify_all();
                }
            });
        }
    });
    progress.store(0, Ordering::Relaxed);
    if stop.load(Ordering::Relaxed) {
        return None;
    }
    let mut table = table.into_inner().unwrap_or_else(PoisonError::into_inner);
    table.shrink();
    Some(table)
}

/// Reading the disk. Windows gives everything needed with the listing, so
/// no item is opened and nothing is downloaded.
#[cfg(windows)]
mod sys {
    use super::table::{Found, NO_TIME};
    use crate::scan::Kind;
    use std::os::windows::ffi::OsStrExt;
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

    fn ms(t: FILETIME) -> i64 {
        let ticks = (u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime)) as i64;
        if ticks == 0 { NO_TIME } else { (ticks - 116_444_736_000_000_000).div_euclid(10_000) }
    }

    /// `None` for `.` and `..`, names that are not valid Unicode, and this
    /// process's own unfinished copies.
    fn found(d: &WIN32_FIND_DATAW) -> Option<Found> {
        let len = d.cFileName.iter().position(|c| *c == 0).unwrap_or(d.cFileName.len());
        let name = String::from_utf16(&d.cFileName[..len]).ok()?;
        if name == "." || name == ".." || crate::ops::is_own_temp(name.as_ref()) {
            return None;
        }
        let a = d.dwFileAttributes;
        let kind = if a & REPARSE_POINT != 0 && d.dwReserved0 & NAME_SURROGATE != 0 {
            Kind::Link
        } else if a & DIRECTORY != 0 {
            Kind::Dir
        } else {
            Kind::File
        };
        Some(Found {
            name,
            kind,
            size: u64::from(d.nFileSizeHigh) << 32 | u64::from(d.nFileSizeLow),
            modified: ms(d.ftLastWriteTime),
            created: ms(d.ftCreationTime),
            attributes: a,
            descend: a & RECALL == 0,
        })
    }

    pub fn read_dir(path: &Path) -> Option<Vec<Found>> {
        let mut out = Vec::new();
        find(&crate::paths::io(path).join("*"), |d| out.extend(found(d))).ok()?;
        Some(out)
    }

    /// `Ok(None)` when the item is not there.
    pub fn stat(path: &Path) -> std::io::Result<Option<Found>> {
        let mut out = None;
        find(&crate::paths::io(path), |d| out = found(d))?;
        // A short 8.3 name also matches; only the item itself counts.
        let name = path.file_name().and_then(|n| n.to_str()).map(crate::search::lower);
        Ok(out.filter(|f| Some(crate::search::lower(&f.name)) == name))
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
    use super::table::{Found, NO_TIME};
    use crate::scan::{kind_of, modified_ms, Kind};
    use std::path::{Path, PathBuf};

    fn found(name: &std::ffi::OsStr, meta: &std::fs::Metadata) -> Option<Found> {
        if crate::ops::is_own_temp(name) {
            return None;
        }
        let name = name.to_str()?.to_owned();
        let kind = kind_of(meta.file_type());
        let created = meta.created().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
        let attributes = u32::from(name.starts_with('.')) * super::ATTR_HIDDEN | u32::from(kind == Kind::Dir) * 0x10;
        Some(Found {
            kind,
            size: meta.len(),
            modified: modified_ms(meta),
            created: created.map_or(NO_TIME, |d| d.as_millis() as i64),
            attributes,
            descend: true,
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
    #[ignore = "reads all of C:"]
    fn a_whole_drive_is_read_and_searched_quickly() {
        let start = Instant::now();
        let t = build(Path::new("C:\\"), &Exclude::default(), &AtomicBool::new(false), &AtomicU64::new(0)).unwrap();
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
