#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! Command boundary between the UI and the core. Every command runs on the
//! blocking pool, so slow disks or a slow model never stall the window.

use folderai_core::ai::{self, Answer};
use folderai_core::listing::{Listing, Row, SortBy};
use folderai_core::ops::{self, Mode, OnConflict, PastePlan, Report, TrashPlan};
use folderai_core::platform::{self, Drive};
use folderai_core::scan::{Chart, IssueRow, Located, NodeId, Page, Presence, Scan, Summary};
use folderai_core::settings::Settings;
use folderai_core::{lock, paths, Code, Error, PathKey, Result};
use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::{Manager, State};

enum Plan {
    Paste(PastePlan),
    Trash(TrashPlan),
}

struct App {
    settings_file: PathBuf,
    settings: Mutex<Settings>,
    scans: Mutex<HashMap<u64, Arc<Scan>>>,
    listings: Mutex<HashMap<u64, Arc<Listing>>>,
    plans: Mutex<HashMap<u64, Plan>>,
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

    fn listing(&self, id: u64) -> Result<Arc<Listing>> {
        lock(&self.listings).get(&id).cloned().ok_or_else(|| Code::Expired.into())
    }

    fn finished(&self, report: Report) -> Report {
        for scan in lock(&self.scans).values() {
            scan.invalidate(&report.changed);
        }
        report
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

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Boot {
    settings: Settings,
    drives: Vec<Drive>,
    korean_system: Option<bool>,
    home: PathKey,
}

#[derive(Serialize)]
struct Crumb {
    name: String,
    path: PathKey,
}

#[derive(Serialize)]
struct Place {
    path: PathKey,
    display: String,
    name: String,
    parent: Option<PathKey>,
    crumbs: Vec<Crumb>,
}

fn place(path: &Path) -> Place {
    let mut crumbs: Vec<Crumb> =
        path.ancestors().map(|p| Crumb { name: paths::display_name(p), path: PathKey(p.into()) }).collect();
    crumbs.reverse();
    Place {
        path: PathKey(path.into()),
        display: path.to_string_lossy().into_owned(),
        name: paths::display_name(path),
        parent: path.parent().map(|p| PathKey(p.into())),
        crumbs,
    }
}

#[derive(Serialize)]
struct Target {
    folder: PathKey,
    /// Set when the typed path was a file.
    select: Option<PathKey>,
}

#[derive(Serialize)]
struct Opened {
    listing: u64,
    total: usize,
}

#[derive(Serialize)]
struct Planned<T: Serialize> {
    token: u64,
    plan: T,
}

#[tauri::command]
async fn boot(app: State<'_, Shared>) -> Result<Boot> {
    pool(app, |app| {
        let mut settings = lock(&app.settings).clone();
        if settings.favorites.is_none() {
            settings.favorites = Some(platform::known_folders().into_iter().map(PathKey).collect());
            // Not fatal: the folders are offered again next time.
            let _ = settings.save(&app.settings_file);
            *lock(&app.settings) = settings.clone();
        }
        let drives = platform::drives();
        let home = platform::home().map(PathKey).or_else(|| drives.first().map(|d| d.path.clone()));
        let home = home.ok_or_else(|| Error::from(Code::NotFound))?;
        Ok(Boot { settings, drives, korean_system: platform::is_korean_system(), home })
    })
    .await
}

#[tauri::command]
async fn drives(app: State<'_, Shared>) -> Result<Vec<Drive>> {
    pool(app, |_| Ok(platform::drives())).await
}

#[tauri::command]
async fn save_settings(app: State<'_, Shared>, settings: Settings) -> Result<()> {
    pool(app, move |app| {
        if settings.ai.enabled {
            ai::loopback_base(&settings.ai.endpoint)?;
        }
        let mut current = lock(&app.settings);
        settings.save(&app.settings_file)?;
        *current = settings;
        Ok(())
    })
    .await
}

#[tauri::command]
async fn places(app: State<'_, Shared>, paths: Vec<PathKey>) -> Result<Vec<Place>> {
    pool(app, move |_| Ok(paths.iter().map(|p| place(&p.0)).collect())).await
}

#[tauri::command]
async fn resolve(app: State<'_, Shared>, text: String) -> Result<Target> {
    pool(app, move |_| {
        let path = paths::parse_user_path(&text)?;
        if std::fs::metadata(paths::io(&path))?.is_dir() {
            return Ok(Target { folder: PathKey(path), select: None });
        }
        let folder = path.parent().ok_or_else(|| Error::from(Code::InvalidPath))?;
        Ok(Target { folder: PathKey(folder.into()), select: Some(PathKey(path)) })
    })
    .await
}

#[tauri::command]
async fn open_file(app: State<'_, Shared>, path: PathKey) -> Result<()> {
    pool(app, move |_| {
        std::fs::symlink_metadata(paths::io(&path.0))?;
        platform::open_default(&path.0)
    })
    .await
}

#[tauri::command]
async fn list_open(
    app: State<'_, Shared>,
    path: PathKey,
    sort: SortBy,
    desc: bool,
    scan: Option<u64>,
) -> Result<Opened> {
    pool(app, move |app| {
        let hidden = lock(&app.settings).show_hidden;
        let scan = app.scan_if(scan);
        let listing = Listing::open(&path.0, hidden, sort, desc, scan.as_deref())?;
        let opened = Opened { listing: app.id(), total: listing.len() };
        lock(&app.listings).insert(opened.listing, Arc::new(listing));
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
) -> Result<Vec<Row>> {
    pool(app, move |app| Ok(app.listing(listing)?.page(offset, limit, app.scan_if(scan).as_deref()))).await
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
        lock(&app.listings).remove(&listing);
        Ok(())
    })
    .await
}

#[tauri::command]
async fn scan_start(app: State<'_, Shared>, path: PathKey) -> Result<Summary> {
    pool(app, move |app| {
        let scan = Scan::create(app.id(), path.0)?;
        lock(&app.scans).insert(scan.id, Arc::clone(&scan));
        if let Err(e) = scan.spawn() {
            lock(&app.scans).remove(&scan.id);
            return Err(e.into());
        }
        Ok(scan.summary())
    })
    .await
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
        let removed = lock(&app.scans).remove(&scan);
        if let Some(scan) = removed {
            scan.cancel();
        }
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
async fn scan_issues(app: State<'_, Shared>, scan: u64, offset: usize, limit: usize) -> Result<Vec<IssueRow>> {
    pool(app, move |app| Ok(app.scan(scan)?.issues(offset, limit))).await
}

#[tauri::command]
async fn scan_presence(app: State<'_, Shared>, scan: u64, node: NodeId) -> Result<Presence> {
    pool(app, move |app| app.scan(scan)?.presence(node)).await
}

#[tauri::command]
async fn create_folder(app: State<'_, Shared>, parent: PathKey, name: String) -> Result<Report> {
    pool(app, move |app| Ok(app.finished(ops::create_folder(&parent.0, &name)?))).await
}

#[tauri::command]
async fn rename(app: State<'_, Shared>, path: PathKey, name: String) -> Result<Report> {
    pool(app, move |app| Ok(app.finished(ops::rename(&path.0, &name)?))).await
}

#[tauri::command]
async fn plan_paste(
    app: State<'_, Shared>,
    sources: Vec<PathKey>,
    dest: PathKey,
    mode: Mode,
) -> Result<Planned<PastePlan>> {
    pool(app, move |app| {
        let plan = ops::plan_paste(&sources, &dest.0, mode)?;
        let token = app.id();
        lock(&app.plans).insert(token, Plan::Paste(plan.clone()));
        Ok(Planned { token, plan })
    })
    .await
}

#[tauri::command]
async fn plan_trash(app: State<'_, Shared>, targets: Vec<PathKey>) -> Result<Planned<TrashPlan>> {
    pool(app, move |app| {
        let plan = ops::plan_trash(&targets);
        let token = app.id();
        lock(&app.plans).insert(token, Plan::Trash(plan.clone()));
        Ok(Planned { token, plan })
    })
    .await
}

/// Runs exactly the plan the user was shown. A token works once.
#[tauri::command]
async fn run_plan(app: State<'_, Shared>, token: u64, on_conflict: OnConflict) -> Result<Report> {
    pool(app, move |app| {
        let plan = lock(&app.plans).remove(&token);
        let report = match plan.ok_or_else(|| Error::from(Code::Expired))? {
            Plan::Paste(plan) => ops::run_paste(plan, on_conflict),
            Plan::Trash(plan) => ops::run_trash(plan),
        };
        Ok(app.finished(report))
    })
    .await
}

#[tauri::command]
async fn discard_plan(app: State<'_, Shared>, token: u64) -> Result<()> {
    pool(app, move |app| {
        lock(&app.plans).remove(&token);
        Ok(())
    })
    .await
}

#[tauri::command]
async fn ai_models(app: State<'_, Shared>, endpoint: String) -> Result<Vec<String>> {
    pool(app, move |_| ai::models(&endpoint)).await
}

#[tauri::command]
async fn ai_ask(
    app: State<'_, Shared>,
    scan: u64,
    node: NodeId,
    question: String,
    korean: bool,
) -> Result<Answer> {
    pool(app, move |app| {
        let settings = lock(&app.settings).ai.clone();
        let now_ms = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64);
        let scan = app.scan(scan)?;
        ai::ask(&scan, node, &ai::Request { settings: &settings, question: &question, korean, now_ms })
    })
    .await
}

fn main() {
    tauri::Builder::default()
        .setup(|app| {
            let settings_file = app.path().app_config_dir()?.join("settings.json");
            app.manage(Arc::new(App {
                settings: Mutex::new(Settings::load(&settings_file)),
                settings_file,
                scans: Mutex::default(),
                listings: Mutex::default(),
                plans: Mutex::default(),
                next: AtomicU64::new(1),
            }));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            boot,
            drives,
            save_settings,
            places,
            resolve,
            open_file,
            list_open,
            list_page,
            list_paths,
            list_find,
            list_type_ahead,
            list_close,
            scan_start,
            scan_cancel,
            scan_release,
            scan_summary,
            scan_children,
            scan_chart,
            scan_node,
            scan_locate,
            scan_issues,
            scan_presence,
            create_folder,
            rename,
            plan_paste,
            plan_trash,
            run_plan,
            discard_plan,
            ai_models,
            ai_ask,
        ])
        .run(tauri::generate_context!())
        .expect("failed to start Folderai");
}
