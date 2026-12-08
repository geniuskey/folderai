//! Starts an analysis from saved results when there are some, saves it when
//! it is done, and then follows changes on disk: folders that changed are
//! read again, a short while after the last change.

use crate::scan::{Refresh, Scan, Snapshot, Status};
use crate::scan_cache::ScanCache;
use crate::watch::{TreeChange, TreeWatcher};
use crate::{lock, paths, Result};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, PoisonError, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Quiet time after a change before folders are read again.
const SETTLE: Duration = Duration::from_millis(600);
/// Changes that keep coming are applied at least this often.
const MOST: Duration = Duration::from_secs(4);
/// More changed folders than this are read again from the root.
const MANY: usize = 256;

pub fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

/// Shows saved results for `root` at once if there are some, and reads the
/// disk again in the background either way.
pub fn start(cache: &Arc<ScanCache>, id: u64, root: PathBuf) -> Result<Arc<Scan>> {
    // The folder as asked for, which may be spelled differently.
    let saved = cache.latest(&root).and_then(|snap| Scan::restore(id, &Snapshot { root: root.clone(), ..snap }).ok());
    let restored = saved.is_some();
    let scan = match saved {
        Some(scan) => scan,
        None => Scan::create(id, root)?,
    };
    let (keep, cache) = (Arc::clone(&scan), Arc::clone(cache));
    std::thread::Builder::new().name(format!("scan-{id}")).spawn(move || follow(&keep, &cache, restored))?;
    Ok(scan)
}

#[derive(Default)]
struct Changes {
    dirs: BTreeSet<PathBuf>,
    overflow: bool,
    first: Option<Instant>,
    last: Option<Instant>,
}

#[derive(Default)]
pub struct Dirty {
    changes: Mutex<Changes>,
    wake: Condvar,
}

impl Dirty {
    /// Paths are items that changed; their folders are what is read again.
    pub fn add(&self, change: TreeChange) {
        let mut c = lock(&self.changes);
        match change {
            TreeChange::Overflow => c.overflow = true,
            TreeChange::Paths(items) => {
                c.dirs.extend(items.into_iter().filter_map(|p| p.parent().map(Path::to_path_buf)));
            }
        }
        let now = Instant::now();
        c.first.get_or_insert(now);
        c.last = Some(now);
        self.wake.notify_all();
    }

    /// Waits until changes have settled, or `stop` says so.
    fn next(&self, stop: &dyn Fn() -> bool) -> Option<(bool, Vec<PathBuf>)> {
        let mut c = lock(&self.changes);
        loop {
            if stop() {
                return None;
            }
            let now = Instant::now();
            let wait = match (c.first, c.last) {
                (Some(first), Some(last)) => {
                    let due = (last + SETTLE).min(first + MOST);
                    if due <= now {
                        let taken = std::mem::take(&mut *c);
                        return Some((taken.overflow, taken.dirs.into_iter().collect()));
                    }
                    (due - now).min(Duration::from_millis(250))
                }
                _ => Duration::from_millis(250),
            };
            c = self.wake.wait_timeout(c, wait).unwrap_or_else(PoisonError::into_inner).0;
        }
    }
}

fn follow(scan: &Arc<Scan>, cache: &ScanCache, restored: bool) {
    let dirty = Arc::new(Dirty::default());
    // Started first, so that nothing that changes during the scan is missed.
    let sink = Arc::downgrade(&dirty);
    let watcher = TreeWatcher::new(&scan.root, move |change| {
        if let Some(d) = Weak::upgrade(&sink) {
            d.add(change);
        }
    });
    // Live from the start: whoever sees the reading end must also see that
    // the results go on being kept up to date, or never look again.
    scan.set_live(watcher.is_some());
    let read = if restored {
        scan.refresh(&scan.root, true) == Refresh::Done
    } else {
        scan.run(&|_| {});
        true
    };
    if !read || scan.closed() || scan.status() != Status::Done {
        scan.set_live(false);
        return;
    }
    scan.mark_current();
    let _ = cache.save(&scan.export(now_ms()));
    let Some(_watcher) = watcher else { return };
    let mut unsaved = false;
    while let Some((overflow, dirs)) = dirty.next(&|| scan.closed()) {
        apply(scan, overflow, dirs);
        unsaved = true;
    }
    // The newest copy is replaced, since it is less than an hour old or
    // describes the same disk better.
    if unsaved && scan.status() == Status::Done {
        let _ = cache.save(&scan.export(now_ms()));
    }
}

/// Reads changed folders again, the ones nearer the root first.
pub fn apply(scan: &Scan, overflow: bool, mut dirs: Vec<PathBuf>) {
    if overflow || dirs.len() > MANY {
        scan.refresh(&scan.root, true);
        return;
    }
    dirs.retain(|d| paths::is_within(d, &scan.root));
    dirs.sort_by_key(|d| d.components().count());
    let mut done: Vec<PathBuf> = Vec::new();
    for dir in dirs {
        let mut at = dir;
        loop {
            if done.iter().any(|d| d.as_os_str() == at.as_os_str()) {
                break;
            }
            match scan.refresh(&at, false) {
                Refresh::Done => {
                    done.push(at);
                    break;
                }
                Refresh::Stopped => return,
                // A folder that is new or gone: its parent says which.
                Refresh::Missing => match at.parent() {
                    Some(up) if paths::is_within(up, &scan.root) => at = up.to_path_buf(),
                    _ => break,
                },
            }
        }
    }
}
