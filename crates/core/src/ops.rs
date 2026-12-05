//! File operations.
//!
//! Anything that replaces or recycles user data runs in two steps. A plan
//! lists the exact items, the user confirms that list, and the plan then runs
//! once. Items that were not in the confirmed list are never replaced, and
//! user data is never deleted permanently except the content of a file whose
//! replacement the user confirmed.

use crate::history::{Chain, Change};
use crate::progress::Progress;
use crate::scan::{kind_of, modified_ms, Kind};
use crate::{paths, platform, Code, Error, PathKey, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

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
pub struct Stamp {
    pub(crate) kind: Kind,
    pub(crate) size: u64,
    pub(crate) modified: i64,
}

impl Stamp {
    /// A folder's own time changes whenever its contents do.
    pub(crate) fn is_still(&self, seen: &Self) -> bool {
        if self.kind == Kind::Dir { seen.kind == Kind::Dir } else { self == seen }
    }
}

pub(crate) fn stamp(path: &Path) -> Result<Stamp> {
    let m = fs::symlink_metadata(paths::io(path))?;
    let kind = kind_of(m.file_type());
    Ok(Stamp { kind, size: if kind == Kind::File { m.len() } else { 0 }, modified: modified_ms(&m) })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileState {
    kind: Kind,
    id: Option<crate::tags::FileId>,
    created: Option<SystemTime>,
    modified: Option<SystemTime>,
    size: u64,
}

impl FileState {
    pub(crate) fn read(path: &Path) -> Result<Self> {
        let meta = fs::symlink_metadata(paths::io(path))?;
        Ok(Self {
            kind: kind_of(meta.file_type()),
            id: crate::tags::file_id(path),
            created: meta.created().ok(),
            modified: meta.modified().ok(),
            size: meta.len(),
        })
    }

    pub(crate) fn same_item(self, other: Self) -> bool {
        self.kind == other.kind
            && self.id == other.id
            && self.created == other.created
            && (self.id.is_some() || self == other)
    }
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
    target: Option<(PathBuf, Option<FileState>)>,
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
    /// The user stopped it before every item was handled.
    pub cancelled: bool,
    pub failures: Vec<Failure>,
    /// Created or renamed items, to select in the list.
    pub created: Vec<PathKey>,
    /// Folders that undo or redo moved back, for favorites and tabs to follow.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub moved_folders: Vec<(PathKey, PathKey)>,
    /// Resolved folders whose contents changed, for invalidating scans.
    #[serde(skip)]
    pub changed: Vec<PathBuf>,
    /// What was done, for undoing it.
    #[serde(skip)]
    pub chains: Vec<Chain>,
}

impl Report {
    pub(crate) fn fail(&mut self, path: &Path, error: Error) {
        self.failures.push(failure(path, error));
    }

    pub(crate) fn added(&mut self, path: &Path) {
        self.chains.extend(added(path).map(|change| vec![change]));
    }

    /// Records that the folder containing `path` changed.
    pub(crate) fn touch(&mut self, path: &Path) {
        let Some(parent) = path.parent() else { return };
        let parent = fs::canonicalize(paths::io(parent)).unwrap_or_else(|_| parent.to_path_buf());
        if !self.changed.contains(&parent) {
            self.changed.push(parent);
        }
    }
}

fn added(path: &Path) -> Option<Change> {
    Some(Change::Added { path: path.to_path_buf(), stamp: stamp(path).ok()? })
}

pub(crate) fn failure(path: &Path, error: Error) -> Failure {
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
    report.added(&path);
    report.created.push(PathKey(path));
    Ok(report)
}

/// An empty file, numbered like a folder if the name is taken.
pub fn create_file(parent: &Path, name: &str) -> Result<Report> {
    create_file_with(parent, name, &[])
}

/// A new file that holds `contents`, numbered if the name is taken. It never
/// replaces anything, and is gone again if it cannot be written.
pub fn create_file_with(parent: &Path, name: &str, contents: &[u8]) -> Result<Report> {
    paths::validate_name(name)?;
    let create = |path: &Path| fs::OpenOptions::new().write(true).create_new(true).open(paths::io(path));
    let mut path = parent.join(name);
    let mut file = match create(&path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            path = free_name(&path)?;
            create(&path)?
        }
        Err(e) => return Err(e.into()),
    };
    let written = std::io::Write::write_all(&mut file, contents);
    drop(file);
    if let Err(e) = written {
        let _ = fs::remove_file(paths::io(&path));
        return Err(e.into());
    }
    let mut report = Report { done: 1, ..Report::default() };
    report.touch(&path);
    report.added(&path);
    report.created.push(PathKey(path));
    Ok(report)
}

pub fn rename(path: &Path, name: &str) -> Result<Report> {
    paths::validate_name(name)?;
    let Some(parent) = path.parent() else {
        return Err(Error::new(Code::InvalidPath, path.display().to_string()));
    };
    let target = parent.join(name);
    let mut report = Report { done: 1, ..Report::default() };
    if target != path {
        let state = FileState::read(path)?;
        platform::rename_noreplace(&paths::io(path), &paths::io(&target))?;
        report.chains.push(vec![Change::Moved { from: path.into(), to: target.clone(), state }]);
    }
    report.touch(path);
    report.created.push(PathKey(target));
    Ok(report)
}

/// Like Explorer when several items are renamed at once: `name (1)`,
/// `name (2)`… in the given order. Files keep their own extensions, and names
/// that are taken are skipped. All items must be in one folder.
pub fn rename_many(items: &[PathKey], name: &str) -> Result<Report> {
    let parent = items.first().and_then(|p| p.0.parent()).ok_or_else(|| Error::from(Code::InvalidPath))?;
    if let Some(other) = items.iter().find(|p| p.0.parent() != Some(parent)) {
        return Err(Error::new(Code::InvalidPath, other.0.display().to_string()));
    }
    paths::validate_name(name)?;
    let mut report = Report::default();
    let mut n = 1;
    for PathKey(path) in items {
        // A link to a folder counts as one, as in the list.
        let folder = match fs::metadata(paths::io(path)) {
            Ok(m) => m.is_dir(),
            Err(e) => {
                report.fail(path, e.into());
                continue;
            }
        };
        let ext = if folder { None } else { path.extension() };
        let target = loop {
            if n >= 10_000 {
                break Err(Error::new(Code::AlreadyExists, name.to_owned()));
            }
            let mut file = std::ffi::OsString::from(format!("{name} ({n})"));
            if let Some(ext) = ext {
                file.push(".");
                file.push(ext);
            }
            n += 1;
            let candidate = parent.join(file);
            let itself = candidate.file_name().zip(path.file_name()).is_some_and(|(a, b)| paths::same_name(a, b));
            if itself || fs::symlink_metadata(paths::io(&candidate)).is_err() {
                break Ok(candidate);
            }
        };
        let renamed = target.and_then(|target| {
            paths::validate_name(&target.file_name().unwrap_or_default().to_string_lossy())?;
            if &target != path {
                let state = FileState::read(path)?;
                platform::rename_noreplace(&paths::io(path), &paths::io(&target))?;
                report.chains.push(vec![Change::Moved { from: path.clone(), to: target.clone(), state }]);
            }
            Ok(target)
        });
        match renamed {
            Ok(target) => {
                report.done += 1;
                report.touch(path);
                // Favorites and tabs follow folders, as after undo.
                if folder && &target != path {
                    report.moved_folders.push((PathKey(path.clone()), PathKey(target.clone())));
                }
                report.created.push(PathKey(target));
            }
            Err(e) => report.fail(path, e),
        }
    }
    Ok(report)
}

#[derive(Clone, Debug, Deserialize)]
pub struct NewName {
    pub path: PathKey,
    pub name: String,
}

/// Gives each item its own new name in its own folder, without replacing
/// anything. Items may trade names or pass them along: one whose new name
/// another item still holds waits under a name of its own first, and undoing
/// the chains last to first puts every name back.
pub fn rename_each(items: &[NewName]) -> Report {
    let mut results: Vec<Result<PathBuf>> = Vec::with_capacity(items.len());
    let mut folders = Vec::with_capacity(items.len());
    for NewName { path: PathKey(path), name } in items {
        // A link to a folder counts as one, as in the list.
        let folder = fs::metadata(paths::io(path)).map(|m| m.is_dir());
        folders.push(folder.as_ref().is_ok_and(|&f| f));
        let target = folder.map_err(Error::from).and_then(|_| {
            paths::validate_name(name)?;
            let parent = path.parent().filter(|_| path.file_name().is_some());
            let target = parent.ok_or_else(|| Error::new(Code::InvalidPath, path.display().to_string()))?.join(name);
            if results.iter().flatten().any(|t| same_path(t, &target)) {
                return Err(Error::new(Code::AlreadyExists, target.display().to_string()));
            }
            Ok(target)
        });
        results.push(target);
    }
    let moving: Vec<(usize, PathBuf)> = results
        .iter()
        .enumerate()
        .filter_map(|(i, r)| r.as_ref().ok().filter(|t| **t != items[i].path.0).map(|t| (i, t.clone())))
        .collect();
    let (hopping, direct): (Vec<_>, Vec<_>) = moving
        .iter()
        .cloned()
        .partition(|(i, target)| moving.iter().any(|(j, _)| j != i && same_path(target, &items[*j].path.0)));

    let mut first = Vec::new();
    let mut waiting = Vec::new();
    for (i, target) in hopping {
        let from = &items[i].path.0;
        let temp = own_name(from, "renaming");
        match move_item(from, &temp) {
            Ok(change) => {
                waiting.push((i, temp, target, first.len()));
                first.push(Some(vec![change]));
            }
            Err(e) => results[i] = Err(e),
        }
    }
    let mut then = Vec::new();
    for (i, target) in direct {
        match move_item(&items[i].path.0, &target) {
            Ok(change) => then.push(vec![change]),
            Err(e) => results[i] = Err(e),
        }
    }
    for (i, temp, target, n) in waiting {
        match move_item(&temp, &target) {
            Ok(change) => then.push(vec![change]),
            Err(e) => {
                // Back where it was, nothing is left to undo.
                if platform::rename_noreplace(&paths::io(&temp), &paths::io(&items[i].path.0)).is_ok() {
                    first[n] = None;
                }
                results[i] = Err(e);
            }
        }
    }

    let mut report = Report { chains: first.into_iter().flatten().chain(then).collect(), ..Report::default() };
    for ((item, result), folder) in items.iter().zip(results).zip(folders) {
        let path = &item.path.0;
        match result {
            Ok(target) => {
                report.done += 1;
                report.touch(path);
                if folder && &target != path {
                    report.moved_folders.push((item.path.clone(), PathKey(target.clone())));
                }
                report.created.push(PathKey(target));
            }
            Err(e) => report.fail(path, e),
        }
    }
    report
}

fn move_item(from: &Path, to: &Path) -> Result<Change> {
    let state = FileState::read(from)?;
    platform::rename_noreplace(&paths::io(from), &paths::io(to))?;
    Ok(Change::Moved { from: from.to_path_buf(), to: to.to_path_buf(), state })
}

/// The same item's path, though its case may differ.
fn same_path(a: &Path, b: &Path) -> bool {
    a == b || (paths::is_within(a, b) && paths::is_within(b, a))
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
                report.added(&path);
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
    let existing = match FileState::read(&target) {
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
pub(crate) fn free_name(path: &Path) -> Result<PathBuf> {
    let is_dir = fs::symlink_metadata(paths::io(path)).is_ok_and(|m| m.is_dir());
    numbered(path, is_dir, |candidate| match fs::symlink_metadata(paths::io(candidate)) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(true),
        Err(e) => Err(e.into()),
        Ok(_) => Ok(false),
    })
}

pub(crate) fn numbered(path: &Path, is_dir: bool, is_free: impl Fn(&Path) -> Result<bool>) -> Result<PathBuf> {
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
        if is_free(&candidate)? {
            return Ok(candidate);
        }
    }
    Err(Code::AlreadyExists.into())
}

/// Runs a confirmed plan. `on_conflict` applies to the conflicts listed in it;
/// a conflict that appeared since then is reported, not resolved.
pub fn run_paste(plan: PastePlan, on_conflict: OnConflict, progress: &Progress) -> Report {
    let mut report = Report { failures: plan.rejected.clone(), ..Report::default() };
    progress.start(plan.items.len());
    if plan.mode == Mode::Copy || plan.recycles_sources {
        let mut total = 0;
        for item in plan.items.iter().filter(|item| will_copy(item, &plan, on_conflict)) {
            progress.working_on(&item.path.0);
            total += size_of_tree(&item.path.0, progress);
        }
        progress.expect(total);
    }
    for item in &plan.items {
        let before = report.failures.len();
        progress.working_on(&item.path.0);
        let pasted = progress
            .check()
            .and_then(|()| paste_one(item, plan.mode, plan.recycles_sources, on_conflict, &mut report, progress));
        match pasted {
            Ok(Some(created)) => {
                report.touch(&created);
                report.created.push(PathKey(created));
                if report.failures.len() == before {
                    report.done += 1;
                }
            }
            Ok(None) => report.skipped += 1,
            Err(e) if e.code == Code::Cancelled => {
                report.cancelled = true;
                break;
            }
            Err(e) => report.fail(&item.path.0, e),
        }
        progress.item_done();
    }
    report
}

fn will_copy(item: &PlanItem, plan: &PastePlan, on_conflict: OnConflict) -> bool {
    let pasted = !item.conflict
        || match on_conflict {
            OnConflict::Skip => false,
            OnConflict::KeepBoth => true,
            OnConflict::Replace => item.replaceable,
        };
    pasted && (plan.mode == Mode::Copy || !platform::same_volume(&item.path.0, &plan.dest.0))
}

/// Errors are left for the copy itself to report.
fn size_of_tree(path: &Path, progress: &Progress) -> u64 {
    let Ok(meta) = fs::symlink_metadata(paths::io(path)) else { return 0 };
    match kind_of(meta.file_type()) {
        Kind::File => meta.len(),
        Kind::Dir if !progress.is_cancelled() => {
            let entries = fs::read_dir(paths::io(path)).into_iter().flatten().flatten();
            entries.map(|entry| size_of_tree(&path.join(entry.file_name()), progress)).sum()
        }
        _ => 0,
    }
}

/// Moves or renames one item to a new place, without replacing anything. From
/// another volume, it copies the item and then recycles the original.
pub(crate) fn move_to(source: &Path, target: PathBuf, report: &mut Report, progress: &Progress) -> Result<()> {
    let item = PlanItem { target: Some((target, None)), ..plan_item(source)? };
    let may_recycle = item.kind != Kind::Link;
    paste_one(&item, Mode::Move, may_recycle, OnConflict::Skip, report, progress).map(drop)
}

fn paste_one(
    item: &PlanItem,
    mode: Mode,
    may_recycle: bool,
    on_conflict: OnConflict,
    report: &mut Report,
    progress: &Progress,
) -> Result<Option<PathBuf>> {
    let source = &item.path.0;
    let (target, existing) = item.target.as_ref().ok_or(Code::Expired)?;
    if stamp(source)? != item.stamp {
        return Err(Error::new(Code::Changed, source.display().to_string()));
    }
    let mut target = target.clone();
    let mut replacement = None;
    if let Some(seen) = existing {
        match on_conflict {
            OnConflict::Skip => return Ok(None),
            OnConflict::KeepBoth => target = free_name(&target)?,
            OnConflict::Replace if !item.replaceable => {
                return Err(Error::new(Code::AlreadyExists, target.display().to_string()));
            }
            OnConflict::Replace => replacement = Some(*seen),
        }
    }
    let put = |from: &Path| -> std::io::Result<()> {
        if replacement.is_some() {
            fs::rename(paths::io(from), paths::io(&target))
        } else {
            platform::rename_noreplace(&paths::io(from), &paths::io(&target))
        }
    };

    if mode == Mode::Move {
        let state = FileState::read(source)?;
        check_replacement(&target, replacement)?;
        match put(source) {
            Ok(()) => {
                report.touch(source);
                if replacement.is_none() {
                    report.chains.push(vec![Change::Moved { from: source.clone(), to: target.clone(), state }]);
                }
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
    let mut copied = (mode == Mode::Move).then(HashMap::new);
    if let Err(e) = copy_tree(source, &temp, report, progress, &mut copied) {
        discard_temp(&temp);
        return Err(e);
    }
    let publish = progress
        .check()
        .and_then(|()| check_replacement(&target, replacement))
        .and_then(|()| put(&temp).map_err(Error::from));
    if let Err(error) = publish {
        discard_temp(&temp);
        return Err(error);
    }
    let mut chain: Chain = added(&target).into_iter().collect();
    if let Some(mut copied) = copied {
        // Keep the original unless every part of it arrived.
        let complete = report.failures.len() == before
            && verify_tree(source, &mut copied, progress).is_ok()
            && copied.is_empty()
            && !progress.is_cancelled();
        report.cancelled |= progress.is_cancelled();
        if !complete {
            report.fail(source, Code::SourceKept.into());
        } else {
            match platform::recycle(source) {
                Ok(item) => {
                    report.touch(source);
                    chain.push(Change::Recycled { original: source.clone(), item });
                }
                Err(e) => report.fail(source, Error::new(Code::SourceKept, e.detail)),
            }
        }
    }
    if replacement.is_none() && !chain.is_empty() {
        report.chains.push(chain);
    }
    Ok(Some(target))
}

/// Whether this is an unfinished copy of this very process. What an earlier
/// one left behind stays visible, so that the user can remove it.
pub(crate) fn is_own_temp(name: &OsStr) -> bool {
    let prefix = format!(".folderai-{}-", std::process::id());
    name.to_str().is_some_and(|n| n.starts_with(&prefix) && n.ends_with(".partial"))
}

fn temp_name(target: &Path) -> PathBuf {
    own_name(target, "partial")
}

/// A name beside `target` that nothing else would use.
fn own_name(target: &Path, ext: &str) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    target.with_file_name(format!(".folderai-{}-{t:x}-{n}.{ext}", std::process::id()))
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

fn check_replacement(path: &Path, expected: Option<FileState>) -> Result<()> {
    if let Some(expected) = expected {
        if FileState::read(path)? != expected {
            return Err(Error::new(Code::Changed, path.display().to_string()));
        }
    }
    Ok(())
}

fn verify_tree(path: &Path, copied: &mut HashMap<PathBuf, FileState>, progress: &Progress) -> Result<()> {
    progress.check()?;
    let state = FileState::read(path)?;
    if copied.remove(path) != Some(state) {
        return Err(Error::new(Code::Changed, path.display().to_string()));
    }
    if state.kind == Kind::Dir {
        for entry in fs::read_dir(paths::io(path))? {
            verify_tree(&path.join(entry?.file_name()), copied, progress)?;
        }
        if FileState::read(path)? != state {
            return Err(Error::new(Code::Changed, path.display().to_string()));
        }
    }
    Ok(())
}

/// Copies one item. Problems below the top level are reported and skipped.
fn copy_tree(
    from: &Path,
    to: &Path,
    report: &mut Report,
    progress: &Progress,
    copied: &mut Option<HashMap<PathBuf, FileState>>,
) -> Result<()> {
    progress.check()?;
    let kind = if let Some(copied) = copied {
        let state = FileState::read(from)?;
        copied.insert(from.to_owned(), state);
        state.kind
    } else {
        stamp(from)?.kind
    };
    match kind {
        Kind::Link => Err(Error::new(Code::LinkUnsupported, from.display().to_string())),
        Kind::File => {
            progress.working_on(from);
            let copied = platform::copy_file(&paths::io(from), &paths::io(to), progress);
            // Being stopped is also an error, but not one to report.
            progress.check()?;
            Ok(copied?)
        }
        Kind::Dir => {
            let entries = fs::read_dir(paths::io(from))?;
            fs::create_dir(paths::io(to))?;
            for entry in entries {
                match entry {
                    Ok(entry) => {
                        let (from, to) = (from.join(entry.file_name()), to.join(entry.file_name()));
                        match copy_tree(&from, &to, report, progress, copied) {
                            Err(e) if e.code == Code::Cancelled => return Err(e),
                            Err(e) => report.fail(&from, e),
                            Ok(()) => {}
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

pub fn run_trash(plan: TrashPlan, progress: &Progress) -> Report {
    let mut report = Report { failures: plan.rejected, ..Report::default() };
    progress.start(plan.items.len());
    for item in &plan.items {
        if progress.is_cancelled() {
            report.cancelled = true;
            break;
        }
        let path = &item.path.0;
        progress.working_on(path);
        let result = stamp(path).and_then(|now| {
            let same = now.is_still(&item.stamp);
            if same { platform::recycle(path) } else { Err(Error::new(Code::Changed, path.display().to_string())) }
        });
        match result {
            Ok(recycled) => {
                report.done += 1;
                report.touch(path);
                report.chains.push(vec![Change::Recycled { original: path.clone(), item: recycled }]);
            }
            Err(e) => report.fail(path, e),
        }
        progress.item_done();
    }
    report
}

/// Deletes for good, skipping the Recycle Bin, so nothing is kept to undo.
/// Links are removed themselves; what they point to is left alone.
pub fn run_delete(plan: TrashPlan, progress: &Progress) -> Report {
    let mut report = Report { failures: plan.rejected, ..Report::default() };
    progress.start(plan.items.len());
    for item in &plan.items {
        if progress.is_cancelled() {
            report.cancelled = true;
            break;
        }
        let path = &item.path.0;
        progress.working_on(path);
        let result = stamp(path).and_then(|now| {
            if !now.is_still(&item.stamp) {
                return Err(Error::new(Code::Changed, path.display().to_string()));
            }
            Ok(delete(path, now.kind)?)
        });
        match result {
            Ok(()) => {
                report.done += 1;
                report.touch(path);
            }
            Err(e) => report.fail(path, e),
        }
        progress.item_done();
    }
    report
}

fn delete(path: &Path, kind: Kind) -> std::io::Result<()> {
    let io = paths::io(path);
    match kind {
        // Does not follow links or junctions inside it.
        Kind::Dir => fs::remove_dir_all(&io),
        Kind::File => fs::remove_file(&io),
        Kind::Link if is_folder_link(&io)? => fs::remove_dir(&io),
        Kind::Link => fs::remove_file(&io),
    }
}

#[cfg(windows)]
fn is_folder_link(path: &Path) -> std::io::Result<bool> {
    use std::os::windows::fs::MetadataExt;
    const DIRECTORY: u32 = 0x10;
    Ok(fs::symlink_metadata(path)?.file_attributes() & DIRECTORY != 0)
}

#[cfg(not(windows))]
fn is_folder_link(_: &Path) -> std::io::Result<bool> {
    Ok(false)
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

    #[test]
    fn several_items_are_numbered_in_order_and_keep_their_extensions() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        for f in ["a.txt", "b.jpg", "x (2).jpg", "x (1)"] {
            fs::write(dir.join(f), f).unwrap();
        }
        fs::create_dir(dir.join("c")).unwrap();
        let items = [key(&dir.join("a.txt")), key(&dir.join("b.jpg")), key(&dir.join("c"))];
        let report = rename_many(&items, "x").unwrap();
        assert_eq!((report.done, report.failures.len(), report.chains.len()), (3, 0, 3));
        assert_eq!(read(&dir.join("x (1).txt")), "a.txt");
        assert_eq!(read(&dir.join("x (3).jpg")), "b.jpg");
        assert_eq!(read(&dir.join("x (2).jpg")), "x (2).jpg");
        assert!(dir.join("x (4)").is_dir());
        assert_eq!(report.moved_folders, [(key(&dir.join("c")), key(&dir.join("x (4)")))]);
        assert_eq!(report.created, [key(&dir.join("x (1).txt")), key(&dir.join("x (3).jpg")), key(&dir.join("x (4)"))]);

        let elsewhere = tempfile::tempdir().unwrap();
        fs::write(elsewhere.path().join("d"), "").unwrap();
        let mixed = [key(&dir.join("x (1).txt")), key(&elsewhere.path().join("d"))];
        assert_eq!(rename_many(&mixed, "y").unwrap_err().code, Code::InvalidPath);
        assert_eq!(rename_many(&items[..1], "bad/name").unwrap_err().code, Code::InvalidName);
        let gone = rename_many(&[key(&dir.join("gone.txt"))], "z").unwrap();
        assert_eq!((gone.done, gone.failures.len()), (0, 1));
    }

    fn new_names(items: &[(&Path, &str)]) -> Vec<NewName> {
        items.iter().map(|(path, name)| NewName { path: key(path), name: (*name).to_owned() }).collect()
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        names
    }

    #[test]
    fn each_item_gets_its_own_name_in_its_own_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let (a, b) = (tmp.path().join("a"), tmp.path().join("b"));
        fs::create_dir_all(a.join("폴더")).unwrap();
        fs::create_dir(&b).unwrap();
        fs::write(a.join("IMG_1.jpg"), "1").unwrap();
        fs::write(b.join("IMG_2.jpg"), "2").unwrap();
        let items = new_names(&[
            (&a.join("IMG_1.jpg"), "2024-01-01 001.jpg"),
            (&b.join("IMG_2.jpg"), "2024-01-01 001.jpg"),
            (&a.join("폴더"), "2024-01-02 폴더"),
        ]);
        let report = rename_each(&items);
        assert_eq!((report.done, report.failures.len(), report.chains.len()), (3, 0, 3));
        assert_eq!(read(&a.join("2024-01-01 001.jpg")), "1");
        assert_eq!(read(&b.join("2024-01-01 001.jpg")), "2");
        assert!(a.join("2024-01-02 폴더").is_dir());
        assert_eq!(report.moved_folders, [(key(&a.join("폴더")), key(&a.join("2024-01-02 폴더")))]);
        assert_eq!(report.created.len(), 3);
        assert_eq!(report.changed.len(), 2);
    }

    #[test]
    fn swaps_and_chains_of_names_work() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        for f in ["a", "b", "x", "y"] {
            fs::write(dir.join(f), f).unwrap();
        }
        let items = new_names(&[(&dir.join("a"), "b"), (&dir.join("b"), "a"), (&dir.join("x"), "y"), (&dir.join("y"), "z")]);
        let report = rename_each(&items);
        assert_eq!((report.done, report.failures.len()), (4, 0));
        assert_eq!(report.created, [key(&dir.join("b")), key(&dir.join("a")), key(&dir.join("y")), key(&dir.join("z"))]);
        assert_eq!((read(&dir.join("a")), read(&dir.join("b"))), ("b".into(), "a".into()));
        assert_eq!((read(&dir.join("y")), read(&dir.join("z"))), ("x".into(), "y".into()));
        assert_eq!(names(dir), ["a", "b", "y", "z"]);
    }

    #[test]
    fn undoing_a_swap_puts_names_and_contents_back() {
        use crate::history::{History, Kind as HistoryKind};
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        fs::write(dir.join("a.txt"), "a").unwrap();
        fs::create_dir(dir.join("b")).unwrap();
        fs::write(dir.join("b").join("in.txt"), "in").unwrap();
        let mut report = rename_each(&new_names(&[(&dir.join("a.txt"), "b"), (&dir.join("b"), "a.txt")]));
        assert_eq!(report.done, 2);
        assert!(dir.join("a.txt").is_dir() && read(&dir.join("b")) == "a");
        assert_eq!(report.moved_folders, [(key(&dir.join("b")), key(&dir.join("a.txt")))]);
        let mut history = History::default();
        history.record(1, HistoryKind::Rename, &mut report);
        let (result, _) = crate::history::reverse(history.take(1, false).unwrap(), &Progress::default());
        assert!(result.failures.is_empty());
        assert_eq!(read(&dir.join("a.txt")), "a");
        assert_eq!(read(&dir.join("b").join("in.txt")), "in");
        assert_eq!(names(dir), ["a.txt", "b"]);
    }

    #[test]
    fn renaming_each_never_replaces_and_reports_what_it_cannot_do() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        for f in ["a.txt", "b.txt", "c.txt", "d.txt", "e.txt", "taken.txt"] {
            fs::write(dir.join(f), f).unwrap();
        }
        let items = new_names(&[
            (&dir.join("a.txt"), "same.txt"),
            (&dir.join("b.txt"), "same.txt"),
            (&dir.join("c.txt"), "bad/name"),
            (&dir.join("d.txt"), "taken.txt"),
            (&dir.join("e.txt"), "E.txt"),
            (&dir.join("gone.txt"), "x.txt"),
        ]);
        let report = rename_each(&items);
        assert_eq!(report.done, 2);
        let failed: Vec<_> = report.failures.iter().map(|f| (Path::new(&f.path).file_name().unwrap().to_owned(), f.error.code)).collect();
        assert_eq!(
            failed,
            [
                ("b.txt".into(), Code::AlreadyExists),
                ("c.txt".into(), Code::InvalidName),
                ("d.txt".into(), Code::AlreadyExists),
                ("gone.txt".into(), Code::NotFound),
            ]
        );
        assert_eq!(read(&dir.join("same.txt")), "a.txt");
        assert_eq!(read(&dir.join("taken.txt")), "taken.txt");
        assert_eq!(names(dir), ["E.txt", "b.txt", "c.txt", "d.txt", "same.txt", "taken.txt"]);

        // `b` cannot move on, so `a` comes back from waiting for its name.
        let report = rename_each(&new_names(&[(&dir.join("same.txt"), "b.txt"), (&dir.join("b.txt"), "taken.txt")]));
        assert_eq!((report.done, report.failures.len(), report.chains.len()), (0, 2, 0));
        assert_eq!(names(dir), ["E.txt", "b.txt", "c.txt", "d.txt", "same.txt", "taken.txt"]);
        assert_eq!(read(&dir.join("same.txt")), "a.txt");

        let unchanged = rename_each(&new_names(&[(&dir.join("E.txt"), "E.txt")]));
        assert_eq!((unchanged.done, unchanged.chains.len()), (1, 0));
        assert_eq!(unchanged.created, [key(&dir.join("E.txt"))]);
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
    fn replacement_checks_the_file_at_publication() {
        let f = fixture();
        let target = f.b.join("문서.txt");
        let seen = FileState::read(&target).unwrap();
        fs::rename(&target, f.b.join("saved")).unwrap();
        fs::write(&target, "old content").unwrap();
        assert_eq!(check_replacement(&target, Some(seen)).unwrap_err().code, Code::Changed);
        assert_eq!(read(&target), "old content");
    }

    #[test]
    fn source_tree_must_still_match_the_copy() {
        for change in ["add", "edit", "remove"] {
            let f = fixture();
            let nested = f.a.join("nested");
            fs::create_dir(&nested).unwrap();
            let file = nested.join("file");
            fs::write(&file, "before").unwrap();
            let mut copied = Some(HashMap::new());
            let progress = Progress::default();
            copy_tree(&f.a, &f.b.join("copy"), &mut Report::default(), &progress, &mut copied).unwrap();
            let mut seen = copied.unwrap();
            let mut unchanged = seen.clone();
            verify_tree(&f.a, &mut unchanged, &progress).unwrap();
            assert!(unchanged.is_empty());
            match change {
                "add" => fs::write(nested.join("new"), "new").unwrap(),
                "edit" => fs::write(file, "new contents").unwrap(),
                _ => fs::remove_file(file).unwrap(),
            }
            assert!(verify_tree(&f.a, &mut seen, &progress).is_err() || !seen.is_empty());
        }
    }

    #[test]
    fn undo_preserves_an_item_that_replaced_the_moved_file() {
        use crate::history::{History, Kind as HistoryKind};
        let f = fixture();
        let from = f.a.join("문서.txt");
        let to = f.a.join("renamed");
        let mut report = rename(&from, "renamed").unwrap();
        fs::rename(&to, f.a.join("original")).unwrap();
        fs::write(&to, "new").unwrap();
        let mut history = History::default();
        history.record(1, HistoryKind::Rename, &mut report);
        let entry = history.take(1, false).unwrap();
        let (result, _) = crate::history::reverse(entry, &Progress::default());
        assert_eq!(result.failures[0].error.code, Code::Changed);
        assert!(!from.exists());
        assert_eq!(read(&to), "new");
    }

    #[test]
    fn deleted_items_are_gone_and_links_spare_their_targets() {
        let f = fixture();
        let dir = f.a.join("폴더");
        fs::create_dir_all(dir.join("안")).unwrap();
        fs::write(dir.join("안").join("x.txt"), "x").unwrap();
        let file = f.a.join("문서.txt");
        let mut targets = vec![key(&dir), key(&file)];
        #[cfg(windows)]
        let link = {
            let link = f.a.join("링크");
            let made = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(&link)
                .arg(&f.b)
                .output()
                .unwrap();
            assert!(made.status.success());
            targets.push(key(&link));
            link
        };
        let report = run_delete(plan_trash(&targets), &Progress::default());
        assert_eq!((report.done, report.failures.len()), (targets.len(), 0));
        assert!(report.chains.is_empty());
        assert!(!dir.exists() && !file.exists());
        #[cfg(windows)]
        assert!(fs::symlink_metadata(&link).is_err());
        assert_eq!(read(&f.b.join("문서.txt")), "old content");

        let changed = f.b.join("문서.txt");
        let plan = plan_trash(&[key(&changed)]);
        fs::write(&changed, "newer and longer").unwrap();
        let report = run_delete(plan, &Progress::default());
        assert_eq!((report.done, report.failures.len()), (0, 1));
        assert!(changed.exists());
    }

    #[test]
    fn create_and_rename_never_replace() {
        let f = fixture();
        for name in ["새 폴더", "새 폴더 (2)", "새 폴더 (3)"] {
            assert_eq!(create_folder(&f.a, "새 폴더").unwrap().created, [key(&f.a.join(name))]);
        }
        assert_eq!(create_folder(&f.a, "a/b").unwrap_err().code, Code::InvalidName);
        for name in ["새 텍스트 문서.txt", "새 텍스트 문서 (2).txt"] {
            assert_eq!(create_file(&f.a, "새 텍스트 문서.txt").unwrap().created, [key(&f.a.join(name))]);
        }
        assert_eq!(fs::read(f.a.join("새 텍스트 문서.txt")).unwrap(), b"");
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

            let r = run_paste(plan(), OnConflict::Skip, &Progress::default());
            assert_eq!((r.done, r.skipped), (0, 1));
            assert_eq!(read(&f.b.join("문서.txt")), "old content");

            let r = run_paste(plan(), OnConflict::KeepBoth, &Progress::default());
            assert_eq!(r.done, 1, "{r:?}");
            assert_eq!(read(&f.b.join("문서 (2).txt")), "new");
            assert_eq!(read(&f.b.join("문서.txt")), "old content");
            assert_eq!(f.a.join("문서.txt").exists(), mode == Mode::Copy);

            fs::write(f.a.join("문서.txt"), "newer").unwrap();
            let r = run_paste(plan(), OnConflict::Replace, &Progress::default());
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
        let r = run_paste(plan, OnConflict::Replace, &Progress::default());
        assert_eq!(r.failures[0].error.code, Code::AlreadyExists);
        assert_eq!(read(&f.b.join("문서.txt")), "appeared later");

        let plan = plan_paste(&[key(&f.a.join("문서.txt"))], &f.b, Mode::Move).unwrap();
        fs::write(f.b.join("문서.txt"), "edited after the user looked").unwrap();
        let r = run_paste(plan, OnConflict::Replace, &Progress::default());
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
        let r = run_paste(plan, OnConflict::Replace, &Progress::default());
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
        let r = run_paste(plan_paste(&src, &f.a, Mode::Copy).unwrap(), OnConflict::Skip, &Progress::default());
        assert_eq!(r.done, 1);
        assert_eq!(read(&f.a.join("문서 (2).txt")), "new");
        assert!(plan_paste(&src, &f.a, Mode::Move).unwrap().items.is_empty());
    }

    #[test]
    fn partial_failures_are_reported_per_item() {
        let f = fixture();
        fs::write(f.a.join("ok.txt"), "ok").unwrap();
        let sources = [key(&f.a.join("ok.txt")), key(&f.a.join("missing.txt"))];
        let r = run_paste(plan_paste(&sources, &f.b, Mode::Copy).unwrap(), OnConflict::Skip, &Progress::default());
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
        let r = run_trash(plan, &Progress::default());
        assert_eq!(r.done, 0);
        assert!(r.failures.iter().any(|x| x.error.code == Code::Changed));
        assert!(file.exists());
    }

    #[test]
    fn copies_report_progress_and_stop_cleanly() {
        let f = fixture();
        let big = f.a.join("folder");
        fs::create_dir_all(big.join("inner")).unwrap();
        fs::write(big.join("inner").join("x"), vec![1; 3 << 20]).unwrap();
        let plan = || plan_paste(&[key(&big), key(&f.a.join("문서.txt"))], &f.b, Mode::Copy).unwrap();

        let progress = Progress::default();
        let r = run_paste(plan(), OnConflict::Skip, &progress);
        let status = progress.status();
        assert_eq!((r.done, r.skipped, r.cancelled), (1, 1, false));
        // The skipped file does not count.
        assert_eq!((status.done, status.items, status.copied, status.bytes), (2, 2, 3 << 20, Some(3 << 20)));

        let before = fs::read_dir(&f.b).unwrap().count();
        let progress = Progress::default();
        progress.cancel();
        let r = run_paste(plan(), OnConflict::KeepBoth, &progress);
        assert!(r.cancelled && r.done == 0 && r.failures.is_empty() && r.chains.is_empty());
        assert!(is_own_temp(temp_name(&big).file_name().unwrap()));
        assert!(!is_own_temp(OsStr::new(".folderai-0-1-0.partial")));
        assert!(copy_tree(&big, &f.b.join("part"), &mut Report::default(), &progress, &mut None).is_err());
        assert_eq!(fs::read_dir(&f.b).unwrap().count(), before, "something was left behind");
    }

    #[test]
    fn stopping_in_the_middle_of_a_file_keeps_what_is_finished() {
        let f = fixture();
        fs::write(f.a.join("first"), "done").unwrap();
        fs::write(f.a.join("second"), vec![7; 256 << 20]).unwrap();
        let sources = [key(&f.a.join("first")), key(&f.a.join("second"))];
        let plan = plan_paste(&sources, &f.b, Mode::Copy).unwrap();
        let progress = Progress::default();
        let r = std::thread::scope(|s| {
            s.spawn(|| {
                while progress.status().copied < 1 << 20 {
                    std::thread::yield_now();
                }
                progress.cancel();
            });
            run_paste(plan, OnConflict::Skip, &progress)
        });
        assert_eq!((r.done, r.cancelled, r.failures.len()), (1, true, 0), "{r:?}");
        let mut names: Vec<_> = fs::read_dir(&f.b).unwrap().map(|e| e.unwrap().file_name()).collect();
        names.sort();
        assert_eq!(names, ["first", "문서.txt"]);
        assert!(f.a.join("second").exists());
    }
}
