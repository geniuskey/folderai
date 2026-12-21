//! Agents outside the app, such as Claude Code, reach FolderAI through
//! `folderai.exe --mcp`. That process speaks MCP over stdio and passes each
//! tool call over a named pipe to the running app, which answers from its
//! live index and caches. Only the user who runs the app can open the pipe,
//! it exists only while the user has turned this on, and each change goes
//! through the same operations, checks and undo history as the user's own.

use crate::{index_rules, now_ms, package, start_search, tray, App, Shared};
use folderai_core::history::{self, Change};
use folderai_core::listing::{Listing, Row, SizeCell, SortBy};
use folderai_core::mcp::{self, Answer, Ask, Call, Reach, Sort, TOOLS};
use folderai_core::nlsearch::Day;
use folderai_core::ops::{self, Mode, OnConflict, Report};
use folderai_core::progress::Progress;
use folderai_core::scan::{Kind, Scan, Status};
use folderai_core::search::Allow;
use folderai_core::settings::Settings;
use folderai_core::{details, diagnose, index, lock, paths, preview, scan_live, semantic, trend, Error, PathKey};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager, State as Managed};

pub const FLAG: &str = "--mcp";

/// Calls the user can look back on.
const MAX_ACTIVITY: usize = 50;
/// Analyses kept for agents, so that asking again goes on with them.
const MAX_SCANS: usize = 3;
/// A search over every drive without the index can take long; what was found by then is returned.
const SEARCH_WAIT: Duration = Duration::from_secs(15);
const NOT_RUNNING: &str = "FolderAI is not running, or \"External agents (MCP)\" is off in its settings. Start FolderAI \
and turn it on in Settings > AI > External agents (MCP).";

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Activity {
    at: i64,
    tool: String,
    args: String,
    ok: bool,
    /// What went wrong.
    error: Option<String>,
}

#[derive(Default)]
struct Listening {
    /// What the settings say.
    wanted: bool,
    /// A thread waits for agents on the pipe.
    running: bool,
}

pub struct State {
    listening: Mutex<Listening>,
    activity: Mutex<VecDeque<Activity>>,
    /// Analyses started for agents, by id, oldest first.
    scans: Mutex<VecDeque<u64>>,
    /// The app's settings and data, which agents never reach.
    own: Vec<PathBuf>,
}

impl State {
    pub fn new(own: Vec<PathBuf>) -> Self {
        Self { listening: Mutex::default(), activity: Mutex::default(), scans: Mutex::default(), own }
    }
}

/// Opens the pipe when agents are let in, and closes it when they no longer are.
pub fn sync(app: &App, on: bool) {
    let mut listening = lock(&app.mcp.listening);
    listening.wanted = on;
    if on && !listening.running {
        listening.running = true;
        let handle = app.handle.clone();
        std::thread::spawn(move || pipe::accept(&handle));
    } else if !on && listening.running {
        // Wakes the thread that waits for an agent, so that it sees it must stop.
        let _ = pipe::open(&pipe::name());
    }
}

/// Called by the waiting thread with each agent that comes. True once it must stop.
fn stopping(handle: &AppHandle) -> bool {
    let app = handle.state::<Shared>();
    let mut listening = lock(&app.mcp.listening);
    if !listening.wanted {
        listening.running = false;
    }
    !listening.wanted
}

/// The tools that the settings offer now.
fn offered(settings: &Settings) -> Vec<&'static str> {
    let on = |name: &str| match name {
        "search_by_meaning" => semantic::enabled(&settings.ai),
        _ => settings.mcp.allow_changes || !mcp::changes(name),
    };
    TOOLS.iter().map(|t| t.name).filter(|n| on(n)).collect()
}

/// What the app answers to one ask from the pipe.
fn answer(handle: &AppHandle, ask: Ask) -> Answer {
    let app = handle.state::<Shared>();
    let settings = lock(&app.settings).clone();
    if !settings.mcp.enabled {
        return Err(NOT_RUNNING.into());
    }
    let (name, arguments) = match ask {
        Ask::Tools => return Ok(json!(offered(&settings))),
        Ask::Call { name, arguments } => (name, arguments),
    };
    let result = Call::parse(&name, &arguments).and_then(|call| {
        if mcp::changes(&name) && !settings.mcp.allow_changes {
            return Err("The user has not let agents change files. They can allow it in FolderAI: Settings > AI > External agents (MCP).".into());
        }
        let own = app.mcp.own.clone();
        let reach = Arc::new(Reach::new(index::fixed_drives(), index_rules(&settings), own));
        run(&app, &settings, &reach, call)
    });
    let activity = Activity { at: now_ms(), tool: name, args: mcp::brief(&arguments), ok: result.is_ok(), error: result.as_ref().err().cloned() };
    {
        let mut log = lock(&app.mcp.activity);
        log.push_front(activity);
        log.truncate(MAX_ACTIVITY);
    }
    let _ = handle.emit("mcp-activity", ());
    result
}

fn said(e: Error) -> String {
    if e.detail.is_empty() { format!("{:?}", e.code) } else { e.to_string() }
}

/// A path as text, whatever it holds.
fn at(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn kind(kind: Kind) -> &'static str {
    match kind {
        Kind::Dir => "folder",
        Kind::File => "file",
        Kind::Link => "link",
    }
}

fn row(row: &Row) -> Value {
    let mut item = json!({ "path": at(&row.path.0), "name": row.name, "kind": kind(row.kind) });
    if let (Kind::File, SizeCell::Known { bytes }) = (row.kind, &row.size) {
        item["size"] = json!(bytes);
    }
    if let Some(ms) = row.modified {
        item["modified"] = json!(mcp::time(ms));
    }
    item
}

/// An item as the disk has it now, or nothing if it is gone.
fn item(path: &Path) -> Option<Value> {
    let meta = std::fs::symlink_metadata(paths::io(path)).ok()?;
    let kind = if meta.file_type().is_symlink() { Kind::Link } else if meta.is_dir() { Kind::Dir } else { Kind::File };
    let mut item = json!({ "path": at(path), "name": paths::display_name(path), "kind": self::kind(kind) });
    if kind == Kind::File {
        item["size"] = json!(meta.len());
    }
    if let Some(ms) = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()) {
        item["modified"] = json!(mcp::time(ms.as_millis() as i64));
    }
    Some(item)
}

/// One page of `paths`, as items.
fn page(all: Vec<PathBuf>, offset: usize, limit: usize) -> Value {
    let shown: Vec<&PathBuf> = all.iter().skip(offset).take(limit).collect();
    let items: Vec<Value> = shown.iter().filter_map(|p| item(p)).collect();
    json!({ "total": all.len(), "items": items, "nextCursor": mcp::next_cursor(offset, shown.len(), all.len()) })
}

fn keys(paths: &[String], reach: &Reach) -> std::result::Result<Vec<PathKey>, String> {
    paths.iter().map(|p| reach.path(p).map(PathKey)).collect()
}

/// Waits until `done`, or `wait` has passed. False if it had not finished.
fn wait_for(wait: Duration, done: impl Fn() -> bool) -> bool {
    let until = Instant::now() + wait;
    while !done() {
        if Instant::now() >= until {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    true
}

fn run(app: &App, settings: &Settings, reach: &Arc<Reach>, call: Call) -> Answer {
    match call {
        Call::Search { query, scope, sort, limit, offset } => {
            let roots = match scope {
                Some(scope) => vec![reach.path(&scope)?],
                None => reach.drives(),
            };
            let roots: Vec<PathKey> = roots.into_iter().map(PathKey).collect();
            let options = mcp::search_options(settings, &query)?;
            // Left out while searching, so that not even their number shows.
            let within = Arc::clone(reach);
            let allow: Allow = Arc::new(move |path| within.allows(path));
            let search = start_search(app, &roots, &query, options, Some(allow)).map_err(said)?;
            let complete = wait_for(SEARCH_WAIT, || !search.summary().running) && !search.summary().truncated;
            search.cancel();
            let (by, desc) = match sort {
                Sort::Name => (SortBy::Name, false),
                Sort::Modified => (SortBy::Modified, true),
                Sort::Size => (SortBy::Size, true),
            };
            let listing = search.listing(by, desc);
            let rows = listing.page(offset, limit, None);
            let items: Vec<Value> = rows.iter().filter(|r| reach.allows(&r.path.0)).map(row).collect();
            let next = mcp::next_cursor(offset, rows.len(), listing.len());
            Ok(json!({ "found": listing.len(), "complete": complete, "items": items, "nextCursor": next }))
        }
        Call::Meaning { query, scope, limit } => {
            if !semantic::enabled(&settings.ai) {
                return Err("Search by meaning is off. The user can turn it on in FolderAI: Settings > AI.".into());
            }
            let within: Vec<PathBuf> = scope.map(|s| reach.path(&s)).transpose()?.into_iter().collect();
            let found = app.semantic.find(&settings.ai, &query, &within, limit).map_err(said)?;
            let items: Vec<Value> = found
                .into_iter()
                .filter(|f| reach.allows(&f.path.0))
                .filter_map(|f| {
                    let mut item = item(&f.path.0)?;
                    item["score"] = json!((f.score * 1000.0).round() / 1000.0);
                    if settings.mcp.send_contents {
                        item["passage"] = json!(f.snippet);
                    }
                    Some(item)
                })
                .collect();
            Ok(json!({ "items": items }))
        }
        Call::FolderSize { path, limit, wait } => folder_size(app, reach, &path, limit, wait),
        Call::ListFolder { path, limit, offset } => {
            let dir = reach.path(&path)?;
            let listing = Listing::open(&dir, settings.shown(), SortBy::Name, false, None).map_err(said)?;
            let rows = listing.page(offset, limit, None);
            let items: Vec<Value> = rows.iter().filter(|r| reach.allows(&r.path.0)).map(row).collect();
            let next = mcp::next_cursor(offset, rows.len(), listing.len());
            Ok(json!({ "path": at(&dir), "total": listing.len(), "items": items, "nextCursor": next }))
        }
        Call::FileInfo { path, contents, max_chars } => {
            let path = reach.path(&path)?;
            let info = details::item_info(&path).map_err(said)?;
            let mut about = item(&path).ok_or("The item is gone.")?;
            for (name, ms) in [("created", info.created), ("accessed", info.accessed)] {
                if let Some(ms) = ms {
                    about[name] = json!(mcp::time(ms));
                }
            }
            about["attributes"] = json!(info.attributes);
            if let Some(target) = info.target.filter(|t| reach.allows(&t.0)) {
                about["target"] = json!(at(&target.0));
            }
            let marks = lock(&app.tags).marks(std::slice::from_ref(&path)).pop().unwrap_or_default();
            about["tags"] = json!(marks.tags);
            if let Some(memo) = marks.memo {
                about["memo"] = json!(memo);
            }
            if contents {
                about["contents"] = text(settings, &path, max_chars);
            }
            Ok(about)
        }
        Call::Tags { tag: None, .. } => {
            let tags = lock(&app.tags).list(now_ms());
            let tags: Vec<Value> = tags.iter().map(|t| json!({ "name": t.tag.name, "color": t.tag.color, "count": t.count })).collect();
            Ok(json!({ "tags": tags }))
        }
        Call::Tags { tag: Some(tag), limit, offset } => {
            let tagged = lock(&app.tags).tagged(&tag, now_ms());
            Ok(page(tagged.into_iter().filter(|p| reach.allows(p)).collect(), offset, limit))
        }
        Call::Recent { limit, offset } => {
            let own = lock(&app.recent).items();
            let recent = folderai_core::recent::items(&own);
            Ok(page(recent.into_iter().filter(|p| reach.allows(p)).collect(), offset, limit))
        }
        Call::SizeChanges { folder, days, limit } => {
            if !settings.size_records {
                return Err("Daily size records are off. The user can turn them on in FolderAI: Settings > Search.".into());
            }
            let folders = match folder {
                Some(folder) => vec![reach.path(&folder)?],
                None => app.index.ready().into_iter().filter(|d| reach.allows(d)).collect(),
            };
            let since = Day::local_of_ms(now_ms() - days * 86_400_000);
            let changes: Vec<Value> = folders.iter().map(|f| size_changes(app, reach, f, since, limit)).collect();
            Ok(json!({ "since": since.to_string(), "folders": changes }))
        }
        Call::Diagnose { drive, wait } => diagnose_drive(app, reach, &drive, wait),
        Call::Move { paths, destination } => {
            let (sources, dest) = reach.moving(&paths, &destination)?;
            let sources: Vec<PathKey> = sources.into_iter().map(PathKey).collect();
            let plan = ops::plan_paste(&sources, &dest, Mode::Move).map_err(said)?;
            let report = app.job(app.id(), |progress| ops::run_paste(plan, OnConflict::Skip, progress));
            changed(app, "move", history::Kind::Move, report)
        }
        Call::Rename { path, name } => {
            let path = reach.renaming(&path, &name)?;
            let report = ops::rename(&path, &name).map_err(said)?;
            changed(app, "rename", history::Kind::Rename, report)
        }
        Call::CreateFolder { parent, name } => {
            let parent = reach.creating(&parent, &name)?;
            let report = ops::create_folder(&parent, &name).map_err(said)?;
            changed(app, "create_folder", history::Kind::Create, report)
        }
        Call::Tag { paths, tag, on } => {
            let items = keys(&paths, reach)?;
            lock(&app.tags).assign(&items, &tag, on).map_err(said)?;
            tell(app, if on { "add_tag" } else { "remove_tag" }, items.len());
            Ok(json!({ "done": items.len(), "note": "Tags are kept by FolderAI, not in the files, and are not in the undo history." }))
        }
        Call::Recycle { paths } => {
            let items = paths.iter().map(|p| reach.item(p).map(PathKey)).collect::<std::result::Result<Vec<_>, _>>()?;
            let plan = ops::plan_trash(&items);
            let report = app.job(app.id(), |progress| ops::run_trash(plan, progress));
            changed(app, "recycle", history::Kind::Trash, report)
        }
    }
}

/// The start of a text file, if the user lets agents read contents.
fn text(settings: &Settings, path: &Path, max_chars: usize) -> Value {
    if !settings.mcp.send_contents {
        return json!({ "shared": false, "note": "The user has not let agents read file contents. They can allow it in FolderAI: Settings > AI > External agents (MCP)." });
    }
    match preview::text(path, false) {
        Ok(text) if text.binary => json!({ "shared": false, "note": "It does not look like text." }),
        Ok(text) => {
            let (start, clipped) = mcp::clip(&text.text, max_chars);
            json!({ "shared": true, "text": start, "truncated": clipped || text.truncated })
        }
        Err(e) => json!({ "shared": false, "note": said(e) }),
    }
}

/// An analysis that holds `path`: one already open, or a new one kept for later calls.
fn analysis(app: &App, path: &Path) -> folderai_core::Result<Arc<Scan>> {
    let open = lock(&app.scans).values().find(|s| s.status() != Status::Cancelled && s.locate(path).is_some()).cloned();
    if let Some(scan) = open {
        return Ok(scan);
    }
    let scan = scan_live::start(&app.scan_cache, app.id(), path.to_path_buf())?;
    lock(&app.scans).insert(scan.id, Arc::clone(&scan));
    let mut kept = lock(&app.mcp.scans);
    kept.push_back(scan.id);
    while kept.len() > MAX_SCANS {
        if let Some(old) = kept.pop_front() {
            app.close(old);
        }
    }
    Ok(scan)
}

fn folder_size(app: &App, reach: &Reach, path: &str, limit: usize, wait: Duration) -> Answer {
    let path = reach.path(path)?;
    if !std::fs::metadata(paths::io(&path)).is_ok_and(|m| m.is_dir()) {
        return Err(format!("Not a folder: {}", path.display()));
    }
    let scan = analysis(app, &path).map_err(said)?;
    let done = wait_for(wait, || scan.status() != Status::Running);
    let node = scan.locate(&path).ok_or("The folder is gone.")?;
    let total = scan.node(node).map_err(said)?.view;
    let page = scan.children(node, 0, limit).map_err(said)?;
    let items: Vec<Value> = page
        .rows
        .iter()
        .map(|n| (path.join(&n.name), n))
        .filter(|(p, _)| reach.allows(p))
        .map(|(p, n)| json!({ "path": at(&p), "kind": kind(n.kind), "size": n.size, "files": n.files, "share": (n.share * 1000.0).round() / 1000.0 }))
        .collect();
    let complete = done && total.coverage == folderai_core::scan::Coverage::Complete;
    let mut answer = json!({ "path": at(&path), "size": total.size, "files": total.files, "complete": complete, "items": items });
    if !done {
        answer["note"] = json!("Still measuring: these totals are partial. Ask again in a while for complete ones.");
    } else if !complete {
        answer["note"] = json!("Some items could not be read or were skipped, such as links, so the totals are partial.");
    }
    Ok(answer)
}

fn size_changes(app: &App, reach: &Reach, folder: &Path, since: Day, limit: usize) -> Value {
    let points = app.trend.store().series(folder, since);
    let (Some(first), Some(last)) = (points.first(), points.last()) else {
        return json!({ "folder": at(folder), "note": "No daily size records hold this folder yet." });
    };
    let grew: Vec<Value> = trend::deltas(&points)
        .into_iter()
        .filter(|d| d.change() != 0 && reach.allows(&folder.join(&d.name)))
        .take(limit)
        .map(|d| json!({ "path": at(&folder.join(&d.name)), "before": d.then, "now": d.now, "change": d.change() as i64, "gone": d.gone }))
        .collect();
    json!({
        "folder": at(folder),
        "from": first.day.to_string(),
        "to": last.day.to_string(),
        "before": first.size,
        "now": last.size,
        "change": last.size as i64 - first.size as i64,
        "free": last.free,
        "changes": grew,
    })
}

fn diagnose_drive(app: &App, reach: &Reach, drive: &str, wait: Duration) -> Answer {
    let root = reach.path(drive)?;
    if root.parent().is_some() {
        return Err(format!("Not a drive, such as C:\\: {drive}"));
    }
    let progress = Arc::new(Progress::default());
    let (finished, waiting) = mpsc::channel::<()>();
    let watch = Arc::clone(&progress);
    std::thread::spawn(move || {
        if waiting.recv_timeout(wait) == Err(mpsc::RecvTimeoutError::Timeout) {
            watch.cancel();
        }
    });
    let places = diagnose::Places::current();
    let report = diagnose::run(&root, &places, &app.scan_cache, app.trend.store(), now_ms(), &progress);
    drop(finished);
    let report = report.map_err(|e| match e.code {
        folderai_core::Code::Cancelled => format!("The diagnosis took longer than {} seconds. Ask again with a longer wait_seconds.", wait.as_secs()),
        _ => said(e),
    })?;
    let parts = |parts: &[diagnose::Part], most: usize| -> Vec<Value> {
        parts.iter().filter(|p| reach.allows(&p.path.0)).take(most).map(|p| json!({ "path": at(&p.path.0), "size": p.size })).collect()
    };
    let findings: Vec<Value> = report
        .findings
        .iter()
        .take(20)
        .map(|f| {
            json!({
                "what": f.what, "label": f.label, "size": f.size, "safety": f.safety, "partial": f.partial,
                "command": f.command, "needsAdmin": f.admin, "windowsTool": f.tool, "parts": parts(&f.parts, 3),
            })
        })
        .collect();
    let grown: Vec<Value> = report.grown.iter().filter(|g| reach.allows(&g.path)).take(10).map(|g| json!({ "path": at(&g.path), "size": g.size, "grew": g.grew })).collect();
    Ok(json!({
        "drive": at(&root),
        "total": report.total,
        "free": report.free,
        "findings": findings,
        "largest": parts(&report.largest, 10),
        "largestMeasured": report.largest_ms.map(mcp::time),
        "grownSince": report.grown_since,
        "grown": grown,
        "safety": "safe: nothing needs it; regenerated: its app makes it again; system: only Windows' own tools should clear it; wanted: probably kept on purpose.",
    }))
}

/// Keeps a change in the undo history and lets the user know.
fn changed(app: &App, tool: &str, kind: history::Kind, report: Report) -> Answer {
    for change in report.chains.iter().flatten() {
        if let Change::Moved { from, to, .. } = change {
            lock(&app.searches).values().for_each(|search| search.rebase(from, to));
        }
    }
    let report = app.recorded(kind, report);
    if report.done > 0 {
        tell(app, tool, report.done);
    }
    let failures: Vec<Value> = report.failures.iter().map(|f| json!({ "path": f.path, "error": said(f.error.clone()) })).collect();
    let created: Vec<String> = report.created.iter().map(|p| at(&p.0)).collect();
    Ok(json!({ "done": report.done, "skipped": report.skipped, "failures": failures, "created": created, "undo": "The user can undo this in FolderAI with Ctrl+Z." }))
}

#[derive(Clone, Serialize)]
struct Changed<'a> {
    tool: &'a str,
    count: usize,
}

/// Every window shows what happened. With none open, Windows tells.
fn tell(app: &App, tool: &str, count: usize) {
    use tauri_plugin_notification::NotificationExt;
    let handle = &app.handle;
    let _ = handle.emit("mcp-changed", Changed { tool, count });
    if !handle.webview_windows().is_empty() {
        return;
    }
    let korean = tray::korean(&lock(&app.settings));
    let body = match (korean, tool) {
        (true, "move") => format!("외부 에이전트가 항목 {count}개를 옮겼습니다."),
        (true, "rename") => "외부 에이전트가 항목의 이름을 바꿨습니다.".into(),
        (true, "create_folder") => "외부 에이전트가 새 폴더를 만들었습니다.".into(),
        (true, "recycle") => format!("외부 에이전트가 항목 {count}개를 휴지통으로 보냈습니다."),
        (true, _) => format!("외부 에이전트가 항목 {count}개의 태그를 바꿨습니다."),
        (false, "move") => format!("An external agent moved {count} items."),
        (false, "rename") => "An external agent renamed an item.".into(),
        (false, "create_folder") => "An external agent made a new folder.".into(),
        (false, "recycle") => format!("An external agent moved {count} items to the Recycle Bin."),
        (false, _) => format!("An external agent changed the tags of {count} items."),
    };
    let _ = handle.notification().builder().title("FolderAI").body(body).show();
}

/// The last calls of agents, newest first.
#[tauri::command]
pub async fn mcp_activity(app: Managed<'_, Shared>) -> folderai_core::Result<Vec<Activity>> {
    Ok(lock(&app.mcp.activity).iter().cloned().collect())
}

/// The program that agents start, for the commands the settings copy.
#[tauri::command]
pub fn mcp_exe() -> folderai_core::Result<PathBuf> {
    Ok(exe()?)
}

/// The Store edition is started through its alias, as its own folder cannot be run from outside.
fn exe() -> std::io::Result<PathBuf> {
    match std::env::var_os("LOCALAPPDATA") {
        Some(local) if package::is_packaged() => Ok(PathBuf::from(local).join(r"Microsoft\WindowsApps\folderai.exe")),
        _ => std::env::current_exe(),
    }
}

/// The stdio end: answers the client, and asks the app for each tool call.
pub fn relay() {
    use std::io::{BufRead, Write};
    let mut link = Link::default();
    let mut out = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let Some(answer) = mcp::reply(&line, env!("CARGO_PKG_VERSION"), &mut |ask| link.ask(&ask)) else { continue };
        if writeln!(out, "{answer}").and_then(|()| out.flush()).is_err() {
            break;
        }
    }
}

/// The relay's connection to the app, made when first needed.
#[derive(Default)]
struct Link {
    pipe: Option<pipe::Connection>,
    /// The app was started once already, so it is not started again.
    started: bool,
}

/// How long the app may take to start and open its pipe.
const START_WAIT: Duration = Duration::from_secs(15);

impl Link {
    fn ask(&mut self, ask: &Ask) -> Answer {
        // A connection that broke, as when the app restarted, is made again once.
        for _ in 0..2 {
            let mut pipe = match self.pipe.take() {
                Some(pipe) => pipe,
                None => self.connect().ok_or(NOT_RUNNING)?,
            };
            if let Some(answer) = pipe.exchange(ask) {
                self.pipe = Some(pipe);
                return answer;
            }
        }
        Err(NOT_RUNNING.into())
    }

    /// Starts the app in the notification area, as at sign-in, if it does not answer.
    fn connect(&mut self) -> Option<pipe::Connection> {
        let name = pipe::name();
        if let Ok(pipe) = pipe::open(&name) {
            return Some(pipe);
        }
        if std::mem::replace(&mut self.started, true) || !start_app() {
            return None;
        }
        let until = Instant::now() + START_WAIT;
        while Instant::now() < until {
            std::thread::sleep(Duration::from_millis(250));
            if let Ok(pipe) = pipe::open(&name) {
                return Some(pipe);
            }
        }
        None
    }
}

fn start_app() -> bool {
    use std::process::{Command, Stdio};
    let Ok(exe) = exe() else { return false };
    let mut command = Command::new(exe);
    command.arg(tray::BACKGROUND).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use windows::Win32::System::Threading::{CREATE_NEW_PROCESS_GROUP, DETACHED_PROCESS};
        // The app outlives this relay, and has no console of its own.
        command.creation_flags((DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP).0);
    }
    command.spawn().is_ok()
}

#[cfg(windows)]
mod pipe {
    use super::{answer, stopping, Answer, Ask};
    use std::fs::File;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle};
    use tauri::AppHandle;
    use windows::core::{HSTRING, PWSTR};
    use windows::Win32::Foundation::{CloseHandle, LocalFree, ERROR_PIPE_CONNECTED, HANDLE, HLOCAL};
    use windows::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows::Win32::Security::{GetTokenInformation, TokenUser, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER};
    use windows::Win32::Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX, SECURITY_IDENTIFICATION};
    use windows::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeServerProcessId, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS,
        PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION};

    /// A line from either end is at most this long; a longer one ends the connection.
    const MAX_LINE: u64 = 4 << 20;

    /// The user's own pipe for this edition of the app.
    pub fn name() -> String {
        let user = user_of(unsafe { GetCurrentProcess() }).unwrap_or_default();
        format!(r"\\.\pipe\folderai-mcp-{}-{user}", crate::identifier())
    }

    /// The SID of the user that runs a process.
    fn user_of(process: HANDLE) -> Option<String> {
        unsafe {
            let mut token = HANDLE::default();
            OpenProcessToken(process, TOKEN_QUERY, &mut token).ok()?;
            let mut len = 0;
            let _ = GetTokenInformation(token, TokenUser, None, 0, &mut len);
            // In u64s, so that the SID's pointer in it is aligned.
            let mut buffer = vec![0u64; (len as usize).div_ceil(8)];
            let read = GetTokenInformation(token, TokenUser, Some(buffer.as_mut_ptr().cast()), len, &mut len);
            let _ = CloseHandle(token);
            read.ok()?;
            let user = &*buffer.as_ptr().cast::<TOKEN_USER>();
            let mut text = PWSTR::null();
            ConvertSidToStringSidW(user.User.Sid, &mut text).ok()?;
            let sid = text.to_string().ok();
            LocalFree(Some(HLOCAL(text.0.cast())));
            sid
        }
    }

    /// Lets only the user who runs the app in, with no access for anyone else.
    struct Security(PSECURITY_DESCRIPTOR);

    impl Security {
        fn new() -> Option<Self> {
            let user = user_of(unsafe { GetCurrentProcess() })?;
            let mut descriptor = PSECURITY_DESCRIPTOR::default();
            let text = HSTRING::from(format!("D:P(A;;GA;;;{user})"));
            unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(&text, SDDL_REVISION_1, &mut descriptor, None) }.ok()?;
            Some(Self(descriptor))
        }

        fn attributes(&self) -> SECURITY_ATTRIBUTES {
            SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: self.0 .0, bInheritHandle: false.into() }
        }
    }

    impl Drop for Security {
        fn drop(&mut self) {
            unsafe { LocalFree(Some(HLOCAL(self.0 .0))) };
        }
    }

    /// A new end of the pipe for the next agent. The first must be the only
    /// one, so that no other program holds the name already.
    fn instance(name: &HSTRING, first: bool, security: &Security) -> Option<File> {
        let open = if first { PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE } else { PIPE_ACCESS_DUPLEX };
        let mode = PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS;
        let attributes = security.attributes();
        let pipe = unsafe { CreateNamedPipeW(name, open, mode, PIPE_UNLIMITED_INSTANCES, 1 << 16, 1 << 16, 0, Some(&attributes)) };
        (!pipe.is_invalid()).then(|| unsafe { File::from_raw_handle(pipe.0) })
    }

    /// Waits for agents until the settings turn them away. One end always
    /// waits, so that the name stays the app's while agents come and go.
    pub fn accept(handle: &AppHandle) {
        let name = HSTRING::from(name());
        let security = Security::new();
        let mut next = security.as_ref().and_then(|s| instance(&name, true, s));
        loop {
            let Some(pipe) = next.take() else {
                // Another program has the name, or the pipe could not be made.
                while !stopping(handle) {
                    std::thread::sleep(std::time::Duration::from_secs(1));
                }
                return;
            };
            let connected = match unsafe { ConnectNamedPipe(HANDLE(pipe.as_raw_handle()), None) } {
                Ok(()) => true,
                Err(e) => e.code() == ERROR_PIPE_CONNECTED.to_hresult(),
            };
            if stopping(handle) {
                return;
            }
            next = security.as_ref().and_then(|s| instance(&name, false, s));
            if connected {
                let handle = handle.clone();
                std::thread::spawn(move || serve(&handle, &pipe));
            }
        }
    }

    /// Answers one agent's asks, one line each, until it goes.
    fn serve(handle: &AppHandle, pipe: &File) {
        let mut reader = BufReader::new(pipe);
        loop {
            let mut line = String::new();
            match (&mut reader).take(MAX_LINE).read_line(&mut line) {
                Ok(n) if n > 0 && line.ends_with('\n') => {}
                _ => return,
            }
            let reply: Answer = match serde_json::from_str::<Ask>(&line) {
                Ok(ask) => answer(handle, ask),
                Err(e) => Err(e.to_string()),
            };
            let Ok(reply) = serde_json::to_string(&reply) else { return };
            if writeln!(&mut &*pipe, "{reply}").is_err() {
                return;
            }
        }
    }

    pub struct Connection {
        reader: BufReader<File>,
        writer: File,
    }

    /// Connects to the app, if it is the user's own: a program of another
    /// user that took the name first must not hear what agents ask.
    pub fn open(name: &str) -> std::io::Result<Connection> {
        let file = std::fs::OpenOptions::new().read(true).write(true).security_qos_flags(SECURITY_IDENTIFICATION.0).open(name)?;
        let mut server = 0;
        unsafe { GetNamedPipeServerProcessId(HANDLE(file.as_raw_handle()), &mut server) }?;
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, server) }?;
        let owner = user_of(process);
        let _ = unsafe { CloseHandle(process) };
        if owner.is_none() || owner != user_of(unsafe { GetCurrentProcess() }) {
            return Err(std::io::ErrorKind::PermissionDenied.into());
        }
        Ok(Connection { writer: file.try_clone()?, reader: BufReader::new(file) })
    }

    impl Connection {
        /// The app's answer, or nothing if the connection broke.
        pub fn exchange(&mut self, ask: &Ask) -> Option<Answer> {
            writeln!(self.writer, "{}", serde_json::to_string(ask).ok()?).ok()?;
            let mut line = String::new();
            match (&mut self.reader).take(MAX_LINE).read_line(&mut line) {
                Ok(n) if n > 0 && line.ends_with('\n') => serde_json::from_str(&line).ok(),
                _ => None,
            }
        }
    }
}

/// A Unix socket in the user's own runtime folder. Only the user can reach
/// the folder, and each end also checks that the other runs as the user.
#[cfg(unix)]
mod pipe {
    use super::{answer, stopping, Answer, Ask};
    use std::io::{BufRead, BufReader, Read, Write};
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::os::unix::io::AsRawFd;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::{Path, PathBuf};
    use tauri::AppHandle;

    /// A line from either end is at most this long; a longer one ends the connection.
    const MAX_LINE: u64 = 4 << 20;

    fn uid() -> u32 {
        unsafe { libc::getuid() }
    }

    /// `$XDG_RUNTIME_DIR` on Linux; macOS's per-user temporary folder.
    fn folder() -> PathBuf {
        std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(std::env::temp_dir)
    }

    /// The folder must be the user's and closed to everyone else, or another
    /// user could put a socket of their own in its place.
    fn private(dir: &Path) -> bool {
        dir.metadata().is_ok_and(|m| m.is_dir() && m.uid() == uid() && m.mode() & 0o022 == 0)
    }

    /// The user's own socket for this edition of the app.
    pub fn name() -> String {
        folder().join(format!("folderai-mcp-{}.sock", crate::identifier())).to_string_lossy().into_owned()
    }

    /// The user the other end runs as.
    fn peer(stream: &UnixStream) -> Option<u32> {
        let fd = stream.as_raw_fd();
        #[cfg(target_os = "linux")]
        unsafe {
            let mut cred: libc::ucred = std::mem::zeroed();
            let mut len = size_of::<libc::ucred>() as libc::socklen_t;
            let got = libc::getsockopt(fd, libc::SOL_SOCKET, libc::SO_PEERCRED, (&raw mut cred).cast(), &mut len);
            (got == 0).then_some(cred.uid)
        }
        #[cfg(not(target_os = "linux"))]
        unsafe {
            let (mut user, mut group) = (0, 0);
            (libc::getpeereid(fd, &mut user, &mut group) == 0).then_some(user)
        }
    }

    /// Waits for agents until the settings turn them away. A socket that
    /// answers belongs to another copy of the app, which keeps it.
    pub fn accept(handle: &AppHandle) {
        let name = name();
        let path = Path::new(&name);
        let listener = path.parent().filter(|d| private(d)).and_then(|_| {
            if UnixStream::connect(path).is_ok() {
                return None;
            }
            let _ = std::fs::remove_file(path);
            let listener = UnixListener::bind(path).ok()?;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).ok()?;
            Some(listener)
        });
        let Some(listener) = listener else {
            while !stopping(handle) {
                std::thread::sleep(std::time::Duration::from_secs(1));
            }
            return;
        };
        for stream in listener.incoming() {
            if stopping(handle) {
                break;
            }
            let Ok(stream) = stream else { continue };
            if peer(&stream) == Some(uid()) {
                let handle = handle.clone();
                std::thread::spawn(move || serve(&handle, &stream));
            }
        }
        let _ = std::fs::remove_file(path);
    }

    /// Answers one agent's asks, one line each, until it goes.
    fn serve(handle: &AppHandle, stream: &UnixStream) {
        let mut reader = BufReader::new(stream);
        loop {
            let mut line = String::new();
            match (&mut reader).take(MAX_LINE).read_line(&mut line) {
                Ok(n) if n > 0 && line.ends_with('\n') => {}
                _ => return,
            }
            let reply: Answer = match serde_json::from_str::<Ask>(&line) {
                Ok(ask) => answer(handle, ask),
                Err(e) => Err(e.to_string()),
            };
            let Ok(reply) = serde_json::to_string(&reply) else { return };
            if writeln!(&mut &*stream, "{reply}").is_err() {
                return;
            }
        }
    }

    pub struct Connection {
        reader: BufReader<UnixStream>,
        writer: UnixStream,
    }

    /// Connects to the app, if it is the user's own: a program of another
    /// user must not hear what agents ask.
    pub fn open(name: &str) -> std::io::Result<Connection> {
        let path = Path::new(name);
        let owned = path.symlink_metadata().is_ok_and(|m| m.uid() == uid()) && path.parent().is_some_and(private);
        if !owned {
            return Err(std::io::ErrorKind::PermissionDenied.into());
        }
        let stream = UnixStream::connect(path)?;
        if peer(&stream) != Some(uid()) {
            return Err(std::io::ErrorKind::PermissionDenied.into());
        }
        Ok(Connection { writer: stream.try_clone()?, reader: BufReader::new(stream) })
    }

    impl Connection {
        /// The app's answer, or nothing if the connection broke.
        pub fn exchange(&mut self, ask: &Ask) -> Option<Answer> {
            writeln!(self.writer, "{}", serde_json::to_string(ask).ok()?).ok()?;
            let mut line = String::new();
            match (&mut self.reader).take(MAX_LINE).read_line(&mut line) {
                Ok(n) if n > 0 && line.ends_with('\n') => serde_json::from_str(&line).ok(),
                _ => None,
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn only_a_private_folder_may_hold_the_socket() {
            let tmp = tempfile::tempdir().unwrap();
            std::fs::set_permissions(tmp.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
            assert!(private(tmp.path()));
            std::fs::set_permissions(tmp.path(), std::fs::Permissions::from_mode(0o777)).unwrap();
            assert!(!private(tmp.path()), "others could swap the socket");
            assert!(!private(&tmp.path().join("missing")));
        }

        #[test]
        fn each_end_sees_the_user_of_the_other() {
            let tmp = tempfile::tempdir().unwrap();
            let path = tmp.path().join("s.sock");
            let listener = UnixListener::bind(&path).unwrap();
            let client = UnixStream::connect(&path).unwrap();
            let (server, _) = listener.accept().unwrap();
            assert_eq!(peer(&client), Some(uid()));
            assert_eq!(peer(&server), Some(uid()));
        }
    }
}
