//! The app's windows, and tabs dragged between them. The page that drags a tab
//! has the mouse and reports where it is. This finds what is there. Dragging
//! is handled on the main thread, where no window can close in between.

use crate::preview::{Look, Preview};
#[cfg(windows)]
use crate::handle;
use crate::{failed, pool, splash, App, Shared};
use folderai_core::transfer::{self, DropZone};
use folderai_core::settings::Language;
use folderai_core::{lock, platform, Code, PathKey, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::io::ErrorKind;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use tauri::utils::config::{Color, WindowConfig};
use tauri::webview::WebviewBuilder;
use tauri::{
    AppHandle, Emitter, EventTarget, Manager, PhysicalPosition, PhysicalSize, State, Theme, Webview, WebviewWindow,
    WebviewWindowBuilder, WindowEvent,
};

// In CSS pixels.
/// Height of the tab strip, at the top of the page.
const STRIP: f64 = 40.0;
/// Where the pointer is in a window that was dragged out. At least this much
/// of the strip also stays on the screen.
const GRIP: (f64, f64) = (120.0, 20.0);
const STEP: f64 = 32.0;
/// How long a window stays minimized before its page is let go. WebView2
/// keeps about 200 MB for each page, and takes half a second to make one.
const PARK_AFTER: Duration = Duration::from_secs(30);

/// Physical pixels, either on the screen or in a page.
#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
pub struct Point {
    x: i32,
    y: i32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Area {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

impl Area {
    fn new(at: PhysicalPosition<i32>, size: PhysicalSize<u32>) -> Self {
        Self { x: at.x, y: at.y, width: size.width as i32, height: size.height as i32 }
    }

    fn distance(&self, at: Point) -> f64 {
        let off = |at: i32, start: i32, len: i32| f64::from((start - at).max(at - (start + len - 1)).max(0));
        off(at.x, self.x, self.width).hypot(off(at.y, self.y, self.height))
    }
}

fn px(css: f64, scale: f64) -> i32 {
    (css * scale).round() as i32
}

/// The place in this page's tab strip, in CSS pixels, if the point is there.
fn in_strip(page: Area, scale: f64, at: Point) -> Option<f64> {
    let strip = Area { height: px(STRIP, scale).min(page.height), ..page };
    (strip.distance(at) == 0.0).then(|| f64::from(at.x - page.x) / scale)
}

/// Where a page must be for the pointer to hold it by its tab.
fn held_at(at: Point, scale: f64) -> Point {
    Point { x: at.x - px(GRIP.0, scale), y: at.y - px(GRIP.1, scale) }
}

/// A little further down and to the right, or back at the edge of the screen.
fn beside(page: Area, work: Area, scale: f64) -> Point {
    let step = px(STEP, scale);
    let next = |at: i32, len: i32, from: i32, room: i32| {
        if at + step + len <= from + room || at <= from { at + step } else { from }
    };
    Point {
        x: next(page.x, page.width, work.x, work.width),
        y: next(page.y, page.height, work.y, work.height),
    }
}

/// The closest place where enough of the tab strip is on the screen.
fn reachable(at: Point, width: i32, work: Area, scale: f64) -> Point {
    let part = px(GRIP.0, scale).min(width);
    Point {
        x: at.x.min(work.x + work.width - part).max(work.x + part - width),
        y: at.y.min(work.y + work.height - px(STRIP, scale)).max(work.y),
    }
}

/// A window, and the place in its tab strip.
type Spot = (String, f64);

/// Commands can arrive out of order, so a drag and its steps have numbers.
#[derive(Default)]
struct Drags {
    /// By window.
    seen: HashMap<String, Seen>,
    /// The drag on the screen, and the window it started in.
    current: Option<(String, u64)>,
    over: Option<Spot>,
}

#[derive(Default)]
struct Seen {
    step: Option<(u64, u64)>,
    ended: Option<u64>,
}

impl Drags {
    /// False if this comes too late.
    fn hover(&mut self, window: &str, drag: u64, step: u64) -> bool {
        let seen = self.seen.entry(window.into()).or_default();
        let fresh = Some(drag) > seen.ended && Some((drag, step)) > seen.step;
        if fresh {
            seen.step = Some((drag, step));
            self.current = Some((window.into(), drag));
        }
        fresh
    }

    /// False if it had already ended. A later drag goes on.
    fn end(&mut self, window: &str, drag: u64) -> bool {
        let seen = self.seen.entry(window.into()).or_default();
        let ends = Some(drag) > seen.ended;
        if ends {
            seen.ended = Some(drag);
        }
        self.current.take_if(|(w, d)| w == window && *d <= drag);
        ends
    }

    /// The window closed, or its page counts from the start again.
    fn forget(&mut self, window: &str) {
        self.seen.remove(window);
        self.current.take_if(|(w, _)| w == window);
        self.over.take_if(|(w, _)| w == window);
    }

    /// Returns what to tell each window.
    fn mark(&mut self, over: Option<Spot>) -> Vec<(String, Option<f64>)> {
        if self.over == over {
            return Vec::new();
        }
        let before = std::mem::replace(&mut self.over, over.clone());
        let left = before.filter(|(w, _)| over.as_ref().is_none_or(|(now, _)| now != w));
        left.map(|(w, _)| (w, None)).into_iter().chain(over.map(|(w, x)| (w, Some(x)))).collect()
    }
}

/// What is kept for each window, by label.
#[derive(Default)]
pub struct Windows {
    handoffs: HashMap<String, Value>,
    /// Their pages can receive tabs.
    started: HashSet<String>,
    watched: HashMap<String, Vec<PathBuf>>,
    last_focused: String,
    /// The page must resolve unsaved edits before closing or reloading for the tray.
    editing: HashSet<String>,
    /// Minimized, so their pages were asked to use less memory.
    trimmed: HashSet<String>,
    /// When each was minimized, which a later restore makes stale.
    minimized: HashMap<String, Instant>,
    /// Windows without a page, with the tabs to give the next one.
    parked: HashMap<String, Value>,
    /// The last window, hidden rather than closed, so that it opens at once.
    resting: Option<Resting>,
    drags: Drags,
}

struct Resting {
    label: String,
    /// Its new page has started up.
    ready: bool,
}

impl Windows {
    fn start(&mut self, label: &str) -> Option<Value> {
        self.editing.remove(label);
        self.started.insert(label.into());
        self.handoffs.remove(label)
    }
}

impl App {
    /// From now on, the page can receive tabs. Returns what its window was
    /// opened with.
    pub fn start(&self, window: &WebviewWindow) -> Option<Value> {
        let handoff = lock(&self.windows).start(window.label());
        self.check(window);
        handoff
    }

    /// Closes this handle together with the window.
    pub fn own(&self, id: u64, window: &WebviewWindow) {
        lock(&self.owners).insert(id, window.label().into());
        self.check(window);
    }

    /// Passes a handle on, if it still belongs to `from`.
    fn give(&self, id: Option<u64>, from: &str, to: &str) {
        let mut owners = lock(&self.owners);
        if let Some(owner) = id.and_then(|id| owners.get_mut(&id)).filter(|owner| *owner == from) {
            *owner = to.into();
        }
    }

    pub fn watch(&self, window: &WebviewWindow, folders: Vec<PathKey>) {
        self.set_watched(window.label(), folders.into_iter().map(|f| f.0).collect());
        self.check(window);
    }

    fn set_watched(&self, label: &str, folders: Vec<PathBuf>) {
        // Locked until the end, so that the watcher also gets the latest last.
        let watched = &mut lock(&self.windows).watched;
        if folders.is_empty() {
            watched.remove(label);
        } else {
            watched.insert(label.into(), folders);
        }
        self.watcher.set(watched.values().flatten().cloned().collect());
    }

    /// A command can finish after its window has closed.
    fn check(&self, window: &WebviewWindow) {
        let label = window.label();
        if window.get_webview_window(label).is_none() && !lock(&self.windows).parked.contains_key(label) {
            self.release(label);
        }
    }

    /// Frees what a window that has closed leaves behind. Plans and running
    /// operations belong to no window.
    fn release(&self, label: &str) {
        self.let_go(label, &HashSet::new());
        let mut windows = lock(&self.windows);
        windows.handoffs.remove(label);
        windows.started.remove(label);
        windows.parked.remove(label);
    }

    /// Closes the handles of a window's page, but those in `keep`.
    fn let_go(&self, label: &str, keep: &HashSet<u64>) {
        let mut ids = Vec::new();
        lock(&self.owners).retain(|id, owner| {
            let stays = owner != label || keep.contains(id);
            if !stays {
                ids.push(*id);
            }
            stays
        });
        ids.into_iter().for_each(|id| self.close(id));
        self.set_watched(label, Vec::new());
    }
}

pub(crate) async fn on_main<T: Send + 'static>(
    window: &WebviewWindow,
    f: impl FnOnce(&WebviewWindow, &App) -> Result<T> + Send + 'static,
) -> Result<T> {
    let (done, mut result) = tauri::async_runtime::channel(1);
    let page = window.clone();
    let run = move || drop(done.try_send(f(&page, &page.state::<Shared>())));
    window.run_on_main_thread(run).map_err(failed)?;
    result.recv().await.unwrap_or_else(|| Err(Code::Io.into()))
}

fn to(label: &str) -> EventTarget {
    EventTarget::webview_window(label)
}

/// Must come before the page starts.
pub async fn prepare(window: &WebviewWindow) -> Result<()> {
    on_main(window, |window, app| {
        receive_drops(window, &app.drops);
        // Commands of an earlier page may only have arrived now.
        forget_drags(window.app_handle(), app, window.label());
        Ok(())
    })
    .await
}

/// Until the new page has started, nobody would receive a tab.
pub fn on_load(app: &AppHandle, label: &str) {
    // The first page can load before the app is set up.
    if let Some(shared) = app.try_state::<Shared>() {
        lock(&shared.windows).started.remove(label);
        forget_drags(app, &shared, label);
    }
}

/// Tauri's own drop handler cannot tell a move from a copy, so this replaces
/// it. It must stay enabled: that also turns off the browser's handling.
#[cfg(windows)]
fn receive_drops(window: &WebviewWindow, drops: &Arc<DropZone>) {
    let (app, label) = (window.app_handle().clone(), window.label().to_owned());
    transfer::attach(handle(window), Arc::clone(drops), move |event| {
        if matches!(event, transfer::Event::Drop { .. }) {
            // The user may have to confirm something.
            if let Some(page) = app.get_webview_window(&label) {
                let _ = page.set_focus();
            }
        }
        let _ = app.emit_to(to(&label), "drag", event);
    });
}

/// Elsewhere the webview's own handler reports drops, as `on_event` passes on.
#[cfg(not(windows))]
fn receive_drops(_: &WebviewWindow, _: &Arc<DropZone>) {}

/// The webview reports files dragged over it in CSS pixels, where the page
/// expects physical ones like Windows gives. As a window's page is one of
/// its webviews, this comes as the webview's event, or as the window's when
/// the page is the whole window.
#[cfg(not(windows))]
pub fn dropped(app: &AppHandle, label: &str, event: &tauri::DragDropEvent) {
    use tauri::DragDropEvent;
    use transfer::Native;
    let drops = Arc::clone(&app.state::<Shared>().drops);
    let Some(window) = app.get_webview_window(label) else { return };
    let scale = window.scale_factor().unwrap_or(1.0);
    let at = |p: &PhysicalPosition<f64>| ((p.x * scale).round() as i32, (p.y * scale).round() as i32);
    let native = match event {
        DragDropEvent::Enter { paths, position } => {
            let (x, y) = at(position);
            Native::Enter { paths: paths.clone(), x, y }
        }
        DragDropEvent::Over { position } => {
            let (x, y) = at(position);
            Native::Over { x, y }
        }
        DragDropEvent::Drop { position, .. } => {
            let (x, y) = at(position);
            Native::Drop { x, y }
        }
        _ => Native::Leave,
    };
    let Some(event) = drops.native(native) else { return };
    if matches!(event, transfer::Event::Drop { .. }) {
        // The user may have to confirm something.
        let _ = window.set_focus();
    }
    let _ = app.emit_to(to(label), "drag", event);
}

#[tauri::command]
pub fn window_editing(window: WebviewWindow, editing: bool) {
    let shared = window.state::<Shared>();
    let mut windows = lock(&shared.windows);
    if editing {
        windows.editing.insert(window.label().into());
    } else {
        windows.editing.remove(window.label());
    }
}

pub fn on_event(app: &AppHandle, label: &str, event: &WindowEvent) {
    let shared = Arc::clone(&app.state::<Shared>());
    match event {
        WindowEvent::CloseRequested { api, .. } => {
            if lock(&shared.windows).editing.contains(label) {
                api.prevent_close();
                let _ = app.emit_to(to(label), "confirm-close", ());
            } else if rest(app, &shared, label) {
                api.prevent_close();
            }
        }
        WindowEvent::Focused(true) => {
            lock(&shared.windows).last_focused = label.into();
            unpark(app, label);
        }
        WindowEvent::Resized(_) => {
            let Some(window) = app.get_webview_window(label) else {
                if app.get_window(label).is_some_and(|w| !w.is_minimized().unwrap_or(true)) {
                    unpark(app, label);
                }
                return;
            };
            let low = window.is_minimized().unwrap_or(false);
            let changed = {
                let mut windows = lock(&shared.windows);
                if low {
                    windows.minimized.insert(label.into(), Instant::now());
                } else {
                    windows.minimized.remove(label);
                }
                if low { windows.trimmed.insert(label.into()) } else { windows.trimmed.remove(label) }
            };
            if changed {
                trim(&window, low);
                if low {
                    ask_to_park(app, label);
                }
            }
        }
        #[cfg(not(windows))]
        WindowEvent::DragDrop(event) => dropped(app, label, event),
        WindowEvent::Destroyed => {
            let mut windows = lock(&shared.windows);
            windows.editing.remove(label);
            if windows.resting.as_ref().is_some_and(|r| r.label == label) {
                windows.resting = None;
            }
            windows.trimmed.remove(label);
            windows.minimized.remove(label);
            drop(windows);
            forget_drags(app, &shared, label);
            let label = label.to_owned();
            // A large scan takes a moment to free.
            std::thread::spawn(move || shared.release(&label));
        }
        _ => {}
    }
}

/// While the app stays in the notification area, its last window is hidden
/// instead of closed: WebView2 takes seconds to start again. The window gets
/// a new page meanwhile, so that it opens as a new window would. Whether it
/// is kept.
fn rest(app: &AppHandle, shared: &Arc<App>, label: &str) -> bool {
    let Some(window) = app.get_webview_window(label) else { return false };
    if !crate::tray::on(&lock(&shared.settings)) || app.windows().len() > 1 {
        return false;
    }
    if window.hide().is_err() {
        return false;
    }
    {
        let mut windows = lock(&shared.windows);
        windows.resting = Some(Resting { label: label.into(), ready: false });
        windows.trimmed.remove(label);
        windows.minimized.remove(label);
    }
    trim(&window, true);
    let shared = Arc::clone(shared);
    // A large scan takes a moment to free, and the new page must not find
    // its handles taken away.
    std::thread::spawn(move || {
        shared.let_go(window.label(), &HashSet::new());
        folderai_core::thumbs::let_go();
        folderai_core::similar::let_go();
        if window.reload().is_err() {
            let _ = window.destroy();
        }
    });
    true
}

/// Whether this window is hidden, waiting to be shown again.
pub(crate) fn is_resting(app: &App, label: &str) -> bool {
    lock(&app.windows).resting.as_ref().is_some_and(|r| r.label == label)
}

/// Its page has started; the window can be shown as it is.
pub fn ready(window: &WebviewWindow) {
    let shared = window.state::<Shared>();
    let resting = lock(&shared.windows).resting.as_mut().filter(|r| r.label == window.label()).map(|r| r.ready = true).is_some();
    if resting {
        sleep(window, true);
    }
}

/// Shows the hidden window, under the splash if its page is not ready yet.
/// Whether there was one.
fn wake(app: &AppHandle, shared: &App, summon: bool) -> bool {
    let label = lock(&shared.windows).resting.as_ref().map(|r| r.label.clone());
    let Some(window) = label.and_then(|label| app.get_webview_window(&label)) else { return false };
    // Asks the main thread, so not while locked.
    let look = look(app, &window);
    let mut windows = lock(&shared.windows);
    let Some(resting) = windows.resting.take_if(|r| r.label == window.label()) else { return false };
    trim(&window, false);
    if resting.ready {
        drop(windows);
        sleep(&window, false);
        let _ = window.show();
        let _ = window.set_focus();
        if summon {
            let _ = app.emit_to(to(&resting.label), "summon", ());
        }
    } else {
        // Still locked, so that the page cannot become ready unseen.
        splash::cover(&window, look);
    }
    true
}

/// Without the notification area nothing could show the hidden window again.
pub fn stop_resting(app: &AppHandle) {
    let label = lock(&app.state::<Shared>().windows).resting.as_ref().map(|r| r.label.clone());
    if let Some(window) = label.and_then(|label| app.get_webview_window(&label)) {
        let _ = window.destroy();
    }
}

/// The first window, made hidden when the app starts at sign-in, so that it
/// is ready by the time it is wanted.
pub fn open_resting(app: &AppHandle) -> tauri::Result<()> {
    let label = app.config().app.windows[0].label.clone();
    let window = build(app, &label, false)?;
    lock(&app.state::<Shared>().windows).resting = Some(Resting { label, ready: false });
    trim(&window, true);
    Ok(())
}

/// A minimized window asks WebView2 to give back what memory it can, which it
/// takes again as soon as the window is restored.
fn trim(window: &WebviewWindow, low: bool) {
    #[cfg(not(windows))]
    let _ = (window, low);
    #[cfg(windows)]
    let _ = window.with_webview(move |webview| {
        use webview2_com::Microsoft::Web::WebView2::Win32::{
            ICoreWebView2_19, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL,
        };
        use windows::core::Interface;
        let level = if low { COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW } else { COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL };
        // SAFETY: with_webview runs this on the thread that owns the controller.
        unsafe {
            if let Ok(core) = webview.controller().CoreWebView2().and_then(|core| core.cast::<ICoreWebView2_19>()) {
                let _ = core.SetMemoryUsageTargetLevel(level);
            }
        }
    });
}

/// A hidden page that is ready is suspended, so that its timers stop and
/// its renderer can give back memory; showing it resumes it.
fn sleep(window: &WebviewWindow, on: bool) {
    #[cfg(not(windows))]
    let _ = (window, on);
    #[cfg(windows)]
    let _ = window.with_webview(move |webview| {
        use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2_3;
        use webview2_com::TrySuspendCompletedHandler;
        use windows::core::Interface;
        let controller = webview.controller();
        // SAFETY: with_webview runs this on the thread that owns the controller.
        unsafe {
            // Suspending needs the page to be invisible, not only its window.
            let _ = controller.SetIsVisible(!on);
            if on {
                if let Ok(core) = controller.CoreWebView2().and_then(|core| core.cast::<ICoreWebView2_3>()) {
                    let _ = core.TrySuspend(&TrySuspendCompletedHandler::create(Box::new(|_, _| Ok(()))));
                }
            }
        }
    });
}

/// Once the window has stayed minimized a while, its page is asked to hand
/// over its tabs, which it does unless something is under way.
fn ask_to_park(app: &AppHandle, label: &str) {
    let (app, label) = (app.clone(), label.to_owned());
    std::thread::spawn(move || {
        let since = lock(&app.state::<Shared>().windows).minimized.get(&label).copied();
        std::thread::sleep(PARK_AFTER);
        let still = lock(&app.state::<Shared>().windows).minimized.get(&label).copied();
        if still.is_some() && still == since {
            let _ = app.emit_to(to(&label), "park", ());
        }
    });
}

/// The page of a minimized window gives itself up, leaving its tabs for the
/// page that the window gets once restored. Returns whether it is let go.
#[tauri::command]
pub async fn window_park(window: WebviewWindow, tabs: Value) -> Result<bool> {
    on_main(&window, move |window, app| {
        let label = window.label();
        // Restored meanwhile.
        if lock(&app.windows).editing.contains(label) || !window.is_minimized().map_err(failed)? {
            return Ok(false);
        }
        // Their analyses go with the tabs; lists and searches are made again.
        let scans = tabs["tabs"].as_array().into_iter().flatten().filter_map(|tab| tab["scan"]["scan"].as_u64());
        app.let_go(label, &scans.collect());
        {
            let mut windows = lock(&app.windows);
            windows.parked.insert(label.into(), tabs);
            windows.started.remove(label);
            windows.trimmed.remove(label);
            windows.minimized.remove(label);
        }
        forget_drags(window.app_handle(), app, label);
        let page: Webview = window.as_ref().clone();
        // Once this reply is on its way.
        let _ = window.run_on_main_thread(move || drop(page.close()));
        Ok(true)
    })
    .await
}

/// A parked window that is shown again gets a new page, which takes back
/// its tabs.
fn unpark(app: &AppHandle, label: &str) {
    let shared = Arc::clone(&app.state::<Shared>());
    let Some(tabs) = lock(&shared.windows).parked.remove(label) else { return };
    let Some(window) = app.get_window(label) else { return };
    lock(&shared.windows).handoffs.insert(label.into(), json!({ "parked": tabs }));
    let (app, label) = (app.clone(), label.to_owned());
    // Making a page waits for the event loop, which this may be running on.
    std::thread::spawn(move || {
        let made = window.inner_size().and_then(|size| {
            let mut page = WebviewBuilder::from_config(&config(&app, &label, true)).auto_resize();
            if let Some(dir) = crate::local_data(&app)? {
                page = page.data_directory(dir.join("webview"));
            }
            window.add_child(page, PhysicalPosition::new(0, 0), size)
        });
        if made.is_err() {
            // The window is no use without a page.
            let _ = window.destroy();
        }
    });
}

/// The app was started again, so it opens another window.
pub fn on_launch(app: &AppHandle) {
    open_new(app);
}

/// Opens another window, beside the one used last if there is one.
pub fn open_new(app: &AppHandle) {
    later(app, false, |app, shared, last| match last {
        Some(from) => drop(open(shared, &from, None, None, None)),
        None => drop(open_main(app)),
    });
}

/// Brings back the window used last with its search box ready, or opens one
/// if none is left.
pub fn summon(app: &AppHandle) {
    later(app, true, |app, _, last| match last {
        Some(window) => {
            let _ = window.unminimize();
            let _ = window.show();
            let _ = window.set_focus();
            let _ = app.emit_to(to(window.label()), "summon", ());
        }
        None => drop(open_main(app)),
    });
}

/// Brings back the window used last, or opens one if none is left.
pub fn reveal(app: &AppHandle) {
    later(app, false, |app, _, last| match last {
        Some(window) => {
            let _ = window.unminimize();
            let _ = window.show();
            let _ = window.set_focus();
        }
        None => drop(open_main(app)),
    });
}

/// No window can be created while Windows waits for an event handler to
/// return, so this runs on its own thread once the app is up.
/// A parked window is brought back as it is, its new page told whether to
/// `summon` its search box.
fn later(app: &AppHandle, summon: bool, f: impl FnOnce(&AppHandle, &App, Option<WebviewWindow>) + Send + 'static) {
    let app = app.clone();
    std::thread::spawn(move || {
        let (ready, wait) = std::sync::mpsc::channel::<()>();
        // The app itself may still be starting.
        if app.run_on_main_thread(move || drop(ready)).is_err() {
            return;
        }
        let _ = wait.recv();
        let shared = Arc::clone(&app.state::<Shared>());
        if wake(&app, &shared, summon) {
            return;
        }
        let (last, parked) = {
            let windows = lock(&shared.windows);
            (windows.last_focused.clone(), windows.parked.keys().cloned().collect::<Vec<_>>())
        };
        // A parked window used last, or the only kind left, is shown again
        // rather than another one opened.
        let open = app.webview_windows();
        let back = if parked.contains(&last) { Some(last.clone()) } else { open.is_empty().then(|| parked.first().cloned()).flatten() };
        if let Some((label, window)) = back.and_then(|label| Some((label.clone(), app.get_window(&label)?))) {
            if let Some(tabs) = lock(&shared.windows).parked.get_mut(&label) {
                tabs["summon"] = summon.into();
            }
            let _ = window.unminimize();
            let _ = window.show();
            let _ = window.set_focus();
            return;
        }
        let window = app.get_webview_window(&last).or_else(|| open.into_values().next());
        f(&app, &shared, window);
    });
}

#[tauri::command]
pub async fn window_open(
    app: State<'_, Shared>,
    window: WebviewWindow,
    handoff: Option<Value>,
    scan: Option<u64>,
    at: Option<Point>,
) -> Result<()> {
    pool(app, move |app| {
        let at = at.map(|at| on_screen(&window, at)).transpose().map_err(failed)?;
        open(app, &window, handoff, scan, at)
    })
    .await
}

/// Must not run on the main thread, which has to create the window meanwhile.
fn open(
    app: &App,
    from: &WebviewWindow,
    handoff: Option<Value>,
    scan: Option<u64>,
    at: Option<Point>,
) -> Result<()> {
    let label = format!("window-{}", app.id());
    // The page can start before this returns, so all of it must be ready.
    if let Some(handoff) = handoff {
        lock(&app.windows).handoffs.insert(label.clone(), handoff);
    }
    app.give(scan, from.label(), &label);
    let opened = create(from, &label, at).map_err(failed);
    if opened.is_err() {
        app.give(scan, &label, from.label());
        app.release(&label);
        app.check(from);
    }
    opened
}

/// The first window, made here rather than from the config so that it gets
/// the same background as the others. It is hidden under the splash until its
/// page is ready.
pub fn open_main(app: &AppHandle) -> tauri::Result<()> {
    let label = app.config().app.windows[0].label.clone();
    // Where the user just asked for the app.
    let place = pointer_monitor(app);
    let first = place.is_some_and(|(work, scale)| {
        let center = (work.x + work.width / 2, work.y + work.height / 2);
        splash::cover_first(app, &label, look_at(app, scale), center)
    });
    let window = match build(app, &label, false) {
        Ok(window) => window,
        Err(e) => {
            splash::cancel(app, &label);
            return Err(e);
        }
    };
    match place.filter(|_| first) {
        Some((work, _)) => {
            let _ = center_in(&window, work);
            splash::wait_for(&window);
        }
        None => splash::cover(&window, look(app, &window)),
    }
    Ok(())
}

/// The usable part of the monitor under the pointer, and its scale.
fn pointer_monitor(app: &AppHandle) -> Option<(Area, f64)> {
    let at = app.cursor_position().ok()?;
    let monitor = app.monitor_from_point(at.x, at.y).ok().flatten().or_else(|| app.primary_monitor().ok().flatten())?;
    let work = monitor.work_area();
    Some((Area::new(work.position, work.size), monitor.scale_factor()))
}

/// Moving to a monitor of another scale resizes the window, so it is
/// centered again at its new size.
fn center_in(window: &WebviewWindow, work: Area) -> tauri::Result<()> {
    for _ in 0..2 {
        let size = window.outer_size()?;
        let at = PhysicalPosition::new(work.x + (work.width - size.width as i32) / 2, work.y + (work.height - size.height as i32) / 2);
        if window.outer_position()? == at {
            break;
        }
        window.set_position(at)?;
    }
    Ok(())
}

fn look(app: &AppHandle, window: &WebviewWindow) -> splash::Look {
    look_at(app, window.scale_factor().unwrap_or(1.0))
}

fn look_at(app: &AppHandle, scale: f64) -> splash::Look {
    let korean = match app.try_state::<Shared>().map(|s| lock(&s.settings).language.clone()) {
        Some(Language::Ko) => true,
        Some(Language::En) => false,
        _ => platform::is_korean_system().unwrap_or(false),
    };
    let dark = platform::is_dark() == Some(true);
    let accent = platform::accent().and_then(|a| splash::parse_color(if dark { &a.dark } else { &a.light }));
    splash::Look { dark, scale, accent, korean }
}

/// Until its page paints, a window shows the color of the tab strip
/// (`--strip` in the styles) rather than white.
fn build(app: &AppHandle, label: &str, visible: bool) -> tauri::Result<WebviewWindow> {
    let mut builder = WebviewWindowBuilder::from_config(app, &config(app, label, visible))?;
    if let Some(dir) = crate::local_data(app)? {
        builder = builder.data_directory(dir.join("webview"));
    }
    builder.build()
}

/// Whether pages draw without the graphics card, as the settings said when
/// the app started: every page of one run must be made alike.
static NO_GPU: OnceLock<bool> = OnceLock::new();

pub fn draw_without_gpu(on: bool) {
    let _ = NO_GPU.set(on);
}

fn config(app: &AppHandle, label: &str, visible: bool) -> WindowConfig {
    let background = if platform::is_dark() == Some(true) { Color(0x20, 0x20, 0x20, 0xff) } else { Color(0xe8, 0xe8, 0xe8, 0xff) };
    let first = app.config().app.windows[0].clone();
    let additional_browser_args = match (NO_GPU.get(), first.additional_browser_args) {
        (Some(true), Some(args)) => Some(format!("{args} --disable-gpu")),
        (Some(true), None) => Some("--disable-gpu".into()),
        (_, args) => args,
    };
    chrome(WindowConfig {
        label: label.into(),
        visible,
        create: true,
        background_color: Some(background),
        additional_browser_args,
        ..first
    })
}

/// Windows draws its buttons in the tab strip. macOS keeps its own, over the
/// strip's left end, and Linux its desktop's title bar, which also gives the
/// borders that resize the window.
fn chrome(config: WindowConfig) -> WindowConfig {
    #[cfg(target_os = "macos")]
    return WindowConfig {
        decorations: true,
        title_bar_style: tauri::TitleBarStyle::Overlay,
        hidden_title: true,
        // Level with the tabs, as `[data-os="macos"] .tabs` leaves room for them.
        traffic_light_position: Some(tauri::utils::config::LogicalPosition { x: 14.0, y: 20.0 }),
        ..config
    };
    #[cfg(target_os = "linux")]
    return WindowConfig { decorations: true, ..config };
    #[cfg(windows)]
    config
}

fn create(from: &WebviewWindow, label: &str, at: Option<Point>) -> tauri::Result<()> {
    let app = from.app_handle();
    let window = build(app, label, false)?;
    // It exists now, so it must also appear, wherever that is.
    let _ = place_new(&window, from, at);
    let _ = window.show();
    let _ = window.set_focus();
    Ok(())
}

fn place_new(window: &WebviewWindow, from: &WebviewWindow, at: Option<Point>) -> tauri::Result<()> {
    let page = restored(from, window)?;
    let scale = from.scale_factor()?;
    let size = (f64::from(page.width) / scale, f64::from(page.height) / scale);
    let middle = Point { x: page.x + page.width / 2, y: page.y + page.height / 2 };
    let (work, _) = monitor(window, at.unwrap_or(middle))?;
    place(window, work, size, |scale| at.map_or_else(|| beside(page, work, scale), |at| held_at(at, scale)))
}

/// Moves a page to a place on the screen. Its size is in CSS pixels.
fn place(
    window: &WebviewWindow,
    work: Area,
    size: (f64, f64),
    place: impl Fn(f64) -> Point,
) -> tauri::Result<()> {
    // On another monitor, the scale can change, and the frame with it.
    for _ in 0..2 {
        let scale = window.scale_factor()?;
        let (width, height) = (px(size.0, scale).min(work.width), px(size.1, scale).min(work.height));
        let at = reachable(place(scale), width, work, scale);
        let (outer, inner) = (window.outer_position()?, window.inner_position()?);
        window.set_position(PhysicalPosition::new(at.x - (inner.x - outer.x), at.y - (inner.y - outer.y)))?;
        window.set_size(PhysicalSize::new(width, height))?;
    }
    Ok(())
}

/// Where the page is on the screen when its window is not maximized. The
/// frame around it is then the same as that of `like`.
#[cfg(windows)]
fn restored(window: &WebviewWindow, like: &WebviewWindow) -> tauri::Result<Area> {
    use windows::Win32::UI::WindowsAndMessaging::{GetWindowPlacement, WINDOWPLACEMENT};

    if !window.is_maximized()? && !window.is_minimized()? {
        return Ok(Area::new(window.inner_position()?, window.inner_size()?));
    }
    let mut placement = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
    unsafe { GetWindowPlacement(window.hwnd()?, &mut placement) }.map_err(std::io::Error::from)?;
    let frame = placement.rcNormalPosition;
    let outer = Area::new(like.outer_position()?, like.outer_size()?);
    let inner = Area::new(like.inner_position()?, like.inner_size()?);
    Ok(Area {
        x: frame.left + inner.x - outer.x,
        y: frame.top + inner.y - outer.y,
        width: frame.right - frame.left - (outer.width - inner.width),
        height: frame.bottom - frame.top - (outer.height - inner.height),
    })
}

#[cfg(not(windows))]
fn restored(window: &WebviewWindow, _like: &WebviewWindow) -> tauri::Result<Area> {
    Ok(Area::new(window.inner_position()?, window.inner_size()?))
}

/// The usable part of the monitor at or closest to this point, and its scale.
fn monitor(window: &WebviewWindow, at: Point) -> tauri::Result<(Area, f64)> {
    let distance = |m: &tauri::Monitor| Area::new(*m.position(), *m.size()).distance(at);
    let monitors = window.available_monitors()?.into_iter();
    let closest = monitors.min_by(|a, b| distance(a).total_cmp(&distance(b)));
    let monitor = closest.ok_or_else(|| std::io::Error::from(ErrorKind::NotFound))?;
    let work = monitor.work_area();
    Ok((Area::new(work.position, work.size), monitor.scale_factor()))
}

fn on_screen(window: &WebviewWindow, at: Point) -> tauri::Result<Point> {
    let origin = window.inner_position()?;
    Ok(Point { x: at.x + origin.x, y: at.y + origin.y })
}

/// Our window at this point, unless something covers it there.
#[cfg(windows)]
fn window_at(app: &AppHandle, at: Point) -> Option<WebviewWindow> {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::UI::WindowsAndMessaging::{GetAncestor, WindowFromPoint, GA_ROOT};

    // Inside are windows of the browser.
    let top = unsafe { GetAncestor(WindowFromPoint(POINT { x: at.x, y: at.y }), GA_ROOT) };
    app.webview_windows().into_values().find(|w| w.hwnd().is_ok_and(|hwnd| hwnd == top))
}

#[cfg(not(windows))]
fn window_at(app: &AppHandle, at: Point) -> Option<WebviewWindow> {
    let contains = |w: &WebviewWindow| -> tauri::Result<bool> {
        Ok(w.is_visible()? && Area::new(w.inner_position()?, w.inner_size()?).distance(at) == 0.0)
    };
    app.webview_windows().into_values().find(|w| contains(w).unwrap_or(false))
}

fn strip_at(app: &AppHandle, shared: &App, at: Point) -> Option<(WebviewWindow, f64)> {
    let window = window_at(app, at)?;
    if !lock(&shared.windows).started.contains(window.label()) {
        return None;
    }
    let page = Area::new(window.inner_position().ok()?, window.inner_size().ok()?);
    let x = in_strip(page, window.scale_factor().ok()?, at)?;
    Some((window, x))
}

thread_local! {
    /// Only on the main thread.
    static PREVIEW: RefCell<Option<Preview>> = const { RefCell::new(None) };
}

fn mark(app: &AppHandle, shared: &App, over: Option<Spot>) {
    let changes = lock(&shared.windows).drags.mark(over);
    for (label, x) in changes {
        let _ = app.emit_to(to(&label), "tab-hover", x);
    }
}

/// Without a drag, nothing of it may stay on the screen.
fn tidy(app: &AppHandle, shared: &App) {
    if lock(&shared.windows).drags.current.is_none() {
        PREVIEW.take();
        mark(app, shared, None);
    }
}

fn forget_drags(app: &AppHandle, shared: &App, label: &str) {
    lock(&shared.windows).drags.forget(label);
    tidy(app, shared);
}

fn end(window: &WebviewWindow, app: &App, drag: u64) -> bool {
    let ends = lock(&app.windows).drags.end(window.label(), drag);
    tidy(window.app_handle(), app);
    ends
}

#[tauri::command]
pub async fn tab_hover(window: WebviewWindow, at: Point, title: String, drag: u64, step: u64) -> Result<()> {
    on_main(&window, move |window, app| hover(window, app, at, title, (drag, step)).map_err(failed)).await
}

fn hover(
    window: &WebviewWindow,
    app: &App,
    at: Point,
    title: String,
    (drag, step): (u64, u64),
) -> tauri::Result<()> {
    // Fails if the window has closed, so nothing can appear after that.
    let at = on_screen(window, at)?;
    if !lock(&app.windows).drags.hover(window.label(), drag, step) {
        return Ok(());
    }
    let over = strip_at(window.app_handle(), app, at).map(|(w, x)| (w.label().into(), x));
    mark(window.app_handle(), app, over);
    let (_, scale) = monitor(window, at)?;
    let look = Look { title, dark: window.theme()? == Theme::Dark, scale };
    PREVIEW.with_borrow_mut(|preview| {
        let preview = match preview {
            Some(preview) => preview,
            None => preview.insert(Preview::new().map_err(std::io::Error::other)?),
        };
        preview.show(look, (at.x, at.y)).map_err(std::io::Error::other)?;
        Ok(())
    })
}

#[tauri::command]
pub async fn tab_cancel(window: WebviewWindow, drag: u64) -> Result<()> {
    on_main(&window, move |window, app| {
        end(window, app, drag);
        Ok(())
    })
    .await
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Outcome {
    /// Over its own strip. The page moves the tab itself.
    Own(f64),
    Moved,
    Opened,
    /// The window's only tab, so the window moved.
    Kept,
}

#[tauri::command]
pub async fn tab_drop(
    app: State<'_, Shared>,
    window: WebviewWindow,
    at: Point,
    handoff: Value,
    scan: Option<u64>,
    alone: bool,
    drag: u64,
) -> Result<Outcome> {
    let landing = on_main(&window, move |window, app| {
        if !end(window, app, drag) {
            return Err(Code::Cancelled.into());
        }
        let at = on_screen(window, at).map_err(failed)?;
        land(window, app, at, handoff, scan, alone)
    });
    match landing.await? {
        Landing::Done(outcome) => Ok(outcome),
        Landing::Open(at, handoff) => {
            pool(app, move |app| open(app, &window, Some(handoff), scan, Some(at))).await?;
            Ok(Outcome::Opened)
        }
    }
}

enum Landing {
    Done(Outcome),
    Open(Point, Value),
}

fn land(
    window: &WebviewWindow,
    app: &App,
    at: Point,
    handoff: Value,
    scan: Option<u64>,
    alone: bool,
) -> Result<Landing> {
    let Some((target, x)) = strip_at(window.app_handle(), app, at) else {
        if !alone {
            return Ok(Landing::Open(at, handoff));
        }
        move_to(window, at).map_err(failed)?;
        return Ok(Landing::Done(Outcome::Kept));
    };
    let (from, label) = (window.label(), target.label());
    if from == label {
        return Ok(Landing::Done(Outcome::Own(x)));
    }
    app.give(scan, from, label);
    if let Err(e) = target.emit_to(to(label), "tab-drop", json!({ "handoff": handoff, "x": x })) {
        app.give(scan, label, from);
        return Err(failed(e));
    }
    let _ = target.set_focus();
    Ok(Landing::Done(Outcome::Moved))
}

fn move_to(window: &WebviewWindow, at: Point) -> tauri::Result<()> {
    if window.is_maximized()? {
        window.unmaximize()?;
    }
    let size = window.inner_size()?.to_logical(window.scale_factor()?);
    let (work, _) = monitor(window, at)?;
    place(window, work, (size.width, size.height), |scale| held_at(at, scale))
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORK: Area = Area { x: -1920, y: 40, width: 1920, height: 1040 };

    fn at(x: i32, y: i32) -> Point {
        Point { x, y }
    }

    #[test]
    fn the_strip_is_the_top_of_the_page_at_its_scale() {
        let page = Area { x: -1000, y: 50, width: 900, height: 600 };
        assert_eq!(in_strip(page, 1.5, at(-1000, 50)), Some(0.0));
        assert_eq!(in_strip(page, 1.5, at(-700, 109)), Some(200.0));
        assert_eq!(in_strip(page, 1.5, at(-700, 110)), None);
        assert_eq!(in_strip(page, 1.0, at(-700, 90)), None);
        for outside in [at(-1001, 60), at(-100, 60), at(-700, 49)] {
            assert_eq!(in_strip(page, 1.5, outside), None);
        }
        assert_eq!(in_strip(Area { width: 0, height: 0, ..page }, 1.0, at(-1000, 50)), None);
    }

    #[test]
    fn the_pointer_holds_the_tab() {
        assert_eq!(held_at(at(-500, 300), 1.0), at(-620, 280));
        assert_eq!(held_at(at(-500, 300), 1.5), at(-680, 270));
        // Wherever it is on the monitor, this needs no sideways correction.
        for x in [WORK.x, -1, -700] {
            let held = held_at(at(x, 500), 1.5);
            assert_eq!(reachable(held, 1200, WORK, 1.5), held);
        }
    }

    #[test]
    fn the_strip_stays_on_the_screen() {
        assert_eq!(reachable(at(-1500, 200), 1280, WORK, 1.0), at(-1500, 200));
        assert_eq!(reachable(at(500, 5000), 1280, WORK, 1.0), at(-120, 1040));
        assert_eq!(reachable(at(-9000, -9000), 1280, WORK, 1.0), at(-3080, 40));
        assert_eq!(reachable(at(-9000, 0), 100, WORK, 2.0), at(-1920, 40));
    }

    #[test]
    fn new_windows_step_aside_and_start_over_at_the_edge() {
        let page = |x, y| Area { x, y, width: 1280, height: 800 };
        assert_eq!(beside(page(-1900, 60), WORK, 1.0), at(-1868, 92));
        assert_eq!(beside(page(-1900, 60), WORK, 2.0), at(-1836, 124));
        assert_eq!(beside(page(-640, 260), WORK, 1.0), at(-1920, 40));
        // One that fills the screen must not be covered exactly.
        assert_eq!(beside(WORK, WORK, 1.0), at(-1888, 72));
    }

    #[test]
    fn finds_the_closest_monitor() {
        let next = Area { x: 0, y: 0, width: 2560, height: 1440 };
        assert_eq!((WORK.distance(at(-1, 500)), next.distance(at(-1, 500))), (0.0, 1.0));
        assert_eq!((WORK.distance(at(0, 500)), next.distance(at(0, 500))), (1.0, 0.0));
        assert_eq!(next.distance(at(2562, -4)), 5.0);
    }

    #[test]
    fn late_steps_are_ignored() {
        let mut drags = Drags::default();
        assert!(drags.hover("a", 1, 1) && drags.hover("a", 1, 3));
        assert!(!drags.hover("a", 1, 2) && !drags.hover("a", 1, 3));
        assert!(drags.hover("b", 1, 1), "each window counts for itself");
        assert!(drags.hover("a", 1, 4));
        assert!(drags.end("a", 1) && drags.current.is_none());
        assert!(!drags.hover("a", 1, 5) && drags.current.is_none());
        assert!(!drags.end("a", 1));
        assert!(drags.hover("a", 2, 1));
        assert!(!drags.hover("a", 1, 9));
        assert!(!drags.end("a", 1) && drags.current == Some(("a".into(), 2)));
    }

    #[test]
    fn a_drag_can_end_before_its_first_step_arrives() {
        let mut drags = Drags::default();
        assert!(drags.end("a", 0));
        assert!(!drags.hover("a", 0, 0));
        assert!(drags.hover("a", 1, 0) && drags.hover("b", 5, 0));
        assert!(drags.end("a", 1));
        assert_eq!(drags.current, Some(("b".into(), 5)));
    }

    #[test]
    fn a_page_that_starts_again_also_counts_again() {
        let mut drags = Drags::default();
        assert!(drags.hover("a", 7, 7));
        drags.mark(Some(("b".into(), 1.0)));
        drags.forget("a");
        assert!(drags.current.is_none());
        assert_eq!(drags.mark(None), [("b".into(), None)]);
        assert!(drags.hover("a", 1, 1));
    }

    #[test]
    fn only_windows_that_are_affected_are_told() {
        let mut drags = Drags::default();
        let spot = |window: &str, x| Some((window.to_owned(), x));
        assert_eq!(drags.mark(None), []);
        assert_eq!(drags.mark(spot("a", 1.0)), [("a".into(), Some(1.0))]);
        assert_eq!(drags.mark(spot("a", 1.0)), []);
        assert_eq!(drags.mark(spot("a", 2.0)), [("a".into(), Some(2.0))]);
        assert_eq!(drags.mark(spot("b", 2.0)), [("a".into(), None), ("b".into(), Some(2.0))]);
        drags.forget("b");
        assert_eq!(drags.mark(None), []);
    }

    #[test]
    fn a_handoff_is_given_once() {
        let mut windows = Windows::default();
        windows.handoffs.insert("a".into(), json!({ "path": r"C:\한글" }));
        assert_eq!(windows.start("b"), None);
        assert_eq!(windows.start("a"), Some(json!({ "path": r"C:\한글" })));
        assert_eq!(windows.start("a"), None);
    }

    #[test]
    fn outcomes_look_as_the_page_expects() {
        let outcomes = [Outcome::Own(1.5), Outcome::Moved, Outcome::Opened, Outcome::Kept];
        assert_eq!(json!(outcomes), json!([{ "own": 1.5 }, "moved", "opened", "kept"]));
    }
}
