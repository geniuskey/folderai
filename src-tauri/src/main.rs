#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! Command boundary between the UI and the core. Every command runs on the
//! blocking pool, so slow disks or a slow model never stall the window.

mod mcp;
mod package;
mod preview;
mod preview_lists;
mod rules;
mod shell_host;
mod splash;
mod thumb;
mod tray;
mod windows;

use folderai_core::agent::{self, Draft, Turn};
use folderai_core::history::Change;
use folderai_core::archive;
use folderai_core::autostart::Autostart;
use folderai_core::cloud;
use folderai_core::contents;
use folderai_core::git::{self, Repos};
use folderai_core::network;
use folderai_core::edit;
use folderai_core::ai;
use folderai_core::history::{self, Available, History, Preview};
use folderai_core::icon::{self, Icon};
use folderai_core::image_info::{self, ImageInfo};
use folderai_core::launch::{self, Target};
use folderai_core::complete::{self, Completion};
use folderai_core::details::{self, ItemInfo};
use folderai_core::diagnose;
use folderai_core::fulltext::{self, FullText, FullTextStatus};
use folderai_core::folder_sync::{self, Direction, Pick, SyncPlan};
use folderai_core::listing::{Group, GroupSpec, Listing, Row, SortBy};
use folderai_core::nlsearch::{self, Day};
use folderai_core::ocr;
use folderai_core::ops::{self, Mode, NewName, OnConflict, PastePlan, Report, TrashPlan};
use folderai_core::platform::{self, Accent, Drive};
use folderai_core::preview::{self as file_preview, Media};
use folderai_core::progress::{Progress, Status};
use folderai_core::query::{Query, Set};
use folderai_core::scan::{Baseline, Chart, IssueRow, Located, NodeId, Page, Presence, Scan, Scope, Summary};
use folderai_core::index::{Exclude, Index, IndexStatus};
use folderai_core::scan_cache::{SavedScan, ScanCache};
use folderai_core::trend::{self, Recorder, TrendStore};
use folderai_core::scan_diff::Comparison;
use folderai_core::scan_live;
use folderai_core::search::{Allow, Kept, Options, Search, SearchSummary};
use folderai_core::semantic::{self, Semantic, SemanticStatus};
use folderai_core::settings::{Favorite, Settings};
use folderai_core::shell_menu::Target as MenuTarget;
use folderai_core::actions;
use folderai_core::shell_new::{self, NewType};
use folderai_core::recent::RecentStore;
use folderai_core::rules::{RuleStore, Schedule};
use folderai_core::tags::{Color, Marks, Tag, TagCount, TagStore};
use folderai_core::transfer::{self, Clip, DropZone, Dropped, Labels, Staging};
use folderai_core::update::{self, Update};
use folderai_core::vision;
use folderai_core::watch::Watcher;
use folderai_core::{lock, paths, Code, Error, PathKey, Result};
use serde::Serialize;
use serde_json::Value;
use shell_host::{Action, At, ShellHost};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::http::{header, HeaderValue, Request, Response, StatusCode};
use tauri::webview::PageLoadEvent;
use tauri::{AppHandle, Emitter, Manager, RunEvent, State, WebviewWindow};
use windows::Windows;

enum Plan {
    /// Keeps the saved contents that the plan copies.
    Paste(PastePlan, Vec<Arc<Staging>>),
    Trash(TrashPlan),
    /// Skips the Recycle Bin.
    Delete(TrashPlan),
}

/// Changes of the assistant's running request that wait for the user.
struct Pending {
    draft: Draft,
    /// The steps to run, or `None` to turn them down, once the user decided.
    answer: Option<Option<Vec<usize>>>,
}

/// Asks the user in the window about the assistant's changes, unless the
/// settings let them run right away. Some always ask.
struct Asking<'a> {
    app: &'a App,
    job: u64,
}

impl agent::Gate for Asking<'_> {
    fn decide(&self, draft: &Draft, progress: &Progress) -> Result<Option<Vec<usize>>> {
        if lock(&self.app.settings).ai.auto_apply && !draft.must_ask(&Autostart::find()) {
            return Ok(Some((0..draft.steps.len()).collect()));
        }
        let mut waiting = lock(&self.app.approvals);
        waiting.insert(self.job, Pending { draft: draft.clone(), answer: None });
        progress.waiting(true);
        let answer = loop {
            if progress.is_cancelled() {
                break None;
            }
            if let Some(answer) = waiting.get_mut(&self.job).and_then(|pending| pending.answer.take()) {
                break Some(answer);
            }
            let waited = self.app.decided.wait_timeout(waiting, Duration::from_millis(200));
            waiting = waited.unwrap_or_else(|e| e.into_inner()).0;
        };
        waiting.remove(&self.job);
        drop(waiting);
        progress.waiting(false);
        answer.ok_or_else(|| Code::Cancelled.into())
    }

    fn record(&self, report: Report) -> Report {
        for change in report.chains.iter().flatten() {
            if let Change::Moved { from, to, .. } = change {
                lock(&self.app.searches).values().for_each(|search| search.rebase(from, to));
            }
        }
        self.app.recorded(history::Kind::Organize, report)
    }
}

struct App {
    /// `None` when the settings were there but could not be read, so that
    /// the defaults in their place are never written over them.
    settings_file: Option<PathBuf>,
    /// Never held while waiting for the main thread, which reads it as
    /// windows close.
    settings: Mutex<Settings>,
    /// Held while the settings are replaced, so that two saves never meet.
    saving: Mutex<()>,
    scans: Mutex<HashMap<u64, Arc<Scan>>>,
    scan_cache: Arc<ScanCache>,
    index: Arc<Index>,
    /// Documents searched by meaning.
    semantic: Arc<Semantic>,
    /// The text of files, for searches that look into them.
    full_text: Arc<FullText>,
    trend: Arc<Recorder>,
    /// Drives whose free space went fast, until the user has seen them.
    alerts: Mutex<Vec<trend::Alert>>,
    /// Whether the key in the settings that brings the app up is registered.
    hotkey: AtomicBool,
    searches: Mutex<HashMap<u64, Arc<Search>>>,
    listings: Mutex<HashMap<u64, Arc<Listing>>>,
    /// The window that each scan, search or list closes with, by its label.
    owners: Mutex<HashMap<u64, String>>,
    windows: Mutex<Windows>,
    plans: Mutex<HashMap<u64, Plan>>,
    /// Folders of a split view compared, by id.
    comparisons: Mutex<HashMap<u64, Arc<folder_sync::Comparison>>>,
    /// Syncs the user is looking at, by token. Unlike other plans, only the
    /// steps the user keeps run.
    syncs: Mutex<HashMap<u64, SyncPlan>>,
    /// What the assistant wants to change in a running request, by its job.
    approvals: Mutex<HashMap<u64, Pending>>,
    decided: Condvar,
    /// Running operations, by the id they were started with.
    jobs: Mutex<HashMap<u64, Arc<Progress>>>,
    history: Mutex<History>,
    tags: Mutex<TagStore>,
    recent: Mutex<RecentStore>,
    rules: Mutex<RuleStore>,
    /// Held while a rule runs, so that two runs never meet.
    rules_running: Mutex<()>,
    rule_runs: Arc<Schedule>,
    /// Follows the folders of the enabled rules.
    rule_watcher: Watcher,
    /// The release that the last check found: the only one that may be installed.
    update: Mutex<Option<Update>>,
    shell: ShellHost,
    drops: Arc<DropZone>,
    watcher: Watcher,
    /// Cleared by `watcher` as folders in a working tree change.
    git: Arc<Repos>,
    /// Agents outside the app, through `folderai.exe --mcp`.
    mcp: mcp::State,
    handle: AppHandle,
    next: AtomicU64,
}

type Shared = Arc<App>;

impl App {
    /// One counter for all handles: an id is never reused or mixed up.
    fn id(&self) -> u64 {
        self.next.fetch_add(1, Ordering::Relaxed)
    }

    fn scan(&self, id: u64) -> Result<Arc<Scan>> {
        lock(&self.scans).get(&id).cloned().ok_or_else(|| Code::Expired.into())
    }

    /// A list still works after its scan is gone, just without folder totals.
    fn scan_if(&self, id: Option<u64>) -> Option<Arc<Scan>> {
        id.and_then(|id| self.scan(id).ok())
    }

    fn search(&self, id: u64) -> Result<Arc<Search>> {
        lock(&self.searches).get(&id).cloned().ok_or_else(|| Code::Expired.into())
    }

    fn listing(&self, id: u64) -> Result<Arc<Listing>> {
        lock(&self.listings).get(&id).cloned().ok_or_else(|| Code::Expired.into())
    }

    fn comparison(&self, id: u64) -> Result<Arc<folder_sync::Comparison>> {
        lock(&self.comparisons).get(&id).cloned().ok_or_else(|| Code::Expired.into())
    }

    /// Frees a scan, search or list, and stops it if needed.
    fn close(&self, id: u64) {
        lock(&self.owners).remove(&id);
        lock(&self.listings).remove(&id);
        lock(&self.comparisons).remove(&id);
        let scan = lock(&self.scans).remove(&id);
        if let Some(scan) = scan {
            scan.cancel();
        }
        let search = lock(&self.searches).remove(&id);
        if let Some(search) = search {
            search.cancel();
        }
    }

    fn finished(&self, report: Report) -> Report {
        for scan in lock(&self.scans).values() {
            scan.invalidate(&report.changed);
        }
        report
    }

    fn recorded(&self, kind: history::Kind, mut report: Report) -> Report {
        lock(&self.tags).follow(&report.chains);
        lock(&self.history).record(self.id(), kind, &mut report);
        self.finished(report)
    }

    fn job<T>(&self, id: u64, run: impl FnOnce(&Progress) -> T) -> T {
        let progress = Arc::new(Progress::default());
        lock(&self.jobs).insert(id, Arc::clone(&progress));
        let result = run(&progress);
        lock(&self.jobs).remove(&id);
        result
    }
}

async fn pool<T: Send + 'static>(
    app: State<'_, Shared>,
    f: impl FnOnce(&App) -> Result<T> + Send + 'static,
) -> Result<T> {
    let app = Arc::clone(&app);
    tauri::async_runtime::spawn_blocking(move || f(&app))
        .await
        .unwrap_or_else(|e| Err(Error::new(Code::Io, e.to_string())))
}

fn failed(e: tauri::Error) -> Error {
    Error::new(Code::Io, e.to_string())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Boot {
    settings: Settings,
    drives: Vec<Drive>,
    korean_system: Option<bool>,
    home: PathKey,
    accent: Option<Accent>,
    version: String,
    portable: bool,
    /// The Microsoft Store edition, which the Store updates.
    store: bool,
    /// Installed with Flatpak, which updates it.
    flatpak: bool,
    /// From the page that opened this window. Only its first page gets it.
    handoff: Option<Value>,
    /// Whether the window is hidden, under the splash or until it is wanted,
    /// at least until `window_ready`.
    splash: bool,
    /// The app's first window, or its last one kept for later, which can
    /// open the tabs of the last session.
    first: bool,
}

#[derive(Serialize)]
struct Crumb {
    name: String,
    path: PathKey,
    known: Option<&'static str>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Place {
    path: PathKey,
    display: String,
    name: String,
    parent: Option<PathKey>,
    crumbs: Vec<Crumb>,
    known: Option<&'static str>,
    /// A folder that may have an icon of its own (desktop.ini). Only asked of
    /// a folder on a local disk, so that no network or download is waited on.
    own_icon: bool,
}

fn place(path: &Path, folders: &[(&'static str, PathBuf)]) -> Place {
    let known = |p: &Path| {
        let same = |f: &Path| paths::is_within(p, f) && paths::is_within(f, p);
        folders.iter().find(|(_, f)| same(f)).map(|(name, _)| *name)
    };
    let mut crumbs: Vec<Crumb> = path
        .ancestors()
        .map(|p| Crumb { name: paths::display_name(p), path: PathKey(p.into()), known: known(p) })
        .collect();
    crumbs.reverse();
    Place {
        path: PathKey(path.into()),
        display: path.to_string_lossy().into_owned(),
        name: paths::display_name(path),
        parent: path.parent().map(|p| PathKey(p.into())),
        crumbs,
        known: known(path),
        own_icon: platform::is_local(path)
            && std::fs::metadata(path)
                .is_ok_and(|m| m.is_dir() && !platform::needs_recall(&m) && platform::may_be_customized(&m)),
    }
}

#[derive(Serialize)]
struct Opened {
    listing: u64,
    total: usize,
    /// Empty unless the rows were grouped.
    groups: Vec<Group>,
}

#[derive(Serialize)]
struct Planned<T: Serialize> {
    token: u64,
    plan: T,
}


#[tauri::command]
async fn boot(app: State<'_, Shared>, window: WebviewWindow) -> Result<Boot> {
    windows::prepare(&window).await?;
    let version = window.package_info().version.to_string();
    pool(app, move |app| {
        if lock(&app.settings).favorites.is_none() {
            let folders = platform::known_folders().into_iter().map(|(_, path)| path);
            let favorites = folders.filter(|p| paths::io(p).is_dir()).map(|p| Favorite::Folder(PathKey(p))).collect();
            let _saving = lock(&app.saving);
            let mut settings = lock(&app.settings);
            if settings.favorites.is_none() {
                settings.favorites = Some(favorites);
                // Not fatal: the folders are offered again next time.
                if let Some(file) = &app.settings_file {
                    let _ = settings.save(file);
                }
            }
        }
        let settings = lock(&app.settings).clone();
        let drives = platform::drives();
        let home = platform::home().map(PathKey).or_else(|| drives.first().map(|d| d.path.clone()));
        let home = home.ok_or_else(|| Error::from(Code::NotFound))?;
        let (korean_system, accent) = (platform::is_korean_system(), platform::accent());
        // Last, so that it is not lost if anything above fails.
        let handoff = app.start(&window);
        let (portable, store) = (is_portable(window.app_handle()), package::is_packaged());
        let resting = windows::is_resting(app, window.label());
        let splash = splash::covers(window.label()) || resting;
        let first = resting || window.label() == window.app_handle().config().app.windows[0].label;
        let flatpak = is_flatpak();
        Ok(Boot { portable, store, flatpak, settings, drives, korean_system, home, accent, version, handoff, splash, first })
    })
    .await
}

#[tauri::command]
async fn drives(app: State<'_, Shared>) -> Result<Vec<Drive>> {
    pool(app, |_| Ok(platform::drives())).await
}

#[tauri::command]
async fn save_settings(app: State<'_, Shared>, window: WebviewWindow, mut settings: Settings) -> Result<()> {
    pool(app, move |app| {
        let file = app.settings_file.as_ref().ok_or(Code::Unread)?;
        settings.preview = settings.preview.normalized();
        if settings.ai.enabled {
            ai::endpoint_base(&settings.ai.endpoint)?;
            ai::headers(&settings.ai.headers)?;
        }
        let _saving = lock(&app.saving);
        // The key, the icon and the event below wait for the main thread, so
        // the settings are not locked meanwhile.
        let current = lock(&app.settings).clone();
        if current.autostart != settings.autostart {
            if is_installed(window.app_handle()) {
                tray::run_at_login(settings.autostart)?;
            } else if package::is_packaged() {
                package::run_at_login(settings.autostart)?;
            }
        }
        if is_installed(window.app_handle()) && current.win_e != settings.win_e {
            tray::take_explorer(settings.win_e)?;
        }
        if current.hotkey != settings.hotkey {
            app.hotkey.store(tray::set_hotkey(window.app_handle(), &settings.hotkey), Ordering::SeqCst);
        }
        settings.save(file)?;
        *lock(&app.settings) = settings.clone();
        if !settings.ai.send_images {
            vision::forget();
        }
        // Read again when what is read, or how, changed.
        let reads = |s: &Settings| {
            let ai = &s.ai;
            (semantic::enabled(ai), ai.endpoint.clone(), ai.headers.clone(), ai.embedding_model.clone(), semantic::folders(ai), index_rules(s), s.shown())
        };
        if reads(&current) != reads(&settings) {
            app.semantic.update(semantic_job(&settings));
        }
        let keeps = |s: &Settings| s.full_text.then(|| (fulltext::folders(s), index_rules(s), s.shown(), s.full_text_seen));
        let kept = if keeps(&current) == keeps(&settings) {
            Ok(())
        } else {
            app.full_text.set(full_text_job(&settings)).map(|()| app.full_text.update())
        };
        app.index.set_exclude(index_rules(&settings));
        app.index.set_enabled(settings.search_index);
        app.trend.set_enabled(settings.size_records);
        if current.mcp.enabled != settings.mcp.enabled {
            mcp::sync(app, settings.mcp.enabled);
        }
        if current.tray != settings.tray || current.language != settings.language {
            let _ = tray::sync(window.app_handle(), &settings);
        }
        if !tray::on(&settings) {
            let app = window.app_handle().clone();
            std::thread::spawn(move || windows::stop_resting(&app));
        }
        // Before another save, so that the latest settings also arrive last.
        let _ = window.emit("settings", &settings);
        // The user has to know if texts are still on the disk. The next start tries again.
        kept
    })
    .await
}

fn index_rules(settings: &Settings) -> Exclude {
    Exclude::new(settings.index_skip_drives.iter().map(|d| d.0.clone()).collect(), &settings.index_exclude)
}

/// Search by meaning leaves out what the index and the list leave out.
fn semantic_job(settings: &Settings) -> semantic::Job {
    semantic::Job { settings: settings.ai.clone(), exclude: index_rules(settings), shown: settings.shown() }
}

/// A search can be waiting on a model while the user switches servers,
/// removes a folder or turns AI off. Only schedule work for the live settings.
fn refresh_semantic(app: &App) {
    let _saving = lock(&app.saving);
    let settings = lock(&app.settings).clone();
    if semantic::enabled(&settings.ai) {
        app.semantic.refresh(semantic_job(&settings), now_ms());
    }
}

/// What the text of files is kept for, or `None` while that is off.
fn full_text_job(settings: &Settings) -> Option<fulltext::Job> {
    let job = || fulltext::Job {
        folders: fulltext::folders(settings),
        exclude: index_rules(settings),
        shown: settings.shown(),
        seen: settings.full_text_seen,
    };
    settings.full_text.then(job)
}

#[tauri::command]
async fn places(app: State<'_, Shared>, paths: Vec<PathKey>) -> Result<Vec<Place>> {
    pool(app, move |_| {
        let folders = platform::known_folders();
        Ok(paths.iter().map(|p| place(&p.0, &folders)).collect())
    })
    .await
}

#[tauri::command]
async fn resolve(app: State<'_, Shared>, window: WebviewWindow, text: String, dir: Option<PathKey>) -> Result<Option<Target>> {
    pool(app, move |_| {
        // A shared folder may need connecting or mounting first.
        if let Some(path) = network::reach(handle(&window), &text)? {
            return launch::target(path.0).map(Some);
        }
        launch::resolve(&text, dir.as_ref().map(|d| &*d.0), launch::run)
    })
    .await
}

#[tauri::command]
async fn open_recent_settings(app: State<'_, Shared>) -> Result<()> {
    pool(app, move |_| platform::open_recent_settings()).await
}

#[tauri::command]
async fn installed_apps(app: State<'_, Shared>, refresh: bool) -> Result<Vec<platform::InstalledApp>> {
    pool(app, move |_| platform::installed_apps(refresh)).await
}

#[tauri::command]
async fn launch_installed_app(app: State<'_, Shared>, id: String) -> Result<()> {
    pool(app, move |_| platform::launch_app(&id)).await
}

#[tauri::command]
async fn open_file(app: State<'_, Shared>, path: PathKey) -> Result<()> {
    pool(app, move |app| {
        std::fs::symlink_metadata(paths::io(&path.0))?;
        platform::open_default(&path.0)?;
        let _ = lock(&app.recent).add(&path.0, now_ms());
        Ok(())
    })
    .await
}

/// Takes items off the recent items, the app's own and Windows'.
#[tauri::command]
async fn recent_remove(app: State<'_, Shared>, paths: Vec<PathKey>) -> Result<()> {
    pool(app, move |app| {
        let paths: Vec<_> = paths.into_iter().map(|p| p.0).collect();
        folderai_core::recent::forget(&mut lock(&app.recent), &paths)
    })
    .await
}

/// Empties the recent items, the app's own and Windows'.
#[tauri::command]
async fn recent_clear(app: State<'_, Shared>) -> Result<()> {
    pool(app, move |app| folderai_core::recent::clear(&mut lock(&app.recent))).await
}

/// Remembers a folder that was opened, among the app's own recent items.
#[tauri::command]
async fn recent_add(app: State<'_, Shared>, path: PathKey) -> Result<()> {
    pool(app, move |app| lock(&app.recent).add(&path.0, now_ms())).await
}

/// For the menu of a picture: its size, bits per pixel and format.
#[tauri::command]
async fn image_info(app: State<'_, Shared>, path: PathKey) -> Result<Option<ImageInfo>> {
    pool(app, move |_| image_info::read(&path.0)).await
}

#[tauri::command]
async fn preview_text(app: State<'_, Shared>, path: PathKey, force: bool, encoding: Option<String>) -> Result<file_preview::Text> {
    pool(app, move |_| file_preview::text_in(&path.0, force, encoding.as_deref())).await
}

#[tauri::command]
async fn preview_window(app: State<'_, Shared>, path: PathKey, offset: u64, length: u64) -> Result<tauri::ipc::Response> {
    pool(app, move |_| Ok(tauri::ipc::Response::new(file_preview::window(&path.0, offset, length)?))).await
}

#[tauri::command]
async fn sqlite_sample(app: State<'_, Shared>, path: PathKey, table: Option<String>, offset: u32) -> Result<folderai_core::sqlite_preview::Sample> {
    pool(app, move |_| folderai_core::sqlite_preview::sample(&path.0, table.as_deref(), offset)).await
}

#[tauri::command]
async fn preview_ai(app: State<'_, Shared>, excerpt: String, translate: bool, korean: bool) -> Result<String> {
    pool(app, move |app| {
        let settings = lock(&app.settings).ai.clone();
        ai::preview(&settings, &excerpt, translate, korean)
    }).await
}

#[tauri::command]
async fn preview_length(app: State<'_, Shared>, path: PathKey) -> Result<u64> {
    pool(app, move |_| file_preview::file_len(&path.0)).await
}

#[tauri::command]
async fn pdf_range(app: State<'_, Shared>, path: PathKey, begin: u64, end: u64) -> Result<tauri::ipc::Response> {
    if end <= begin || end - begin > file_preview::CHUNK {
        return Err(Code::InvalidPath.into());
    }
    pool(app, move |_| {
        let part = file_preview::read(&path.0, Media::Pdf, Some(&format!("bytes={begin}-{}", end - 1)))?;
        if part.bytes.len() as u64 != end - begin {
            return Err(Code::Changed.into());
        }
        Ok(tauri::ipc::Response::new(part.bytes))
    }).await
}

#[tauri::command]
async fn data_sample(
    app: State<'_, Shared>,
    job: u64,
    path: PathKey,
    encoding: Option<String>,
) -> Result<folderai_core::data_preview::Sample> {
    pool(app, move |app| app.job(job, |progress| folderai_core::data_preview::sample(&path.0, encoding.as_deref(), progress))).await
}

#[tauri::command]
async fn data_count(app: State<'_, Shared>, job: u64, path: PathKey) -> Result<u64> {
    pool(app, move |app| app.job(job, |progress| folderai_core::data_preview::count_rows(&path.0, progress))).await
}

#[tauri::command]
async fn log_tail(app: State<'_, Shared>, path: PathKey) -> Result<String> {
    pool(app, move |_| folderai_core::data_preview::tail(&path.0)).await
}

#[tauri::command]
async fn log_search(app: State<'_, Shared>, job: u64, path: PathKey, query: String) -> Result<folderai_core::data_preview::LogMatches> {
    pool(app, move |app| app.job(job, |progress| folderai_core::data_preview::search_log(&path.0, &query, progress))).await
}

#[tauri::command]
async fn storage_usage(app: State<'_, Shared>, job: u64, paths: Vec<PathKey>) -> Result<folderai_core::storage_usage::Usage> {
    pool(app, move |app| app.job(job, |progress| folderai_core::storage_usage::measure(paths, progress))).await
}

#[tauri::command]
async fn project_usage(app: State<'_, Shared>, job: u64, scan: u64, saved: Option<i64>, rules: [String; 5]) -> Result<folderai_core::project_usage::ProjectUsage> {
    pool(app, move |app| app.job(job, |progress| {
        let scan = app.scan(scan)?;
        let baseline = saved.map(|time| app.scan_cache.load(&scan.root, time).ok_or(Code::Expired)).transpose()?;
        folderai_core::project_usage::report(&scan.export(now_ms()), baseline.as_ref(), &rules, progress)
    })).await
}

#[tauri::command]
async fn resume_copy(app: State<'_, Shared>, job: u64, sources: Vec<PathKey>, destination: String, verify: bool) -> Result<folderai_core::resume_copy::Report> {
    pool(app, move |app| {
        let destination = paths::parse_user_path(&destination)?;
        if !destination.is_absolute() {
            return Err(Code::InvalidPath.into());
        }
        let report = app.job(job, |progress| folderai_core::resume_copy::run(sources, &destination, verify, progress));
        for scan in lock(&app.scans).values() {
            scan.invalidate(std::slice::from_ref(&destination));
        }
        report
    }).await
}

#[tauri::command]
async fn open_text_editor(
    app: State<'_, Shared>,
    path: PathKey,
    encoding: Option<folderai_core::text_edit::Encoding>,
) -> Result<folderai_core::text_edit::Document> {
    pool(app, move |app| {
        let document = folderai_core::text_edit::open(&path.0, encoding)?;
        let _ = lock(&app.recent).add(&path.0, now_ms());
        Ok(document)
    })
    .await
}

#[tauri::command]
async fn document_text(app: State<'_, Shared>, path: PathKey) -> Result<String> {
    pool(app, move |_| folderai_core::semantic::document_text(&path.0)).await
}

#[tauri::command]
async fn save_text_editor(
    app: State<'_, Shared>,
    path: PathKey,
    revision: String,
    text: String,
    encoding: folderai_core::text_edit::Encoding,
) -> Result<String> {
    pool(app, move |app| {
        let (revision, report) = folderai_core::text_edit::save(&path.0, &revision, &text, encoding)?;
        app.recorded(history::Kind::Edit, report);
        Ok(revision)
    })
    .await
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CreatedText {
    path: PathKey,
    revision: String,
}

/// A new file that holds the text, under a numbered name if `path` is taken.
#[tauri::command]
async fn create_text_file(
    app: State<'_, Shared>,
    path: PathKey,
    text: String,
    encoding: folderai_core::text_edit::Encoding,
) -> Result<CreatedText> {
    pool(app, move |app| {
        let (made, revision, report) = folderai_core::text_edit::create(&path.0, &text, encoding)?;
        app.recorded(history::Kind::Create, report);
        Ok(CreatedText { path: PathKey(made), revision })
    })
    .await
}

/// Each argument is one the page names.
#[allow(clippy::too_many_arguments)]
#[tauri::command]
async fn list_open(
    app: State<'_, Shared>,
    window: WebviewWindow,
    path: Option<PathKey>,
    sort: SortBy,
    desc: bool,
    scan: Option<u64>,
    search: Option<u64>,
    group: Option<GroupSpec>,
    differences: Option<u64>,
) -> Result<Opened> {
    pool(app, move |app| {
        let mut listing = match (search, path) {
            (Some(search), _) => app.search(search)?.listing(sort, desc),
            (None, Some(path)) => {
                let shown = lock(&app.settings).shown();
                let mut listing = Listing::open(&path.0, shown, sort, desc, app.scan_if(scan).as_deref())?;
                // Only what differs from the folder it is compared with.
                if let Some(view) = differences.and_then(|id| app.comparison(id).ok()?.view(&path.0)) {
                    listing.hide(|name| view.mark(name) == Some(folder_sync::Mark::Same));
                }
                listing
            }
            (None, None) => return Err(Code::InvalidPath.into()),
        };
        let groups = group.map(|spec| listing.group(&spec, sort, desc)).unwrap_or_default();
        let opened = Opened { listing: app.id(), total: listing.len(), groups };
        lock(&app.listings).insert(opened.listing, Arc::new(listing));
        app.own(opened.listing, &window);
        Ok(opened)
    })
    .await
}

#[tauri::command]
async fn list_page(
    app: State<'_, Shared>,
    listing: u64,
    offset: usize,
    limit: usize,
    scan: Option<u64>,
) -> Result<Vec<TaggedRow>> {
    pool(app, move |app| {
        let rows = app.listing(listing)?.page(offset, limit, app.scan_if(scan).as_deref());
        let marks = lock(&app.tags).marks(&rows.iter().map(|r| r.path.0.clone()).collect::<Vec<_>>());
        Ok(rows.into_iter().zip(marks).map(|(row, marks)| TaggedRow { row, marks }).collect())
    })
    .await
}

#[derive(Serialize)]
struct TaggedRow {
    #[serde(flatten)]
    row: Row,
    #[serde(flatten)]
    marks: Marks,
}

#[tauri::command]
async fn tags_list(app: State<'_, Shared>) -> Result<Vec<TagCount>> {
    pool(app, |app| Ok(lock(&app.tags).list(now_ms()))).await
}

#[tauri::command]
async fn tags_of(app: State<'_, Shared>, paths: Vec<PathKey>) -> Result<Vec<Vec<String>>> {
    pool(app, move |app| Ok(lock(&app.tags).of(&paths.into_iter().map(|p| p.0).collect::<Vec<_>>()))).await
}

#[tauri::command]
async fn memo_of(app: State<'_, Shared>, path: PathKey) -> Result<Option<String>> {
    pool(app, move |app| Ok(lock(&app.tags).marks(std::slice::from_ref(&path.0)).pop().and_then(|m| m.memo))).await
}

#[tauri::command]
async fn memo_set(app: State<'_, Shared>, path: PathKey, text: String) -> Result<()> {
    pool(app, move |app| lock(&app.tags).set_memo(&path, &text)).await
}

#[tauri::command]
async fn tags_assign(app: State<'_, Shared>, paths: Vec<PathKey>, name: String, on: bool) -> Result<()> {
    pool(app, move |app| lock(&app.tags).assign(&paths, &name, on)).await
}

#[tauri::command]
async fn tag_define(app: State<'_, Shared>, name: String, color: Option<Color>) -> Result<Tag> {
    pool(app, move |app| lock(&app.tags).define(&name, color)).await
}

#[tauri::command]
async fn tag_rename(app: State<'_, Shared>, from: String, to: String) -> Result<Tag> {
    pool(app, move |app| lock(&app.tags).rename(&from, &to)).await
}

#[tauri::command]
async fn tag_delete(app: State<'_, Shared>, name: String) -> Result<()> {
    pool(app, move |app| lock(&app.tags).delete(&name)).await
}

#[tauri::command]
async fn list_paths(app: State<'_, Shared>, listing: u64, indices: Vec<usize>) -> Result<Vec<PathKey>> {
    pool(app, move |app| Ok(app.listing(listing)?.paths(&indices))).await
}

#[tauri::command]
async fn list_find(app: State<'_, Shared>, listing: u64, paths: Vec<PathKey>) -> Result<Vec<usize>> {
    pool(app, move |app| Ok(app.listing(listing)?.find(&paths))).await
}

#[tauri::command]
async fn list_type_ahead(
    app: State<'_, Shared>,
    listing: u64,
    prefix: String,
    from: usize,
) -> Result<Option<usize>> {
    pool(app, move |app| Ok(app.listing(listing)?.type_ahead(&prefix, from))).await
}

#[tauri::command]
async fn list_close(app: State<'_, Shared>, listing: u64) -> Result<()> {
    pool(app, move |app| {
        app.close(listing);
        Ok(())
    })
    .await
}

#[tauri::command]
async fn scan_start(app: State<'_, Shared>, window: WebviewWindow, path: PathKey) -> Result<Summary> {
    pool(app, move |app| {
        let scan = scan_live::start(&app.scan_cache, app.id(), path.0)?;
        lock(&app.scans).insert(scan.id, Arc::clone(&scan));
        app.own(scan.id, &window);
        Ok(scan.summary())
    })
    .await
}

/// Saved analyses of the scan's folder and daily size records that hold
/// it, newest first.
#[tauri::command]
async fn scan_saved(app: State<'_, Shared>, scan: u64) -> Result<Vec<SavedScan>> {
    pool(app, move |app| {
        let root = app.scan(scan)?.root.clone();
        let mut list = app.scan_cache.list(&root);
        list.extend(app.trend.store().covering(&root).into_iter().map(|c| SavedScan {
            saved_ms: c.saved_ms,
            size: c.size,
            files: c.files,
            dirs: 0,
            day: Some(c.day.to_string()),
        }));
        list.sort_by_key(|s| std::cmp::Reverse(s.saved_ms));
        Ok(list)
    })
    .await
}

/// Chooses what to compare with: a saved analysis by when it was saved, a
/// daily size record by its day, or neither.
#[tauri::command]
async fn scan_compare(app: State<'_, Shared>, scan: u64, saved: Option<i64>, day: Option<String>) -> Result<()> {
    pool(app, move |app| {
        let scan = app.scan(scan)?;
        let expired = || Error::from(Code::Expired);
        let base = match (saved, day) {
            (_, Some(day)) => {
                let day = Day::parse(&day).ok_or_else(expired)?;
                Some(Baseline::Trend(Arc::new(app.trend.store().load_covering(&scan.root, day).ok_or_else(expired)?)))
            }
            (Some(ms), None) => Some(Baseline::Scan(Arc::new(app.scan_cache.load(&scan.root, ms).ok_or_else(expired)?))),
            (None, None) => None,
        };
        scan.set_baseline(base);
        Ok(())
    })
    .await
}

/// Whether the key that brings the app up could be registered.
#[tauri::command]
async fn hotkey_ok(app: State<'_, Shared>) -> Result<bool> {
    pool(app, |app| Ok(app.hotkey.load(Ordering::SeqCst))).await
}

/// How the folders in `folder` changed over the last month of daily records.
#[tauri::command]
async fn trend_recent(app: State<'_, Shared>, folder: PathKey) -> Result<Vec<trend::Recent>> {
    pool(app, move |app| {
        let since = Day::local_of_ms(now_ms()).months_back(1);
        Ok(trend::recent(&app.trend.store().series(&folder.0, since)))
    })
    .await
}

/// Keeps the alert until it is seen, shows it in every window and, when
/// the settings allow, as a Windows notification.
fn tell_alert(handle: &tauri::AppHandle, alert: trend::Alert) {
    use tauri_plugin_notification::NotificationExt;
    let app = handle.state::<Shared>();
    let (on, korean) = {
        let settings = lock(&app.settings);
        (settings.size_alerts, tray::korean(&settings))
    };
    if !on {
        return;
    }
    let drive = alert.root.display().to_string();
    let lost = ai::format_bytes(alert.lost);
    let cause = alert.cause.as_ref().map(|c| c.display().to_string());
    let body = match (korean, &cause) {
        (true, Some(c)) => format!("{drive} 여유 공간이 이번 주 {lost} 줄었습니다. 대부분 {c}"),
        (true, None) => format!("{drive} 여유 공간이 이번 주 {lost} 줄었습니다."),
        (false, Some(c)) => format!("{drive} lost {lost} of free space this week, mostly in {c}"),
        (false, None) => format!("{drive} lost {lost} of free space this week."),
    };
    let title = if korean { "여유 공간이 빠르게 줄고 있습니다" } else { "Free space is going fast" };
    let _ = handle.notification().builder().title(title).body(body).show();
    let all = {
        let mut alerts = lock(&app.alerts);
        alerts.retain(|a| a.root != alert.root);
        alerts.push(alert);
        alerts.clone()
    };
    let _ = handle.emit("space-alerts", all);
}

/// Alerts about free space that have not been seen yet.
#[tauri::command]
async fn space_alerts(app: State<'_, Shared>) -> Result<Vec<trend::Alert>> {
    pool(app, |app| Ok(lock(&app.alerts).clone())).await
}

/// Forgets the alert about a drive, in every window.
#[tauri::command]
async fn space_alert_seen(window: WebviewWindow, app: State<'_, Shared>, root: PathKey) -> Result<()> {
    pool(app, move |app| {
        let all = {
            let mut alerts = lock(&app.alerts);
            alerts.retain(|a| a.root != root.0);
            alerts.clone()
        };
        let _ = window.app_handle().emit("space-alerts", all);
        Ok(())
    })
    .await
}

/// Forgets every daily size record.
#[tauri::command]
async fn trend_clear(app: State<'_, Shared>) -> Result<()> {
    pool(app, |app| app.trend.clear()).await
}

#[tauri::command]
async fn scan_diff(app: State<'_, Shared>, scan: u64, node: NodeId) -> Result<Comparison> {
    pool(app, move |app| app.scan(scan)?.compare(node)).await
}

#[tauri::command]
async fn scan_cancel(app: State<'_, Shared>, scan: u64) -> Result<Summary> {
    pool(app, move |app| {
        let scan = app.scan(scan)?;
        scan.cancel();
        Ok(scan.summary())
    })
    .await
}

/// Stops the scan if needed and frees its memory.
#[tauri::command]
async fn scan_release(app: State<'_, Shared>, scan: u64) -> Result<()> {
    pool(app, move |app| {
        app.close(scan);
        Ok(())
    })
    .await
}

#[tauri::command]
async fn scan_summary(app: State<'_, Shared>, scan: u64) -> Result<Summary> {
    pool(app, move |app| Ok(app.scan(scan)?.summary())).await
}

#[tauri::command]
async fn scan_children(
    app: State<'_, Shared>,
    scan: u64,
    node: NodeId,
    offset: usize,
    limit: usize,
) -> Result<Page> {
    pool(app, move |app| app.scan(scan)?.children(node, offset, limit)).await
}

#[tauri::command]
async fn scan_chart(app: State<'_, Shared>, scan: u64, node: NodeId) -> Result<Chart> {
    pool(app, move |app| app.scan(scan)?.chart(node, 5, 0.006)).await
}

#[tauri::command]
async fn scan_node(app: State<'_, Shared>, scan: u64, node: NodeId) -> Result<Located> {
    pool(app, move |app| app.scan(scan)?.node(node)).await
}

#[tauri::command]
async fn scan_locate(app: State<'_, Shared>, scan: u64, path: PathKey) -> Result<Option<Located>> {
    pool(app, move |app| {
        let scan = app.scan(scan)?;
        scan.locate(&path.0).map(|id| scan.node(id)).transpose()
    })
    .await
}

#[tauri::command]
async fn scan_issues(
    app: State<'_, Shared>,
    scan: u64,
    node: NodeId,
    offset: usize,
    limit: usize,
) -> Result<Vec<IssueRow>> {
    pool(app, move |app| Ok(app.scan(scan)?.issues(node, offset, limit))).await
}

#[tauri::command]
async fn scan_scope(app: State<'_, Shared>, scan: u64, node: NodeId) -> Result<Scope> {
    pool(app, move |app| app.scan(scan)?.scope(node)).await
}

#[tauri::command]
async fn scan_presence(app: State<'_, Shared>, scan: u64, node: NodeId) -> Result<Presence> {
    pool(app, move |app| app.scan(scan)?.presence(node)).await
}

/// Reads files below `node` as job `job`, which can be followed and cancelled.
#[tauri::command]
async fn scan_duplicates(
    app: State<'_, Shared>,
    job: u64,
    scan: u64,
    node: NodeId,
) -> Result<folderai_core::dupes::Duplicates> {
    pool(app, move |app| {
        let scan = app.scan(scan)?;
        app.job(job, |progress| folderai_core::dupes::find(&scan, node, progress))
    })
    .await
}

/// Measures photos below `node` as job `job`, which can be followed and cancelled.
#[tauri::command]
async fn scan_similar(
    app: State<'_, Shared>,
    job: u64,
    scan: u64,
    node: NodeId,
    strictness: folderai_core::similar::Strictness,
) -> Result<folderai_core::similar::Similar> {
    pool(app, move |app| {
        let scan = app.scan(scan)?;
        app.job(job, |progress| folderai_core::similar::find(&scan, node, strictness, progress))
    })
    .await
}

/// Only looks at the scan, never at the disk.
#[tauri::command]
async fn scan_cleanup(
    app: State<'_, Shared>,
    scan: u64,
    node: NodeId,
    days: u32,
) -> Result<folderai_core::cleanup::Cleanup> {
    pool(app, move |app| folderai_core::cleanup::candidates(&*app.scan(scan)?, node, now_ms(), days)).await
}

/// Measures what takes a drive's space as job `job`, which can be followed and cancelled.
#[tauri::command]
async fn drive_diagnose(app: State<'_, Shared>, job: u64, root: PathKey) -> Result<diagnose::Report> {
    pool(app, move |app| {
        let places = diagnose::Places::current();
        app.job(job, |progress| diagnose::run(&root.0, &places, &app.scan_cache, app.trend.store(), now_ms(), progress))
    })
    .await
}

/// Empties a drive's Recycle Bin for good. The page asks the user first.
#[tauri::command]
async fn recycle_bin_empty(app: State<'_, Shared>, root: PathKey) -> Result<()> {
    pool(app, move |_| platform::empty_recycle_bin(&root.0)).await
}

#[tauri::command]
async fn cleanup_tool_open(app: State<'_, Shared>, tool: diagnose::Tool, root: PathKey) -> Result<()> {
    pool(app, move |_| diagnose::open(tool, &root.0)).await
}

#[tauri::command]
async fn paths_present(app: State<'_, Shared>, paths: Vec<PathKey>) -> Result<Vec<bool>> {
    pool(app, move |_| Ok(folderai_core::cleanup::present(&paths))).await
}

/// Whether each path is a folder, as a favorite must be.
#[tauri::command]
async fn paths_are_folders(app: State<'_, Shared>, paths: Vec<PathKey>) -> Result<Vec<bool>> {
    pool(app, move |_| Ok(paths.iter().map(|p| std::fs::metadata(paths::io(&p.0)).is_ok_and(|m| m.is_dir())).collect())).await
}

#[tauri::command]
async fn search_start(
    app: State<'_, Shared>,
    window: WebviewWindow,
    roots: Vec<PathKey>,
    text: String,
) -> Result<SearchSummary> {
    pool(app, move |app| {
        let options = Options::from(&*lock(&app.settings));
        let search = start_search(app, &roots, &text, options, None)?;
        let summary = search.summary();
        lock(&app.searches).insert(summary.search, Arc::new(search));
        app.own(summary.search, &window);
        Ok(summary)
    })
    .await
}

/// Starts a search as the search box does, with the items of its tags,
/// recent items, documents found by meaning and what Git says changed.
/// Only items that `allow` takes are found, if it is given.
fn start_search(app: &App, roots: &[PathKey], text: &str, options: Options, allow: Option<Allow>) -> Result<Search> {
    let settings = lock(&app.settings).clone();
    // Asked first, as asking the model server can fail.
    let (mut about, mut notes) = (HashMap::new(), HashMap::new());
    for set in Query::parse(text).sets() {
        let Set::About(subject) = set else { continue };
        let within: Vec<PathBuf> = roots.iter().map(|r| r.0.clone()).collect();
        let found = app.semantic.find(&settings.ai, &subject, &within, semantic::MAX_FOUND)?;
        refresh_semantic(app);
        let paths = found.into_iter().map(|f| {
            notes.insert(f.path.0.clone(), f.snippet);
            f.path.0
        });
        about.insert(subject, paths.collect::<Vec<_>>());
    }
    if Query::parse(text).reads_text(options.contents) {
        app.full_text.refresh(now_ms());
    }
    let items = |set: &Set| match set {
        Set::Tag(name) => lock(&app.tags).tagged(name, now_ms()),
        Set::Memo(text) => lock(&app.tags).with_memo(text, now_ms()),
        Set::Recent => {
            let own = lock(&app.recent).items();
            folderai_core::recent::items(&own)
        }
        Set::About(subject) => about.get(subject).cloned().unwrap_or_default(),
        Set::Changed => roots.iter().flat_map(|root| app.git.changed(&root.0)).collect(),
    };
    let kept = Kept { index: Some(&app.index), texts: Some(&app.full_text) };
    Ok(Search::start_within(app.id(), roots, text, options, kept, allow, items)?.with_notes(notes))
}

#[tauri::command]
async fn index_status(app: State<'_, Shared>) -> Result<IndexStatus> {
    pool(app, move |app| Ok(app.index.status())).await
}

#[tauri::command]
async fn search_summary(app: State<'_, Shared>, search: u64) -> Result<SearchSummary> {
    pool(app, move |app| Ok(app.search(search)?.summary())).await
}

/// Turns a request in plain words into search terms. `today` is the local
/// date, as `YYYY-MM-DD`. Waiting for the model is job `job`, which can be
/// cancelled.
#[tauri::command]
async fn search_interpret(
    app: State<'_, Shared>,
    job: u64,
    text: String,
    today: String,
    force: bool,
) -> Result<nlsearch::Interpretation> {
    pool(app, move |app| {
        let settings = lock(&app.settings).ai.clone();
        let today = nlsearch::Day::parse(&today).unwrap_or_else(|| nlsearch::Day::of_ms(now_ms()));
        let semantic = semantic::enabled(&settings);
        let req = nlsearch::Request { settings: &settings, text: &text, today, force, semantic };
        Ok(app.job(job, |progress| nlsearch::interpret(&req, Some(progress))))
    })
    .await
}

#[tauri::command]
async fn full_text_status(app: State<'_, Shared>) -> Result<FullTextStatus> {
    pool(app, move |app| {
        let settings = lock(&app.settings).clone();
        Ok(app.full_text.status(&settings))
    })
    .await
}

/// The language in which words in scans and photos can be read.
#[tauri::command]
async fn ocr_reading(app: State<'_, Shared>) -> Result<ocr::Reading> {
    pool(app, move |_| Ok(ocr::reading())).await
}

/// Reads new and changed files in the background.
#[tauri::command]
async fn full_text_update(app: State<'_, Shared>) -> Result<()> {
    pool(app, move |app| {
        app.full_text.update();
        Ok(())
    })
    .await
}

#[tauri::command]
async fn full_text_cancel(app: State<'_, Shared>) -> Result<()> {
    pool(app, move |app| {
        app.full_text.cancel();
        Ok(())
    })
    .await
}

#[tauri::command]
async fn semantic_status(app: State<'_, Shared>) -> Result<SemanticStatus> {
    pool(app, move |app| {
        let ai = lock(&app.settings).ai.clone();
        Ok(app.semantic.status(&ai))
    })
    .await
}

/// Reads new and changed documents in the background.
#[tauri::command]
async fn semantic_update(app: State<'_, Shared>) -> Result<()> {
    pool(app, move |app| {
        let _saving = lock(&app.saving);
        let settings = lock(&app.settings).clone();
        semantic::check(&settings.ai)?;
        app.semantic.update(semantic_job(&settings));
        Ok(())
    })
    .await
}

#[tauri::command]
async fn semantic_cancel(app: State<'_, Shared>) -> Result<()> {
    pool(app, move |app| {
        app.semantic.cancel();
        Ok(())
    })
    .await
}

#[tauri::command]
async fn semantic_clear(app: State<'_, Shared>) -> Result<()> {
    pool(app, move |app| app.semantic.clear()).await
}

#[tauri::command]
async fn search_release(app: State<'_, Shared>, search: u64) -> Result<()> {
    pool(app, move |app| {
        app.close(search);
        Ok(())
    })
    .await
}

#[tauri::command]
async fn create_folder(app: State<'_, Shared>, parent: PathKey, name: String) -> Result<Report> {
    pool(app, move |app| Ok(app.recorded(history::Kind::Create, ops::create_folder(&parent.0, &name)?))).await
}

#[tauri::command]
async fn create_file(app: State<'_, Shared>, parent: PathKey, name: String) -> Result<Report> {
    pool(app, move |app| Ok(app.recorded(history::Kind::Create, ops::create_file(&parent.0, &name)?))).await
}

/// Explorer's "New" menu, without folders and shortcuts.
#[tauri::command]
async fn new_types(app: State<'_, Shared>) -> Result<Vec<NewType>> {
    pool(app, |_| Ok(shell_new::types())).await
}

/// `label` names a new file after its type, as in `New {0}`. A new shortcut
/// is up to Windows' wizard, so it cannot be undone here.
#[tauri::command]
async fn create_new(app: State<'_, Shared>, parent: PathKey, ext: String, label: String, template: Option<String>) -> Result<Report> {
    pool(app, move |app| {
        let report = match &template {
            Some(template) => shell_new::create_from(&parent.0, template)?,
            None => shell_new::create(&parent.0, &ext, &label)?,
        };
        let wizard = ext.trim_start_matches('.').eq_ignore_ascii_case("lnk");
        Ok(if wizard { app.finished(report) } else { app.recorded(history::Kind::Create, report) })
    })
    .await
}

#[tauri::command]
async fn complete_path(app: State<'_, Shared>, text: String, dir: Option<PathKey>) -> Result<Vec<Completion>> {
    pool(app, move |app| {
        let shown = lock(&app.settings).shown();
        Ok(complete::complete(&text, dir.as_ref().map(|d| d.0.as_path()), shown))
    })
    .await
}

/// Shows the items selected in Finder, or the desktop's file manager.
#[tauri::command]
async fn reveal(app: State<'_, Shared>, paths: Vec<PathKey>) -> Result<()> {
    pool(app, move |_| platform::reveal(&paths.into_iter().map(|p| p.0).collect::<Vec<_>>())).await
}

/// The apps that can open a file, where the app lists them itself.
#[tauri::command]
async fn apps_for(app: State<'_, Shared>, path: PathKey) -> Result<Vec<platform::OpenApp>> {
    pool(app, move |_| Ok(platform::apps_for(&path.0))).await
}

#[tauri::command]
async fn open_with_app(app: State<'_, Shared>, path: PathKey, with: PathKey) -> Result<()> {
    pool(app, move |app| {
        platform::open_with_app(&path.0, &with.0)?;
        let _ = lock(&app.recent).add(&path.0, now_ms());
        Ok(())
    })
    .await
}

#[tauri::command]
async fn run_as_admin(app: State<'_, Shared>, path: PathKey) -> Result<()> {
    pool(app, move |_| {
        std::fs::symlink_metadata(paths::io(&path.0))?;
        platform::run_as_admin(&path.0)
    })
    .await
}

#[tauri::command]
async fn set_wallpaper(app: State<'_, Shared>, window: WebviewWindow, path: PathKey) -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        let _ = app;
        std::fs::symlink_metadata(&path.0)?;
        windows::on_main(&window, move |_, _| platform::set_wallpaper(&path.0)).await
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = window;
        pool(app, move |_| {
            std::fs::symlink_metadata(paths::io(&path.0))?;
            platform::set_wallpaper(&path.0)
        })
        .await
    }
}

/// Quick Actions on macOS, and the file managers' scripts on Linux.
#[tauri::command]
async fn actions_for(app: State<'_, Shared>, paths: Vec<PathKey>) -> Result<Vec<actions::Action>> {
    pool(app, move |_| Ok(actions::list(&paths.into_iter().map(|p| p.0).collect::<Vec<_>>()))).await
}

#[tauri::command]
async fn run_action(
    app: State<'_, Shared>,
    window: WebviewWindow,
    id: String,
    paths: Vec<PathKey>,
) -> Result<()> {
    let items: Vec<PathBuf> = paths.into_iter().map(|p| p.0).collect();
    // Scripts start where the items are, as Nautilus starts them.
    let folder = items.first().and_then(|p| p.parent()).map(Path::to_path_buf).ok_or_else(|| Error::from(Code::InvalidPath))?;
    // AppKit hands the files to the service from its main thread.
    #[cfg(target_os = "macos")]
    {
        let _ = app;
        windows::on_main(&window, move |_, _| actions::run(&id, &items, &folder)).await
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = window;
        pool(app, move |_| actions::run(&id, &items, &folder)).await
    }
}

/// Finder's Share menu, by the pointer.
#[tauri::command]
async fn share(window: WebviewWindow, paths: Vec<PathKey>) -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        let items: Vec<PathBuf> = paths.into_iter().map(|p| p.0).collect();
        windows::on_main(&window, move |window, _| platform::share(handle(window), &items)).await
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (window, paths);
        Err(Code::Unsupported.into())
    }
}

#[tauri::command]
async fn item_info(app: State<'_, Shared>, path: PathKey) -> Result<ItemInfo> {
    pool(app, move |_| details::item_info(&path.0)).await
}

#[tauri::command]
async fn map_drive(app: State<'_, Shared>, window: WebviewWindow) -> Result<()> {
    pool(app, move |_| platform::map_drive(handle(&window))).await
}

#[tauri::command]
async fn disconnect_drive(app: State<'_, Shared>, window: WebviewWindow) -> Result<()> {
    pool(app, move |_| platform::disconnect_drive(handle(&window))).await
}

/// Connects a shared folder or WebDAV site, and returns what Network keeps
/// and where to open it.
#[tauri::command]
async fn add_network_location(app: State<'_, Shared>, window: WebviewWindow, input: String, letter: Option<char>) -> Result<network::Connected> {
    pool(app, move |_| network::connect(handle(&window), &input, letter)).await
}

/// Where to open a location under Network, mounting it first if it must be.
#[tauri::command]
async fn open_network_location(app: State<'_, Shared>, window: WebviewWindow, address: String) -> Result<PathKey> {
    pool(app, move |_| network::open(handle(&window), &address)).await
}

/// The folders a server shares, or on macOS the one picked in Finder's window.
#[tauri::command]
async fn server_shares(app: State<'_, Shared>, window: WebviewWindow, host: String) -> Result<network::Shares> {
    pool(app, move |_| network::server_shares(handle(&window), &host)).await
}

/// Where each location under Network is mounted now, if it is.
#[tauri::command]
async fn network_mounts(app: State<'_, Shared>, addresses: Vec<String>) -> Result<Vec<Option<PathKey>>> {
    pool(app, move |_| Ok(network::mounted(&addresses))).await
}

/// Keeps items of a sync provider on this device, or frees their space, as
/// job `job`. Neither goes in the undo history.
#[tauri::command]
async fn cloud_pin(app: State<'_, Shared>, job: u64, items: Vec<PathKey>, keep: bool) -> Result<Report> {
    pool(app, move |app| Ok(app.job(job, |progress| if keep { cloud::keep(&items, progress) } else { cloud::free(&items, progress) })))
        .await
}

#[tauri::command]
async fn compress(app: State<'_, Shared>, items: Vec<PathKey>) -> Result<Report> {
    pool(app, move |app| Ok(app.recorded(history::Kind::Compress, archive::compress(&items)?))).await
}

/// With `job`, it can be followed and cancelled.
#[tauri::command]
async fn extract(app: State<'_, Shared>, path: PathKey, job: Option<u64>) -> Result<Report> {
    pool(app, move |app| {
        let report = match job {
            Some(job) => app.job(job, |progress| archive::extract(&path.0, progress)),
            None => archive::extract(&path.0, &Progress::default()),
        }?;
        Ok(app.recorded(history::Kind::Extract, report))
    })
    .await
}

/// An image's bytes for the editor. Unlike `preview:` URLs, they do not
/// taint the canvas that they are drawn on.
#[tauri::command]
async fn image_bytes(app: State<'_, Shared>, path: PathKey) -> Result<tauri::ipc::Response> {
    pool(app, move |_| Ok(tauri::ipc::Response::new(file_preview::read(&path.0, Media::Image, None)?.bytes))).await
}

/// Saves an edited image, sent as the raw body. The `x-args` header holds
/// `path`, and either `size` and `modified` to replace it, or `ext` and
/// `label` to save a copy.
#[tauri::command]
async fn save_image(app: State<'_, Shared>, request: tauri::ipc::Request<'_>) -> Result<Report> {
    let tauri::ipc::InvokeBody::Raw(bytes) = request.body() else {
        return Err(Code::InvalidPath.into());
    };
    let bytes = bytes.clone();
    let args: HashMap<String, String> = request
        .headers()
        .get("x-args")
        .and_then(|v| v.to_str().ok())
        .map(|q| url::form_urlencoded::parse(q.as_bytes()).into_owned().collect())
        .unwrap_or_default();
    let path = PathKey::decode(args.get("path").map_or("", |p| p))?;
    pool(app, move |app| {
        let arg = |name: &str| args.get(name).ok_or_else(|| Error::new(Code::InvalidPath, name.to_owned()));
        let report = match args.get("ext") {
            Some(ext) => edit::save_copy(&path.0, &bytes, ext, arg("label")?)?,
            None => {
                let number = |name: &str| arg(name)?.parse::<i64>().map_err(|_| Error::new(Code::InvalidPath, name.to_owned()));
                edit::replace(&path.0, &bytes, number("size")?.max(0) as u64, number("modified")?)?
            }
        };
        Ok(app.recorded(history::Kind::Edit, report))
    })
    .await
}

/// Only these two addresses: the page never passes a URL of its own.
#[tauri::command]
async fn open_help(app: State<'_, Shared>, korean: bool) -> Result<()> {
    let url = if korean { "https://pages.euiyun.com/folderai/ko/help/" } else { "https://pages.euiyun.com/folderai/help/" };
    pool(app, move |_| launch::run(url, Path::new("")).map(drop)).await
}

/// Git's view of a folder, when it is in a working tree and that is wanted.
/// Asked apart from the list, which must never wait for it.
#[tauri::command]
async fn git_status(app: State<'_, Shared>, dir: PathKey) -> Result<Option<git::View>> {
    pool(app, move |app| Ok(if lock(&app.settings).git_status { app.git.view(&dir.0) } else { None })).await
}

#[tauri::command]
async fn git_diff(app: State<'_, Shared>, path: PathKey) -> Result<git::Changes> {
    pool(app, move |app| app.git.diff(&path.0)).await
}

#[tauri::command]
async fn git_relative(app: State<'_, Shared>, root: PathKey, selected: Vec<PathKey>) -> Result<Vec<String>> {
    pool(app, move |_| git::relative_paths(&root.0, &selected)).await
}

#[tauri::command]
async fn open_terminal(app: State<'_, Shared>, dir: PathKey) -> Result<()> {
    pool(app, move |_| launch::open_terminal(&dir.0)).await
}

#[tauri::command]
async fn rename(app: State<'_, Shared>, path: PathKey, name: String) -> Result<Report> {
    pool(app, move |app| {
        let report = ops::rename(&path.0, &name)?;
        for to in &report.created {
            lock(&app.searches).values().for_each(|search| search.rebase(&path.0, &to.0));
        }
        Ok(app.recorded(history::Kind::Rename, report))
    })
    .await
}

/// Gives each item its own new name. One undo puts them all back.
#[tauri::command]
async fn rename_each(app: State<'_, Shared>, items: Vec<NewName>) -> Result<Report> {
    pool(app, move |app| {
        let report = ops::rename_each(&items);
        for change in report.chains.iter().flatten() {
            if let history::Change::Moved { from, to, .. } = change {
                lock(&app.searches).values().for_each(|search| search.rebase(from, to));
            }
        }
        Ok(app.recorded(history::Kind::Rename, report))
    })
    .await
}

/// Updates the paths of a renamed folder and what is inside it.
#[tauri::command]
async fn rebase(app: State<'_, Shared>, paths: Vec<PathKey>, from: PathKey, to: PathKey) -> Result<Vec<PathKey>> {
    pool(app, move |_| Ok(paths.iter().map(|p| PathKey(paths::rebase(&p.0, &from.0, &to.0))).collect())).await
}

#[tauri::command]
async fn create_shortcuts(
    app: State<'_, Shared>,
    targets: Vec<PathKey>,
    dest: PathKey,
    label: String,
) -> Result<Report> {
    pool(app, move |app| {
        Ok(app.recorded(history::Kind::Link, ops::create_shortcuts(&targets, &dest.0, &label)))
    })
    .await
}

#[tauri::command]
async fn plan_paste(
    app: State<'_, Shared>,
    sources: Vec<PathKey>,
    dest: PathKey,
    mode: Mode,
) -> Result<Planned<PastePlan>> {
    pool(app, move |app| {
        let staged = app.drops.staged(&sources);
        let mut plan = ops::plan_paste(&sources, &dest.0, mode)?;
        plan.rejected.extend(staged.iter().flat_map(|s| s.failures.iter().cloned()));
        let token = app.id();
        lock(&app.plans).insert(token, Plan::Paste(plan.clone(), staged));
        Ok(Planned { token, plan })
    })
    .await
}

#[tauri::command]
async fn plan_trash(app: State<'_, Shared>, targets: Vec<PathKey>, permanent: bool) -> Result<Planned<TrashPlan>> {
    pool(app, move |app| {
        let plan = ops::plan_trash(&targets);
        let token = app.id();
        let kept = if permanent { Plan::Delete(plan.clone()) } else { Plan::Trash(plan.clone()) };
        lock(&app.plans).insert(token, kept);
        Ok(Planned { token, plan })
    })
    .await
}

/// Runs exactly the plan the user was shown. A token works once. Originals
/// that can only be deleted for good are kept unless `delete_sources` says
/// the user agreed to that.
#[tauri::command]
async fn run_plan(app: State<'_, Shared>, token: u64, on_conflict: OnConflict, delete_sources: Option<bool>) -> Result<Report> {
    pool(app, move |app| {
        let plan = lock(&app.plans).remove(&token);
        let plan = plan.ok_or_else(|| Error::from(Code::Expired))?;
        let (kind, report) = app.job(token, |progress| match plan {
            Plan::Paste(mut plan, _staged) => {
                plan.delete_confirmed = plan.deletes_sources && delete_sources == Some(true);
                let kind = if plan.mode == Mode::Copy { history::Kind::Copy } else { history::Kind::Move };
                (kind, ops::run_paste(plan, on_conflict, progress))
            }
            Plan::Trash(plan) => (history::Kind::Trash, ops::run_trash(plan, progress)),
            // Nothing is kept to undo, so nothing is recorded under this kind.
            Plan::Delete(plan) => (history::Kind::Trash, ops::run_delete(plan, progress)),
        });
        Ok(app.recorded(kind, report))
    })
    .await
}

/// Nothing once the operation has ended. With `from`, the trail has only the
/// events after that many.
#[tauri::command]
async fn job_status(app: State<'_, Shared>, job: u64, from: Option<usize>) -> Result<Option<Status>> {
    pool(app, move |app| Ok(lock(&app.jobs).get(&job).map(|progress| progress.status_from(from.unwrap_or(0))))).await
}

#[tauri::command]
async fn job_cancel(app: State<'_, Shared>, job: u64) -> Result<()> {
    pool(app, move |app| {
        if let Some(progress) = lock(&app.jobs).get(&job) {
            progress.cancel();
        }
        Ok(())
    })
    .await
}

#[tauri::command]
async fn history_available(app: State<'_, Shared>) -> Result<Available> {
    pool(app, |app| Ok(lock(&app.history).available())).await
}

#[tauri::command]
async fn history_preview(app: State<'_, Shared>, redo: bool) -> Result<Option<Preview>> {
    pool(app, move |app| Ok(lock(&app.history).preview(redo))).await
}

/// Undoes or redoes exactly what `history_preview` described.
#[tauri::command]
async fn history_run(app: State<'_, Shared>, id: u64, redo: bool) -> Result<Report> {
    pool(app, move |app| {
        let entry = lock(&app.history).take(id, redo)?;
        let (report, outcome) = app.job(id, |progress| history::reverse(entry, progress));
        lock(&app.tags).follow(outcome.reversed());
        lock(&app.history).put(redo, outcome, || app.id());
        Ok(app.finished(report))
    })
    .await
}

#[derive(Serialize)]
struct Compared {
    id: u64,
    summary: folder_sync::Summary,
    /// To ask `compare_status` what changed since.
    revision: u64,
    /// The archive each side is in, which a sync never changes.
    archives: [Option<PathKey>; 2],
}

/// Check both typed paths before changing either pane.
#[tauri::command]
async fn compare_roots(app: State<'_, Shared>, left: String, right: String) -> Result<[PathKey; 2]> {
    pool(app, move |_| {
        let left = paths::parse_user_path(&left)?;
        let right = paths::parse_user_path(&right)?;
        if !left.is_absolute() || !right.is_absolute() {
            return Err(Code::InvalidPath.into());
        }
        folder_sync::validate_roots(&left, &right)?;
        Ok([PathKey(left), PathKey(right)])
    })
    .await
}

/// Compares the names, sizes and times of two folders as job `job`, which can be
/// followed and cancelled. Files to be read are left for `compare_contents`,
/// but for those that comparison `before` read as they still are.
#[tauri::command]
async fn compare_folders(
    app: State<'_, Shared>,
    window: WebviewWindow,
    job: u64,
    left: PathKey,
    right: PathKey,
    options: folder_sync::Options,
    before: Option<u64>,
) -> Result<Compared> {
    pool(app, move |app| {
        let shown = lock(&app.settings).shown();
        let before = before.and_then(|id| app.comparison(id).ok());
        let comparison =
            app.job(job, |progress| folder_sync::compare(&left.0, &right.0, options, shown, before.as_deref(), progress))?;
        let status = comparison.status(u64::MAX);
        let compared = Compared { id: app.id(), summary: status.summary, revision: status.revision, archives: comparison.archives() };
        lock(&app.comparisons).insert(compared.id, Arc::new(comparison));
        app.own(compared.id, &window);
        Ok(compared)
    })
    .await
}

/// Reads the files a comparison left to be read, as job `job`. What it finds shows in `compare_status` meanwhile.
#[tauri::command]
async fn compare_contents(app: State<'_, Shared>, job: u64, id: u64) -> Result<()> {
    pool(app, move |app| {
        let comparison = app.comparison(id)?;
        app.job(job, |progress| comparison.read_contents(progress))
    })
    .await
}

/// The counts of a comparison, and the folders with a state that changed after revision `since`.
#[tauri::command]
async fn compare_status(app: State<'_, Shared>, id: u64, since: u64) -> Result<folder_sync::Status> {
    pool(app, move |app| Ok(app.comparison(id)?.status(since))).await
}

/// What the comparison says about the items of a folder on either side.
#[tauri::command]
async fn compare_view(app: State<'_, Shared>, id: u64, path: PathKey) -> Result<Option<folder_sync::View>> {
    pool(app, move |app| Ok(app.comparison(id)?.view(&path.0))).await
}

/// The items of a folder of the comparison lined up with the other side's, 0 for the roots.
#[tauri::command]
async fn compare_rows(app: State<'_, Shared>, id: u64, folder: usize) -> Result<Option<folder_sync::Rows>> {
    pool(app, move |app| Ok(app.comparison(id)?.rows(folder))).await
}

#[tauri::command]
async fn compare_results(app: State<'_, Shared>, id: u64, filter: folder_sync::Filter) -> Result<folder_sync::Results> {
    pool(app, move |app| Ok(app.comparison(id)?.results(filter))).await
}

#[tauri::command]
async fn compare_bytes(app: State<'_, Shared>, job: u64, left: PathKey, right: PathKey, start: u64, reverse: bool) -> Result<Option<u64>> {
    pool(app, move |app| app.job(job, |progress| folder_sync::byte_difference(&left.0, &right.0, start, reverse, progress))).await
}

#[tauri::command]
async fn compare_alignment(app: State<'_, Shared>, job: u64, left: PathKey, right: PathKey) -> Result<folder_sync::Alignment> {
    pool(app, move |app| app.job(job, |progress| folder_sync::byte_alignment(&left.0, &right.0, progress))).await
}

#[tauri::command]
async fn compare_release(app: State<'_, Shared>, id: u64) -> Result<()> {
    pool(app, move |app| {
        app.close(id);
        Ok(())
    })
    .await
}

#[tauri::command]
async fn plan_sync(
    app: State<'_, Shared>,
    id: u64,
    direction: Direction,
    mirror: bool,
    only: Option<Vec<[usize; 2]>>,
) -> Result<Planned<SyncPlan>> {
    pool(app, move |app| {
        let comparison = app.comparison(id)?;
        if comparison.archives().iter().any(Option::is_some) {
            return Err(Code::Unsupported.into());
        }
        let plan = comparison.plan_for(direction, mirror, only.as_deref(), comparison.names());
        let token = app.id();
        lock(&app.syncs).insert(token, plan.clone());
        Ok(Planned { token, plan })
    })
    .await
}

/// Runs the steps the user kept of the sync they were shown, as one change to undo.
#[tauri::command]
async fn run_sync(app: State<'_, Shared>, token: u64, picks: Vec<Pick>) -> Result<Report> {
    pool(app, move |app| {
        let plan = lock(&app.syncs).remove(&token).ok_or_else(|| Error::from(Code::Expired))?;
        let report = app.job(token, |progress| folder_sync::run(&plan, &picks, progress));
        Ok(app.recorded(history::Kind::Sync, report))
    })
    .await
}

#[tauri::command]
async fn discard_plan(app: State<'_, Shared>, token: u64) -> Result<()> {
    pool(app, move |app| {
        lock(&app.plans).remove(&token);
        lock(&app.syncs).remove(&token);
        Ok(())
    })
    .await
}

/// Lasts until the user drops the files.
#[tauri::command]
async fn drag_start(app: State<'_, Shared>, window: WebviewWindow, paths: Vec<PathKey>) -> Result<()> {
    pool(app, move |app| {
        let items = transfer::Items::find(&paths)?;
        let drops = app.drops.drops();
        let (done, result) = std::sync::mpsc::channel();
        let handle = handle(&window);
        // Not from a WebView2 callback, where dragging would block the page.
        let drag = move || transfer::drag(handle, items, move |accepted| drop(done.send(accepted)));
        window.run_on_main_thread(drag).map_err(failed)?;
        let accepted = result.recv().unwrap_or(Ok(false))?;
        if accepted && app.drops.drops() == drops {
            app.finished(ops::handed_over(&paths));
        }
        Ok(())
    })
    .await
}

#[tauri::command]
async fn drag_hover(
    app: State<'_, Shared>,
    session: u64,
    answer: u64,
    attach: bool,
    folder: Option<PathKey>,
    name: String,
    labels: Labels,
) -> Result<()> {
    pool(app, move |app| {
        if attach {
            app.drops.hover_attach(session, answer);
        } else {
            app.drops.hover(session, answer, folder.map(|f| (f.0, name)), labels);
        }
        Ok(())
    })
    .await
}

#[tauri::command]
async fn drag_take(app: State<'_, Shared>, session: u64, dest: PathKey) -> Result<Option<Dropped>> {
    pool(app, move |app| app.drops.take(session, &dest.0)).await
}

#[tauri::command]
async fn drag_attach(app: State<'_, Shared>, session: u64) -> Result<Option<Vec<PathKey>>> {
    pool(app, move |app| app.drops.attach(session)).await
}

/// Plans that use the dropped files keep them until they are done.
#[tauri::command]
async fn drag_release(app: State<'_, Shared>, session: u64) -> Result<()> {
    pool(app, move |app| {
        app.drops.release(session);
        Ok(())
    })
    .await
}

/// Reports later changes directly inside these folders as `changed` events,
/// until the window closes or asks for others.
#[tauri::command]
async fn watch(app: State<'_, Shared>, window: WebviewWindow, folders: Vec<PathKey>) -> Result<()> {
    pool(app, move |app| {
        app.watch(&window, folders);
        Ok(())
    })
    .await
}

/// Shows Explorer's own menu at a position in the page, in physical pixels.
#[tauri::command]
async fn shell_menu(
    app: State<'_, Shared>,
    window: WebviewWindow,
    target: MenuTarget,
    at: At,
) -> std::result::Result<Value, Value> {
    let origin = window.inner_position().unwrap_or_default();
    let at = At { x: at.x + origin.x, y: at.y + origin.y, ..at };
    ask_shell(app, window, target, Action::Menu(at)).await
}

#[tauri::command]
async fn properties(
    app: State<'_, Shared>,
    window: WebviewWindow,
    target: MenuTarget,
) -> std::result::Result<Value, Value> {
    ask_shell(app, window, target, Action::Properties).await
}

/// Windows' window to choose the app that opens a file. Answers once it closes.
#[tauri::command]
async fn open_with(app: State<'_, Shared>, window: WebviewWindow, path: PathKey) -> std::result::Result<Value, Value> {
    let shared = Arc::clone(&app);
    let answer = ask_shell(app, window, MenuTarget::Items(vec![path.clone()]), Action::OpenWith).await;
    if answer == Ok(Value::Bool(true)) {
        let _ = lock(&shared.recent).add(&path.0, now_ms());
    }
    answer
}

/// Runs an entry of Explorer's menu by its verb, such as `eject` for a drive.
#[tauri::command]
async fn shell_verb(
    app: State<'_, Shared>,
    window: WebviewWindow,
    target: MenuTarget,
    verb: String,
) -> std::result::Result<Value, Value> {
    ask_shell(app, window, target, Action::Verb(verb)).await
}

/// Windows' own details of an item, as in Explorer's details pane.
#[tauri::command]
async fn item_properties(app: State<'_, Shared>, window: WebviewWindow, path: PathKey) -> std::result::Result<Value, Value> {
    ask_shell(app, window, MenuTarget::Items(vec![path]), Action::Details).await
}

async fn ask_shell(
    app: State<'_, Shared>,
    window: WebviewWindow,
    target: MenuTarget,
    action: Action,
) -> std::result::Result<Value, Value> {
    let answer = pool(app, move |app| Ok(app.shell.ask(app.id(), handle(&window), target, action))).await;
    answer.unwrap_or_else(|e| Err(serde_json::to_value(e).unwrap_or_default()))
}

#[tauri::command]
async fn clipboard_read(app: State<'_, Shared>) -> Result<Option<Clip>> {
    pool(app, |_| transfer::read_clipboard()).await
}

#[tauri::command]
async fn clipboard_write(
    app: State<'_, Shared>,
    window: WebviewWindow,
    paths: Vec<PathKey>,
    mode: Mode,
) -> Result<()> {
    pool(app, move |_| transfer::write_clipboard(handle(&window), &paths, mode)).await
}

#[tauri::command]
async fn clipboard_clear(app: State<'_, Shared>, window: WebviewWindow, original: Vec<PathKey>, moved: Vec<PathKey>) -> Result<()> {
    pool(app, move |_| transfer::finish_cut(handle(&window), &original, &moved)).await
}

#[tauri::command]
async fn ai_models(app: State<'_, Shared>, endpoint: String, headers: String) -> Result<Vec<String>> {
    pool(app, move |_| ai::models(&endpoint, &headers)).await
}

/// An id to follow and cancel a request to the assistant by.
#[tauri::command]
async fn agent_start(app: State<'_, Shared>) -> Result<u64> {
    pool(app, |app| Ok(app.id())).await
}

/// Sums up earlier exchanges of a conversation, with the summary of those
/// before them, so that later requests can start from it.
#[tauri::command]
async fn agent_compact(app: State<'_, Shared>, job: u64, summary: String, turns: Vec<Turn>, korean: bool) -> Result<String> {
    pool(app, move |app| {
        let settings = lock(&app.settings).ai.clone();
        app.job(job, |progress| agent::compact(&settings, &summary, &turns, korean, progress))
    })
    .await
}

/// Runs until the assistant is done. It only changes what the user accepts
/// meanwhile with `agent_decide`, or all of it if the settings say so.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn agent_ask(
    app: State<'_, Shared>,
    job: u64,
    root: PathKey,
    scope: Vec<PathKey>,
    text: String,
    korean: bool,
    history: Vec<Turn>,
    summary: Option<String>,
) -> Result<agent::Reply> {
    pool(app, move |app| {
        let (settings, shown, records) = {
            let settings = lock(&app.settings);
            (settings.ai.clone(), settings.shown(), settings.size_records)
        };
        let memos = lock(&app.tags).memos(now_ms());
        let request = agent::Request {
            settings: &settings,
            root: &root.0,
            scope: &scope,
            text: &text,
            history: &history,
            summary: summary.as_deref().unwrap_or(""),
            shown,
            korean,
            now_ms: now_ms(),
            trend: records.then(|| app.trend.store()),
            semantic: semantic::enabled(&settings).then_some(&*app.semantic),
            memos: Some(&memos),
            gate: Some(&Asking { app, job }),
        };
        app.job(job, |progress| agent::ask(&request, progress))
    })
    .await
}

/// The changes of a running request that wait for the user, if any do.
#[tauri::command]
async fn agent_pending(app: State<'_, Shared>, job: u64) -> Result<Option<Draft>> {
    pool(app, move |app| Ok(lock(&app.approvals).get(&job).map(|pending| pending.draft.clone()))).await
}

/// Runs those of the waiting changes that the user picked, or none of them.
#[tauri::command]
async fn agent_decide(app: State<'_, Shared>, job: u64, picked: Option<Vec<usize>>) -> Result<()> {
    pool(app, move |app| {
        let mut waiting = lock(&app.approvals);
        let pending = waiting.get_mut(&job).ok_or(Code::Expired)?;
        pending.answer = Some(picked);
        app.decided.notify_all();
        Ok(())
    })
    .await
}

/// Requests that fit the folder, without asking the model.
#[tauri::command]
async fn agent_suggest(app: State<'_, Shared>, root: PathKey, korean: bool) -> Result<Vec<String>> {
    pool(app, move |app| {
        let (shown, images) = {
            let settings = lock(&app.settings);
            (settings.shown(), settings.ai.enabled && settings.ai.send_images)
        };
        agent::suggest(&root.0, shown, korean, images, &Default::default())
    })
    .await
}

#[tauri::command]
async fn update_check(app: State<'_, Shared>, handle: AppHandle) -> Result<Option<Update>> {
    if !is_installed(&handle) { return Ok(None); }
    let current = handle.package_info().version.to_string();
    pool(app, move |app| {
        let found = update::check(&current);
        *lock(&app.update) = found.as_ref().ok().cloned().flatten();
        found
    })
    .await
}

/// Downloads the installer as job `job`, starts it and closes the app. Only
/// the release that `update_check` found is installed.
#[tauri::command]
async fn update_install(app: State<'_, Shared>, handle: AppHandle, job: u64, update: Update) -> Result<()> {
    // Windows' installer and macOS's app update in place; elsewhere the page is opened.
    if !is_installed(&handle) || update.url.is_empty() { return Err(Code::Unsupported.into()); }
    let current = handle.package_info().version.to_string();
    pool(app, move |app| {
        if lock(&app.update).as_ref() != Some(&update) {
            return Err(Code::Expired.into());
        }
        let dir = std::env::temp_dir().join("FolderAI-update");
        let installer = app.job(job, |progress| update::download(&update, &current, &dir, progress))?;
        update::launch(&installer)?;
        handle.exit(0);
        Ok(())
    })
    .await
}

#[tauri::command]
async fn update_diagnose(app: State<'_, Shared>, handle: AppHandle) -> Result<String> {
    let current = handle.package_info().version.to_string();
    pool(app, move |_| Ok(update::diagnose(&current))).await
}

#[tauri::command]
async fn update_page(app: State<'_, Shared>, page: Option<String>) -> Result<()> {
    pool(app, move |_| update::open_page(page.as_deref().unwrap_or(""))).await
}

/// As in tauri.conf.json.
const APP_ID: &str = "com.euiyun.folderai";
const PORTABLE_ID: &str = "com.euiyun.folderai.portable";
const DEV_ID: &str = "com.euiyun.folderai.dev";

/// Each edition has its own, and so its own single-instance lock and pipe for agents.
fn identifier() -> &'static str {
    if tauri::is_dev() {
        DEV_ID
    } else if runs_portable() {
        PORTABLE_ID
    } else {
        APP_ID
    }
}

fn is_portable(app: &AppHandle) -> bool {
    app.config().identifier == PORTABLE_ID
}

/// The edition from the installer, which updates itself and writes its
/// place in the registry.
fn is_installed(app: &AppHandle) -> bool {
    !tauri::is_dev() && !is_portable(app) && !package::is_packaged() && !is_flatpak()
}

/// Flatpak sets this in every app it runs.
fn is_flatpak() -> bool {
    cfg!(target_os = "linux") && std::env::var_os("FLATPAK_ID").is_some()
}

fn local_data(app: &AppHandle) -> std::io::Result<Option<PathBuf>> {
    let folder = if tauri::is_dev() {
        "folderai-dev-data"
    } else if is_portable(app) {
        "data"
    } else {
        return Ok(None);
    };
    Ok(Some(std::env::current_exe()?.with_file_name(folder)))
}

/// The portable ZIP ships the installer's exe with `portable.txt` beside it,
/// so one build makes both editions. A `data` folder there also counts, for
/// a portable copy whose exe alone was replaced. A package's folder can't be
/// written, so the Store edition never is one.
fn runs_portable() -> bool {
    let Ok(exe) = std::env::current_exe() else { return false };
    !package::is_packaged() && (exe.with_file_name("portable.txt").is_file() || exe.with_file_name("data").is_dir())
}

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

#[cfg(windows)]
fn handle(window: &WebviewWindow) -> isize {
    window.hwnd().map_or(0, |h| h.0 as isize)
}

/// The `NSWindow`, which AppKit drags from.
#[cfg(target_os = "macos")]
fn handle(window: &WebviewWindow) -> isize {
    window.ns_window().map_or(0, |w| w as isize)
}

/// The `GtkWindow`, which GTK drags from.
#[cfg(all(unix, not(target_os = "macos")))]
fn handle(window: &WebviewWindow) -> isize {
    use gtk::glib::object::ObjectType;
    window.gtk_window().map_or(0, |w| w.as_ptr() as isize)
}

/// Asks other programs' icon overlay handlers in a helper of their own, so
/// that one which crashes, as Fasoo DRM's did, takes only that down. If it
/// keeps crashing, files go without overlays until the app restarts.
#[cfg(windows)]
fn overlay(path: &PathKey, size: u32) -> Option<Vec<u8>> {
    static HOST: ShellHost = ShellHost::new(shell_host::OVERLAY_FLAG, 3);
    let target = folderai_core::shell_menu::Target::Items(vec![path.clone()]);
    let answer = HOST.ask(0, 0, target, Action::Overlay).ok()?;
    let found: folderai_core::platform::OverlayIcon = serde_json::from_value::<Option<_>>(answer).ok()??;
    Some(folderai_core::platform::overlay_icon(&found, size)?.into_bmp())
}

#[cfg(not(windows))]
fn overlay(_: &PathKey, _: u32) -> Option<Vec<u8>> {
    None
}

fn icon_response(request: &Request<Vec<u8>>) -> Response<Vec<u8>> {
    let image = request.uri().query().and_then(Icon::from_query).and_then(|(icon, size)| {
        let cache = if icon.is_lasting() { "max-age=86400" } else { "max-age=60" };
        if let Icon::Overlay(path) = &icon {
            return Some((overlay(path, size)?, cache));
        }
        Some((icon::load(&icon, size)?.to_vec(), cache))
    });
    let mut response = Response::new(Vec::new());
    match image {
        Some((bmp, cache)) => {
            let headers = response.headers_mut();
            headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("image/bmp"));
            headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
            *response.body_mut() = bmp;
        }
        None => {
            // Most files have no overlay: not asked again on every redraw.
            response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("max-age=60"));
            *response.status_mut() = StatusCode::NOT_FOUND;
        }
    }
    response
}

/// A file's bytes for the preview pane, as `kind=image|pdf|video|audio` or
/// as Windows' `kind=thumbnail`. Media is streamed in ranges, so that a long
/// video can be played and searched without reading all of it.
fn preview_response(request: &Request<Vec<u8>>) -> Response<Vec<u8>> {
    if let Some(rest) = request.uri().path().strip_prefix("/page/") {
        return page_response(rest);
    }
    let mut response = Response::new(Vec::new());
    let args: HashMap<String, String> = request
        .uri()
        .query()
        .map(|q| url::form_urlencoded::parse(q.as_bytes()).into_owned().collect())
        .unwrap_or_default();
    let Some(path) = args.get("path").and_then(|p| PathKey::decode(p).ok()) else {
        *response.status_mut() = StatusCode::BAD_REQUEST;
        return response;
    };
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    let kind = args.get("kind").map_or("", |k| k);
    if kind == "thumbnail" {
        let size = args.get("size").and_then(|s| s.parse().ok()).unwrap_or(256);
        match file_preview::thumbnail(&path.0, size) {
            Some(bmp) => {
                headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("image/bmp"));
                *response.body_mut() = bmp;
            }
            None => *response.status_mut() = StatusCode::NOT_FOUND,
        }
        return response;
    }
    let Some(media) = Media::parse(kind) else {
        *response.status_mut() = StatusCode::BAD_REQUEST;
        return response;
    };
    let range = request.headers().get(header::RANGE).and_then(|r| r.to_str().ok());
    let part = match file_preview::read(&path.0, media, range) {
        Ok(part) => part,
        Err(e) => {
            *response.status_mut() = match e.code {
                Code::NotFound => StatusCode::NOT_FOUND,
                Code::AccessDenied | Code::InUse => StatusCode::FORBIDDEN,
                Code::TooMany => StatusCode::PAYLOAD_TOO_LARGE,
                Code::InvalidPath => StatusCode::RANGE_NOT_SATISFIABLE,
                _ => StatusCode::INTERNAL_SERVER_ERROR,
            };
            return response;
        }
    };
    let ext = path.0.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    let content_type = media.content_type(&ext, &part.bytes);
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    // A sandbox keeps an SVG from running anything, even if it is opened as a
    // page. The PDF viewer would not work in one, but a PDF is never a page.
    if media != Media::Pdf {
        headers.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("sandbox"));
    }
    if part.partial {
        let last = (part.start + part.bytes.len() as u64).saturating_sub(1);
        let range = format!("bytes {}-{last}/{}", part.start, part.total);
        if let Ok(value) = HeaderValue::from_str(&range) {
            headers.insert(header::CONTENT_RANGE, value);
        }
        *response.status_mut() = StatusCode::PARTIAL_CONTENT;
    }
    *response.body_mut() = part.bytes;
    response
}

/// An HTML file, and what it loads from its folder, as `/page/<file>/<rest>`:
/// `<file>` is the page's path key in hex, and `<rest>` is a path beside it,
/// so that the page's relative links work as they would on a site.
fn page_response(path: &str) -> Response<Vec<u8>> {
    let mut response = Response::new(Vec::new());
    let page = path.split_once('/').and_then(|(hex, rest)| {
        let bytes = (0..hex.len())
            .step_by(2)
            .map(|i| hex.get(i..i + 2).and_then(|b| u8::from_str_radix(b, 16).ok()))
            .collect::<Option<Vec<u8>>>()?;
        Some((hex, PathKey::decode(&String::from_utf8(bytes).ok()?).ok()?, rest))
    });
    let Some((hex, page, rest)) = page else {
        *response.status_mut() = StatusCode::BAD_REQUEST;
        return response;
    };
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    if let Ok(policy) = HeaderValue::from_str(&file_preview::page_policy(hex)) {
        headers.insert(header::CONTENT_SECURITY_POLICY, policy);
    }
    match file_preview::page_resource(&page.0, rest) {
        Ok((bytes, content_type)) => {
            headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
            // A sandboxed page has no origin of its own, and a font from
            // another origin is only used if its response allows it.
            if content_type.starts_with("font/") {
                headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
            }
            *response.body_mut() = bytes;
        }
        Err(e) => {
            *response.status_mut() = match e.code {
                Code::NotFound => StatusCode::NOT_FOUND,
                Code::AccessDenied | Code::InUse => StatusCode::FORBIDDEN,
                Code::TooMany => StatusCode::PAYLOAD_TOO_LARGE,
                Code::InvalidPath | Code::Unsupported => StatusCode::BAD_REQUEST,
                _ => StatusCode::INTERNAL_SERVER_ERROR,
            };
        }
    }
    response
}

fn main() {
    if matches!(std::env::args().nth(1).as_deref(), Some(shell_host::FLAG | shell_host::OVERLAY_FLAG)) {
        return shell_host::serve();
    }
    if std::env::args().nth(1).as_deref() == Some(mcp::FLAG) {
        return mcp::relay();
    }
    if std::env::args().nth(1).as_deref() == Some(contents::FLAG) {
        return contents::serve();
    }
    if let Ok(exe) = std::env::current_exe() {
        contents::use_helpers(exe, &[contents::FLAG]);
    }
    let mut context = tauri::generate_context!();
    // Separate identifiers give each edition its own single-instance lock.
    context.config_mut().identifier = identifier().into();
    if tauri::is_dev() {
        context.config_mut().app.windows[0].title = "FolderAI Dev".into();
    }
    tauri::Builder::default()
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_single_instance::init(|app, args, _| {
            if !args.iter().any(|a| a == tray::BACKGROUND) {
                windows::on_launch(app);
            }
        }))
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, _, event| {
                    if event.state() == tauri_plugin_global_shortcut::ShortcutState::Pressed {
                        windows::summon(app);
                    }
                })
                .build(),
        )
        .on_page_load(|page, load| {
            if load.event() == PageLoadEvent::Started {
                windows::on_load(page.app_handle(), page.label());
            }
        })
        .register_asynchronous_uri_scheme_protocol("icon", |_, request, responder| {
            tauri::async_runtime::spawn_blocking(move || responder.respond(icon_response(&request)));
        })
        .register_asynchronous_uri_scheme_protocol("preview", |_, request, responder| {
            tauri::async_runtime::spawn_blocking(move || responder.respond(preview_response(&request)));
        })
        .register_asynchronous_uri_scheme_protocol("thumb", |_, request, responder| {
            tauri::async_runtime::spawn_blocking(move || responder.respond(thumb::response(&request)));
        })
        .setup(|app| {
            let (config_dir, data_dir) = if let Some(dir) = local_data(app.handle())? {
                (dir.clone(), dir)
            } else {
                (app.path().app_config_dir()?, app.path().app_local_data_dir()?)
            };
            let settings_file = config_dir.join("settings.json");
            std::thread::spawn(|| transfer::sweep(&std::env::temp_dir()));
            std::thread::spawn(|| archive::entries::sweep(&std::env::temp_dir()));
            // Favorite apps' icons look their apps up here, so it is read before they are shown.
            std::thread::spawn(|| platform::installed_apps(false));
            let page = app.handle().clone();
            let git = Arc::new(Repos::default());
            let read = Arc::clone(&git);
            let watcher = Watcher::new(move |folders| {
                read.forget(&folders);
                let folders: Vec<_> = folders.into_iter().map(PathKey).collect();
                let _ = page.emit("changed", folders);
            });
            let loaded = Settings::load(&settings_file);
            let read = loaded.is_some();
            let mut settings = loaded.unwrap_or_default();
            let _ = tray::sync(app.handle(), &settings);
            if is_installed(app.handle()) {
                // Defaults in place of settings that could not be read would turn these off.
                if read {
                    let _ = tray::run_at_login(settings.autostart);
                    let _ = tray::take_explorer(settings.win_e);
                }
            } else if package::is_packaged() {
                // The user can also turn the startup task off in Windows' settings.
                // Read on a thread of its own, as this one must not wait on WinRT.
                if let Ok(Some(on)) = std::thread::spawn(package::starts_at_login).join() {
                    settings.autostart = on;
                }
            }
            let mcp_on = settings.mcp.enabled;
            windows::draw_without_gpu(!settings.hardware_acceleration);
            let hotkey = AtomicBool::new(tray::set_hotkey(app.handle(), &settings.hotkey));
            let at_login = std::env::args().any(|a| a == tray::BACKGROUND) || package::started_at_login();
            let hidden = tray::on(&settings) && at_login;
            vision::keep_in(data_dir.join("pictures.jsonl"));
            folderai_core::similar::keep_in(data_dir.join("photos.jsonl"));
            if !settings.ai.send_images {
                vision::forget();
            }
            let index = Index::new(data_dir.join("index"));
            index.set_exclude(index_rules(&settings));
            index.set_enabled(settings.search_index);
            let trend = Recorder::start(Arc::new(TrendStore::new(data_dir.join("trend"))), &index, settings.size_records);
            let semantic = Semantic::new(data_dir.join("semantic.bin"));
            let full_text = FullText::new(data_dir.join("texts.db"));
            let rule_store = RuleStore::load(&settings_file.with_file_name("rules.json"));
            let handle = app.handle().clone();
            let rule_runs = Schedule::start(move |folder| rules::run_folder(&handle, folder));
            let runs = Arc::clone(&rule_runs);
            let rule_watcher = Watcher::new(move |folders| folders.iter().for_each(|folder| runs.changed(folder)));
            let folders = rule_store.folders();
            for folder in &folders {
                rule_runs.after(folder, Duration::from_secs(5));
            }
            rule_watcher.set(folders);
            app.manage(Arc::new(App {
                settings: Mutex::new(settings),
                saving: Mutex::default(),
                settings_file: read.then(|| settings_file.clone()),
                scans: Mutex::default(),
                scan_cache: Arc::new(ScanCache::new(data_dir.join("scans"))),
                index,
                semantic,
                full_text,
                trend: Arc::clone(&trend),
                alerts: Mutex::default(),
                hotkey,
                searches: Mutex::default(),
                listings: Mutex::default(),
                owners: Mutex::default(),
                windows: Mutex::default(),
                plans: Mutex::default(),
                comparisons: Mutex::default(),
                syncs: Mutex::default(),
                approvals: Mutex::default(),
                decided: Condvar::new(),
                jobs: Mutex::default(),
                history: Mutex::default(),
                tags: Mutex::new(TagStore::load(&settings_file.with_file_name("tags.json"))),
                recent: Mutex::new(RecentStore::load(&settings_file.with_file_name("recent.json"))),
                rules: Mutex::new(rule_store),
                rules_running: Mutex::default(),
                rule_runs,
                rule_watcher,
                update: Mutex::default(),
                shell: ShellHost::default(),
                drops: Arc::default(),
                watcher,
                git,
                mcp: mcp::State::new(vec![config_dir.clone(), data_dir.clone()]),
                handle: app.handle().clone(),
                next: AtomicU64::new(1),
            }));
            // Reading the caches can take a moment. Do it off the UI thread,
            // serialized with saves, without restoring a stale startup snapshot.
            let state = Arc::clone(app.state::<Shared>().inner());
            std::thread::spawn(move || {
                {
                    let _saving = lock(&state.saving);
                    let settings = lock(&state.settings).clone();
                    // Never delete stored texts just because settings were unreadable.
                    if (read || settings.full_text) && state.full_text.set(full_text_job(&settings)).is_ok() {
                        state.full_text.refresh(now_ms());
                    }
                }
                refresh_semantic(&state);
            });
            mcp::sync(&app.state::<Shared>(), mcp_on);
            let handle = app.handle().clone();
            trend.on_alert(Some(Box::new(move |alert| tell_alert(&handle, alert))));
            if hidden {
                // Not needed yet: a failure shows when a window is opened.
                let _ = windows::open_resting(app.handle());
            } else {
                windows::open_main(app.handle())?;
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            boot,
            drives,
            save_settings,
            places,
            resolve,
            open_file,
            recent_add,
            recent_remove,
            recent_clear,
            preview_text,
            preview_window,
            sqlite_sample,
            preview_ai,
            preview_length,
            pdf_range,
            data_sample,
            data_count,
            log_tail,
            log_search,
            storage_usage,
            project_usage,
            resume_copy,
            open_text_editor,
            save_text_editor,
            create_text_file,
            document_text,
            image_info,
            list_open,
            list_page,
            list_paths,
            list_find,
            list_type_ahead,
            list_close,
            preview_lists::preview_folder,
            preview_lists::archive_list,
            preview_lists::archive_stage,
            scan_start,
            scan_cancel,
            scan_release,
            scan_summary,
            scan_children,
            scan_chart,
            scan_node,
            scan_locate,
            scan_issues,
            scan_scope,
            scan_presence,
            scan_saved,
            scan_compare,
            trend_clear,
            trend_recent,
            space_alerts,
            space_alert_seen,
            hotkey_ok,
            scan_diff,
            scan_duplicates,
            scan_similar,
            scan_cleanup,
            drive_diagnose,
            recycle_bin_empty,
            cleanup_tool_open,
            paths_present,
            paths_are_folders,
            open_recent_settings,
            installed_apps,
            launch_installed_app,
            search_start,
            search_summary,
            index_status,
            search_interpret,
            search_release,
            full_text_status,
            ocr_reading,
            full_text_update,
            full_text_cancel,
            semantic_status,
            semantic_update,
            semantic_cancel,
            semantic_clear,
            create_folder,
            create_file,
            new_types,
            create_new,
            complete_path,
            run_as_admin,
            reveal,
            apps_for,
            open_with_app,
            set_wallpaper,
            actions_for,
            run_action,
            share,
            item_info,
            item_properties,
            open_with,
            shell_verb,
            map_drive,
            disconnect_drive,
            add_network_location,
            open_network_location,
            network_mounts,
            server_shares,
            cloud_pin,
            rename_each,
            compress,
            extract,
            image_bytes,
            save_image,
            open_terminal,
            git_status,
            git_diff,
            git_relative,
            open_help,
            rename,
            rebase,
            create_shortcuts,
            plan_paste,
            compare_roots,
            compare_folders,
            compare_contents,
            compare_status,
            compare_view,
            compare_results,
            compare_rows,
            compare_bytes,
            compare_alignment,
            compare_release,
            plan_sync,
            run_sync,
            plan_trash,
            run_plan,
            discard_plan,
            job_status,
            job_cancel,
            history_available,
            history_preview,
            history_run,
            drag_start,
            drag_hover,
            drag_take,
            drag_attach,
            drag_release,
            watch,
            windows::window_open,
            windows::window_editing,
            windows::window_park,
            splash::window_ready,
            windows::tab_hover,
            windows::tab_drop,
            windows::tab_cancel,
            shell_menu,
            properties,
            clipboard_read,
            clipboard_write,
            clipboard_clear,
            agent_start,
            agent_compact,
            agent_ask,
            agent_suggest,
            agent_pending,
            agent_decide,
            ai_models,
            tags_list,
            tags_of,
            tags_assign,
            memo_of,
            memo_set,
            tag_define,
            tag_rename,
            tag_delete,
            rules::rules_list,
            rules::rules_save,
            rules::rules_delete,
            rules::rules_preview,
            rules::rules_run,
            rules::rules_undo,
            update_check,
            update_install,
            update_diagnose,
            update_page,
            mcp::mcp_activity,
            mcp::mcp_exe,
        ])
        .build(context)
        .expect("failed to start FolderAI")
        .run(|app, event| match event {
            RunEvent::WindowEvent { label, event, .. } => windows::on_event(app, &label, &event),
            #[cfg(not(windows))]
            RunEvent::WebviewEvent { label, event: tauri::WebviewEvent::DragDrop(event), .. } => {
                windows::dropped(app, &label, &event)
            }
            // Closing the last window leaves the app in the notification area.
            RunEvent::ExitRequested { code: None, api, .. } => {
                if tray::on(&lock(&app.state::<Shared>().settings)) {
                    api.prevent_exit();
                }
            }
            // The Dock icon was clicked with the last window hidden.
            #[cfg(target_os = "macos")]
            RunEvent::Reopen { has_visible_windows: false, .. } => windows::reveal(app),
            RunEvent::Exit => {
                // A plan that is still running keeps its files.
                let app = app.state::<Shared>();
                lock(&app.plans).clear();
                app.drops.release_all();
            }
            _ => {}
        });
}
