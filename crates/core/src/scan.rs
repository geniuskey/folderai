//! Background folder scan and the aggregates every view is drawn from.
//!
//! Sizes are logical file sizes summed per path. Each batch updates a folder
//! and all its ancestors under one lock, so at any moment, including
//! mid-scan, a folder's total equals the sum of its children.

use crate::{paths, platform, Code, Error, PathKey, Result};
use serde::Serialize;
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::{Instant, UNIX_EPOCH};

mod keep;
pub use keep::{Baseline, Freshness, Refresh, SnapNode, Snapshot};

pub type NodeId = u32;
pub const ROOT: NodeId = 0;
/// Upper bound on rows per response; larger results are paged.
pub const MAX_PAGE: usize = 500;

const BATCH: usize = 1024;
const NO_TIME: i64 = i64::MIN;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    Dir,
    File,
    Link,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Issue {
    Denied,
    Vanished,
    Link,
    Cloud,
    Other,
}

impl Issue {
    fn from_io(e: &std::io::Error) -> Self {
        match e.kind() {
            std::io::ErrorKind::PermissionDenied => Issue::Denied,
            std::io::ErrorKind::NotFound => Issue::Vanished,
            _ => Issue::Other,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Status {
    Running,
    Done,
    Cancelled,
}

/// How far a node's total can be trusted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Coverage {
    Computing,
    Complete,
    Partial,
    Denied,
    Skipped,
}

/// Kept small, since a drive holds millions: the name lives in `Names`,
/// and what only folders need lives in `Folder`.
struct Node {
    size: u64,
    modified: i64,
    name: NameRef,
    parent: NodeId,
    /// The next item in the same folder; `ROOT`, which is in none, ends it.
    next: NodeId,
    /// Index into `Tree::folders`, or `NO_FOLDER`.
    folder: u32,
    kind: Kind,
    issue: Option<Issue>,
    /// Something in this subtree could not be counted.
    incomplete: bool,
}

const NO_FOLDER: u32 = u32::MAX;

#[derive(Default)]
struct Folder {
    files: u64,
    /// Tells a folder from a later one with the same name; 0 when unknown.
    ident: u64,
    /// Unfinished folders in this subtree, itself included.
    pending: u32,
    count: u32,
    first: NodeId,
    last: NodeId,
}

/// Fixed-size blocks, so the tree grows without copying what it holds or
/// needing twice the room for a moment.
struct Blocks<T>(Vec<Vec<T>>);

const BLOCK_BITS: u32 = 14;

impl<T> Default for Blocks<T> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<T> Blocks<T> {
    fn len(&self) -> usize {
        self.0.last().map_or(0, |b| ((self.0.len() - 1) << BLOCK_BITS) + b.len())
    }

    fn push(&mut self, item: T) -> u32 {
        let at = self.len() as u32;
        match self.0.last_mut() {
            Some(b) if b.len() < 1 << BLOCK_BITS => b.push(item),
            _ => {
                let mut b = Vec::with_capacity(1 << BLOCK_BITS);
                b.push(item);
                self.0.push(b);
            }
        }
        at
    }
}

impl<T> std::ops::Index<u32> for Blocks<T> {
    type Output = T;
    fn index(&self, i: u32) -> &T {
        &self.0[(i >> BLOCK_BITS) as usize][(i & ((1 << BLOCK_BITS) - 1)) as usize]
    }
}

impl<T> std::ops::IndexMut<u32> for Blocks<T> {
    fn index_mut(&mut self, i: u32) -> &mut T {
        &mut self.0[(i >> BLOCK_BITS) as usize][(i & ((1 << BLOCK_BITS) - 1)) as usize]
    }
}

#[derive(Clone, Copy)]
struct NameRef {
    at: u32,
    len: u32,
}

/// All names in a few large blocks instead of one allocation each.
#[derive(Default)]
struct Names(Vec<Vec<u8>>);

const NAME_BITS: u32 = 20;

impl Names {
    fn add(&mut self, name: &OsStr) -> NameRef {
        let bytes = name.as_encoded_bytes();
        if bytes.is_empty() {
            return NameRef { at: 0, len: 0 };
        }
        if self.0.last().is_none_or(|b| b.len() + bytes.len() > 1 << NAME_BITS) {
            assert!(self.0.len() < 1 << (32 - NAME_BITS), "names take more than 4 GB");
            self.0.push(Vec::with_capacity(bytes.len().max(1 << NAME_BITS)));
        }
        let block = self.0.len() - 1;
        let b = &mut self.0[block];
        let at = (block << NAME_BITS | b.len()) as u32;
        b.extend_from_slice(bytes);
        NameRef { at, len: bytes.len() as u32 }
    }

    fn get(&self, r: NameRef) -> &OsStr {
        if r.len == 0 {
            return OsStr::new("");
        }
        let start = (r.at & ((1 << NAME_BITS) - 1)) as usize;
        let bytes = &self.0[(r.at >> NAME_BITS) as usize][start..start + r.len as usize];
        // SAFETY: `add` copied these bytes whole from an `OsStr`.
        unsafe { OsStr::from_encoded_bytes_unchecked(bytes) }
    }
}

#[derive(Default)]
struct Tree {
    nodes: Blocks<Node>,
    folders: Blocks<Folder>,
    names: Names,
    issues: Vec<(NodeId, Issue)>,
    dirs: u64,
    /// Bytes of files only in the cloud, as far as this scan read them
    /// itself; unknown once restored or refreshed in part.
    cloud: Option<u64>,
}

impl Tree {
    /// Adds an item at the end of `parent`, or the root when there is none yet.
    fn push(&mut self, parent: NodeId, name: &OsStr, kind: Kind) -> NodeId {
        let name = self.names.add(name);
        let folder = if kind == Kind::Dir { self.folders.push(Folder::default()) } else { NO_FOLDER };
        let node = Node {
            size: 0,
            modified: NO_TIME,
            name,
            parent,
            next: ROOT,
            folder,
            kind,
            issue: None,
            incomplete: false,
        };
        let id = self.nodes.push(node);
        if id != ROOT {
            self.link(parent, id);
        }
        id
    }

    fn link(&mut self, parent: NodeId, child: NodeId) {
        let n = &mut self.nodes[child];
        (n.parent, n.next) = (parent, ROOT);
        let f = self.folder_mut(parent);
        let last = std::mem::replace(&mut f.last, child);
        f.count += 1;
        if f.count == 1 {
            f.first = child;
        } else {
            self.nodes[last].next = child;
        }
    }

    /// Unlinks the items in `id` and returns them.
    fn take_children(&mut self, id: NodeId) -> Vec<NodeId> {
        let old = self.children(id).collect();
        if let Some(f) = self.folder(id) {
            let f = &mut self.folders[f];
            (f.count, f.first, f.last) = (0, ROOT, ROOT);
        }
        old
    }

    fn folder(&self, id: NodeId) -> Option<u32> {
        let f = self.nodes[id].folder;
        (f != NO_FOLDER).then_some(f)
    }

    fn folder_mut(&mut self, id: NodeId) -> &mut Folder {
        let f = match self.folder(id) {
            Some(f) => f,
            None => {
                let f = self.folders.push(Folder::default());
                self.nodes[id].folder = f;
                f
            }
        };
        &mut self.folders[f]
    }

    fn name(&self, id: NodeId) -> &OsStr {
        self.names.get(self.nodes[id].name)
    }

    fn children(&self, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        let (first, count) = self.folder(id).map_or((ROOT, 0), |f| (self.folders[f].first, self.folders[f].count));
        std::iter::successors(Some(first), |c| Some(self.nodes[*c].next)).take(count as usize)
    }

    fn count(&self, id: NodeId) -> usize {
        self.folder(id).map_or(0, |f| self.folders[f].count as usize)
    }

    fn files(&self, id: NodeId) -> u64 {
        self.folder(id).map_or(u64::from(self.nodes[id].kind == Kind::File), |f| self.folders[f].files)
    }

    fn pending(&self, id: NodeId) -> u32 {
        self.folder(id).map_or(0, |f| self.folders[f].pending)
    }

    fn ident(&self, id: NodeId) -> u64 {
        self.folder(id).map_or(0, |f| self.folders[f].ident)
    }
}

struct Found {
    /// Where the name is in `Batch::names`.
    name: (usize, usize),
    kind: Kind,
    online: bool,
    size: u64,
    modified: i64,
    ident: u64,
    issue: Option<Issue>,
}

/// Items read from a folder, with their names in one buffer so that reading
/// allocates almost nothing per item.
#[derive(Default)]
struct Batch {
    names: Vec<u8>,
    found: Vec<Found>,
}

impl Batch {
    fn push(&mut self, name: &[u8], mut found: Found) {
        found.name = (self.names.len(), self.names.len() + name.len());
        self.names.extend_from_slice(name);
        self.found.push(found);
    }

    fn name(&self, f: &Found) -> &OsStr {
        // SAFETY: `push` is only given the encoded bytes of a whole `OsStr`.
        unsafe { OsStr::from_encoded_bytes_unchecked(&self.names[f.name.0..f.name.1]) }
    }

    fn clear(&mut self) {
        self.names.clear();
        self.found.clear();
    }
}

pub struct Scan {
    pub id: u64,
    pub root: PathBuf,
    /// Resolved root, so changes made through another alias are still noticed.
    canonical: Option<PathBuf>,
    keep: keep::State,
    tree: RwLock<Tree>,
    status: AtomicU8,
    stale: AtomicBool,
    started: Instant,
    first_ms: AtomicU64,
    total_ms: AtomicU64,
    queue: Mutex<Queue>,
    wake: Condvar,
}

struct Queue {
    dirs: Vec<NodeId>,
    active: usize,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    pub scan: u64,
    pub root: PathKey,
    pub status: Status,
    pub stale: bool,
    pub size: u64,
    pub files: u64,
    pub dirs: u64,
    pub partial: bool,
    pub root_issue: Option<Issue>,
    pub issues: BTreeMap<Issue, u64>,
    /// Of `size`, what is only in the cloud and not on this device.
    pub cloud: Option<u64>,
    pub first_ms: Option<u64>,
    pub elapsed_ms: u64,
    #[serde(flatten)]
    pub freshness: Freshness,
}

/// The totals of one folder in a scan, as the summary gives them for the root.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Scope {
    pub scan: u64,
    pub node: NodeId,
    pub size: u64,
    pub files: u64,
    pub dirs: u64,
    pub partial: bool,
    pub issue: Option<Issue>,
    pub issues: BTreeMap<Issue, u64>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeView {
    pub id: NodeId,
    pub parent: Option<NodeId>,
    pub name: String,
    pub kind: Kind,
    pub size: u64,
    /// Share of the parent's total, 0 to 1.
    pub share: f64,
    pub files: u64,
    pub children: usize,
    pub coverage: Coverage,
    pub issue: Option<Issue>,
    pub modified: Option<i64>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    pub scan: u64,
    pub node: NodeId,
    pub offset: usize,
    pub total: usize,
    pub rows: Vec<NodeView>,
}

/// A node with everything needed to select it in every view.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Located {
    pub scan: u64,
    #[serde(flatten)]
    pub view: NodeView,
    pub path: PathKey,
    /// Folder that contains the item, for navigation.
    pub folder: Option<PathKey>,
    /// Ids from the scan root down to the parent.
    pub ancestors: Vec<NodeId>,
    /// Position of each ancestor, then the node, among its siblings by size.
    pub ranks: Vec<usize>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Arc2 {
    /// `None` for the combined small items of `parent`.
    pub id: Option<NodeId>,
    pub parent: NodeId,
    /// 1 is the ring next to the center.
    pub depth: u32,
    /// Start and end of the slice as fractions of the full circle.
    pub start: f64,
    pub end: f64,
    pub size: u64,
    pub name: String,
    pub kind: Kind,
    /// For combined items: how many there are, and the rank they start at.
    pub count: usize,
    pub offset: usize,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Chart {
    pub scan: u64,
    pub focus: NodeView,
    pub arcs: Vec<Arc2>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueRow {
    pub issue: Issue,
    pub path: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Presence {
    Present,
    Changed,
    Missing,
}

impl Scan {
    pub fn create(id: u64, root: PathBuf) -> Result<Arc<Self>> {
        let io = paths::io(&root);
        if !std::fs::metadata(&io)?.is_dir() {
            return Err(Error::new(Code::NotADirectory, root.display().to_string()));
        }
        let mut tree = Tree { cloud: Some(0), ..Tree::default() };
        tree.push(ROOT, OsStr::new(""), Kind::Dir);
        tree.folder_mut(ROOT).pending = 1;
        Ok(Arc::new(Self {
            id,
            canonical: std::fs::canonicalize(&io).ok(),
            root,
            tree: RwLock::new(tree),
            status: AtomicU8::new(Status::Running as u8),
            stale: AtomicBool::new(false),
            started: Instant::now(),
            first_ms: AtomicU64::new(u64::MAX),
            total_ms: AtomicU64::new(u64::MAX),
            queue: Mutex::new(Queue { dirs: vec![ROOT], active: 0 }),
            wake: Condvar::new(),
            keep: keep::State::default(),
        }))
    }

    /// Starts the scan in the background and returns immediately.
    pub fn spawn(self: &Arc<Self>) -> std::io::Result<()> {
        let scan = Arc::clone(self);
        std::thread::Builder::new().name(format!("scan-{}", self.id)).spawn(move || scan.run(&|_| {}))?;
        Ok(())
    }

    /// Runs to completion. `before_read` sees each folder just before it is
    /// read, which lets tests change the disk at an exact point.
    pub fn run(&self, before_read: &(dyn Fn(&Path) + Sync)) {
        let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(2, 8);
        std::thread::scope(|s| {
            for _ in 0..threads {
                s.spawn(|| self.work(before_read));
            }
        });
        self.finish(Status::Done);
    }

    fn finish(&self, to: Status) {
        let running = Status::Running as u8;
        if self.status.compare_exchange(running, to as u8, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
            self.total_ms.store(self.started.elapsed().as_millis() as u64, Ordering::SeqCst);
        }
    }

    /// Freezes the results: batches that arrive afterwards are dropped, and
    /// the results are no longer kept up to date.
    pub fn cancel(&self) {
        self.finish(Status::Cancelled);
        self.keep.close();
        self.wake.notify_all();
    }

    pub fn status(&self) -> Status {
        match self.status.load(Ordering::SeqCst) {
            0 => Status::Running,
            1 => Status::Done,
            _ => Status::Cancelled,
        }
    }

    fn running(&self) -> bool {
        self.status() == Status::Running
    }

    /// Marks the result out of date if any changed path overlaps it.
    /// `changed` holds resolved folders whose contents changed.
    pub fn invalidate(&self, changed: &[PathBuf]) {
        if self.keep.is_live() {
            return;
        }
        let root = self.canonical.as_deref().unwrap_or(&self.root);
        if changed.iter().any(|c| paths::is_within(c, root) || paths::is_within(root, c)) {
            self.stale.store(true, Ordering::SeqCst);
        }
    }

    fn read(&self) -> RwLockReadGuard<'_, Tree> {
        self.tree.read().unwrap_or_else(PoisonError::into_inner)
    }

    fn write(&self) -> RwLockWriteGuard<'_, Tree> {
        self.tree.write().unwrap_or_else(PoisonError::into_inner)
    }

    fn work(&self, before_read: &(dyn Fn(&Path) + Sync)) {
        let mut batch = Batch::default();
        loop {
            let dir = {
                let mut q = crate::lock(&self.queue);
                loop {
                    if !self.running() || (q.dirs.is_empty() && q.active == 0) {
                        self.wake.notify_all();
                        return;
                    }
                    if let Some(d) = q.dirs.pop() {
                        q.active += 1;
                        break d;
                    }
                    // The timeout only matters if a cancel slips in between
                    // the check above and the wait.
                    q = self
                        .wake
                        .wait_timeout(q, std::time::Duration::from_millis(100))
                        .unwrap_or_else(PoisonError::into_inner)
                        .0;
                }
            };
            let path = self.path_in(&self.read(), dir);
            before_read(&path);
            self.read_folder(dir, &path, &mut batch);
            crate::lock(&self.queue).active -= 1;
            self.wake.notify_all();
        }
    }

    fn read_folder(&self, dir: NodeId, path: &Path, batch: &mut Batch) {
        batch.clear();
        let listed = sys::list(&paths::io(path), batch, &mut |b| {
            if b.found.len() == BATCH {
                self.apply(dir, b, &[], false);
                b.clear();
            }
            self.running()
        });
        match listed {
            Err(e) => self.apply(dir, &Batch::default(), &[Issue::from_io(&e)], true),
            Ok(None) => self.apply(dir, batch, &[], true),
            Ok(Some(e)) => self.apply(dir, batch, &[Issue::from_io(&e)], true),
        }
    }

    /// Adds children to `dir` and updates it and its ancestors in one step.
    fn apply(&self, dir: NodeId, batch: &Batch, dir_issues: &[Issue], finished: bool) {
        let mut queued = Vec::new();
        {
            let mut guard = self.write();
            if !self.running() {
                return;
            }
            let tree = &mut *guard;
            let (mut size, mut files, mut incomplete) = (0u64, 0u64, !dir_issues.is_empty());
            for f in &batch.found {
                let name = batch.name(f);
                let enter = f.kind == Kind::Dir && f.issue.is_none() && !(dir == ROOT && self.keep.skips(name, f.ident));
                let id = tree.push(dir, name, f.kind);
                if f.kind == Kind::Dir {
                    tree.dirs += 1;
                    let folder = tree.folder_mut(id);
                    (folder.ident, folder.pending) = (f.ident, u32::from(enter));
                }
                if enter {
                    queued.push(id);
                }
                if let Some(issue) = f.issue {
                    tree.issues.push((id, issue));
                    incomplete = true;
                }
                size = size.saturating_add(f.size);
                files += u64::from(f.kind == Kind::File);
                if f.online {
                    tree.cloud = tree.cloud.map(|c| c.saturating_add(f.size));
                }
                let n = &mut tree.nodes[id];
                (n.size, n.modified, n.issue, n.incomplete) = (f.size, f.modified, f.issue, f.issue.is_some());
            }
            for issue in dir_issues {
                tree.nodes[dir].issue = Some(*issue);
                tree.issues.push((dir, *issue));
            }
            let added = queued.len() as u32;
            let mut at = dir;
            loop {
                let n = &mut tree.nodes[at];
                n.size = n.size.saturating_add(size);
                n.incomplete |= incomplete;
                let parent = n.parent;
                let folder = tree.folder_mut(at);
                folder.files += files;
                folder.pending = folder.pending + added - u32::from(finished);
                if at == ROOT {
                    break;
                }
                at = parent;
            }
        }
        let ms = self.started.elapsed().as_millis() as u64;
        let _ = self.first_ms.compare_exchange(u64::MAX, ms, Ordering::SeqCst, Ordering::SeqCst);
        if !queued.is_empty() {
            crate::lock(&self.queue).dirs.append(&mut queued);
            self.wake.notify_all();
        }
    }

    fn path_in(&self, tree: &Tree, mut id: NodeId) -> PathBuf {
        let mut names = Vec::new();
        while id != ROOT {
            names.push(tree.name(id));
            id = tree.nodes[id].parent;
        }
        let mut path = self.root.clone();
        path.extend(names.iter().rev());
        path
    }

    fn coverage(&self, tree: &Tree, id: NodeId) -> Coverage {
        let n = &tree.nodes[id];
        let pending = tree.pending(id);
        if n.kind == Kind::Link || n.issue == Some(Issue::Cloud) {
            Coverage::Skipped
        } else if n.issue == Some(Issue::Denied) && tree.count(id) == 0 {
            Coverage::Denied
        } else if pending > 0 && self.running() {
            Coverage::Computing
        } else if n.incomplete || pending > 0 {
            Coverage::Partial
        } else {
            Coverage::Complete
        }
    }

    fn view(&self, tree: &Tree, id: NodeId) -> NodeView {
        let n = &tree.nodes[id];
        let whole = if id == ROOT { n.size } else { tree.nodes[n.parent].size };
        NodeView {
            id,
            parent: (id != ROOT).then_some(n.parent),
            name: if id == ROOT { paths::display_name(&self.root) } else { tree.name(id).to_string_lossy().into_owned() },
            kind: n.kind,
            size: n.size,
            share: if whole == 0 { 0.0 } else { n.size as f64 / whole as f64 },
            files: tree.files(id),
            children: tree.count(id),
            coverage: self.coverage(tree, id),
            issue: n.issue,
            modified: (n.modified != NO_TIME).then_some(n.modified),
        }
    }

    fn check(tree: &Tree, id: NodeId) -> Result<()> {
        if (id as usize) < tree.nodes.len() { Ok(()) } else { Err(Code::Expired.into()) }
    }

    pub fn summary(&self) -> Summary {
        let tree = self.read();
        let root = &tree.nodes[ROOT];
        let mut issues = BTreeMap::new();
        for (_, issue) in &tree.issues {
            *issues.entry(*issue).or_insert(0) += 1;
        }
        let known = |v: u64| (v != u64::MAX).then_some(v);
        Summary {
            scan: self.id,
            root: PathKey(self.root.clone()),
            status: self.status(),
            stale: self.stale.load(Ordering::SeqCst),
            size: root.size,
            files: tree.files(ROOT),
            dirs: tree.dirs,
            partial: root.incomplete || tree.pending(ROOT) > 0,
            root_issue: root.issue,
            issues,
            cloud: tree.cloud,
            first_ms: known(self.first_ms.load(Ordering::SeqCst)),
            elapsed_ms: known(self.total_ms.load(Ordering::SeqCst))
                .unwrap_or_else(|| self.started.elapsed().as_millis() as u64),
            freshness: self.freshness(),
        }
    }

    /// Children by size, largest first.
    pub fn children(&self, id: NodeId, offset: usize, limit: usize) -> Result<Page> {
        let tree = self.read();
        Self::check(&tree, id)?;
        let total = tree.count(id);
        let ids = largest(&tree, tree.children(id), offset.saturating_add(limit.min(MAX_PAGE)));
        let rows = ids.iter().skip(offset).map(|c| self.view(&tree, *c)).collect();
        Ok(Page { scan: self.id, node: id, offset, total, rows })
    }

    /// The totals of the folder `id` and what is in it.
    pub fn scope(&self, id: NodeId) -> Result<Scope> {
        let tree = self.read();
        Self::check(&tree, id)?;
        let n = &tree.nodes[id];
        let mut issues = BTreeMap::new();
        for (_, issue) in tree.issues.iter().filter(|(at, _)| id == ROOT || keep::is_below(&tree, *at, id)) {
            *issues.entry(*issue).or_insert(0) += 1;
        }
        Ok(Scope {
            scan: self.id,
            node: id,
            size: n.size,
            files: tree.files(id),
            dirs: if id == ROOT { tree.dirs } else { keep::dirs_below(&tree, id) },
            partial: n.incomplete || tree.pending(id) > 0,
            issue: n.issue,
            issues,
        })
    }

    /// Items that could not be counted in the folder `under` and below it.
    pub fn issues(&self, under: NodeId, offset: usize, limit: usize) -> Vec<IssueRow> {
        let tree = self.read();
        if (under as usize) >= tree.nodes.len() {
            return Vec::new();
        }
        let rows = tree.issues.iter().filter(|(at, _)| under == ROOT || keep::is_below(&tree, *at, under));
        let rows = rows.skip(offset).take(limit.min(MAX_PAGE));
        rows.map(|(id, issue)| IssueRow {
            issue: *issue,
            path: self.path_in(&tree, *id).to_string_lossy().into_owned(),
        })
        .collect()
    }

    pub fn path(&self, id: NodeId) -> Result<PathBuf> {
        let tree = self.read();
        Self::check(&tree, id)?;
        Ok(self.path_in(&tree, id))
    }

    pub fn node(&self, id: NodeId) -> Result<Located> {
        let tree = self.read();
        Self::check(&tree, id)?;
        let mut ancestors = Vec::new();
        let mut ranks = Vec::new();
        let mut at = id;
        while at != ROOT {
            let parent = tree.nodes[at].parent;
            let me = order(&tree, at);
            ranks.push(tree.children(parent).filter(|c| order(&tree, *c) < me).count());
            ancestors.push(parent);
            at = parent;
        }
        ancestors.reverse();
        ranks.reverse();
        let path = self.path_in(&tree, id);
        Ok(Located {
            scan: self.id,
            view: self.view(&tree, id),
            folder: path.parent().map(|p| PathKey(p.to_path_buf())),
            path: PathKey(path),
            ancestors,
            ranks,
        })
    }

    /// Finds the node for a path, if this scan covers it.
    pub fn locate(&self, path: &Path) -> Option<NodeId> {
        if !paths::is_within(path, &self.root) {
            return None;
        }
        let depth = self.root.components().count();
        let find = |path: &Path| {
            let tree = self.read();
            path.components().skip(depth).try_fold(ROOT, |at, part| {
                let part = part.as_os_str();
                // Exact first: NTFS folders can be case-sensitive.
                let exact = tree.children(at).find(|c| tree.name(*c) == part);
                exact.or_else(|| tree.children(at).find(|c| paths::same_name(tree.name(*c), part)))
            })
        };
        find(path).or_else(|| find(&long_names(path, depth)?))
    }

    /// Recursive totals for the direct children of a folder, by name.
    pub fn child_totals(&self, dir: &Path) -> std::collections::HashMap<Box<OsStr>, (u64, Coverage)> {
        let Some(id) = self.locate(dir) else { return Default::default() };
        let tree = self.read();
        tree.children(id)
            .filter(|c| tree.nodes[*c].kind == Kind::Dir)
            .map(|c| (tree.name(c).into(), (tree.nodes[c].size, self.coverage(&tree, c))))
            .collect()
    }

    /// Slices for the sunburst around `focus`. Siblings smaller than
    /// `min_fraction` of the circle are combined into one slice.
    pub fn chart(&self, focus: NodeId, depth: u32, min_fraction: f64) -> Result<Chart> {
        const MAX_SIBLINGS: usize = 40;
        let tree = self.read();
        Self::check(&tree, focus)?;
        let total = tree.nodes[focus].size;
        let mut arcs = Vec::new();
        if total > 0 {
            let min = min_fraction.clamp(0.001, 0.5);
            let mut stack = vec![(focus, 1u32, 0u64)];
            while let Some((id, ring, base)) = stack.pop() {
                let node = &tree.nodes[id];
                let frac = |v: u64| v as f64 / total as f64;
                let ids = largest(&tree, tree.children(id), MAX_SIBLINGS);
                let mut at = base;
                let mut shown = 0;
                for c in &ids {
                    let n = &tree.nodes[*c];
                    if n.size == 0 || frac(n.size) < min {
                        break;
                    }
                    shown += 1;
                    arcs.push(Arc2 {
                        id: Some(*c),
                        parent: id,
                        depth: ring,
                        start: frac(at),
                        end: frac(at + n.size),
                        size: n.size,
                        name: tree.name(*c).to_string_lossy().into_owned(),
                        kind: n.kind,
                        count: 1,
                        offset: 0,
                    });
                    if ring < depth.min(8) && n.kind == Kind::Dir {
                        stack.push((*c, ring + 1, at));
                    }
                    at += n.size;
                }
                let rest = node.size - (at - base);
                if rest > 0 {
                    arcs.push(Arc2 {
                        id: None,
                        parent: id,
                        depth: ring,
                        start: frac(at),
                        end: frac(at + rest),
                        size: rest,
                        name: String::new(),
                        kind: Kind::File,
                        count: tree.count(id) - shown,
                        offset: shown,
                    });
                }
            }
        }
        Ok(Chart { scan: self.id, focus: self.view(&tree, focus), arcs })
    }

    /// Compares a scanned item with the disk, without opening its contents.
    pub fn presence(&self, id: NodeId) -> Result<Presence> {
        let (path, kind, size, modified) = {
            let tree = self.read();
            Self::check(&tree, id)?;
            let n = &tree.nodes[id];
            (self.path_in(&tree, id), n.kind, n.size, n.modified)
        };
        let meta = match std::fs::symlink_metadata(paths::io(&path)) {
            Ok(m) => m,
            Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => {
                return Ok(Presence::Missing)
            }
            Err(e) => return Err(e.into()),
        };
        let same = if id == ROOT {
            true
        } else {
            kind == kind_of(meta.file_type())
                && (kind != Kind::File || (meta.len() == size && modified_ms(&meta) == modified))
        };
        Ok(if same { Presence::Present } else { Presence::Changed })
    }

    /// Visits the items below `from`, each folder before its contents. When
    /// `visit` returns false for a folder, what is inside it is skipped.
    pub fn walk(&self, from: NodeId, visit: &mut dyn FnMut(&Entry) -> bool) -> Result<()> {
        let tree = self.read();
        Self::check(&tree, from)?;
        let mut stack = vec![(from, self.path_in(&tree, from))];
        while let Some((id, path)) = stack.pop() {
            for c in tree.children(id) {
                let n = &tree.nodes[c];
                let entry = Entry {
                    id: c,
                    path: path.join(tree.name(c)),
                    kind: n.kind,
                    size: n.size,
                    modified: (n.modified != NO_TIME).then_some(n.modified),
                };
                if visit(&entry) && n.kind == Kind::Dir && n.issue.is_none() {
                    stack.push((c, entry.path));
                }
            }
        }
        Ok(())
    }
}

/// An item as `Scan::walk` sees it.
#[derive(Clone, Debug)]
pub struct Entry {
    pub id: NodeId,
    pub path: PathBuf,
    pub kind: Kind,
    pub size: u64,
    pub modified: Option<i64>,
}

/// Reading a folder. Windows gives everything needed with the listing, so
/// no item is opened and nothing is downloaded.
#[cfg(windows)]
pub(crate) mod sys {
    use super::{Batch, Found, Issue, Kind};
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::path::Path;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{CloseHandle, ERROR_FILE_NOT_FOUND, ERROR_NO_MORE_FILES, FILETIME, HANDLE};
    use windows::Win32::Storage::FileSystem::*;

    const DIRECTORY: u32 = 0x10;
    const REPARSE_POINT: u32 = 0x400;
    /// Symbolic links, junctions and mount points.
    const NAME_SURROGATE: u32 = 0x2000_0000;
    /// From 1601, where Windows counts from, to 1970, in 100 ns steps.
    const EPOCH: i64 = 116_444_736_000_000_000;
    const DOT: u16 = b'.' as u16;
    const SEP: u16 = b'\\' as u16;

    type Listed = std::io::Result<Option<std::io::Error>>;

    fn io(e: &windows::core::Error) -> std::io::Error {
        match e.code().0 as u32 {
            hr if hr >> 16 == 0x8007 => std::io::Error::from_raw_os_error((hr & 0xFFFF) as i32),
            _ => std::io::Error::other(e.clone()),
        }
    }

    fn ticks(t: FILETIME) -> u64 {
        u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime)
    }

    /// Lists `path` into `batch`, calling `each` after every item until it
    /// returns false. `Ok(Some)` when listing failed part way.
    pub(super) fn list(path: &Path, batch: &mut Batch, each: &mut dyn FnMut(&mut Batch) -> bool) -> Listed {
        let mut name = Vec::new();
        let listed = with_ids(path, &mut |d, wide| {
            let ident = file_id(d.FileId) ^ (d.CreationTime as u64).rotate_left(32);
            let found = found(d.FileAttributes, d.ReparsePointTag, d.EndOfFile as u64, d.LastWriteTime, ident);
            !push(batch, &mut name, wide, found) || each(batch)
        });
        listed.unwrap_or_else(|| by_find(path, batch, each))
    }

    /// Lists `path` with each item's file id, which, unlike its creation
    /// time, no folder made in the same clock tick or copied with its times
    /// shares, calling `each` with every item and its name, `.` and `..` too,
    /// until it returns false. `None` where the file system has no such listing.
    pub(crate) fn with_ids(path: &Path, each: &mut dyn FnMut(&FILE_ID_EXTD_DIR_INFO, &[u16]) -> bool) -> Option<Listed> {
        // Opened as a folder, which the trailing separator says; without it
        // opening takes several times as long.
        let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
        if wide.last() != Some(&SEP) {
            wide.push(SEP);
        }
        wide.push(0);
        let share = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
        let access = FILE_LIST_DIRECTORY.0 | SYNCHRONIZE.0;
        let dir = unsafe { CreateFileW(PCWSTR(wide.as_ptr()), access, share, None, OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS, None) };
        let dir = dir.ok()?;
        let mut buf = vec![0u64; 8192];
        let mut first = true;
        let ended = 'list: loop {
            let size = size_of_val(buf.as_slice()) as u32;
            if let Err(e) = unsafe { GetFileInformationByHandleEx(dir, FileIdExtdDirectoryInfo, buf.as_mut_ptr().cast(), size) } {
                break if e.code() == ERROR_NO_MORE_FILES.to_hresult() {
                    Some(Ok(None))
                } else if first {
                    None
                } else {
                    Some(Ok(Some(io(&e))))
                };
            }
            first = false;
            let mut at = buf.as_ptr().cast::<u8>();
            loop {
                let entry = at.cast::<FILE_ID_EXTD_DIR_INFO>();
                let (d, wide) = unsafe {
                    let len = (*entry).FileNameLength as usize / 2;
                    (&*entry, std::slice::from_raw_parts((&raw const (*entry).FileName).cast::<u16>(), len))
                };
                if !each(d, wide) {
                    break 'list Some(Ok(None));
                }
                if d.NextEntryOffset == 0 {
                    break;
                }
                at = unsafe { at.add(d.NextEntryOffset as usize) };
            }
        };
        let _ = unsafe { CloseHandle(dir) };
        ended
    }

    /// The file id folded into 64 bits.
    pub(crate) fn file_id(id: FILE_ID_128) -> u64 {
        let id = u128::from_le_bytes(id.Identifier);
        (id ^ id >> 64) as u64
    }

    fn by_find(path: &Path, batch: &mut Batch, each: &mut dyn FnMut(&mut Batch) -> bool) -> Listed {
        let pattern: Vec<u16> = path.join("*").as_os_str().encode_wide().chain([0]).collect();
        let mut d = WIN32_FIND_DATAW::default();
        let first = unsafe {
            FindFirstFileExW(
                PCWSTR(pattern.as_ptr()),
                FindExInfoBasic,
                (&raw mut d).cast(),
                FindExSearchNameMatch,
                None,
                FIND_FIRST_EX_LARGE_FETCH,
            )
        };
        let handle: HANDLE = match first {
            Ok(h) => h,
            // A drive root has no `.` entry, so an empty one matches nothing.
            Err(e) if e.code() == ERROR_FILE_NOT_FOUND.to_hresult() => return Ok(None),
            Err(e) => return Err(io(&e)),
        };
        let mut name = Vec::new();
        let ended = loop {
            let wide = &d.cFileName[..d.cFileName.iter().position(|c| *c == 0).unwrap_or(d.cFileName.len())];
            let size = u64::from(d.nFileSizeHigh) << 32 | u64::from(d.nFileSizeLow);
            let written = ticks(d.ftLastWriteTime) as i64;
            // Creation time, which a rename keeps.
            let found = found(d.dwFileAttributes, d.dwReserved0, size, written, ticks(d.ftCreationTime));
            if push(batch, &mut name, wide, found) && !each(batch) {
                break None;
            }
            if let Err(e) = unsafe { FindNextFileW(handle, &mut d) } {
                break (e.code() != ERROR_NO_MORE_FILES.to_hresult()).then(|| io(&e));
            }
        };
        let _ = unsafe { FindClose(handle) };
        Ok(ended)
    }

    /// Adds an item named in UTF-16, unless it is `.` or `..`.
    fn push(batch: &mut Batch, name: &mut Vec<u8>, wide: &[u16], found: Found) -> bool {
        if wide == [DOT] || wide == [DOT, DOT] {
            return false;
        }
        name.clear();
        for c in char::decode_utf16(wide.iter().copied()) {
            match c {
                Ok(c) => name.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes()),
                Err(_) => {
                    name.clear();
                    name.extend_from_slice(std::ffi::OsString::from_wide(wide).as_encoded_bytes());
                    break;
                }
            }
        }
        batch.push(name, found);
        true
    }

    /// As `std::fs::Metadata` would read the same listing.
    fn found(a: u32, tag: u32, size: u64, written: i64, ident: u64) -> Found {
        let kind = if a & REPARSE_POINT != 0 && tag & NAME_SURROGATE != 0 {
            Kind::Link
        } else if a & DIRECTORY != 0 {
            Kind::Dir
        } else {
            Kind::File
        };
        let issue = match kind {
            Kind::Link => Some(Issue::Link),
            Kind::Dir if crate::platform::recalls(a) => Some(Issue::Cloud),
            _ => None,
        };
        Found {
            name: (0, 0),
            kind,
            online: kind == Kind::File && !crate::platform::present(a),
            // Sizes count what a file holds, wherever it is kept.
            size: if kind == Kind::File { size } else { 0 },
            modified: (written - EPOCH) / 10_000,
            ident,
            issue,
        }
    }
}

#[cfg(not(windows))]
mod sys {
    use super::{ident, kind_of, modified_ms, platform, Batch, Found, Issue, Kind, NO_TIME};
    use std::path::Path;

    pub(super) fn list(
        path: &Path,
        batch: &mut Batch,
        each: &mut dyn FnMut(&mut Batch) -> bool,
    ) -> std::io::Result<Option<std::io::Error>> {
        for entry in std::fs::read_dir(path)? {
            match entry {
                Ok(entry) => batch.push(entry.file_name().as_encoded_bytes(), found(&entry)),
                // An enumeration that fails once keeps failing.
                Err(e) => return Ok(Some(e)),
            }
            if !each(batch) {
                break;
            }
        }
        Ok(None)
    }

    fn found(entry: &std::fs::DirEntry) -> Found {
        let meta = match entry.metadata() {
            Ok(m) => m,
            Err(e) => {
                let kind = entry.file_type().map_or(Kind::File, kind_of);
                let issue = Some(Issue::from_io(&e));
                return Found { name: (0, 0), kind, online: false, size: 0, modified: NO_TIME, ident: 0, issue };
            }
        };
        let kind = kind_of(meta.file_type());
        let issue = match kind {
            Kind::Link => Some(Issue::Link),
            Kind::Dir if platform::needs_recall(&meta) => Some(Issue::Cloud),
            _ => None,
        };
        let size = if kind == Kind::File { meta.len() } else { 0 };
        let online = kind == Kind::File && !platform::is_present(&meta);
        let ident = ident(&meta);
        Found { name: (0, 0), kind, online, size, modified: modified_ms(&meta), ident, issue }
    }
}

/// Which folder this is. Linux hands a freed inode number straight to the
/// next new folder, so its creation time, as Windows goes by, tells the two
/// apart where the file system keeps one.
#[cfg(not(windows))]
fn ident(meta: &std::fs::Metadata) -> u64 {
    let born = meta.created().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
    let born = born.map_or(0, |d| d.as_secs().wrapping_mul(1_000_000_000).wrapping_add(u64::from(d.subsec_nanos())));
    std::os::unix::fs::MetadataExt::ino(meta) ^ born.rotate_left(32)
}

/// `path` with 8.3 short names below its first `depth` components spelled
/// out, as change notifications may report them. `None` if it has none.
fn long_names(path: &Path, depth: usize) -> Option<PathBuf> {
    let short = |c: std::path::Component| {
        let name = c.as_os_str().to_string_lossy();
        name.split('~').skip(1).any(|n| n.starts_with(|d: char| d.is_ascii_digit()))
    };
    if !path.components().skip(depth).any(short) {
        return None;
    }
    // Only an existing path can be spelled out; the rest is joined back on.
    let below = path.components().count().saturating_sub(depth);
    path.ancestors().take(below).find_map(|at| Some(platform::long_path(at)?.join(path.strip_prefix(at).ok()?)))
}

/// `is_symlink` covers every name-surrogate reparse point on Windows:
/// symbolic links, junctions and volume mount points.
pub(crate) fn kind_of(t: std::fs::FileType) -> Kind {
    if t.is_symlink() {
        Kind::Link
    } else if t.is_dir() {
        Kind::Dir
    } else {
        Kind::File
    }
}

pub(crate) fn modified_ms(meta: &std::fs::Metadata) -> i64 {
    match meta.modified().map(|t| t.duration_since(UNIX_EPOCH)) {
        Ok(Ok(d)) => d.as_millis() as i64,
        Ok(Err(e)) => -(e.duration().as_millis() as i64),
        Err(_) => NO_TIME,
    }
}

fn order(tree: &Tree, id: NodeId) -> (std::cmp::Reverse<u64>, NodeId) {
    (std::cmp::Reverse(tree.nodes[id].size), id)
}

/// The `k` largest ids in order, without sorting the rest.
fn largest(tree: &Tree, ids: impl IntoIterator<Item = NodeId>, k: usize) -> Vec<NodeId> {
    if k == 0 {
        return vec![];
    }
    let mut v: Vec<NodeId> = ids.into_iter().collect();
    if k < v.len() {
        v.select_nth_unstable_by_key(k - 1, |i| order(tree, *i));
        v.truncate(k);
    }
    v.sort_unstable_by_key(|i| order(tree, *i));
    v
}
