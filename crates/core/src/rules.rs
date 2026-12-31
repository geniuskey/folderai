//! Rules that keep a folder in order: whenever files that match a search show
//! up in it, they are moved, renamed or tagged the same way, also with every
//! window closed.
//!
//! A rule looks only directly inside its folder, and only at files that have
//! been left alone for a while, so that downloads and copies under way are not
//! touched. Nothing is replaced or deleted, files that are only in the cloud
//! stay where they are, and every move goes into the undo history. Files that
//! a rule has put in place, or that an undo has put back, are not taken up
//! again by any rule: a rename cannot repeat itself, two rules cannot pass a
//! file back and forth, and an undo is not undone at once.
//!
//! A rule can ask for what is in a file with `content:`. A file that cannot
//! be read is left alone then, as nobody knows whether it matches.

use crate::agent::{self, Entry};
use crate::history::Change;
use crate::listing::{created_ms, Shown};
use crate::ops::{self, Failure, FileState, Report};
use crate::progress::Progress;
use crate::query::{Item, Query, Set};
use crate::scan::{kind_of, modified_ms, Kind};
use crate::search::{attributes, lower};
use crate::tags::{file_id, FileId};
use crate::{contents, lock, paths, platform, settings, Code, Error, PathKey, Result};
use serde::{Deserialize, Serialize};
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs::{self, Metadata};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// Entries kept in the activity log.
const MAX_LOG: usize = 100;
/// Paths of files that rules have put in place, or that an undo put back.
const MAX_PLACED: usize = 5000;
const MAX_WAIT_MINUTES: u32 = 7 * 24 * 60;
pub const DEFAULT_WAIT_MINUTES: u32 = 2;
/// How long a folder must be quiet after a change before its rules run.
const QUIET: Duration = Duration::from_secs(3);
/// Files read at the same time for rules that ask what is in them.
const READING: usize = 4;
/// Browsers and download tools write into these, and rename them when done.
const UNFINISHED: [&str; 7] = ["crdownload", "part", "partial", "download", "opdownload", "tmp", "!ut"];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Act {
    Move,
    Rename,
    Tag,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Rule {
    /// 0 until it is saved.
    pub id: u64,
    pub name: String,
    pub enabled: bool,
    pub folder: PathKey,
    /// In the search syntax, such as `ext:pdf 영수증`.
    pub query: String,
    pub act: Act,
    /// The folder to move to, a full path or one below `folder`; the new name
    /// without the extension; or the tag. Moves and renames take the
    /// assistant's placeholders, such as `{year}`.
    pub target: String,
    /// Files changed more recently than this may still be being written.
    pub wait_minutes: u32,
}

/// What a rule has done to one file.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Planned {
    pub path: PathKey,
    /// Where it goes, or the file itself for a tag.
    pub target: PathKey,
    /// The name was taken, so it got a number.
    pub renumbered: bool,
    #[serde(skip)]
    stamp: FileState,
}

impl Planned {
    /// Tags, too, must only be applied to the file that matched the rule.
    pub fn unchanged(&self) -> bool {
        FileState::read(&self.path.0).is_ok_and(|now| now == self.stamp)
    }
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    pub steps: Vec<Planned>,
    /// Matching files that are still too new.
    pub waiting: usize,
    /// When the first of those is old enough.
    #[serde(skip)]
    pub due_ms: Option<i64>,
    /// Matching files that cannot go where the rule says.
    pub failures: Vec<Failure>,
}

/// What one run of a rule did, in the activity log.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Done {
    pub id: u64,
    pub rule: u64,
    pub name: String,
    pub act: Act,
    pub at_ms: i64,
    /// Where each file was and where it went. The same for a tag.
    pub items: Vec<(PathKey, PathKey)>,
    #[serde(default)]
    pub tag: Option<String>,
    pub failed: usize,
    /// Its entry in the undo history, which ends with the app.
    #[serde(skip_deserializing)]
    pub history: Option<u64>,
    pub undone: bool,
}

/// Compares paths like Windows does.
fn key(path: &Path) -> String {
    let text = path.to_string_lossy();
    if cfg!(windows) { lower(&text) } else { text.into_owned() }
}

fn invalid(detail: impl Into<String>) -> Error {
    Error::new(Code::InvalidName, detail.into())
}

/// Whether a rule can be kept as it is.
pub fn check(rule: &Rule) -> Result<()> {
    if rule.name.trim().is_empty() || rule.query.trim().is_empty() || rule.target.trim().is_empty() {
        return Err(invalid(""));
    }
    if Query::parse(&rule.query).is_empty() {
        return Err(invalid(rule.query.clone()));
    }
    if rule.wait_minutes > MAX_WAIT_MINUTES {
        return Err(invalid(rule.wait_minutes.to_string()));
    }
    let meta = fs::metadata(paths::io(&rule.folder.0))?;
    if !meta.is_dir() {
        return Err(Error::new(Code::NotADirectory, rule.folder.0.display().to_string()));
    }
    // Placeholders are checked as they will be filled in.
    let sample = Entry::new(rule.folder.0.join("sample.txt"), &meta);
    match rule.act {
        Act::Tag if rule.target.chars().any(|c| c.is_control() || c == '"') => Err(invalid(rule.target.clone())),
        Act::Tag => Ok(()),
        Act::Rename => {
            let name = agent::fill(&rule.target, &sample, "", "2026-01-01", false)?;
            paths::validate_name(name.trim()).map(drop)
        }
        Act::Move => place(rule, &|part| agent::fill(part, &sample, "", "2026-01-01", false)).map(drop),
    }
}

/// The folder that a move goes to. Its parts are filled in one by one, so
/// that nothing filled in can add another level.
fn place(rule: &Rule, fill: &dyn Fn(&str) -> Result<String>) -> Result<PathBuf> {
    let template = Path::new(rule.target.trim());
    let absolute = template.is_absolute();
    let mut dir = if absolute { PathBuf::new() } else { rule.folder.0.clone() };
    for part in template.components() {
        match part {
            Component::Prefix(_) | Component::RootDir if absolute => dir.push(part),
            Component::CurDir => {}
            Component::Normal(text) => {
                let name = fill(text.to_str().ok_or(Code::InvalidName)?)?;
                let name = name.trim().trim_end_matches(['.', ' ']);
                paths::validate_name(name)?;
                dir.push(name);
            }
            _ => return Err(invalid(rule.target.clone())),
        }
    }
    Ok(dir)
}

/// The sets that the rule's search and its tag need.
pub fn sets(rule: &Rule) -> Vec<Set> {
    let mut sets = Query::parse(&rule.query).sets();
    let tag = Set::Tag(lower(rule.target.trim()));
    if rule.act == Act::Tag && !sets.contains(&tag) {
        sets.push(tag);
    }
    sets
}

/// Previous placements keyed by path. Older data and file systems without
/// stable identifiers retain the conservative path-only behavior.
pub type Placed = HashMap<String, Option<FileId>>;

fn already_placed(placed: &Placed, path: &Path) -> bool {
    match placed.get(&key(path)) {
        Some(Some(id)) => file_id(path).is_none_or(|current| current == *id),
        Some(None) => true,
        None => false,
    }
}

/// The changes the rule would make now, without making them. `placed` has
/// the files that rules leave alone, as `RuleStore::placed` gives them.
/// Gives up once `stopped`, which matters when files have to be read.
pub fn plan(
    rule: &Rule,
    items: &HashMap<Set, Vec<PathBuf>>,
    placed: &Placed,
    shown: Shown,
    korean: bool,
    now_ms: i64,
    stopped: &(dyn Fn() -> bool + Sync),
) -> Result<Plan> {
    check(rule)?;
    let query = Query::parse(&rule.query).with_sets(items);
    let tagged: HashSet<String> = match rule.act {
        Act::Tag => items.get(&Set::Tag(lower(rule.target.trim()))).into_iter().flatten().map(|p| key(p)).collect(),
        _ => HashSet::new(),
    };
    let wait = i64::from(rule.wait_minutes) * 60_000;
    // Elsewhere, no disk is known to be local.
    let local = query.reads_text(false) && (!cfg!(windows) || platform::is_on_local_disk(&rule.folder.0));
    let mut plan = Plan::default();
    let mut found = Vec::new();
    let mut unread = Vec::new();
    for entry in fs::read_dir(paths::io(&rule.folder.0))? {
        if stopped() {
            return Err(Code::Cancelled.into());
        }
        let Ok(entry) = entry else { continue };
        let name = entry.file_name();
        let Ok(meta) = entry.metadata() else { continue };
        let path = rule.folder.0.join(&name);
        if kind_of(meta.file_type()) != Kind::File
            || ops::is_own_temp(&name)
            || !shown.includes(&name, &meta)
            || !platform::is_present(&meta)
            || unfinished(&name)
            || already_placed(placed, &path)
            || tagged.contains(&key(&path))
        {
            continue;
        }
        let shown_name = name.to_string_lossy();
        let full = || path.clone();
        let item = Item {
            name: &shown_name,
            lower: &lower(&shown_name),
            kind: Kind::File,
            size: Some(meta.len()),
            modified_ms: Some(modified_ms(&meta)),
            created_ms: created_ms(&meta),
            attributes: attributes(&meta),
            path: &full,
        };
        let reads = Cell::new(false);
        let matches = query.matches(&item, false, || {
            reads.set(true);
            None
        });
        if !matches && !reads.get() {
            continue;
        }
        // One that is still being written is not read either.
        let last = modified_ms(&meta).max(created_ms(&meta).unwrap_or(i64::MIN));
        if now_ms - last < wait {
            plan.waiting += 1;
            plan.due_ms = Some(plan.due_ms.map_or(last + wait, |due| due.min(last + wait)));
        } else if !reads.get() {
            found.push(Candidate::new(path, meta));
        } else if local && meta.len() <= contents::limit(&path) {
            unread.push(Candidate::new(path, meta));
        }
    }
    found.extend(with_text(&query, unread, stopped));
    if stopped() {
        return Err(Code::Cancelled.into());
    }
    found.sort_by(|a, b| a.path.cmp(&b.path));

    let mut taken = HashSet::new();
    for Candidate { path, meta, stamp } in found {
        if stopped() {
            return Err(Code::Cancelled.into());
        }
        let entry = Entry::new(path.clone(), &meta);
        let wanted = (|| {
            if rule.act == Act::Tag {
                return Ok(path.clone());
            }
            let day = agent::taken(&entry).unwrap_or_else(|| agent::date(modified_ms(&meta)));
            let fill = |template: &str| agent::fill(template, &entry, "", &day, korean);
            match rule.act {
                Act::Move => Ok(place(rule, &fill)?.join(path.file_name().unwrap_or_default())),
                _ => Ok(path.with_file_name(agent::new_name(&entry, &fill(&rule.target)?)?)),
            }
        })();
        let wanted: PathBuf = match wanted {
            Ok(wanted) => wanted,
            Err(e) => {
                plan.failures.push(ops::failure(&path, e));
                continue;
            }
        };
        if rule.act == Act::Tag {
            plan.steps.push(Planned { path: PathKey(path.clone()), target: PathKey(path), renumbered: false, stamp });
            continue;
        }
        if key(&wanted) == key(&path) {
            continue;
        }
        let is_free = |p: &Path| Ok(fs::symlink_metadata(paths::io(p)).is_err() && !taken.contains(&key(p)));
        let free = is_free(&wanted)?;
        let target = if free { wanted } else { ops::numbered(&wanted, false, is_free)? };
        // It could only be copied there, again and again.
        if !platform::has_recycle_bin(&path) && !platform::same_volume(&path, &target) {
            plan.failures.push(ops::failure(&path, Error::new(Code::RecycleUnavailable, path.display().to_string())));
            continue;
        }
        taken.insert(key(&target));
        plan.steps.push(Planned { path: PathKey(path), target: PathKey(target), renumbered: !free, stamp });
    }
    Ok(plan)
}

/// Capture identity with the metadata that matched, before queuing a content read.
struct Candidate {
    path: PathBuf,
    meta: Metadata,
    stamp: FileState,
}

impl Candidate {
    fn new(path: PathBuf, meta: Metadata) -> Self {
        let stamp = FileState::from_metadata(&path, &meta);
        Self { path, meta, stamp }
    }
}

/// Those of `files` that match once their text is known, read by a few
/// threads. A text that was read only in part tells what is in the file, but
/// not what is missing.
fn with_text(query: &Query, files: Vec<Candidate>, stopped: &(dyn Fn() -> bool + Sync)) -> Vec<Candidate> {
    let threads = files.len().min(READING);
    let queue = Mutex::new(files);
    let found = Mutex::new(Vec::new());
    let work = || loop {
        let Some(file) = lock(&queue).pop() else { return };
        let Candidate { path, meta, .. } = &file;
        if stopped() {
            return;
        }
        let Some(read) = contents::of(path, stopped) else { continue };
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let full = || path.clone();
        let item = Item {
            name: &name,
            lower: &lower(&name),
            kind: Kind::File,
            size: Some(meta.len()),
            modified_ms: Some(modified_ms(meta)),
            created_ms: created_ms(meta),
            attributes: attributes(meta),
            path: &full,
        };
        let known = read.whole || !query.excludes_text();
        if known && query.matches(&item, false, || Some(read.text)) {
            lock(&found).push(file);
        }
    };
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(work);
        }
    });
    found.into_inner().unwrap_or_else(PoisonError::into_inner)
}

fn unfinished(name: &OsStr) -> bool {
    let ext = Path::new(name).extension().and_then(OsStr::to_str).unwrap_or("");
    UNFINISHED.iter().any(|u| u.eq_ignore_ascii_case(ext))
}

/// Moves or renames as planned. What was done is in the report's chains, for
/// the undo history. Returns where each file went. Tags are left to the
/// caller, which keeps them.
pub fn run(plan: &Plan, progress: &Progress) -> (Report, Vec<(PathKey, PathKey)>) {
    let mut report = Report::default();
    let mut moved = Vec::new();
    progress.start(plan.steps.len());
    for step in &plan.steps {
        let from = &step.path.0;
        progress.working_on(from);
        if progress.is_cancelled() {
            report.cancelled = true;
            break;
        }
        match run_step(step, &mut report, progress) {
            Ok(to) => {
                report.done += 1;
                report.created.push(PathKey(to.clone()));
                report.touch(&to);
                moved.push((PathKey(from.clone()), PathKey(to)));
            }
            Err(e) => report.fail(from, e),
        }
        progress.item_done();
    }
    (report, moved)
}

fn run_step(step: &Planned, report: &mut Report, progress: &Progress) -> Result<PathBuf> {
    let from = &step.path.0;
    if !step.unchanged() {
        return Err(Error::new(Code::Changed, from.display().to_string()));
    }
    let parent = step.target.0.parent().ok_or(Code::InvalidPath)?;
    let root = parent.ancestors().find(|dir| fs::metadata(paths::io(dir)).is_ok_and(|m| m.is_dir()));
    let root = root.ok_or(Code::NotFound)?;
    let before = (report.chains.len(), report.failures.len());
    // Something may have taken the name since the plan.
    let target = match fs::symlink_metadata(paths::io(&step.target.0)) {
        Ok(_) => ops::free_name(&step.target.0)?,
        Err(_) => step.target.0.clone(),
    };
    let moved = agent::make_dir(parent, root, report).and_then(|()| ops::move_to(from, target.clone(), report, progress));
    if let Err(e) = moved {
        agent::unmake(report, before.0);
        return Err(e);
    }
    if report.failures.len() == before.1 {
        return Ok(target);
    }
    let error = report.failures.pop().map_or(Code::Io.into(), |f| f.error);
    take_back(from, &target, report, before.0);
    Err(error)
}

/// Removes the copy that a move to another volume made if the original could
/// not be taken away, as the next run would make one more. The copy stays if it
/// is all there is, or is no longer as it was made.
fn take_back(from: &Path, target: &Path, report: &mut Report, before: usize) {
    let is_file = |p: &Path| ops::stamp(p).is_ok_and(|s| s.kind == Kind::File);
    let made = matches!(report.chains.last().map(Vec::as_slice), Some([Change::Added { path, state, .. }])
        if path == target && FileState::read(target).is_ok_and(|now| now == *state));
    if made && report.chains.len() > before && is_file(from) && fs::remove_file(paths::io(target)).is_ok() {
        report.chains.pop();
        agent::unmake(report, before);
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Data {
    rules: Vec<Rule>,
    log: Vec<Done>,
    placed: Vec<PathKey>,
    #[serde(rename = "placedIds", skip_serializing_if = "HashMap::is_empty")]
    placed_ids: HashMap<String, FileId>,
}

/// The rules and what they did, kept in a file in the app's data folder.
pub struct RuleStore {
    file: PathBuf,
    data: Data,
    /// The file was there but could not be read, so it is not written over.
    unread: bool,
}

impl RuleStore {
    /// A missing file means no rules, and a damaged one is kept as `.bad`.
    pub fn load(file: &Path) -> Self {
        let data = settings::read_kept(file, &settings::READ_WAITS);
        Self { file: file.to_path_buf(), unread: data.is_none(), data: data.unwrap_or_default() }
    }

    /// Reads the file again if it could not be read before. Until it is,
    /// nothing changes.
    fn ready(&mut self) -> Result<()> {
        if self.unread {
            self.data = settings::read_kept(&self.file, &[]).ok_or(Code::Unread)?;
            self.unread = false;
        }
        Ok(())
    }

    fn save(&self) -> Result<()> {
        if self.unread {
            return Err(Code::Unread.into());
        }
        if let Some(dir) = self.file.parent() {
            fs::create_dir_all(dir)?;
        }
        let tmp = self.file.with_extension("json.tmp");
        let mut f = fs::File::create(&tmp)?;
        f.write_all(&serde_json::to_vec(&self.data).map_err(std::io::Error::from)?)?;
        f.sync_all()?;
        drop(f);
        Ok(fs::rename(tmp, &self.file)?)
    }

    pub fn rules(&self) -> &[Rule] {
        &self.data.rules
    }

    pub fn rule(&self, id: u64) -> Option<&Rule> {
        self.data.rules.iter().find(|r| r.id == id)
    }

    /// Newest first.
    pub fn log(&self) -> Vec<Done> {
        self.data.log.iter().rev().cloned().collect()
    }

    pub fn entry(&self, id: u64) -> Option<&Done> {
        self.data.log.iter().find(|d| d.id == id)
    }

    /// Never start or disable an automatic rule when saving the change fails.
    fn set_rules(&mut self, rules: Vec<Rule>) -> Result<()> {
        let previous = std::mem::replace(&mut self.data.rules, rules);
        if let Err(e) = self.save() {
            self.data.rules = previous;
            return Err(e);
        }
        Ok(())
    }

    /// Adds a rule, or replaces the one with its id.
    pub fn put(&mut self, mut rule: Rule) -> Result<Rule> {
        self.ready()?;
        rule.name = rule.name.trim().to_owned();
        rule.query = rule.query.trim().to_owned();
        rule.target = rule.target.trim().to_owned();
        check(&rule)?;
        let mut rules = self.data.rules.clone();
        match rules.iter_mut().find(|r| r.id == rule.id && rule.id != 0) {
            Some(old) => *old = rule.clone(),
            None => {
                rule.id = rules.iter().map(|r| r.id).max().unwrap_or(0).checked_add(1).ok_or_else(|| invalid("id"))?;
                rules.push(rule.clone());
            }
        }
        self.set_rules(rules)?;
        Ok(rule)
    }

    pub fn remove(&mut self, id: u64) -> Result<()> {
        self.ready()?;
        self.set_rules(self.data.rules.iter().filter(|r| r.id != id).cloned().collect())
    }

    /// The folders that enabled rules watch.
    pub fn folders(&self) -> Vec<PathBuf> {
        let mut folders: Vec<PathBuf> = Vec::new();
        for rule in self.data.rules.iter().filter(|r| r.enabled) {
            if !folders.iter().any(|f| key(f) == key(&rule.folder.0)) {
                folders.push(rule.folder.0.clone());
            }
        }
        folders
    }

    /// The enabled rules of a folder, in order.
    pub fn of(&self, folder: &Path) -> Vec<Rule> {
        self.data.rules.iter().filter(|r| r.enabled && key(&r.folder.0) == key(folder)).cloned().collect()
    }

    pub fn placed(&self) -> Placed {
        self.data.placed.iter().map(|p| {
            let name = key(&p.0);
            let id = self.data.placed_ids.get(&name).copied();
            (name, id)
        }).collect()
    }

    fn place(&mut self, paths: impl IntoIterator<Item = PathKey>) {
        let paths: Vec<_> = paths.into_iter().collect();
        let replaced: HashSet<_> = paths.iter().map(|p| key(&p.0)).collect();
        self.data.placed.retain(|p| !replaced.contains(&key(&p.0)));
        for path in paths {
            let name = key(&path.0);
            if let Some(id) = file_id(&path.0) {
                self.data.placed_ids.insert(name, id);
            } else {
                self.data.placed_ids.remove(&name);
            }
            self.data.placed.push(path);
        }
        let over = self.data.placed.len().saturating_sub(MAX_PLACED);
        for old in self.data.placed.drain(..over) {
            self.data.placed_ids.remove(&key(&old.0));
        }
    }

    /// Keeps what a run did, and leaves what it put in place alone from now on.
    pub fn record(&mut self, mut done: Done) -> Result<Done> {
        self.ready()?;
        done.id = self.data.log.iter().map(|d| d.id).max().unwrap_or(0) + 1;
        if done.act != Act::Tag {
            self.place(done.items.iter().map(|(_, to)| to.clone()));
        }
        self.data.log.push(done.clone());
        let over = self.data.log.len().saturating_sub(MAX_LOG);
        self.data.log.drain(..over);
        self.save()?;
        Ok(done)
    }

    /// Keeps that a run could do nothing, unless that is the last thing known of
    /// the rule: it runs again with each change in its folder.
    pub fn record_failed(&mut self, rule: &Rule, failed: usize, now_ms: i64) -> Result<Option<Done>> {
        let last = self.data.log.iter().rev().find(|d| d.rule == rule.id);
        if failed == 0 || last.is_some_and(|d| d.items.is_empty() && d.failed == failed) {
            return Ok(None);
        }
        let done = Done { id: 0, rule: rule.id, name: rule.name.clone(), act: rule.act, at_ms: now_ms, items: vec![], tag: None, failed, history: None, undone: false };
        self.record(done).map(Some)
    }

    /// Marks a run as undone. The files it put back are left alone, or the
    /// rule would do it again right away.
    pub fn undone(&mut self, id: u64, back: impl IntoIterator<Item = PathKey>) -> Result<()> {
        self.ready()?;
        let done = self.data.log.iter_mut().find(|d| d.id == id).ok_or(Code::Expired)?;
        done.undone = true;
        done.history = None;
        self.place(back);
        self.save()
    }
}

/// Runs the rules of a folder once it has been quiet for a moment, and again
/// when files that were too new are old enough. One folder at a time.
#[derive(Default)]
pub struct Schedule {
    due: Mutex<HashMap<PathBuf, Instant>>,
    wake: Condvar,
}

impl Schedule {
    /// `run` returns how long until the folder should be looked at again.
    pub fn start(run: impl Fn(&Path) -> Option<Duration> + Send + 'static) -> Arc<Self> {
        let schedule = Arc::new(Self::default());
        let own = Arc::clone(&schedule);
        std::thread::spawn(move || loop {
            let folder = own.next();
            if let Some(after) = run(&folder) {
                own.after(&folder, after);
            }
        });
        schedule
    }

    /// Something changed: waits until the changes stop.
    pub fn changed(&self, folder: &Path) {
        lock(&self.due).insert(folder.to_path_buf(), Instant::now() + QUIET);
        self.wake.notify_all();
    }

    /// Keeps an earlier time, if there is one.
    pub fn after(&self, folder: &Path, wait: Duration) {
        let at = Instant::now() + wait;
        let mut due = lock(&self.due);
        let slot = due.entry(folder.to_path_buf()).or_insert(at);
        *slot = (*slot).min(at);
        self.wake.notify_all();
    }

    fn next(&self) -> PathBuf {
        let mut due = lock(&self.due);
        loop {
            let now = Instant::now();
            let first = due.iter().min_by_key(|(_, at)| **at).map(|(folder, at)| (folder.clone(), *at));
            due = match first {
                Some((folder, at)) if at <= now => {
                    due.remove(&folder);
                    return folder;
                }
                Some((_, at)) => self.wake.wait_timeout(due, at - now).unwrap_or_else(|e| e.into_inner()).0,
                None => self.wake.wait(due).unwrap_or_else(|e| e.into_inner()),
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::{self, History, Kind as Change};
    use crate::semantic::tests::{office, pdf_of};
    use std::time::SystemTime;

    const SHOWN: Shown = Shown { hidden: false, system: false };

    fn now() -> i64 {
        crate::query::unix_ms(SystemTime::now())
    }

    fn rule(folder: &Path, query: &str, act: Act, target: &str) -> Rule {
        let folder = PathKey(folder.to_path_buf());
        Rule { id: 0, name: "정리".into(), enabled: true, folder, query: query.into(), act, target: target.into(), wait_minutes: 0 }
    }

    fn planned(rule: &Rule, placed: &Placed) -> Plan {
        plan(rule, &HashMap::new(), placed, SHOWN, true, now(), &|| false).unwrap()
    }

    fn names(plan: &Plan, base: &Path) -> Vec<String> {
        let rel = |p: &PathKey| p.0.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/");
        plan.steps.iter().map(|s| format!("{} > {}", rel(&s.path), rel(&s.target))).collect()
    }

    #[test]
    fn matching_files_move_into_dated_folders_without_replacing() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        for name in ["영수증 1.pdf", "영수증 2.PDF", "메모.pdf", "영수증.txt", "영수증 3.pdf.crdownload"] {
            fs::write(dir.join(name), "x").unwrap();
        }
        fs::create_dir(dir.join("영수증 폴더.pdf")).unwrap();
        let day = agent::date(modified_ms(&fs::metadata(dir.join("메모.pdf")).unwrap()));
        let month = &day[..7];
        fs::create_dir_all(dir.join("영수증").join(month)).unwrap();
        fs::write(dir.join("영수증").join(month).join("영수증 1.pdf"), "old").unwrap();

        let rule = rule(dir, "ext:pdf 영수증", Act::Move, "영수증/{year}-{month}");
        let plan = planned(&rule, &Placed::new());
        assert_eq!(
            names(&plan, dir),
            [format!("영수증 1.pdf > 영수증/{month}/영수증 1 (2).pdf"), format!("영수증 2.PDF > 영수증/{month}/영수증 2.PDF")]
        );
        assert!(plan.steps[0].renumbered && plan.failures.is_empty());

        let (report, moved) = run(&plan, &Progress::default());
        assert_eq!((report.done, moved.len()), (2, 2));
        assert_eq!(fs::read_to_string(dir.join("영수증").join(month).join("영수증 1.pdf")).unwrap(), "old");
        assert!(!dir.join("영수증 1.pdf").exists() && dir.join("메모.pdf").exists());
        assert!(planned(&rule, &Placed::new()).steps.is_empty());

        // The moves are undone as one entry, including the folders made for them.
        let mut history = History::default();
        let mut report = report;
        history.record(7, Change::Rule, &mut report);
        let (undone, _) = history::reverse(history.take_earlier(7).unwrap(), &Progress::default());
        assert_eq!(undone.failures.len(), 0);
        assert!(dir.join("영수증 1.pdf").exists() && dir.join("영수증 2.PDF").exists());
    }

    #[test]
    fn new_files_wait_and_renames_do_not_repeat() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        fs::write(dir.join("scan.jpg"), "x").unwrap();
        let mut rule = rule(dir, "*.jpg", Act::Rename, "{date} {name}");
        rule.wait_minutes = 10;
        let plan = planned(&rule, &Placed::new());
        assert!(plan.steps.is_empty() && plan.waiting == 1 && plan.due_ms.unwrap() > now());

        rule.wait_minutes = 0;
        let plan = planned(&rule, &Placed::new());
        let day = agent::date(modified_ms(&fs::metadata(dir.join("scan.jpg")).unwrap()));
        assert_eq!(names(&plan, dir), [format!("scan.jpg > {day} scan.jpg")]);

        let mut store = RuleStore::load(&dir.join("data").join("rules.json"));
        let (_, moved) = run(&plan, &Progress::default());
        let done = Done { id: 0, rule: 1, name: rule.name.clone(), act: Act::Rename, at_ms: now(), items: moved, tag: None, failed: 0, history: Some(3), undone: false };
        store.record(done).unwrap();
        assert!(planned(&rule, &store.placed()).steps.is_empty());
        // Without that, the new name would get the date again.
        assert_eq!(planned(&rule, &Placed::new()).steps.len(), 1);

        // A new arrival at the old path is a different file, even after restarting.
        let store = RuleStore::load(&dir.join("data").join("rules.json"));
        let renamed = dir.join(format!("{day} scan.jpg"));
        if file_id(&renamed).is_some() {
            fs::rename(&renamed, dir.join("kept.bin")).unwrap();
            fs::write(&renamed, "another picture").unwrap();
            assert_eq!(planned(&rule, &store.placed()).steps.len(), 1);
        }
        let old: Placed = [(key(&renamed), None)].into();
        assert!(planned(&rule, &old).steps.is_empty());
    }

    #[test]
    fn rules_look_into_files_and_leave_those_they_cannot_read() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let at = |name: &str| dir.join(name);
        fs::write(at("scan_0012.pdf"), pdf_of(&["Tax invoice", "total"])).unwrap();
        fs::write(at("scan_0013.pdf"), pdf_of(&["Lease"])).unwrap();
        fs::write(at("image only.pdf"), pdf_of(&[""])).unwrap();
        fs::write(at("broken.pdf"), "%PDF-1.4").unwrap();
        office(&at("세금.docx"), &[("word/document.xml", "<w:p><w:t>전자 세금계산서</w:t></w:p>")]);
        fs::write(at("메모.txt"), "세금계산서 보내기").unwrap();

        let moved = |query: &str| {
            let plan = planned(&rule(dir, query, Act::Move, "x"), &Placed::new());
            plan.steps.iter().map(|s| s.path.0.file_name().unwrap().to_string_lossy().into_owned()).collect::<Vec<_>>()
        };
        assert_eq!(moved("content:invoice"), ["scan_0012.pdf"]);
        assert_eq!(moved("content:\"INVOICE total\" ext:pdf"), ["scan_0012.pdf"]);
        assert_eq!(moved("content:세금계산서"), ["메모.txt", "세금.docx"]);
        assert_eq!(moved("ext:pdf !content:invoice"), ["scan_0013.pdf"]);
        assert_eq!(moved("broken|content:lease"), ["broken.pdf", "scan_0013.pdf"]);
        // Plain words are looked for in names alone.
        assert!(moved("세금계산서").is_empty());

        let mut rule = rule(dir, "ext:pdf content:invoice", Act::Move, "x");
        assert_eq!(plan(&rule, &HashMap::new(), &Placed::new(), SHOWN, true, now(), &|| true).unwrap_err().code, Code::Cancelled);
        rule.wait_minutes = 10;
        let plan = planned(&rule, &Placed::new());
        assert!(plan.steps.is_empty() && plan.waiting == 4 && plan.due_ms.is_some());
    }

    #[test]
    fn rules_keep_the_stamp_that_matched_even_if_a_file_changes_during_planning() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("bill.txt");
        for action in [Act::Tag, Act::Move, Act::Rename] {
            fs::write(&file, "before").unwrap();
            let rule = rule(dir.path(), "size:6", action, "after");
            let calls = std::sync::atomic::AtomicUsize::new(0);
            let change = || {
                // The first check visits the entry, the next comes after matching.
                if calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed) == 1 {
                    fs::write(&file, "changed since").unwrap();
                }
                false
            };
            let plan = plan(&rule, &HashMap::new(), &Placed::new(), SHOWN, true, now() + 1000, &change).unwrap();
            assert_eq!(plan.steps.len(), 1);
            assert!(!plan.steps[0].unchanged());
            if action != Act::Tag {
                let (report, moved) = run(&plan, &Progress::default());
                assert!(moved.is_empty());
                assert_eq!(report.failures[0].error.code, Code::Changed);
            }
        }
    }

    #[test]
    fn a_copy_is_taken_back_if_the_original_stays() {
        let tmp = tempfile::tempdir().unwrap();
        let (from, dir) = (tmp.path().join("a.pdf"), tmp.path().join("new"));
        let target = dir.join("a.pdf");
        fs::write(&from, "x").unwrap();
        // As a move to another volume leaves it when the original cannot be recycled.
        let copied = || {
            let mut report = Report::default();
            agent::make_dir(&dir, tmp.path(), &mut report).unwrap();
            ops::copy_new(&from, target.clone(), ops::stamp(&from).unwrap(), &mut report, &Progress::default()).unwrap();
            assert!(target.exists() && report.chains.len() == 2);
            report
        };
        let mut report = copied();
        take_back(&from, &target, &mut report, 0);
        assert!(from.exists() && !dir.exists() && report.chains.is_empty());

        // Someone changed it already.
        let mut report = copied();
        fs::write(&target, "edited").unwrap();
        take_back(&from, &target, &mut report, 0);
        assert!(target.exists() && report.chains.len() == 2);
        fs::remove_dir_all(&dir).unwrap();

        // The only one left.
        let mut report = copied();
        fs::remove_file(&from).unwrap();
        take_back(&from, &target, &mut report, 0);
        assert!(target.exists() && report.chains.len() == 2);
    }

    #[test]
    fn a_rule_that_keeps_failing_is_logged_once() {
        let tmp = tempfile::tempdir().unwrap();
        let mut store = RuleStore::load(&tmp.path().join("rules.json"));
        let rule = store.put(rule(tmp.path(), "ext:pdf", Act::Move, "x")).unwrap();
        assert!(store.record_failed(&rule, 0, 1).unwrap().is_none());
        assert!(store.record_failed(&rule, 2, 1).unwrap().is_some());
        assert!(store.record_failed(&rule, 2, 2).unwrap().is_none());
        assert!(store.record_failed(&rule, 3, 3).unwrap().is_some());
        assert_eq!(store.log().len(), 2);
    }

    #[test]
    fn tags_skip_tagged_files_and_bad_rules_are_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        fs::write(dir.join("a.zip"), "x").unwrap();
        fs::write(dir.join("b.zip"), "x").unwrap();
        let tagged = rule(dir, "*.zip", Act::Tag, "압축");
        assert_eq!(sets(&tagged), [Set::Tag("압축".into())]);
        let items = HashMap::from([(Set::Tag("압축".into()), vec![dir.join("a.zip")])]);
        let plan = plan(&tagged, &items, &Placed::new(), SHOWN, true, now(), &|| false).unwrap();
        assert_eq!(names(&plan, dir), ["b.zip > b.zip"]);

        for (query, act, target) in [
            ("", Act::Move, "x"),
            ("*.zip", Act::Move, "../밖"),
            ("*.zip", Act::Move, "{nope}"),
            ("*.zip", Act::Rename, "a/b"),
            ("*.zip", Act::Tag, "say \"hi\""),
        ] {
            assert!(check(&rule(dir, query, act, target)).is_err(), "{query} {target}");
        }
        assert_eq!(check(&rule(&dir.join("없음"), "*", Act::Move, "x")).unwrap_err().code, Code::NotFound);
        let elsewhere = tmp.path().join("보관").to_string_lossy().into_owned();
        assert!(check(&rule(dir, "*.zip", Act::Move, &format!("{elsewhere}/{{type}}"))).is_ok());
    }

    #[test]
    fn rules_and_their_log_are_kept() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("설정").join("rules.json");
        let mut store = RuleStore::load(&file);
        let first = store.put(rule(tmp.path(), " *.pdf ", Act::Move, "문서")).unwrap();
        let second = store.put(Rule { enabled: false, ..rule(tmp.path(), "*.zip", Act::Tag, "압축") }).unwrap();
        assert_eq!((first.id, second.id, first.query.as_str()), (1, 2, "*.pdf"));
        store.put(Rule { name: "PDF".into(), ..first.clone() }).unwrap();
        assert_eq!(store.folders(), [tmp.path().to_path_buf()]);
        assert_eq!(store.of(tmp.path()).len(), 1);

        let moved = (PathKey(tmp.path().join("a.pdf")), PathKey(tmp.path().join("문서").join("a.pdf")));
        let done = Done { id: 0, rule: 1, name: "PDF".into(), act: Act::Move, at_ms: 5, items: vec![moved.clone()], tag: None, failed: 0, history: Some(9), undone: false };
        let done = store.record(done).unwrap();
        store.undone(done.id, [moved.0.clone()]).unwrap();
        let store = RuleStore::load(&file);
        assert_eq!(store.rule(1).unwrap().name, "PDF");
        let log = store.log();
        assert!(log[0].undone && log[0].history.is_none());
        assert_eq!(store.placed().len(), 2);
    }

    #[cfg(windows)]
    #[test]
    fn failed_saves_leave_the_active_rules_alone() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("rules.json");
        let mut store = RuleStore::load(&file);
        let original = store.put(rule(tmp.path(), "*.pdf", Act::Move, "문서")).unwrap();
        fs::create_dir(file.with_extension("json.tmp")).unwrap();
        assert!(store.put(rule(tmp.path(), "*.zip", Act::Tag, "압축")).is_err());
        assert!(store.put(Rule { enabled: false, ..original.clone() }).is_err());
        assert!(store.remove(original.id).is_err());
        assert_eq!(store.rules(), std::slice::from_ref(&original));
        assert_eq!(RuleStore::load(&file).rules(), store.rules());
    }

    #[test]
    fn rules_that_cannot_be_read_are_not_written_over() {
        use std::os::windows::fs::OpenOptionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("rules.json");
        RuleStore::load(&file).put(rule(tmp.path(), "*.pdf", Act::Move, "문서")).unwrap();
        let before = fs::read(&file).unwrap();
        let held = fs::OpenOptions::new().read(true).share_mode(0).open(&file).unwrap();
        let mut store = RuleStore::load(&file);
        assert!(store.rules().is_empty());
        assert_eq!(store.put(rule(tmp.path(), "*.zip", Act::Tag, "압축")).unwrap_err().code, Code::Unread);
        drop(held);
        assert_eq!(fs::read(&file).unwrap(), before);
        // Once it can be read, it is, before the change.
        store.put(rule(tmp.path(), "*.zip", Act::Tag, "압축")).unwrap();
        assert_eq!(RuleStore::load(&file).rules().len(), 2);
    }

    #[test]
    fn the_schedule_waits_for_quiet() {
        let (sent, got) = std::sync::mpsc::channel();
        let schedule = Schedule::start(move |folder| {
            sent.send(folder.to_path_buf()).unwrap();
            None
        });
        schedule.after(Path::new("b"), Duration::from_millis(50));
        schedule.after(Path::new("a"), Duration::ZERO);
        schedule.after(Path::new("b"), Duration::from_secs(60));
        assert_eq!(got.recv_timeout(Duration::from_secs(5)).unwrap(), Path::new("a"));
        assert_eq!(got.recv_timeout(Duration::from_secs(5)).unwrap(), Path::new("b"));
    }
}
