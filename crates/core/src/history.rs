//! Undo and redo.
//!
//! Every change can be reversed, and reversing it is a change of its own. So
//! redo is nothing but undoing an undo. Nothing is replaced or deleted along
//! the way: what an undo takes away goes to the Recycle Bin, after the user
//! has confirmed the list. A file that was replaced comes back from the
//! Recycle Bin, unless there was none to keep it.

use crate::ops::{self, Failure, Report, Stamp};
use crate::platform::{self, Recycled};
use crate::progress::Progress;
use crate::{paths, scan, Code, Error, PathKey, Result};
use serde::Serialize;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

const LIMIT: usize = 50;

#[derive(Clone, Debug)]
pub enum Change {
    /// Created or copied here. The stamp shows whether it was edited since.
    Added { path: PathBuf, stamp: Stamp, state: ops::FileState },
    Moved { from: PathBuf, to: PathBuf, state: ops::FileState },
    Recycled { original: PathBuf, item: Recycled },
    /// A folder made only to hold other items. Unlike with `Added`, undoing
    /// this removes it for good, but only while it is empty.
    MadeDir(PathBuf),
    RemovedDir(PathBuf),
}

/// Changes that only make sense together, such as a copy to another drive and
/// the recycled original. They are reversed last to first, and no further
/// than the first failure, so the copy stays if the original cannot return.
pub type Chain = Vec<Change>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    Copy,
    Move,
    Rename,
    Create,
    Trash,
    Link,
    Organize,
    /// What a folder rule did by itself.
    Rule,
    Compress,
    Extract,
    Edit,
    /// Two folders made alike, as one batch.
    Sync,
}

#[derive(Debug)]
pub struct Entry {
    id: u64,
    kind: Kind,
    chains: Vec<Chain>,
}

/// What an undo or redo would do, for the user to confirm.
#[derive(Debug, Serialize)]
pub struct Preview {
    pub id: u64,
    pub kind: Kind,
    /// Items that would go to the Recycle Bin.
    pub recycles: Vec<PathKey>,
}

#[derive(Debug, Default, Serialize)]
pub struct Available {
    pub undo: Option<Kind>,
    pub redo: Option<Kind>,
}

#[derive(Default)]
pub struct History {
    undo: Vec<Entry>,
    redo: Vec<Entry>,
}

impl History {
    fn stack(&mut self, redo: bool) -> &mut Vec<Entry> {
        if redo { &mut self.redo } else { &mut self.undo }
    }

    fn push(&mut self, redo: bool, entry: Entry) {
        if entry.chains.is_empty() {
            return;
        }
        let stack = self.stack(redo);
        stack.push(entry);
        if stack.len() > LIMIT {
            stack.remove(0);
        }
    }

    /// Remembers what an operation did. It takes the place of any redo.
    pub fn record(&mut self, id: u64, kind: Kind, report: &mut Report) {
        let chains = std::mem::take(&mut report.chains);
        if !chains.is_empty() {
            self.redo.clear();
            self.push(false, Entry { id, kind, chains });
        }
    }

    pub fn available(&self) -> Available {
        Available { undo: self.undo.last().map(|e| e.kind), redo: self.redo.last().map(|e| e.kind) }
    }

    pub fn preview(&self, redo: bool) -> Option<Preview> {
        let entry = if redo { self.redo.last() } else { self.undo.last() }?;
        let added = entry.chains.iter().flatten().filter_map(|change| match change {
            Change::Added { path, .. } => Some(PathKey(path.clone())),
            _ => None,
        });
        Some(Preview { id: entry.id, kind: entry.kind, recycles: added.collect() })
    }

    /// Takes out the entry that was previewed, unless another one came since.
    pub fn take(&mut self, id: u64, redo: bool) -> Result<Entry> {
        let entry = self.stack(redo).pop_if(|e| e.id == id);
        entry.ok_or_else(|| Code::Expired.into())
    }

    /// Takes out an earlier entry, to undo it out of turn. That is safe, as
    /// each change is checked before it is reversed, and nothing is replaced.
    pub fn take_earlier(&mut self, id: u64) -> Result<Entry> {
        let at = self.undo.iter().rposition(|e| e.id == id).ok_or(Code::Expired)?;
        Ok(self.undo.remove(at))
    }

    /// Stores the outcome of `reverse`, with new ids.
    pub fn put(&mut self, redo: bool, outcome: Outcome, mut id: impl FnMut() -> u64) {
        let Outcome { kind, reversed, left } = outcome;
        self.push(redo, Entry { id: id(), kind, chains: left });
        self.push(!redo, Entry { id: id(), kind, chains: reversed });
    }
}

pub struct Outcome {
    kind: Kind,
    reversed: Vec<Chain>,
    /// Not tried, because the user cancelled.
    left: Vec<Chain>,
}

impl Outcome {
    /// What the undo or redo did.
    pub fn reversed(&self) -> &[Chain] {
        &self.reversed
    }
}

/// Reverses an entry. Changes that fail are reported and then forgotten, or
/// they would stand in the way of every earlier one.
pub fn reverse(entry: Entry, progress: &Progress) -> (Report, Outcome) {
    let mut report = Report::default();
    let Entry { kind, mut chains, .. } = entry;
    let mut reversed = Vec::new();
    progress.start(chains.len());
    while let Some(chain) = chains.pop() {
        if progress.is_cancelled() {
            chains.push(chain);
            report.cancelled = true;
            break;
        }
        let mut back = Chain::new();
        let mut failed = false;
        for change in chain.into_iter().rev() {
            let path = match &change {
                Change::Added { path, .. } => path.clone(),
                Change::Moved { from, .. } => from.clone(),
                Change::Recycled { original, .. } => original.clone(),
                Change::MadeDir(path) | Change::RemovedDir(path) => path.clone(),
            };
            progress.working_on(&path);
            match reverse_one(change, &mut report) {
                Ok(change) => back.push(change),
                Err(error) => {
                    report.failures.push(Failure { path: path.to_string_lossy().into_owned(), error });
                    failed = true;
                    break;
                }
            }
        }
        report.done += usize::from(!failed);
        if !back.is_empty() {
            reversed.push(back);
        }
        progress.item_done();
    }
    (report, Outcome { kind, reversed, left: chains })
}

fn reverse_one(change: Change, report: &mut Report) -> Result<Change> {
    match change {
        Change::Added { path, stamp, state } => {
            if !ops::stamp_all(&path)?.is_still(&stamp) || !state.same_version(ops::FileState::read(&path)?) {
                return Err(Error::new(Code::Changed, path.display().to_string()));
            }
            let item = platform::recycle(&path)?;
            report.touch(&path);
            Ok(Change::Recycled { original: path, item })
        }
        Change::Moved { from, to, state } => {
            if !state.same_item(ops::FileState::read(&to)?) {
                return Err(Error::new(Code::Changed, to.display().to_string()));
            }
            platform::rename_noreplace(&paths::io(&to), &paths::io(&from))?;
            moved(&to, &from, report);
            Ok(Change::Moved { from: to, to: from, state })
        }
        Change::Recycled { original, item } => {
            platform::restore(&item, &original)?;
            report.touch(&original);
            report.created.push(PathKey(original.clone()));
            ops::added(&original)
        }
        Change::MadeDir(path) => {
            match fs::remove_dir(paths::io(&path)) {
                // Something else is in it by now, so it stays.
                Err(e) if matches!(e.kind(), ErrorKind::DirectoryNotEmpty | ErrorKind::NotFound) => {}
                removed => removed?,
            }
            report.touch(&path);
            Ok(Change::RemovedDir(path))
        }
        Change::RemovedDir(path) => {
            match fs::create_dir(paths::io(&path)) {
                Err(e) if e.kind() == ErrorKind::AlreadyExists && ops::stamp(&path)?.kind == scan::Kind::Dir => {}
                created => created?,
            }
            report.touch(&path);
            Ok(Change::MadeDir(path))
        }
    }
}

fn moved(from: &Path, to: &Path, report: &mut Report) {
    report.touch(from);
    report.touch(to);
    report.created.push(PathKey(to.to_path_buf()));
    if fs::metadata(paths::io(to)).is_ok_and(|m| m.is_dir()) {
        report.moved_folders.push((PathKey(from.to_path_buf()), PathKey(to.to_path_buf())));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::{Mode, OnConflict};

    fn key(p: &Path) -> PathKey {
        PathKey(p.to_path_buf())
    }

    fn again(history: &mut History, redo: bool) -> Report {
        let id = history.preview(redo).unwrap().id;
        let (report, outcome) = reverse(history.take(id, redo).unwrap(), &Progress::default());
        let mut next = id + 100;
        history.put(redo, outcome, || {
            next += 1;
            next
        });
        report
    }

    #[test]
    fn moves_and_renames_go_back_and_forth() {
        let tmp = tempfile::tempdir().unwrap();
        let (a, b) = (tmp.path().join("a"), tmp.path().join("b"));
        fs::create_dir(&a).unwrap();
        fs::create_dir(&b).unwrap();
        fs::write(a.join("문서.txt"), "x").unwrap();
        let mut history = History::default();

        let plan = ops::plan_paste(&[key(&a.join("문서.txt"))], &b, Mode::Move).unwrap();
        let mut report = ops::run_paste(plan, OnConflict::Skip, &Progress::default());
        history.record(1, Kind::Move, &mut report);
        let mut report = ops::rename(&b.join("문서.txt"), "새 이름.txt").unwrap();
        history.record(2, Kind::Rename, &mut report);

        assert_eq!(history.available().undo, Some(Kind::Rename));
        assert!(history.preview(false).unwrap().recycles.is_empty());
        assert_eq!(again(&mut history, false).created, [key(&b.join("문서.txt"))]);
        assert_eq!(again(&mut history, false).done, 1);
        assert!(a.join("문서.txt").exists() && history.available().undo.is_none());
        again(&mut history, true);
        again(&mut history, true);
        assert!(b.join("새 이름.txt").exists() && history.available().redo.is_none());

        // Something new takes the place of the redo.
        again(&mut history, false);
        let mut report = ops::rename(&b.join("문서.txt"), "other.txt").unwrap();
        history.record(3, Kind::Rename, &mut report);
        assert!(history.available().redo.is_none());
    }

    #[test]
    fn folders_that_move_back_are_reported() {
        let tmp = tempfile::tempdir().unwrap();
        let (dir, renamed) = (tmp.path().join("사진"), tmp.path().join("photos"));
        fs::create_dir(&dir).unwrap();
        fs::write(tmp.path().join("a.txt"), "x").unwrap();
        let mut history = History::default();
        history.record(1, Kind::Rename, &mut ops::rename(&dir, "photos").unwrap());
        history.record(2, Kind::Rename, &mut ops::rename(&tmp.path().join("a.txt"), "b.txt").unwrap());

        assert!(again(&mut history, false).moved_folders.is_empty());
        assert_eq!(again(&mut history, false).moved_folders, [(key(&renamed), key(&dir))]);
        assert_eq!(again(&mut history, true).moved_folders, [(key(&dir), key(&renamed))]);
    }

    #[test]
    fn undo_never_replaces_a_file_or_takes_away_an_edited_one() {
        let tmp = tempfile::tempdir().unwrap();
        let (a, b) = (tmp.path().join("a.txt"), tmp.path().join("b.txt"));
        fs::write(&a, "first").unwrap();
        let mut history = History::default();
        history.record(1, Kind::Rename, &mut ops::rename(&a, "b.txt").unwrap());
        fs::write(&a, "newer").unwrap();
        assert_eq!(again(&mut history, false).failures[0].error.code, Code::AlreadyExists);
        assert_eq!((fs::read_to_string(&a).unwrap(), fs::read_to_string(&b).unwrap()), ("newer".into(), "first".into()));
        // It failed for good, so it no longer blocks what came before it.
        assert!(history.available().undo.is_none() && history.available().redo.is_none());

        let dir = tmp.path().join("copies");
        fs::create_dir(&dir).unwrap();
        let plan = ops::plan_paste(&[key(&a)], &dir, Mode::Copy).unwrap();
        history.record(2, Kind::Copy, &mut ops::run_paste(plan, OnConflict::Skip, &Progress::default()));
        assert_eq!(history.preview(false).unwrap().recycles, [key(&dir.join("a.txt"))]);
        fs::write(dir.join("a.txt"), "edited since").unwrap();
        assert_eq!(again(&mut history, false).failures[0].error.code, Code::Changed);
        assert!(dir.join("a.txt").exists());
    }

    #[test]
    fn undo_preserves_a_replacement_with_the_same_length_and_modified_time() {
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("file.txt");
        let dest = tmp.path().join("copies");
        fs::create_dir(&dest).unwrap();
        fs::write(&source, "one").unwrap();
        let copy = dest.join("file.txt");
        let mut history = History::default();
        let plan = ops::plan_paste(&[key(&source)], &dest, Mode::Copy).unwrap();
        history.record(1, Kind::Copy, &mut ops::run_paste(plan, OnConflict::Skip, &Progress::default()));
        let time = fs::metadata(&copy).unwrap().modified().unwrap();
        fs::rename(&copy, dest.join("original.txt")).unwrap();
        fs::write(&copy, "two").unwrap();
        fs::File::options().write(true).open(&copy).unwrap().set_modified(time).unwrap();
        assert_eq!(again(&mut history, false).failures[0].error.code, Code::Changed);
        assert_eq!(fs::read_to_string(copy).unwrap(), "two");
    }

    #[test]
    fn only_the_previewed_entry_is_undone_and_replaced_files_come_back() {
        let tmp = tempfile::tempdir().unwrap();
        let (a, dir) = (tmp.path().join("a.txt"), tmp.path().join("dir"));
        let replaced = dir.join("a.txt");
        fs::write(&a, "new").unwrap();
        fs::create_dir(&dir).unwrap();
        let read = |p: &Path| fs::read_to_string(p).unwrap();
        let mut history = History::default();
        for mode in [Mode::Copy, Mode::Move] {
            fs::write(&replaced, "old").unwrap();
            let plan = ops::plan_paste(&[key(&a)], &dir, mode).unwrap();
            let mut report = ops::run_paste(plan, OnConflict::Replace, &Progress::default());
            assert_eq!(report.done, 1);
            history.record(1, Kind::Copy, &mut report);
            assert_eq!(read(&replaced), "new");
            let undone = again(&mut history, false);
            assert!(undone.failures.is_empty(), "{mode:?} {undone:?}");
            assert_eq!((read(&a), read(&replaced)), ("new".into(), "old".into()));
            assert!(again(&mut history, true).failures.is_empty());
            assert_eq!(read(&replaced), "new");
            assert_eq!(a.exists(), mode == Mode::Copy);
        }
        history.record(2, Kind::Create, &mut ops::create_folder(&dir, "x").unwrap());
        let seen = history.preview(false).unwrap().id;
        history.record(3, Kind::Create, &mut ops::create_folder(&dir, "y").unwrap());
        assert_eq!(history.take(seen, false).unwrap_err().code, Code::Expired);
        assert!(history.take(3, false).is_ok());
    }

    #[test]
    fn undo_keeps_a_copied_folder_only_once_something_new_is_inside() {
        let tmp = tempfile::tempdir().unwrap();
        let (src, dest, note) = (tmp.path().join("사진"), tmp.path().join("dest"), tmp.path().join("note.txt"));
        fs::create_dir_all(src.join("2024")).unwrap();
        fs::write(src.join("2024").join("a.jpg"), "a").unwrap();
        fs::create_dir(&dest).unwrap();
        fs::write(&note, "note").unwrap();
        let copy = dest.join("사진");
        let mut history = History::default();
        let plan = ops::plan_paste(&[key(&src)], &dest, Mode::Copy).unwrap();
        history.record(1, Kind::Copy, &mut ops::run_paste(plan, OnConflict::Skip, &Progress::default()));
        let plan = ops::plan_paste(&[key(&note)], &copy.join("2024"), Mode::Copy).unwrap();
        history.record(2, Kind::Copy, &mut ops::run_paste(plan, OnConflict::Skip, &Progress::default()));

        // Undone in turn, the folder holds what it did after the copy.
        assert!(again(&mut history, false).failures.is_empty());
        assert!(again(&mut history, false).failures.is_empty());
        assert!(!copy.exists());
        assert!(again(&mut history, true).failures.is_empty());
        fs::write(copy.join("2024").join("b.jpg"), "work").unwrap();
        assert_eq!(again(&mut history, false).failures[0].error.code, Code::Changed);
        assert_eq!(fs::read_to_string(copy.join("2024").join("b.jpg")).unwrap(), "work");
    }

    #[test]
    fn a_cancelled_undo_can_be_continued() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("a");
        fs::write(&file, "").unwrap();
        let mut history = History::default();
        history.record(1, Kind::Rename, &mut ops::rename(&file, "b").unwrap());
        let progress = Progress::default();
        progress.cancel();
        let (report, outcome) = reverse(history.take(1, false).unwrap(), &progress);
        assert!(report.cancelled && tmp.path().join("b").exists());
        history.put(false, outcome, || 9);
        again(&mut history, false);
        assert!(file.exists());
    }
}
