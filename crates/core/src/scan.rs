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

struct Node {
    name: Box<OsStr>,
    children: Vec<NodeId>,
    size: u64,
    files: u64,
    modified: i64,
    /// Tells an item from a later one with the same name; 0 when unknown.
    ident: u64,
    parent: NodeId,
    /// Unfinished folders in this subtree, itself included.
    pending: u32,
    kind: Kind,
    issue: Option<Issue>,
    /// Something in this subtree could not be counted.
    incomplete: bool,
}

#[derive(Default)]
struct Tree {
    nodes: Vec<Node>,
    issues: Vec<(NodeId, Issue)>,
    dirs: u64,
    /// Bytes of files only in the cloud, as far as this scan read them
    /// itself; unknown once restored or refreshed in part.
    cloud: Option<u64>,
}

struct Found {
    name: Box<OsStr>,
    kind: Kind,
    online: bool,
    size: u64,
    modified: i64,
    ident: u64,
    issue: Option<Issue>,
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
        let tree = Tree {
            nodes: vec![Node {
                name: root.as_os_str().into(),
                children: vec![],
                size: 0,
                files: 0,
                modified: NO_TIME,
                ident: 0,
                parent: ROOT,
                pending: 1,
                kind: Kind::Dir,
                issue: None,
                incomplete: false,
            }],
            cloud: Some(0),
            ..Tree::default()
        };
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
            self.read_folder(dir, &path);
            crate::lock(&self.queue).active -= 1;
            self.wake.notify_all();
        }
    }

    fn read_folder(&self, dir: NodeId, path: &Path) {
        let entries = match std::fs::read_dir(paths::io(path)) {
            Ok(e) => e,
            Err(e) => return self.apply(dir, vec![], &[Issue::from_io(&e)], true),
        };
        let mut batch = Vec::new();
        let mut issues = Vec::new();
        for entry in entries {
            if !self.running() {
                return;
            }
            let entry = match entry {
                Ok(e) => e,
                Err(e) => {
                    issues.push(Issue::from_io(&e));
                    // An enumeration that fails once keeps failing.
                    break;
                }
            };
            batch.push(inspect(&entry));
            if batch.len() == BATCH {
                self.apply(dir, std::mem::take(&mut batch), &[], false);
            }
        }
        self.apply(dir, batch, &issues, true);
    }

    /// Adds children to `dir` and updates it and its ancestors in one step.
    fn apply(&self, dir: NodeId, found: Vec<Found>, dir_issues: &[Issue], finished: bool) {
        let mut queued = Vec::new();
        {
            let mut guard = self.write();
            if !self.running() {
                return;
            }
            let tree = &mut *guard;
            let (mut size, mut files, mut incomplete) = (0u64, 0u64, !dir_issues.is_empty());
            for f in found {
                let id = tree.nodes.len() as NodeId;
                let enter = f.kind == Kind::Dir && f.issue.is_none() && !(dir == ROOT && self.keep.skips(&f.name, f.ident));
                if f.kind == Kind::Dir {
                    tree.dirs += 1;
                }
                if enter {
                    queued.push(id);
                }
                if let Some(issue) = f.issue {
                    tree.issues.push((id, issue));
                    incomplete = true;
                }
                let is_file = f.kind == Kind::File;
                size = size.saturating_add(f.size);
                files += u64::from(is_file);
                if f.online {
                    tree.cloud = tree.cloud.map(|c| c.saturating_add(f.size));
                }
                tree.nodes.push(Node {
                    name: f.name,
                    children: vec![],
                    size: f.size,
                    files: u64::from(is_file),
                    modified: f.modified,
                    ident: f.ident,
                    parent: dir,
                    pending: u32::from(enter),
                    kind: f.kind,
                    issue: f.issue,
                    incomplete: f.issue.is_some(),
                });
                tree.nodes[dir as usize].children.push(id);
            }
            for issue in dir_issues {
                tree.nodes[dir as usize].issue = Some(*issue);
                tree.issues.push((dir, *issue));
            }
            let added = queued.len() as u32;
            let mut at = dir;
            loop {
                let n = &mut tree.nodes[at as usize];
                n.size = n.size.saturating_add(size);
                n.files += files;
                n.pending = n.pending + added - u32::from(finished);
                n.incomplete |= incomplete;
                if at == ROOT {
                    break;
                }
                at = n.parent;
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
            let n = &tree.nodes[id as usize];
            names.push(&n.name);
            id = n.parent;
        }
        let mut path = self.root.clone();
        path.extend(names.iter().rev().map(|n| Path::new(&***n)));
        path
    }

    fn coverage(&self, n: &Node) -> Coverage {
        if n.kind == Kind::Link || n.issue == Some(Issue::Cloud) {
            Coverage::Skipped
        } else if n.issue == Some(Issue::Denied) && n.children.is_empty() {
            Coverage::Denied
        } else if n.pending > 0 && self.running() {
            Coverage::Computing
        } else if n.incomplete || n.pending > 0 {
            Coverage::Partial
        } else {
            Coverage::Complete
        }
    }

    fn view(&self, tree: &Tree, id: NodeId) -> NodeView {
        let n = &tree.nodes[id as usize];
        let whole = if id == ROOT { n.size } else { tree.nodes[n.parent as usize].size };
        NodeView {
            id,
            parent: (id != ROOT).then_some(n.parent),
            name: if id == ROOT { paths::display_name(&self.root) } else { n.name.to_string_lossy().into_owned() },
            kind: n.kind,
            size: n.size,
            share: if whole == 0 { 0.0 } else { n.size as f64 / whole as f64 },
            files: n.files,
            children: n.children.len(),
            coverage: self.coverage(n),
            issue: n.issue,
            modified: (n.modified != NO_TIME).then_some(n.modified),
        }
    }

    fn check(tree: &Tree, id: NodeId) -> Result<()> {
        if (id as usize) < tree.nodes.len() { Ok(()) } else { Err(Code::Expired.into()) }
    }

    pub fn summary(&self) -> Summary {
        let tree = self.read();
        let root = &tree.nodes[0];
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
            files: root.files,
            dirs: tree.dirs,
            partial: root.incomplete || root.pending > 0,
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
        let total = tree.nodes[id as usize].children.len();
        let ids = largest(&tree, &tree.nodes[id as usize].children, offset.saturating_add(limit.min(MAX_PAGE)));
        let rows = ids.iter().skip(offset).map(|c| self.view(&tree, *c)).collect();
        Ok(Page { scan: self.id, node: id, offset, total, rows })
    }

    pub fn issues(&self, offset: usize, limit: usize) -> Vec<IssueRow> {
        let tree = self.read();
        let rows = tree.issues.iter().skip(offset).take(limit.min(MAX_PAGE));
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
            let parent = tree.nodes[at as usize].parent;
            let me = order(&tree, at);
            ranks.push(tree.nodes[parent as usize].children.iter().filter(|c| order(&tree, **c) < me).count());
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
                let children = &tree.nodes[at as usize].children;
                let name = |c: &&NodeId| &*tree.nodes[**c as usize].name;
                // Exact first: NTFS folders can be case-sensitive.
                let exact = children.iter().find(|c| name(c) == part.as_os_str());
                exact.or_else(|| children.iter().find(|c| paths::same_name(name(c), part.as_os_str()))).copied()
            })
        };
        find(path).or_else(|| find(&long_names(path, depth)?))
    }

    /// Recursive totals for the direct children of a folder, by name.
    pub fn child_totals(&self, dir: &Path) -> std::collections::HashMap<Box<OsStr>, (u64, Coverage)> {
        let Some(id) = self.locate(dir) else { return Default::default() };
        let tree = self.read();
        let ids = &tree.nodes[id as usize].children;
        ids.iter()
            .map(|c| &tree.nodes[*c as usize])
            .filter(|n| n.kind == Kind::Dir)
            .map(|n| (n.name.clone(), (n.size, self.coverage(n))))
            .collect()
    }

    /// Slices for the sunburst around `focus`. Siblings smaller than
    /// `min_fraction` of the circle are combined into one slice.
    pub fn chart(&self, focus: NodeId, depth: u32, min_fraction: f64) -> Result<Chart> {
        const MAX_SIBLINGS: usize = 40;
        let tree = self.read();
        Self::check(&tree, focus)?;
        let total = tree.nodes[focus as usize].size;
        let mut arcs = Vec::new();
        if total > 0 {
            let min = min_fraction.clamp(0.001, 0.5);
            let mut stack = vec![(focus, 1u32, 0u64)];
            while let Some((id, ring, base)) = stack.pop() {
                let node = &tree.nodes[id as usize];
                let frac = |v: u64| v as f64 / total as f64;
                let ids = largest(&tree, &node.children, MAX_SIBLINGS);
                let mut at = base;
                let mut shown = 0;
                for c in &ids {
                    let n = &tree.nodes[*c as usize];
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
                        name: n.name.to_string_lossy().into_owned(),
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
                        count: node.children.len() - shown,
                        offset: shown,
                    });
                }
            }
        }
        Ok(Chart { scan: self.id, focus: self.view(&tree, focus), arcs })
    }

    /// Largest matching items below `focus`. `direct` limits to its children.
    pub fn top(
        &self,
        focus: NodeId,
        kind: Kind,
        direct: bool,
        before: Option<i64>,
        limit: usize,
    ) -> Result<Vec<NodeId>> {
        let tree = self.read();
        Self::check(&tree, focus)?;
        let mut hits = Vec::new();
        let mut stack = vec![focus];
        while let Some(id) = stack.pop() {
            for c in &tree.nodes[id as usize].children {
                let n = &tree.nodes[*c as usize];
                let old = before.is_none_or(|t| n.modified != NO_TIME && n.modified < t);
                if n.kind == kind && n.size > 0 && old {
                    hits.push(*c);
                }
                if !direct && n.kind == Kind::Dir {
                    stack.push(*c);
                }
            }
        }
        Ok(largest(&tree, &hits, limit))
    }

    /// Sum of the given nodes, counting nested ones once.
    pub fn combined_size(&self, ids: &[NodeId]) -> u64 {
        let tree = self.read();
        let set: std::collections::HashSet<_> =
            ids.iter().copied().filter(|i| (*i as usize) < tree.nodes.len()).collect();
        let nested = |id: NodeId| {
            let mut at = id;
            while at != ROOT {
                at = tree.nodes[at as usize].parent;
                if set.contains(&at) {
                    return true;
                }
            }
            false
        };
        set.iter().filter(|i| !nested(**i)).map(|i| tree.nodes[*i as usize].size).sum()
    }

    /// Compares a scanned item with the disk, without opening its contents.
    pub fn presence(&self, id: NodeId) -> Result<Presence> {
        let (path, kind, size, modified) = {
            let tree = self.read();
            Self::check(&tree, id)?;
            let n = &tree.nodes[id as usize];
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
            for c in &tree.nodes[id as usize].children {
                let n = &tree.nodes[*c as usize];
                let entry = Entry {
                    id: *c,
                    path: path.join(&*n.name),
                    kind: n.kind,
                    size: n.size,
                    modified: (n.modified != NO_TIME).then_some(n.modified),
                };
                if visit(&entry) && n.kind == Kind::Dir && n.issue.is_none() {
                    stack.push((*c, entry.path));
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

/// Reads an entry's metadata from the directory listing. Windows supplies it
/// with the listing itself, so no file is opened and nothing is downloaded.
fn inspect(entry: &std::fs::DirEntry) -> Found {
    let name = entry.file_name().into_boxed_os_str();
    let meta = match entry.metadata() {
        Ok(m) => m,
        Err(e) => {
            let kind = entry.file_type().map_or(Kind::File, kind_of);
            return Found { name, kind, online: false, size: 0, modified: NO_TIME, ident: 0, issue: Some(Issue::from_io(&e)) };
        }
    };
    let kind = kind_of(meta.file_type());
    let issue = match kind {
        Kind::Link => Some(Issue::Link),
        Kind::Dir if platform::needs_recall(&meta) => Some(Issue::Cloud),
        _ => None,
    };
    // Sizes count what a file holds, wherever it is kept.
    let size = if kind == Kind::File { meta.len() } else { 0 };
    let online = kind == Kind::File && !platform::is_present(&meta);
    Found { name, kind, online, size, modified: modified_ms(&meta), ident: ident(&meta), issue }
}

/// Creation time on Windows, which a rename keeps; the inode elsewhere.
fn ident(meta: &std::fs::Metadata) -> u64 {
    #[cfg(windows)]
    {
        std::os::windows::fs::MetadataExt::creation_time(meta)
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::MetadataExt::ino(meta)
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = meta;
        0
    }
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
    (std::cmp::Reverse(tree.nodes[id as usize].size), id)
}

/// The `k` largest ids in order, without sorting the rest.
fn largest(tree: &Tree, ids: &[NodeId], k: usize) -> Vec<NodeId> {
    let mut v = ids.to_vec();
    if k == 0 {
        return vec![];
    }
    if k < v.len() {
        v.select_nth_unstable_by_key(k - 1, |i| order(tree, *i));
        v.truncate(k);
    }
    v.sort_unstable_by_key(|i| order(tree, *i));
    v
}
