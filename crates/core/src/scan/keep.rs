//! Keeping results: a plain copy of a tree for saving and comparing, results
//! restored from such a copy, and folders read again in place.
//!
//! Reading a folder again keeps the ids of everything that is still there,
//! so what is selected on screen stays selected. Items that are gone are only
//! unlinked from their folder.

use super::*;
use crate::scan_diff::{self, Comparison, Item};
use crate::trend::Sample;
use std::collections::HashMap;
use std::ffi::OsString;
use std::sync::atomic::AtomicI64;
use std::sync::OnceLock;

const NONE: i64 = i64::MIN;

pub(super) struct State {
    /// Folders right below the root that a helper scan does not enter, by
    /// name and identity, so that one moved in under the same name is read.
    skip: OnceLock<Vec<(Box<OsStr>, u64)>>,
    /// When the copy that is shown was saved, until it has been read again.
    cached: AtomicI64,
    refreshing: AtomicBool,
    live: AtomicBool,
    closed: AtomicBool,
    version: AtomicU64,
    /// The scan that is reading a folder again, so that it can be stopped.
    helper: Mutex<Option<Arc<Scan>>>,
    /// One folder is read again at a time.
    serial: Mutex<()>,
    baseline: Mutex<Option<Baseline>>,
}

/// What results are compared with.
#[derive(Clone, Debug)]
pub enum Baseline {
    /// An earlier analysis of the same folder.
    Scan(Arc<Snapshot>),
    /// A daily size record of the drive, which holds only big folders.
    Trend(Arc<Sample>),
}

impl Default for State {
    fn default() -> Self {
        Self {
            skip: OnceLock::new(),
            cached: AtomicI64::new(NONE),
            refreshing: AtomicBool::new(false),
            live: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            version: AtomicU64::new(0),
            helper: Mutex::default(),
            serial: Mutex::default(),
            baseline: Mutex::default(),
        }
    }
}

impl State {
    pub(super) fn skips(&self, name: &OsStr, ident: u64) -> bool {
        self.skip.get().is_some_and(|s| s.iter().any(|(n, i)| **n == *name && *i == ident))
    }

    pub(super) fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        self.live.store(false, Ordering::SeqCst);
        if let Some(helper) = crate::lock(&self.helper).as_ref() {
            helper.cancel();
        }
    }

    pub(super) fn is_live(&self) -> bool {
        self.live.load(Ordering::SeqCst)
    }
}

/// How current the results are.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Freshness {
    /// When the saved results on screen were made, until they are read again.
    pub cached: Option<i64>,
    /// Part of the results is being read again.
    pub refreshing: bool,
    /// Changes on disk are being applied as they happen.
    pub live: bool,
    /// Goes up every time the results change after the scan.
    pub version: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refresh {
    Done,
    /// The folder is not in the results, or no longer a folder on disk.
    Missing,
    /// The scan was closed or is still running.
    Stopped,
}

/// A finished tree in plain form, for saving and comparing.
#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
    pub root: PathBuf,
    /// Milliseconds since 1970.
    pub saved_ms: i64,
    pub dirs: u64,
    /// Every item, each folder before its contents. The first is the root.
    pub nodes: Vec<SnapNode>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SnapNode {
    /// Empty for the root.
    pub name: OsString,
    pub kind: Kind,
    pub issue: Option<Issue>,
    pub size: u64,
    pub files: u64,
    /// `i64::MIN` when unknown.
    pub modified: i64,
    pub incomplete: bool,
    /// Items below this one.
    pub below: u32,
}

impl Snapshot {
    pub fn size(&self) -> u64 {
        self.nodes.first().map_or(0, |n| n.size)
    }

    pub fn files(&self) -> u64 {
        self.nodes.first().map_or(0, |n| n.files)
    }

    /// Positions of the items directly in the item at `at`.
    pub fn children(&self, at: usize) -> Vec<usize> {
        let end = at + 1 + self.nodes[at].below as usize;
        let mut out = Vec::new();
        let mut i = at + 1;
        while i < end {
            out.push(i);
            i += 1 + self.nodes[i].below as usize;
        }
        out
    }

    /// The item at a path given by names below the root.
    pub fn find(&self, parts: &[&OsStr]) -> Option<usize> {
        if self.nodes.is_empty() {
            return None;
        }
        parts.iter().try_fold(0, |at, part| {
            let kids = self.children(at);
            let exact = kids.iter().find(|c| self.nodes[**c].name == **part);
            exact.or_else(|| kids.iter().find(|c| paths::same_name(&self.nodes[**c].name, part))).copied()
        })
    }

    /// Checks the structure, since it may come from a damaged file.
    pub fn is_valid(&self) -> bool {
        let Some(root) = self.nodes.first() else { return false };
        if root.below as usize != self.nodes.len() - 1 {
            return false;
        }
        let mut ends = vec![self.nodes.len()];
        for (i, n) in self.nodes.iter().enumerate() {
            while ends.last().is_some_and(|e| *e <= i) {
                ends.pop();
            }
            let end = i + 1 + n.below as usize;
            if ends.last().is_none_or(|e| end > *e) {
                return false;
            }
            ends.push(end);
        }
        true
    }
}

impl Scan {
    pub fn freshness(&self) -> Freshness {
        let cached = self.keep.cached.load(Ordering::SeqCst);
        Freshness {
            cached: (cached != NONE).then_some(cached),
            refreshing: self.keep.refreshing.load(Ordering::SeqCst),
            live: self.keep.is_live(),
            version: self.keep.version.load(Ordering::SeqCst),
        }
    }

    /// Closed scans are neither kept up to date nor saved.
    pub fn closed(&self) -> bool {
        self.keep.closed.load(Ordering::SeqCst)
    }

    pub fn set_live(&self, live: bool) {
        self.keep.live.store(live && !self.closed(), Ordering::SeqCst);
    }

    /// Results restored from a saved copy look like a finished scan.
    pub fn restore(id: u64, snap: &Snapshot) -> Result<Arc<Self>> {
        if !snap.is_valid() {
            return Err(Error::new(Code::Io, "damaged snapshot"));
        }
        let scan = Self::create(id, snap.root.clone())?;
        let mut tree = Tree { nodes: Vec::with_capacity(snap.nodes.len()), issues: vec![], dirs: snap.dirs, cloud: None };
        // Folders whose contents are still being added, with where they end.
        let mut open: Vec<(NodeId, usize)> = Vec::new();
        for (i, s) in snap.nodes.iter().enumerate() {
            while open.last().is_some_and(|(_, end)| *end <= i) {
                open.pop();
            }
            let id = i as NodeId;
            let parent = open.last().map_or(ROOT, |(p, _)| *p);
            if i > 0 {
                tree.nodes[parent as usize].children.push(id);
            }
            if let Some(issue) = s.issue {
                tree.issues.push((id, issue));
            }
            tree.nodes.push(Node {
                name: if i == 0 { snap.root.as_os_str().into() } else { s.name.as_os_str().into() },
                children: vec![],
                size: s.size,
                files: s.files,
                modified: s.modified,
                ident: 0,
                parent,
                pending: 0,
                kind: s.kind,
                issue: s.issue,
                incomplete: s.incomplete,
            });
            open.push((id, i + 1 + s.below as usize));
        }
        *scan.write() = tree;
        scan.status.store(Status::Done as u8, Ordering::SeqCst);
        scan.first_ms.store(0, Ordering::SeqCst);
        scan.total_ms.store(0, Ordering::SeqCst);
        scan.keep.cached.store(snap.saved_ms, Ordering::SeqCst);
        Ok(scan)
    }

    /// A plain copy of the reachable tree.
    pub fn export(&self, saved_ms: i64) -> Snapshot {
        let tree = self.read();
        let mut nodes: Vec<SnapNode> = Vec::with_capacity(tree.nodes.len());
        let mut dirs = 0;
        // `Some(id)` enters an item, `None` closes the last one entered.
        let mut stack = vec![Some(ROOT)];
        let mut entered: Vec<usize> = Vec::new();
        while let Some(step) = stack.pop() {
            let Some(id) = step else {
                let at = entered.pop().unwrap_or_default();
                nodes[at].below = (nodes.len() - at - 1) as u32;
                continue;
            };
            let n = &tree.nodes[id as usize];
            dirs += u64::from(id != ROOT && n.kind == Kind::Dir);
            entered.push(nodes.len());
            nodes.push(SnapNode {
                name: if id == ROOT { OsString::new() } else { n.name.to_os_string() },
                kind: n.kind,
                issue: n.issue,
                size: n.size,
                files: n.files,
                modified: n.modified,
                incomplete: n.incomplete || n.pending > 0,
                below: 0,
            });
            stack.push(None);
            stack.extend(n.children.iter().rev().map(|c| Some(*c)));
        }
        Snapshot { root: self.root.clone(), saved_ms, dirs, nodes }
    }

    /// The saved results are no longer what is shown.
    pub fn mark_current(&self) {
        self.keep.cached.store(NONE, Ordering::SeqCst);
    }

    /// Reads the folder at `dir` again and puts the result in place. `deep`
    /// reads everything below it; otherwise folders that are still there keep
    /// their totals, and only new ones, or ones that took the name of another,
    /// are read in full.
    pub fn refresh(&self, dir: &Path, deep: bool) -> Refresh {
        let _serial = crate::lock(&self.keep.serial);
        if self.closed() || self.status() == Status::Running {
            return Refresh::Stopped;
        }
        let Some(at) = self.locate(dir) else { return Refresh::Missing };
        let keep: Vec<(Box<OsStr>, u64)> = {
            let tree = self.read();
            let n = &tree.nodes[at as usize];
            if n.kind != Kind::Dir {
                return Refresh::Missing;
            }
            if matches!(n.issue, Some(Issue::Link | Issue::Cloud)) {
                return Refresh::Done;
            }
            if deep {
                vec![]
            } else {
                let dirs = n.children.iter().map(|c| &tree.nodes[*c as usize]);
                dirs.filter(|c| c.kind == Kind::Dir && c.issue.is_none()).map(|c| (c.name.clone(), c.ident)).collect()
            }
        };
        let path = self.path(at).unwrap_or_else(|_| dir.to_path_buf());
        let Ok(helper) = Scan::create(0, path) else { return Refresh::Missing };
        let _ = helper.keep.skip.set(keep.clone());
        *crate::lock(&self.keep.helper) = Some(Arc::clone(&helper));
        self.keep.refreshing.store(true, Ordering::SeqCst);
        // A close that came before the helper was registered.
        if self.closed() {
            helper.cancel();
        }
        helper.run(&|_| {});
        *crate::lock(&self.keep.helper) = None;
        let result = if helper.status() == Status::Done && !self.closed() {
            let fresh = helper.read();
            self.graft(&mut self.write(), at, &fresh, &keep);
            if deep && at == ROOT {
                self.total_ms.store(helper.summary().elapsed_ms, Ordering::SeqCst);
            }
            self.keep.version.fetch_add(1, Ordering::SeqCst);
            Refresh::Done
        } else {
            Refresh::Stopped
        };
        self.keep.refreshing.store(false, Ordering::SeqCst);
        result
    }

    /// Replaces what is below `at` with `fresh`, matching items by name.
    fn graft(&self, tree: &mut Tree, at: NodeId, fresh: &Tree, keep: &[(Box<OsStr>, u64)]) {
        let before = {
            let n = &tree.nodes[at as usize];
            (n.size, n.files, n.pending)
        };
        let dirs_before = dirs_below(tree, at);
        tree.cloud = if at == ROOT { fresh.cloud } else { None };
        let issues = std::mem::take(&mut tree.issues);
        tree.issues = issues.into_iter().filter(|(id, _)| !is_below(tree, *id, at)).collect();

        tree.nodes[at as usize].issue = fresh.nodes[ROOT as usize].issue;
        let mut grafted = Vec::new();
        let mut stack = vec![(at, ROOT)];
        while let Some((live, from)) = stack.pop() {
            grafted.push(live);
            let old = std::mem::take(&mut tree.nodes[live as usize].children);
            let mut by_name: HashMap<Box<OsStr>, NodeId> =
                old.into_iter().map(|c| (tree.nodes[c as usize].name.clone(), c)).collect();
            let mut kids = Vec::with_capacity(fresh.nodes[from as usize].children.len());
            for &fc in &fresh.nodes[from as usize].children {
                let f = &fresh.nodes[fc as usize];
                let reused = by_name.remove(&f.name).filter(|c| tree.nodes[*c as usize].kind == f.kind);
                let id = reused.unwrap_or_else(|| {
                    tree.nodes.push(Node {
                        name: f.name.clone(),
                        children: vec![],
                        size: 0,
                        files: 0,
                        modified: NO_TIME,
                        ident: 0,
                        parent: live,
                        pending: 0,
                        kind: f.kind,
                        issue: None,
                        incomplete: false,
                    });
                    (tree.nodes.len() - 1) as NodeId
                });
                let n = &mut tree.nodes[id as usize];
                let kept = reused.is_some()
                    && from == ROOT
                    && f.kind == Kind::Dir
                    && f.issue.is_none()
                    && n.issue.is_none()
                    && keep.iter().any(|(k, i)| **k == *f.name && *i == f.ident);
                (n.modified, n.ident) = (f.modified, f.ident);
                if !kept {
                    n.issue = f.issue;
                    if f.kind == Kind::Dir {
                        stack.push((id, fc));
                    } else {
                        n.children.clear();
                        (n.size, n.files, n.pending, n.incomplete) = (f.size, f.files, 0, f.incomplete);
                    }
                }
                kids.push(id);
            }
            tree.nodes[live as usize].children = kids;
        }
        // Contents before their folders.
        for &id in grafted.iter().rev() {
            let n = &tree.nodes[id as usize];
            let mut sum = (0u64, 0u64, 0u32, n.issue.is_some());
            for c in &n.children {
                let c = &tree.nodes[*c as usize];
                sum = (sum.0.saturating_add(c.size), sum.1 + c.files, sum.2 + c.pending, sum.3 | c.incomplete);
            }
            let n = &mut tree.nodes[id as usize];
            (n.size, n.files, n.pending, n.incomplete) = sum;
        }

        let after = {
            let n = &tree.nodes[at as usize];
            (n.size, n.files, n.pending)
        };
        let mut child = at;
        while child != ROOT {
            let parent = tree.nodes[child as usize].parent;
            let incomplete = tree.nodes[parent as usize].issue.is_some()
                || tree.nodes[parent as usize].children.iter().any(|c| tree.nodes[*c as usize].incomplete);
            let p = &mut tree.nodes[parent as usize];
            p.size = p.size.saturating_sub(before.0).saturating_add(after.0);
            p.files = p.files.saturating_sub(before.1) + after.1;
            p.pending = p.pending.saturating_sub(before.2) + after.2;
            p.incomplete = incomplete;
            child = parent;
        }
        tree.dirs = tree.dirs.saturating_sub(dirs_before) + dirs_below(tree, at);
        let mut stack = vec![at];
        while let Some(id) = stack.pop() {
            let n = &tree.nodes[id as usize];
            if let Some(issue) = n.issue {
                tree.issues.push((id, issue));
            }
            stack.extend(&n.children);
        }
    }

    /// Compares the item `id` with a saved copy, if one was chosen.
    pub fn set_baseline(&self, base: Option<Baseline>) {
        *crate::lock(&self.keep.baseline) = base;
    }

    pub fn baseline(&self) -> Option<Baseline> {
        crate::lock(&self.keep.baseline).clone()
    }

    /// What changed directly in `id` since the chosen saved copy.
    pub fn compare(&self, id: NodeId) -> Result<Comparison> {
        let base = match self.baseline().ok_or(Error::from(Code::Expired))? {
            Baseline::Scan(snap) => snap,
            Baseline::Trend(sample) => return self.compare_record(id, &sample),
        };
        let tree = self.read();
        Self::check(&tree, id)?;
        let mut names = Vec::new();
        let mut at = id;
        while at != ROOT {
            names.push(&*tree.nodes[at as usize].name);
            at = tree.nodes[at as usize].parent;
        }
        names.reverse();
        let then = base.find(&names);
        let before: Vec<Item> = then.map_or_else(Vec::new, |b| {
            let kids = base.children(b);
            kids.iter().map(|c| &base.nodes[*c]).map(|n| Item { name: n.name.clone(), kind: n.kind, size: n.size, id: None }).collect()
        });
        let node = &tree.nodes[id as usize];
        let after: Vec<Item> = node
            .children
            .iter()
            .map(|c| {
                let n = &tree.nodes[*c as usize];
                Item { name: n.name.to_os_string(), kind: n.kind, size: n.size, id: Some(*c) }
            })
            .collect();
        let rows = scan_diff::diff(before, after);
        Ok(Comparison {
            scan: self.id,
            node: id,
            saved_ms: base.saved_ms,
            before: then.map(|b| base.nodes[b].size),
            after: node.size,
            total: rows.len(),
            rows: rows.into_iter().take(MAX_PAGE).collect(),
            coarse: false,
            partial: false,
            recorded: None,
        })
    }

    /// What changed directly in `id` since a daily size record. Folders the
    /// record names are compared one by one, and all else as one row.
    fn compare_record(&self, id: NodeId, sample: &Sample) -> Result<Comparison> {
        let tree = self.read();
        Self::check(&tree, id)?;
        let mut names = Vec::new();
        let mut at = id;
        while at != ROOT {
            names.push(&*tree.nodes[at as usize].name);
            at = tree.nodes[at as usize].parent;
        }
        let mut path = self.root.clone();
        path.extend(names.iter().rev());
        let node = &tree.nodes[id as usize];
        let mut out = Comparison {
            scan: self.id,
            node: id,
            saved_ms: sample.saved_ms,
            before: None,
            after: node.size,
            total: 0,
            rows: vec![],
            coarse: true,
            partial: false,
            recorded: None,
        };
        let Some(then) = sample.find(&path) else {
            let near = path.ancestors().skip(1).find_map(|a| sample.find(a));
            out.recorded = near.map(|n| sample.path(n).to_string_lossy().into_owned());
            return Ok(out);
        };
        let kids: Vec<usize> = sample.children(then).collect();
        let before: Vec<Item> = kids
            .iter()
            .map(|c| &sample.folders[*c])
            .map(|f| Item { name: f.name.clone().into(), kind: Kind::Dir, size: f.size, id: None })
            .collect();
        let after: Vec<Item> = node
            .children
            .iter()
            .map(|c| (*c, &tree.nodes[*c as usize]))
            .filter(|(_, n)| n.kind == Kind::Dir && before.iter().any(|b| paths::same_name(&b.name, &n.name)))
            .map(|(c, n)| {
                // Spelled as recorded, so that a change of case is no change.
                let name = before.iter().find(|b| paths::same_name(&b.name, &n.name)).map_or_else(|| n.name.to_os_string(), |b| b.name.clone());
                Item { name, kind: n.kind, size: n.size, id: Some(c) }
            })
            .collect();
        let rows = scan_diff::diff_with_rest(before, sample.folders[then].size, after, node.size);
        out.before = Some(sample.folders[then].size);
        out.partial = sample.folders[then].partial;
        out.total = rows.len();
        out.rows = rows.into_iter().take(MAX_PAGE).collect();
        Ok(out)
    }
}

fn is_below(tree: &Tree, mut id: NodeId, at: NodeId) -> bool {
    loop {
        if id == at {
            return true;
        }
        if id == ROOT {
            return false;
        }
        id = tree.nodes[id as usize].parent;
    }
}

/// Folders below `at`, not counting itself.
fn dirs_below(tree: &Tree, at: NodeId) -> u64 {
    let mut count = 0;
    let mut stack = vec![at];
    while let Some(id) = stack.pop() {
        for c in &tree.nodes[id as usize].children {
            if tree.nodes[*c as usize].kind == Kind::Dir {
                count += 1;
                stack.push(*c);
            }
        }
    }
    count
}
