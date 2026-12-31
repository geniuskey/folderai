//! Folder rules, which run when their folders change, at startup and when
//! asked, also with every window closed.

use crate::{now_ms, pool, tray, App, Shared};
use folderai_core::history;
use folderai_core::ops::Report;
use folderai_core::query::Set;
use folderai_core::rules::{self, Act, Done, Plan, Rule};
use folderai_core::{lock, Code, PathKey, Result};
use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager, State};

/// Counts previews, so that one that reads files stops when the next one starts.
static PREVIEWS: AtomicU64 = AtomicU64::new(0);

/// How soon a folder is looked at after its rules were saved.
const SOON: Duration = Duration::from_secs(1);

#[derive(Serialize)]
pub struct RulesView {
    rules: Vec<Rule>,
    /// Newest first.
    log: Vec<Done>,
}

/// Runs the rules of a folder in order. Returns when to look again, for
/// files that were still too new.
pub fn run_folder(handle: &AppHandle, folder: &Path) -> Option<Duration> {
    let app = handle.try_state::<Shared>()?;
    let mut done = Vec::new();
    let mut due: Option<i64> = None;
    // Drop the guard before entering the loop. Both planning and recording a
    // run need this mutex, and a guard in the iterator lives through the loop.
    let rules = lock(&app.rules).of(folder);
    for rule in rules {
        let Ok((entry, next)) = apply(&app, &rule) else { continue };
        done.extend(entry);
        due = match (due, next) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
    }
    tell(handle, &app, &done);
    due.map(|at| Duration::from_millis((at - now_ms()).max(1000) as u64))
}

/// What the rule's search and tag ask for. Searching by meaning would ask the
/// model server, which a rule never does.
fn items(app: &App, rule: &Rule) -> HashMap<Set, Vec<PathBuf>> {
    let found = |set: &Set| match set {
        Set::Tag(name) => lock(&app.tags).tagged(name, now_ms()),
        Set::Memo(text) => lock(&app.tags).with_memo(text, now_ms()),
        Set::Recent => folderai_core::recent::items(&lock(&app.recent).items()),
        Set::About(_) | Set::Changed => Vec::new(),
    };
    rules::sets(rule).into_iter().map(|set| (set.clone(), found(&set))).collect()
}

fn dry_run(app: &App, rule: &Rule, stopped: &(dyn Fn() -> bool + Sync)) -> Result<Plan> {
    let settings = lock(&app.settings).clone();
    let placed = lock(&app.rules).placed();
    rules::plan(rule, &items(app, rule), &placed, settings.shown(), tray::korean(&settings), now_ms(), stopped)
}

/// Makes the changes of one rule, and keeps them in the log and the undo
/// history. Also returns when files that were too new are old enough.
fn apply(app: &App, rule: &Rule) -> Result<(Option<Done>, Option<i64>)> {
    // A run on request must not meet one that a change started.
    let _alone = lock(&app.rules_running);
    let current = || lock(&app.rules).rule(rule.id) == Some(rule);
    if !current() {
        return Ok((None, None));
    }
    let plan = dry_run(app, rule, &|| !current())?;
    // Reading many documents can take a while. Do not apply a rule that has
    // been edited, turned off or removed since the folder was queued.
    if !current() {
        return Ok((None, None));
    }
    if plan.steps.is_empty() {
        return Ok((lock(&app.rules).record_failed(rule, plan.failures.len(), now_ms())?, plan.due_ms));
    }
    let (items, failed, entry) = if rule.act == Act::Tag {
        let paths: Vec<PathKey> = plan.steps.iter().filter(|s| s.unchanged()).map(|s| s.path.clone()).collect();
        let skipped = plan.steps.len() - paths.len();
        if !paths.is_empty() {
            lock(&app.tags).assign(&paths, &rule.target, true)?;
        }
        (paths.into_iter().map(|p| (p.clone(), p)).collect(), skipped, None)
    } else {
        let id = app.id();
        let (mut report, moved) = app.job(id, |progress| rules::run(&plan, progress));
        for (from, to) in &moved {
            lock(&app.searches).values().for_each(|search| search.rebase(&from.0, &to.0));
        }
        let recorded = !report.chains.is_empty();
        lock(&app.tags).follow(&report.chains);
        lock(&app.history).record(id, history::Kind::Rule, &mut report);
        let failed = report.failures.len();
        app.finished(report);
        (moved, failed, recorded.then_some(id))
    };
    let failed = failed + plan.failures.len();
    if items.is_empty() {
        return Ok((lock(&app.rules).record_failed(rule, failed, now_ms())?, plan.due_ms));
    }
    let tag = (rule.act == Act::Tag).then(|| rule.target.clone());
    let done = Done { id: 0, rule: rule.id, name: rule.name.clone(), act: rule.act, at_ms: now_ms(), items, tag, failed, history: entry, undone: false };
    Ok((Some(lock(&app.rules).record(done)?), plan.due_ms))
}

/// Lets the windows know, and tells once what the runs did, if the settings
/// allow.
fn tell(handle: &AppHandle, app: &App, done: &[Done]) {
    use tauri_plugin_notification::NotificationExt;
    if done.is_empty() {
        return;
    }
    let _ = handle.emit("rules-done", ());
    let (on, korean) = {
        let settings = lock(&app.settings);
        (settings.rule_alerts, tray::korean(&settings))
    };
    if !on {
        return;
    }
    let files: usize = done.iter().map(|d| d.items.len()).sum();
    if files == 0 {
        return;
    }
    let (title, body) = match (korean, done) {
        (true, [one]) => {
            let did = match one.act {
                Act::Move => "옮겼습니다",
                Act::Rename => "이름을 바꿨습니다",
                Act::Tag => "태그를 붙였습니다",
            };
            (format!("규칙 ‘{}’", one.name), format!("파일 {files}개를 {did}."))
        }
        (true, _) => ("폴더 규칙".into(), format!("규칙 {}개가 파일 {files}개를 정리했습니다.", done.len())),
        (false, [one]) => {
            let did = match one.act {
                Act::Move => "Moved",
                Act::Rename => "Renamed",
                Act::Tag => "Tagged",
            };
            let files = if files == 1 { "1 file".into() } else { format!("{files} files") };
            (format!("Rule “{}”", one.name), format!("{did} {files}."))
        }
        (false, _) => ("Folder rules".into(), format!("{} rules sorted {files} files.", done.len())),
    };
    let _ = handle.notification().builder().title(title).body(body).show();
}

/// Watches the folders of the enabled rules, and looks at them soon.
fn follow(app: &App) {
    let folders = lock(&app.rules).folders();
    for folder in &folders {
        app.rule_runs.after(folder, SOON);
    }
    app.rule_watcher.set(folders);
}

#[tauri::command]
pub async fn rules_list(app: State<'_, Shared>) -> Result<RulesView> {
    pool(app, |app| {
        let rules = lock(&app.rules);
        Ok(RulesView { rules: rules.rules().to_vec(), log: rules.log() })
    })
    .await
}

/// Adds a rule, or changes the one with its id.
#[tauri::command]
pub async fn rules_save(app: State<'_, Shared>, rule: Rule) -> Result<Rule> {
    pool(app, move |app| {
        let rule = lock(&app.rules).put(rule)?;
        follow(app);
        Ok(rule)
    })
    .await
}

#[tauri::command]
pub async fn rules_delete(app: State<'_, Shared>, id: u64) -> Result<()> {
    pool(app, move |app| {
        lock(&app.rules).remove(id)?;
        follow(app);
        Ok(())
    })
    .await
}

/// What the rule would do now, saved or not, without doing it.
#[tauri::command]
pub async fn rules_preview(app: State<'_, Shared>, rule: Rule) -> Result<Plan> {
    let this = PREVIEWS.fetch_add(1, Ordering::SeqCst) + 1;
    pool(app, move |app| dry_run(app, &rule, &|| PREVIEWS.load(Ordering::SeqCst) != this)).await
}

/// Runs a saved rule now, even if it is turned off.
#[tauri::command]
pub async fn rules_run(app: State<'_, Shared>, handle: AppHandle, id: u64) -> Result<Option<Done>> {
    pool(app, move |app| {
        let rule = lock(&app.rules).rule(id).cloned().ok_or(Code::NotFound)?;
        let (done, due) = apply(app, &rule)?;
        tell(&handle, app, done.as_slice());
        if let Some(at) = due {
            app.rule_runs.after(&rule.folder.0, Duration::from_millis((at - now_ms()).max(1000) as u64));
        }
        Ok(done)
    })
    .await
}

/// Puts back what one run did. Moves are undone out of turn, which is safe
/// as each one is checked first and nothing is replaced.
#[tauri::command]
pub async fn rules_undo(app: State<'_, Shared>, id: u64) -> Result<Report> {
    pool(app, move |app| {
        let _alone = lock(&app.rules_running);
        let done = lock(&app.rules).entry(id).cloned().filter(|d| !d.undone).ok_or(Code::Expired)?;
        let report = match (&done.tag, done.history) {
            (Some(tag), _) => {
                let paths: Vec<PathKey> = done.items.iter().map(|(_, to)| to.clone()).collect();
                lock(&app.tags).assign(&paths, tag, false)?;
                Report { done: paths.len(), ..Report::default() }
            }
            (None, Some(entry)) => {
                let entry = lock(&app.history).take_earlier(entry)?;
                let (report, outcome) = app.job(app.id(), |progress| history::reverse(entry, progress));
                lock(&app.tags).follow(outcome.reversed());
                lock(&app.history).put(false, outcome, || app.id());
                app.finished(report)
            }
            (None, None) => return Err(Code::Expired.into()),
        };
        lock(&app.rules).undone(id, done.items.into_iter().map(|(from, _)| from))?;
        Ok(report)
    })
    .await
}
