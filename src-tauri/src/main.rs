#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! Command boundary between the UI and the core. Every command runs on the
//! blocking pool, so slow disks or a slow model never stall the window.

mod shell_host;

use folderai_core::ai::{self, Answer};
use folderai_core::history::{self, Available, History, Preview};
use folderai_core::icon::{self, Icon};
use folderai_core::listing::{Listing, Row, SortBy};
use folderai_core::ops::{self, Mode, OnConflict, PastePlan, Report, TrashPlan};
use folderai_core::platform::{self, Accent, Drive};
use folderai_core::progress::{Progress, Status};
use folderai_core::scan::{Chart, IssueRow, Located, NodeId, Page, Presence, Scan, Summary};
use folderai_core::settings::Settings;
use folderai_core::shell_menu::Target as MenuTarget;
use folderai_core::transfer::{self, Clip, DropZone, Dropped, Labels, Staging};
use folderai_core::watch::Watcher;
use folderai_core::{lock, paths, Code, Error, PathKey, Result};
use serde::Serialize;
use serde_json::Value;
use shell_host::{At, ShellHost};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::http::{header, HeaderValue, Request, Response, StatusCode};
use tauri::{AppHandle, Emitter, Manager, RunEvent, State, WebviewWindow};

enum Plan {
    /// Keeps the saved contents that the plan copies.
    Paste(PastePlan, Vec<Arc<Staging>>),
    Trash(TrashPlan),
}

struct App {
    settings_file: PathBuf,
    settings: Mutex<Settings>,
    scans: Mutex<HashMap<u64, Arc<Scan>>>,
    listings: Mutex<HashMap<u64, Arc<Listing>>>,
    plans: Mutex<HashMap<u64, Plan>>,
    /// Running operations, by the id they were started with.
    jobs: Mutex<HashMap<u64, Arc<Progress>>>,
    history: Mutex<History>,
    shell: ShellHost,
    drops: Arc<DropZone>,
    watcher: Watcher,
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

    fn recorded(&self, kind: history::Kind, mut report: Report) -> Report {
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

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Boot {
    settings: Settings,
    drives: Vec<Drive>,
    korean_system: Option<bool>,
    home: PathKey,
    accent: Option<Accent>,
}

#[derive(Serialize)]
struct Crumb {
    name: String,
    path: PathKey,
    known: Option<&'static str>,
}

#[derive(Serialize)]
struct Place {
    path: PathKey,
    display: String,
    name: String,
    parent: Option<PathKey>,
    crumbs: Vec<Crumb>,
    known: Option<&'static str>,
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
            let folders = platform::known_folders().into_iter().map(|(_, path)| path);
            settings.favorites = Some(folders.filter(|p| paths::io(p).is_dir()).map(PathKey).collect());
            // Not fatal: the folders are offered again next time.
            let _ = settings.save(&app.settings_file);
            *lock(&app.settings) = settings.clone();
        }
        let drives = platform::drives();
        let home = platform::home().map(PathKey).or_else(|| drives.first().map(|d| d.path.clone()));
        let home = home.ok_or_else(|| Error::from(Code::NotFound))?;
        let (korean_system, accent) = (platform::is_korean_system(), platform::accent());
        Ok(Boot { settings, drives, korean_system, home, accent })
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
    pool(app, move |_| {
        let folders = platform::known_folders();
        Ok(paths.iter().map(|p| place(&p.0, &folders)).collect())
    })
    .await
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
    pool(app, move |app| Ok(app.recorded(history::Kind::Create, ops::create_folder(&parent.0, &name)?))).await
}

#[tauri::command]
async fn rename(app: State<'_, Shared>, path: PathKey, name: String) -> Result<Report> {
    pool(app, move |app| Ok(app.recorded(history::Kind::Rename, ops::rename(&path.0, &name)?))).await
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
        let plan = plan.ok_or_else(|| Error::from(Code::Expired))?;
        let (kind, report) = app.job(token, |progress| match plan {
            Plan::Paste(plan, _staged) => {
                let kind = if plan.mode == Mode::Copy { history::Kind::Copy } else { history::Kind::Move };
                (kind, ops::run_paste(plan, on_conflict, progress))
            }
            Plan::Trash(plan) => (history::Kind::Trash, ops::run_trash(plan, progress)),
        });
        Ok(app.recorded(kind, report))
    })
    .await
}

/// Nothing once the operation has ended.
#[tauri::command]
async fn job_status(app: State<'_, Shared>, job: u64) -> Result<Option<Status>> {
    pool(app, move |app| Ok(lock(&app.jobs).get(&job).map(|progress| progress.status()))).await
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
        lock(&app.history).put(redo, outcome, || app.id());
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

/// Lasts until the user drops the files.
#[tauri::command]
async fn drag_start(app: State<'_, Shared>, window: WebviewWindow, paths: Vec<PathKey>) -> Result<()> {
    pool(app, move |app| {
        let items = transfer::Items::find(&paths)?;
        let drops = app.drops.drops();
        let (done, result) = std::sync::mpsc::channel();
        let handle = handle(&window);
        // Not from a WebView2 callback, where dragging would block the page.
        let drag = move || drop(done.send(transfer::drag(handle, &items)));
        window.run_on_main_thread(drag).map_err(|e| Error::new(Code::Io, e.to_string()))?;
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
    folder: Option<PathKey>,
    name: String,
    labels: Labels,
) -> Result<()> {
    pool(app, move |app| {
        app.drops.hover(session, answer, folder.map(|f| (f.0, name)), labels);
        Ok(())
    })
    .await
}

#[tauri::command]
async fn drag_take(app: State<'_, Shared>, session: u64, dest: PathKey) -> Result<Option<Dropped>> {
    pool(app, move |app| app.drops.take(session, &dest.0)).await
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

/// Reports later changes directly inside these folders as `changed` events.
#[tauri::command]
async fn watch(app: State<'_, Shared>, folders: Vec<PathKey>) -> Result<()> {
    pool(app, move |app| {
        app.watcher.set(folders.into_iter().map(|f| f.0).collect());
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
    ask_shell(app, window, target, Some(at)).await
}

#[tauri::command]
async fn properties(
    app: State<'_, Shared>,
    window: WebviewWindow,
    target: MenuTarget,
) -> std::result::Result<Value, Value> {
    ask_shell(app, window, target, None).await
}

async fn ask_shell(
    app: State<'_, Shared>,
    window: WebviewWindow,
    target: MenuTarget,
    menu: Option<At>,
) -> std::result::Result<Value, Value> {
    let answer = pool(app, move |app| Ok(app.shell.ask(app.id(), handle(&window), target, menu))).await;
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
async fn clipboard_clear(app: State<'_, Shared>, window: WebviewWindow, moved: Vec<PathKey>) -> Result<()> {
    pool(app, move |_| transfer::clear_clipboard(handle(&window), &moved)).await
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

#[cfg(windows)]
fn handle(window: &WebviewWindow) -> isize {
    window.hwnd().map_or(0, |h| h.0 as isize)
}

#[cfg(not(windows))]
fn handle(_: &WebviewWindow) -> isize {
    0
}

/// Tauri's own drop handler cannot tell a move from a copy, so this replaces
/// it. It must stay enabled: that also turns off the browser's handling.
fn receive_drops(app: &AppHandle, drops: &Arc<DropZone>) {
    let Some(window) = app.get_webview_window("main") else { return };
    let page = window.clone();
    transfer::attach(handle(&window), Arc::clone(drops), move |event| {
        if matches!(event, transfer::Event::Drop { .. }) {
            // The user may have to confirm something.
            let _ = page.set_focus();
        }
        let _ = page.emit("drag", event);
    });
}

fn icon_response(request: &Request<Vec<u8>>) -> Response<Vec<u8>> {
    let image = request.uri().query().and_then(Icon::from_query).and_then(|(icon, size)| {
        let cache = if icon.is_generic() { "max-age=86400" } else { "max-age=60" };
        Some((icon::load(&icon, size)?, cache))
    });
    let mut response = Response::new(Vec::new());
    match image {
        Some((bmp, cache)) => {
            let headers = response.headers_mut();
            headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("image/bmp"));
            headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
            *response.body_mut() = bmp.to_vec();
        }
        None => *response.status_mut() = StatusCode::NOT_FOUND,
    }
    response
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some(shell_host::FLAG) {
        return shell_host::serve();
    }
    tauri::Builder::default()
        .register_asynchronous_uri_scheme_protocol("icon", |_, request, responder| {
            tauri::async_runtime::spawn_blocking(move || responder.respond(icon_response(&request)));
        })
        .setup(|app| {
            let settings_file = app.path().app_config_dir()?.join("settings.json");
            std::thread::spawn(|| transfer::sweep(&std::env::temp_dir()));
            let drops = Arc::new(DropZone::default());
            receive_drops(app.handle(), &drops);
            let page = app.handle().clone();
            let watcher = Watcher::new(move |folders| {
                let folders: Vec<_> = folders.into_iter().map(PathKey).collect();
                let _ = page.emit("changed", folders);
            });
            app.manage(Arc::new(App {
                settings: Mutex::new(Settings::load(&settings_file)),
                settings_file,
                scans: Mutex::default(),
                listings: Mutex::default(),
                plans: Mutex::default(),
                jobs: Mutex::default(),
                history: Mutex::default(),
                shell: ShellHost::default(),
                drops,
                watcher,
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
            create_shortcuts,
            plan_paste,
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
            drag_release,
            watch,
            shell_menu,
            properties,
            clipboard_read,
            clipboard_write,
            clipboard_clear,
            ai_models,
            ai_ask,
        ])
        .build(tauri::generate_context!())
        .expect("failed to start Folderai")
        .run(|app, event| {
            if let RunEvent::Exit = event {
                // A plan that is still running keeps its files.
                let app = app.state::<Shared>();
                lock(&app.plans).clear();
                app.drops.release_all();
            }
        });
}
