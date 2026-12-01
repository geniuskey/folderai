//! File operations.
//!
//! Anything that replaces or recycles user data runs in two steps. A plan
//! lists the exact items, the user confirms that list, and the plan then runs
//! once. Items that were not in the confirmed list are never replaced, and
//! user data is never deleted permanently except the content of a file whose
//! replacement the user confirmed.

use crate::scan::{kind_of, modified_ms, Kind};
use crate::{paths, platform, Code, Error, PathKey, Result};
use serde::{Deserialize, Serialize};
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Mode {
    Copy,
    Move,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OnConflict {
    Skip,
    KeepBoth,
    Replace,
}

/// Identity of an item when the user saw it, to detect later changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Stamp {
    kind: Kind,
    size: u64,
    modified: i64,
}

fn stamp(path: &Path) -> Result<Stamp> {
    let m = fs::symlink_metadata(paths::io(path))?;
    let kind = kind_of(m.file_type());
    Ok(Stamp { kind, size: if kind == Kind::File { m.len() } else { 0 }, modified: modified_ms(&m) })
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanItem {
    pub path: PathKey,
    pub name: String,
    pub kind: Kind,
    /// Logical size; folders are not measured here.
    pub size: Option<u64>,
    /// The destination already has this name.
    pub conflict: bool,
    /// Only a file over a file can be replaced. Folders are never merged.
    pub replaceable: bool,
    #[serde(skip)]
    stamp: Stamp,
    #[serde(skip)]
    target: Option<(PathBuf, Option<Stamp>)>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PastePlan {
    pub mode: Mode,
    pub dest: PathKey,
    pub items: Vec<PlanItem>,
    pub rejected: Vec<Failure>,
    /// A move to another volume copies, then recycles the originals.
    pub recycles_sources: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrashPlan {
    pub items: Vec<PlanItem>,
    pub rejected: Vec<Failure>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Failure {
    pub path: String,
    pub error: Error,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub done: usize,
    pub skipped: usize,
    pub failures: Vec<Failure>,
    /// Created or renamed items, to select in the list.
    pub created: Vec<PathKey>,
    /// Resolved folders whose contents changed, for invalidating scans.
    #[serde(skip)]
    pub changed: Vec<PathBuf>,
}

impl Report {
    fn fail(&mut self, path: &Path, error: Error) {
        self.failures.push(failure(path, error));
    }

    /// Records that the folder containing `path` changed.
    fn touch(&mut self, path: &Path) {
        let Some(parent) = path.parent() else { return };
        let parent = fs::canonicalize(paths::io(parent)).unwrap_or_else(|_| parent.to_path_buf());
        if !self.changed.contains(&parent) {
            self.changed.push(parent);
        }
    }
}

fn failure(path: &Path, error: Error) -> Failure {
    Failure { path: path.to_string_lossy().into_owned(), error }
}

fn plan_item(path: &Path) -> Result<PlanItem> {
    if path.file_name().is_none() {
        return Err(Error::new(Code::InvalidPath, path.display().to_string()));
    }
    let stamp = stamp(path)?;
    Ok(PlanItem {
        path: PathKey(path.to_path_buf()),
        name: paths::display_name(path),
        kind: stamp.kind,
        size: (stamp.kind == Kind::File).then_some(stamp.size),
        conflict: false,
        replaceable: false,
        stamp,
        target: None,
    })
}

/// Like Explorer, adds a number to the name if it is taken.
pub fn create_folder(parent: &Path, name: &str) -> Result<Report> {
    paths::validate_name(name)?;
    let mut path = parent.join(name);
    if let Err(e) = fs::create_dir(paths::io(&path)) {
        if e.kind() != std::io::ErrorKind::AlreadyExists {
            return Err(e.into());
        }
        path = free_name(&path)?;
        fs::create_dir(paths::io(&path))?;
    }
    let mut report = Report { done: 1, ..Report::default() };
    report.touch(&path);
    report.created.push(PathKey(path));
    Ok(report)
}

pub fn rename(path: &Path, name: &str) -> Result<Report> {
    paths::validate_name(name)?;
    let Some(parent) = path.parent() else {
        return Err(Error::new(Code::InvalidPath, path.display().to_string()));
    };
    let target = parent.join(name);
    if target != path {
        platform::rename_noreplace(&paths::io(path), &paths::io(&target))?;
    }
    let mut report = Report { done: 1, ..Report::default() };
    report.touch(path);
    report.created.push(PathKey(target));
    Ok(report)
}

/// Another program has taken these items, and may be moving them.
pub fn handed_over(items: &[PathKey]) -> Report {
    let mut report = Report::default();
    items.iter().for_each(|item| report.touch(&item.0));
    report
}

/// Creates a shortcut to each item. `label` has `{0}` in place of its name.
pub fn create_shortcuts(targets: &[PathKey], dest: &Path, label: &str) -> Report {
    let mut report = Report::default();
    for PathKey(target) in targets {
        match create_shortcut(target, dest, label) {
            Ok(path) => {
                report.done += 1;
                report.touch(&path);
                report.created.push(PathKey(path));
            }
            Err(e) => report.fail(target, e),
        }
    }
    report
}

fn create_shortcut(target: &Path, dest: &Path, label: &str) -> Result<PathBuf> {
    stamp(target)?;
    // A drive has no name of its own, only its letter.
    let name = paths::display_name(target).replace([':', '\\', '/'], "");
    let name = label.replace("{0}", &name) + ".lnk";
    paths::validate_name(&name)?;
    let mut path = dest.join(name);
    // Windows would replace an existing file, so it only gets a new name.
    let temp = temp_name(&path);
    if let Err(e) = platform::create_shortcut(target, &temp) {
        discard_temp(&temp);
        return Err(e);
    }
    if fs::symlink_metadata(paths::io(&path)).is_ok() {
        path = free_name(&path)?;
    }
    if let Err(e) = platform::rename_noreplace(&paths::io(&temp), &paths::io(&path)) {
        discard_temp(&temp);
        return Err(e.into());
    }
    Ok(path)
}

pub fn plan_paste(sources: &[PathKey], dest: &Path, mode: Mode) -> Result<PastePlan> {
    if !fs::metadata(paths::io(dest))?.is_dir() {
        return Err(Error::new(Code::NotADirectory, dest.display().to_string()));
    }
    // Resolved, so a junction cannot hide that the target is inside a source.
    let real_dest = fs::canonicalize(paths::io(dest))?;
    let mut plan = PastePlan {
        mode,
        dest: PathKey(dest.to_path_buf()),
        items: vec![],
        rejected: vec![],
        recycles_sources: false,
    };
    for PathKey(source) in sources {
        match plan_paste_item(source, dest, &real_dest, mode) {
            Ok(Some(item)) => {
                plan.recycles_sources |= mode == Mode::Move && !platform::same_volume(source, dest);
                plan.items.push(item);
            }
            Ok(None) => {}
            Err(e) => plan.rejected.push(failure(source, e)),
        }
    }
    Ok(plan)
}

fn plan_paste_item(source: &Path, dest: &Path, real_dest: &Path, mode: Mode) -> Result<Option<PlanItem>> {
    let mut item = plan_item(source)?;
    if item.kind == Kind::Link {
        return Err(Error::new(Code::LinkUnsupported, source.display().to_string()));
    }
    if item.kind == Kind::Dir && paths::is_within(real_dest, &fs::canonicalize(paths::io(source))?) {
        return Err(Error::new(Code::IntoItself, source.display().to_string()));
    }
    let name = source.file_name().unwrap_or_default();
    let here = match source.parent() {
        Some(p) => fs::canonicalize(paths::io(p)).is_ok_and(|p| p == real_dest),
        None => false,
    };
    let mut target = dest.join(name);
    if here {
        if mode == Mode::Move {
            // Cut and paste into the same folder changes nothing.
            return Ok(None);
        }
        target = free_name(&target)?;
    }
    let existing = match stamp(&target) {
        Ok(s) => Some(s),
        Err(e) if e.code == Code::NotFound => None,
        Err(e) => return Err(e),
    };
    item.conflict = existing.is_some();
    item.replaceable = item.kind == Kind::File
        && existing.is_some_and(|s| s.kind == Kind::File)
        // Two hard links to one file would otherwise replace each other.
        && fs::canonicalize(paths::io(source)).ok() != fs::canonicalize(paths::io(&target)).ok();
    item.target = Some((target, existing));
    Ok(Some(item))
}

/// First unused `name (2).ext` style sibling.
fn free_name(path: &Path) -> Result<PathBuf> {
    let is_dir = fs::symlink_metadata(paths::io(path)).is_ok_and(|m| m.is_dir());
    let (stem, ext) = match (path.file_stem(), path.extension()) {
        (Some(s), Some(e)) if !is_dir => (s, Some(e)),
        _ => (path.file_name().unwrap_or_default(), None),
    };
    for n in 2..10_000 {
        let mut name = stem.to_os_string();
        name.push(format!(" ({n})"));
        if let Some(ext) = ext {
            name.push(".");
            name.push(ext);
        }
        let candidate = path.with_file_name(name);
        match fs::symlink_metadata(paths::io(&candidate)) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(candidate),
            Err(e) => return Err(e.into()),
            Ok(_) => {}
        }
    }
    Err(Code::AlreadyExists.into())
}

/// Runs a confirmed plan. `on_conflict` applies to the conflicts listed in it;
/// a conflict that appeared since then is reported, not resolved.
pub fn run_paste(plan: PastePlan, on_conflict: OnConflict) -> Report {
    let mut report = Report { failures: plan.rejected.clone(), ..Report::default() };
    for item in &plan.items {
        let before = report.failures.len();
        match paste_one(item, plan.mode, plan.recycles_sources, on_conflict, &mut report) {
            Ok(Some(created)) => {
                report.touch(&created);
                report.created.push(PathKey(created));
                if report.failures.len() == before {
                    report.done += 1;
                }
            }
            Ok(None) => report.skipped += 1,
            Err(e) => report.fail(&item.path.0, e),
        }
    }
    report
}

fn paste_one(
    item: &PlanItem,
    mode: Mode,
    may_recycle: bool,
    on_conflict: OnConflict,
    report: &mut Report,
) -> Result<Option<PathBuf>> {
    let source = &item.path.0;
    let (target, existing) = item.target.as_ref().ok_or(Code::Expired)?;
    if stamp(source)? != item.stamp {
        return Err(Error::new(Code::Changed, source.display().to_string()));
    }
    let mut target = target.clone();
    let mut replace = false;
    if let Some(seen) = existing {
        match on_conflict {
            OnConflict::Skip => return Ok(None),
            OnConflict::KeepBoth => target = free_name(&target)?,
            OnConflict::Replace if !item.replaceable => {
                return Err(Error::new(Code::AlreadyExists, target.display().to_string()));
            }
            OnConflict::Replace => {
                if stamp(&target)? != *seen {
                    return Err(Error::new(Code::Changed, target.display().to_string()));
                }
                replace = true;
            }
        }
    }
    let put = |from: &Path| -> std::io::Result<()> {
        if replace {
            fs::rename(paths::io(from), paths::io(&target))
        } else {
            platform::rename_noreplace(&paths::io(from), &paths::io(&target))
        }
    };

    if mode == Mode::Move {
        match put(source) {
            Ok(()) => {
                report.touch(source);
                return Ok(Some(target));
            }
            Err(e) if platform::is_cross_device(&e) && may_recycle => {}
            Err(e) => return Err(e.into()),
        }
    }

    // Copy beside the target under a temporary name, so that the final name
    // only ever appears with finished content and nothing is half-replaced.
    let temp = temp_name(&target);
    let before = report.failures.len();
    if let Err(e) = copy_tree(source, &temp, report) {
        discard_temp(&temp);
        return Err(e);
    }
    if let Err(e) = put(&temp) {
        discard_temp(&temp);
        return Err(e.into());
    }
    if mode == Mode::Move {
        // Keep the original unless every part of it arrived.
        let complete = report.failures.len() == before;
        if !complete {
            report.fail(source, Code::SourceKept.into());
        } else if let Err(e) = platform::recycle(source) {
            report.fail(source, Error::new(Code::SourceKept, e.detail));
        } else {
            report.touch(source);
        }
    }
    Ok(Some(target))
}

fn temp_name(target: &Path) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    target.with_file_name(format!(".folderai-{}-{t:x}-{n}.partial", std::process::id()))
}

/// Removes our own unfinished copy. It never receives a user path.
fn discard_temp(temp: &Path) {
    debug_assert!(temp.extension() == Some(OsStr::new("partial")));
    let io = paths::io(temp);
    match fs::symlink_metadata(&io) {
        Ok(m) if m.is_dir() => drop(fs::remove_dir_all(&io)),
        Ok(_) => drop(fs::remove_file(&io)),
        Err(_) => {}
    }
}

/// Copies one item. Problems below the top level are reported and skipped.
fn copy_tree(from: &Path, to: &Path, report: &mut Report) -> Result<()> {
    match stamp(from)?.kind {
        Kind::Link => Err(Error::new(Code::LinkUnsupported, from.display().to_string())),
        Kind::File => {
            fs::copy(paths::io(from), paths::io(to))?;
            Ok(())
        }
        Kind::Dir => {
            let entries = fs::read_dir(paths::io(from))?;
            fs::create_dir(paths::io(to))?;
            for entry in entries {
                match entry {
                    Ok(entry) => {
                        let (from, to) = (from.join(entry.file_name()), to.join(entry.file_name()));
                        if let Err(e) = copy_tree(&from, &to, report) {
                            report.fail(&from, e);
                        }
                    }
                    Err(e) => {
                        report.fail(from, e.into());
                        break;
                    }
                }
            }
            Ok(())
        }
    }
}

pub fn plan_trash(targets: &[PathKey]) -> TrashPlan {
    let mut plan = TrashPlan { items: vec![], rejected: vec![] };
    for PathKey(path) in targets {
        match plan_item(path) {
            Ok(item) => plan.items.push(item),
            Err(e) => plan.rejected.push(failure(path, e)),
        }
    }
    plan
}

pub fn run_trash(plan: TrashPlan) -> Report {
    let mut report = Report { failures: plan.rejected, ..Report::default() };
    for item in &plan.items {
        let path = &item.path.0;
        let result = stamp(path).and_then(|now| {
            // A folder's own timestamp moves whenever its contents do.
            let same = if now.kind == Kind::Dir { item.kind == Kind::Dir } else { now == item.stamp };
            if same { platform::recycle(path) } else { Err(Error::new(Code::Changed, path.display().to_string())) }
        });
        match result {
            Ok(()) => {
                report.done += 1;
                report.touch(path);
            }
            Err(e) => report.fail(path, e),
        }
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(p: &Path) -> PathKey {
        PathKey(p.to_path_buf())
    }

    fn read(p: &Path) -> String {
        fs::read_to_string(p).unwrap()
    }

    struct Fixture {
        _tmp: tempfile::TempDir,
        a: PathBuf,
        b: PathBuf,
    }

    /// Two folders, each holding a different `문서.txt`.
    fn fixture() -> Fixture {
        let tmp = tempfile::tempdir().unwrap();
        let (a, b) = (tmp.path().join("원본 폴더"), tmp.path().join("대상 📁"));
        fs::create_dir(&a).unwrap();
        fs::create_dir(&b).unwrap();
        fs::write(a.join("문서.txt"), "new").unwrap();
        fs::write(b.join("문서.txt"), "old content").unwrap();
        Fixture { _tmp: tmp, a, b }
    }

    #[test]
    fn create_and_rename_never_replace() {
        let f = fixture();
        for name in ["새 폴더", "새 폴더 (2)", "새 폴더 (3)"] {
            assert_eq!(create_folder(&f.a, "새 폴더").unwrap().created, [key(&f.a.join(name))]);
        }
        assert_eq!(create_folder(&f.a, "a/b").unwrap_err().code, Code::InvalidName);
        fs::write(f.a.join("other.txt"), "other").unwrap();
        let err = rename(&f.a.join("other.txt"), "문서.txt").unwrap_err();
        assert_eq!(err.code, Code::AlreadyExists);
        assert_eq!(read(&f.a.join("문서.txt")), "new");
        assert_eq!(read(&f.a.join("other.txt")), "other");
        assert_eq!(rename(&f.a.join("other.txt"), "../x").unwrap_err().code, Code::InvalidName);
        rename(&f.a.join("other.txt"), "OTHER.txt").unwrap();
    }

    #[test]
    fn each_conflict_choice_does_only_what_it_says() {
        for mode in [Mode::Copy, Mode::Move] {
            let f = fixture();
            let plan = || plan_paste(&[key(&f.a.join("문서.txt"))], &f.b, mode).unwrap();
            assert!(plan().items[0].conflict && plan().items[0].replaceable);

            let r = run_paste(plan(), OnConflict::Skip);
            assert_eq!((r.done, r.skipped), (0, 1));
            assert_eq!(read(&f.b.join("문서.txt")), "old content");

            let r = run_paste(plan(), OnConflict::KeepBoth);
            assert_eq!(r.done, 1, "{r:?}");
            assert_eq!(read(&f.b.join("문서 (2).txt")), "new");
            assert_eq!(read(&f.b.join("문서.txt")), "old content");
            assert_eq!(f.a.join("문서.txt").exists(), mode == Mode::Copy);

            fs::write(f.a.join("문서.txt"), "newer").unwrap();
            let r = run_paste(plan(), OnConflict::Replace);
            assert_eq!(r.done, 1, "{r:?}");
            assert_eq!(read(&f.b.join("문서.txt")), "newer");
            assert!(!fs::read_dir(&f.b).unwrap().any(|e| {
                e.unwrap().file_name().to_string_lossy().ends_with(".partial")
            }));
        }
    }

    #[test]
    fn conflicts_that_were_not_confirmed_are_never_replaced() {
        let f = fixture();
        fs::remove_file(f.b.join("문서.txt")).unwrap();
        let plan = plan_paste(&[key(&f.a.join("문서.txt"))], &f.b, Mode::Copy).unwrap();
        assert!(!plan.items[0].conflict);
        fs::write(f.b.join("문서.txt"), "appeared later").unwrap();
        let r = run_paste(plan, OnConflict::Replace);
        assert_eq!(r.failures[0].error.code, Code::AlreadyExists);
        assert_eq!(read(&f.b.join("문서.txt")), "appeared later");

        let plan = plan_paste(&[key(&f.a.join("문서.txt"))], &f.b, Mode::Move).unwrap();
        fs::write(f.b.join("문서.txt"), "edited after the user looked").unwrap();
        let r = run_paste(plan, OnConflict::Replace);
        assert_eq!(r.failures[0].error.code, Code::Changed);
        assert_eq!(read(&f.b.join("문서.txt")), "edited after the user looked");
        assert!(f.a.join("문서.txt").exists());
    }

    #[test]
    fn folders_are_never_merged_or_copied_into_themselves() {
        let f = fixture();
        for p in [&f.a, &f.b] {
            fs::create_dir(p.join("dir")).unwrap();
            fs::write(p.join("dir").join("x"), p.to_string_lossy().as_bytes()).unwrap();
        }
        let before = read(&f.b.join("dir").join("x"));
        let plan = plan_paste(&[key(&f.a.join("dir"))], &f.b, Mode::Copy).unwrap();
        assert!(plan.items[0].conflict && !plan.items[0].replaceable);
        let r = run_paste(plan, OnConflict::Replace);
        assert_eq!(r.failures[0].error.code, Code::AlreadyExists);
        assert_eq!(read(&f.b.join("dir").join("x")), before);

        for mode in [Mode::Copy, Mode::Move] {
            let plan = plan_paste(&[key(&f.a)], &f.a.join("dir"), mode).unwrap();
            assert!(plan.items.is_empty());
            assert_eq!(plan.rejected[0].error.code, Code::IntoItself);
        }
    }

    #[test]
    fn same_folder_paste_duplicates_on_copy_and_does_nothing_on_move() {
        let f = fixture();
        let src = [key(&f.a.join("문서.txt"))];
        let r = run_paste(plan_paste(&src, &f.a, Mode::Copy).unwrap(), OnConflict::Skip);
        assert_eq!(r.done, 1);
        assert_eq!(read(&f.a.join("문서 (2).txt")), "new");
        assert!(plan_paste(&src, &f.a, Mode::Move).unwrap().items.is_empty());
    }

    #[test]
    fn partial_failures_are_reported_per_item() {
        let f = fixture();
        fs::write(f.a.join("ok.txt"), "ok").unwrap();
        let sources = [key(&f.a.join("ok.txt")), key(&f.a.join("missing.txt"))];
        let r = run_paste(plan_paste(&sources, &f.b, Mode::Copy).unwrap(), OnConflict::Skip);
        assert_eq!(r.done, 1);
        assert_eq!(r.failures.len(), 1);
        assert_eq!(r.failures[0].error.code, Code::NotFound);
    }

    #[test]
    fn trash_refuses_items_that_changed_after_confirmation() {
        let f = fixture();
        let file = f.a.join("문서.txt");
        let plan = plan_trash(&[key(&file), key(&f.a.join("missing"))]);
        assert_eq!((plan.items.len(), plan.rejected.len()), (1, 1));
        fs::write(&file, "rewritten since").unwrap();
        let r = run_trash(plan);
        assert_eq!(r.done, 0);
        assert!(r.failures.iter().any(|x| x.error.code == Code::Changed));
        assert!(file.exists());
    }
}
