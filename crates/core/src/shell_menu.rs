//! Explorer's own context menu, with what other programs add to it. Anything
//! that could delete or replace files is left to `ops`, which asks first.

use crate::{PathKey, Result};
use serde::{Deserialize, Serialize};

pub use imp::*;

/// What was clicked. Items must all be in one folder.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Target {
    Items(Vec<PathKey>),
    /// The empty space in a folder.
    Background(PathKey),
    /// "This PC", which has no path.
    Computer,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Chosen {
    Preview,
    Nothing,
    /// The shell has started it, and tells the user itself if it fails.
    Done,
    /// The shell made this file from its "New" menu, under a name that was free.
    Created(PathKey),
    /// Left to the app.
    Own(Command),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Command {
    Open,
    Cut,
    Copy,
    /// Into the chosen folder.
    Paste,
    Link,
    Delete,
    Rename,
    NewFolder,
}

#[cfg(any(windows, test))]
#[derive(Debug, PartialEq)]
enum Handling {
    Shell,
    App(Command),
    /// Not offered, and refused if it is chosen anyway.
    Never,
}

/// Goes by the language-independent name, which some entries do not have.
/// The ones that matter here are the shell's own, and they all do. `fixed` is
/// for drives and "This PC", which the app can open but not change.
#[cfg(any(windows, test))]
fn handling(verb: Option<&str>, folders: bool, fixed: bool) -> Handling {
    let verb = verb.unwrap_or_default().to_ascii_lowercase();
    // Explorer's own commands have this prefix when added to the registry.
    let own = match verb.strip_prefix("windows.").unwrap_or(&verb) {
        "open" if folders || fixed => Command::Open,
        "cut" | "delete" | "rename" if fixed => return Handling::Never,
        // Explorer offers to put the shortcut on the desktop instead.
        "link" if fixed => return Handling::Shell,
        "cut" => Command::Cut,
        "copy" => Command::Copy,
        "paste" => Command::Paste,
        "link" => Command::Link,
        "delete" => Command::Delete,
        "rename" => Command::Rename,
        "newfolder" => Command::NewFolder,
        // These destroy data, or change files in ways the app cannot check.
        // Undoing a copy deletes it, whichever program made it.
        "permanentdelete" | "format" | "erase" | "empty" | "recyclebin.empty" | "copyto" | "moveto"
        | "pastelink" | "undo" | "redo" => return Handling::Never,
        _ => return Handling::Shell,
    };
    Handling::App(own)
}

#[cfg(windows)]
mod imp {
    use super::*;
    use crate::transfer::Items;
    use crate::{lock, paths, Code, Error};
    use std::cell::{Cell, OnceCell, RefCell};
    use std::collections::HashSet;
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use std::rc::Rc;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;
    use crate::details::Property;
    use windows::core::{s, w, Interface, GUID, PCSTR, PCWSTR, PSTR, PWSTR};
    use windows::Win32::Foundation::{ERROR_CANCELLED, HWND, LPARAM, LRESULT, POINT, PROPERTYKEY, WPARAM};
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::PropertiesSystem::{
        IPropertyDescription, IPropertyDescriptionList, IPropertyStore, PSFormatPropertyValue, GPS_BESTEFFORT, GPS_DEFAULT,
        PDFF_DEFAULT,
    };
    use windows::Win32::System::Ole::OleInitialize;
    use windows::Win32::System::SystemServices::{SFGAO_FOLDER, SFGAO_STREAM};
    use windows::Win32::System::Threading::GetCurrentProcessId;
    use windows::Win32::UI::HiDpi::{SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL};
    use windows::Win32::UI::Shell::*;
    use windows::Win32::UI::WindowsAndMessaging::*;

    const FIRST: u32 = 1;
    const LAST: u32 = 0x7fff;

    fn failed(e: windows::core::Error) -> Error {
        Error::new(Code::OpenFailed, e.to_string())
    }

    impl Target {
        fn paths(&self) -> &[PathKey] {
            match self {
                Self::Items(paths) => paths,
                Self::Background(path) => std::slice::from_ref(path),
                Self::Computer => &[],
            }
        }

        fn is_fixed(&self) -> bool {
            match self {
                Self::Items(paths) => paths.iter().any(|p| p.0.parent().is_none()),
                Self::Background(_) => false,
                Self::Computer => true,
            }
        }
    }

    /// Items of other folders would be taken for ones with the same names in
    /// the first folder.
    fn find(target: &Target) -> Result<Items> {
        if matches!(target, Target::Computer) {
            return Items::computer();
        }
        let paths = target.paths();
        let parent = paths.first().ok_or_else(|| Error::from(Code::InvalidPath))?.0.parent();
        if let Some(other) = paths.iter().find(|p| p.0.parent() != parent) {
            return Err(Error::new(Code::InvalidPath, other.0.display().to_string()));
        }
        Items::find(paths)
    }

    /// Returns the menu and whether the target includes a folder.
    unsafe fn commands(window: isize, target: &Target, items: &Items) -> windows::core::Result<(IContextMenu, bool)> {
        let window = HWND(window as _);
        let ids = items.ids();
        if matches!(target, Target::Background(_)) {
            let folder: IShellFolder = SHBindToObject(None, ids[0], None)?;
            return Ok((folder.CreateViewObject(window)?, false));
        }
        let mut children = Vec::with_capacity(ids.len());
        let mut parent: Option<IShellFolder> = None;
        for id in ids {
            let mut child = std::ptr::null_mut();
            let folder = SHBindToParent(id, Some(&mut child))?;
            parent.get_or_insert(folder);
            children.push(child.cast_const());
        }
        let Some(parent) = parent else { return Err(windows::core::Error::empty()) };
        let is_folder = |child: &*const _| {
            // A ZIP file is both. Explorer opens it, and we cannot.
            let mut flags = SFGAO_FOLDER.0 | SFGAO_STREAM.0;
            parent.GetAttributesOf(&[*child], &mut flags).is_ok()
                && flags & (SFGAO_FOLDER.0 | SFGAO_STREAM.0) == SFGAO_FOLDER.0
        };
        let folders = children.iter().any(is_folder);
        Ok((parent.GetUIObjectOf(window, &children, None)?, folders))
    }

    fn names(dir: &Path) -> HashSet<OsString> {
        std::fs::read_dir(paths::io(dir)).into_iter().flatten().flatten().map(|e| e.file_name()).collect()
    }

    /// Separate from `show` so that it can be tested. It must stay on one
    /// thread that has initialized OLE.
    pub struct Menu {
        window: isize,
        target: Target,
        folders: bool,
        commands: IContextMenu,
        popup: HMENU,
        _items: Items,
    }

    impl Menu {
        pub fn new(window: isize, target: Target, extended: bool) -> Result<Self> {
            let items = find(&target)?;
            Self::with_items(window, target, items, extended)
        }

        fn with_items(window: isize, target: Target, items: Items, extended: bool) -> Result<Self> {
            unsafe {
                let (commands, folders) = commands(window, &target, &items).map_err(failed)?;
                let popup = CreatePopupMenu().map_err(failed)?;
                let menu = Self { window, target, folders, commands, popup, _items: items };
                // Without SYNCCASCADEMENU, "Send to" starts out almost empty.
                let mut flags = CMF_CANRENAME | CMF_SYNCCASCADEMENU;
                if !matches!(menu.target, Target::Background(_)) {
                    flags |= CMF_ITEMMENU;
                }
                if extended {
                    flags |= CMF_EXTENDEDVERBS;
                }
                menu.commands.QueryContextMenu(popup, 0, FIRST, LAST, flags).ok().map_err(failed)?;
                menu.prune(popup);
                Ok(menu)
            }
        }

        pub fn popup(&self) -> HMENU {
            self.popup
        }

        /// The language-independent name of an entry, if it has one.
        pub fn verb(&self, id: u32) -> Option<String> {
            if !(FIRST..=LAST).contains(&id) {
                return None;
            }
            // Extensions may write one unit too many, or nothing at all.
            let mut buf = [0u16; 262];
            let text = PSTR(buf.as_mut_ptr().cast());
            unsafe { self.commands.GetCommandString((id - FIRST) as usize, GCS_VERBW, None, text, 260) }.ok()?;
            let len = buf.iter().position(|c| *c == 0)?;
            (len > 0).then(|| String::from_utf16_lossy(&buf[..len]))
        }

        /// The entry with this verb, also in submenus, which are filled first.
        unsafe fn entry_for(&self, popup: HMENU, verb: &str) -> Option<u32> {
            for i in 0..GetMenuItemCount(Some(popup)).max(0) {
                let mut info = MENUITEMINFOW {
                    cbSize: size_of::<MENUITEMINFOW>() as u32,
                    fMask: MIIM_ID | MIIM_SUBMENU,
                    ..Default::default()
                };
                if GetMenuItemInfoW(popup, i as u32, true, &mut info).is_err() {
                    continue;
                }
                if !info.hSubMenu.is_invalid() {
                    let _ = self.message(WM_INITMENUPOPUP, WPARAM(info.hSubMenu.0 as usize), LPARAM(i as isize));
                    if let Some(id) = self.entry_for(info.hSubMenu, verb) {
                        return Some(id);
                    }
                } else if self.verb(info.wID).is_some_and(|v| v.eq_ignore_ascii_case(verb)) {
                    return Some(info.wID);
                }
            }
            None
        }

        fn handling(&self, id: u32) -> Handling {
            handling(self.verb(id).as_deref(), self.folders, self.target.is_fixed())
        }

        unsafe fn prune(&self, popup: HMENU) {
            let info = |i: i32| {
                let mut info = MENUITEMINFOW {
                    cbSize: size_of::<MENUITEMINFOW>() as u32,
                    fMask: MIIM_FTYPE | MIIM_ID,
                    ..Default::default()
                };
                let found = u32::try_from(i).is_ok_and(|i| GetMenuItemInfoW(popup, i, true, &mut info).is_ok());
                found.then_some(info)
            };
            let separator = |i| info(i).is_none_or(|info| info.fType.contains(MFT_SEPARATOR));
            for i in (0..GetMenuItemCount(Some(popup))).rev() {
                if separator(i) || info(i).is_some_and(|info| self.handling(info.wID) != Handling::Never) {
                    continue;
                }
                let _ = DeleteMenu(popup, i as u32, MF_BYPOSITION);
                if separator(i - 1) && separator(i) {
                    let _ = DeleteMenu(popup, (i - 1).max(0) as u32, MF_BYPOSITION);
                }
            }
        }

        /// Lets extensions fill and draw their parts of the menu.
        pub fn message(&self, message: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
            let mut result = LRESULT(0);
            unsafe {
                let handled = match self.commands.cast::<IContextMenu3>() {
                    Ok(menu) => menu.HandleMenuMsg2(message, wparam, lparam, Some(&mut result)),
                    // Only the newer interface can answer this.
                    Err(_) if message == WM_MENUCHAR => return None,
                    Err(e) => self
                        .commands
                        .cast::<IContextMenu2>()
                        .map_err(|_| e)
                        .and_then(|menu| menu.HandleMenuMsg(message, wparam, lparam)),
                };
                if message == WM_INITMENUPOPUP {
                    self.prune(HMENU(wparam.0 as _));
                }
                handled.ok().map(|()| result)
            }
        }

        /// Runs an entry, unless the app has to do that itself.
        pub fn choose(&self, id: u32, x: i32, y: i32) -> Result<Chosen> {
            match self.handling(id) {
                _ if !(FIRST..=LAST).contains(&id) => return Ok(Chosen::Nothing),
                Handling::Never => return Ok(Chosen::Nothing),
                Handling::App(command) => return Ok(Chosen::Own(command)),
                Handling::Shell => {}
            }
            let verb = self.verb(id).unwrap_or_default();
            // "New" names its entries after the type of file they make.
            let new = match (&self.target, verb.strip_prefix('.')) {
                (Target::Background(PathKey(dir)), Some(ext)) => Some((dir, ext, names(dir))),
                _ => None,
            };
            // Extensions often report failure after they did their work, or
            // when the user cancels. Like Explorer, this leaves errors to them.
            let offset = (id - FIRST) as usize;
            let (verb, at) = ((PCSTR(offset as _), PCWSTR(offset as _)), Some(POINT { x, y }));
            let _ = unsafe { invoke(&self.commands, self.window, &self.target, verb, at) };
            if let Some((dir, ext, before)) = new {
                let mut added = names(dir);
                added.retain(|n| {
                    !before.contains(n) && Path::new(n).extension().is_some_and(|e| e.eq_ignore_ascii_case(ext))
                });
                if let (1, Some(name)) = (added.len(), added.iter().next()) {
                    return Ok(Chosen::Created(PathKey(dir.join(name))));
                }
            }
            Ok(Chosen::Done)
        }
    }

    impl Drop for Menu {
        fn drop(&mut self) {
            let _ = unsafe { DestroyMenu(self.popup) };
        }
    }

    unsafe fn invoke(
        commands: &IContextMenu,
        window: isize,
        target: &Target,
        verb: (PCSTR, PCWSTR),
        at: Option<POINT>,
    ) -> windows::core::Result<()> {
        let dir = match target {
            Target::Items(paths) => paths.first().and_then(|p| p.0.parent()),
            Target::Background(dir) => Some(dir.0.as_path()),
            Target::Computer => None,
        };
        let dir: Option<Vec<u16>> = dir.map(|d| d.as_os_str().encode_wide().chain([0]).collect());
        // Shift is not passed on: it turns copying into moving and recycling
        // into deleting. The thread stays alive, so ASYNCOK is safe.
        let mut mask = SEE_MASK_UNICODE | SEE_MASK_ASYNCOK;
        if at.is_some() {
            mask |= CMIC_MASK_PTINVOKE;
        }
        if GetKeyState(i32::from(VK_CONTROL.0)) < 0 {
            mask |= CMIC_MASK_CONTROL_DOWN;
        }
        let info = CMINVOKECOMMANDINFOEX {
            cbSize: size_of::<CMINVOKECOMMANDINFOEX>() as u32,
            fMask: mask,
            hwnd: HWND(window as _),
            lpVerb: verb.0,
            lpVerbW: verb.1,
            lpDirectoryW: dir.as_ref().map_or(PCWSTR::null(), |d| PCWSTR(d.as_ptr())),
            nShow: SW_SHOWNORMAL.0,
            ptInvoke: at.unwrap_or_default(),
            ..Default::default()
        };
        commands.InvokeCommand((&raw const info).cast())
    }

    /// Takes the window that menus belong to.
    type Job = Box<dyn FnOnce(HWND) + Send>;
    /// Empty once the job has started, or nobody waits for it any more.
    type Slot = Arc<Mutex<Option<Job>>>;

    /// A thread for extensions, which may be slow. It is never stopped: the
    /// windows they leave open and what they put on the clipboard need it.
    /// There is only one, even if it hangs: some extensions crash the program
    /// when two threads use them at once.
    #[derive(Clone)]
    struct Host {
        window: isize,
        jobs: Sender<Slot>,
    }

    static HOST: Mutex<Option<Host>> = Mutex::new(None);
    static REQUESTS: AtomicU64 = AtomicU64::new(0);

    thread_local! {
        static JOBS: OnceCell<Receiver<Slot>> = const { OnceCell::new() };
        /// The request whose menu is being prepared or shown. Other jobs have
        /// to wait.
        static BUSY: Cell<Option<u64>> = const { Cell::new(None) };
        static SHOWN: RefCell<Option<Rc<Menu>>> = const { RefCell::new(None) };
    }

    const WAKE: u32 = WM_APP;
    /// How long a job may wait to start. Menus make way for new jobs, so only
    /// a slow extension can take this long.
    const PATIENCE: Duration = Duration::from_secs(5);
    const PROPERTIES_LIMIT: Duration = Duration::from_secs(10);

    impl Host {
        fn start() -> Result<Self> {
            let (jobs, queue) = channel();
            let (ready, started) = channel();
            std::thread::Builder::new().name("shell menu".into()).spawn(move || unsafe {
                SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
                JOBS.with(|jobs| jobs.set(queue).is_ok());
                let class = WNDCLASSW { lpfnWndProc: Some(handle), lpszClassName: CLASS, ..Default::default() };
                RegisterClassW(&class);
                let window = OleInitialize(None).and_then(|()| {
                    CreateWindowExW(WS_EX_TOOLWINDOW, CLASS, None, WS_POPUP, 0, 0, 0, 0, None, None, None, None)
                });
                let stop = window.is_err();
                let _ = ready.send(window.map(|w| w.0 as isize));
                if stop {
                    return;
                }
                // Goes on even if an extension posts WM_QUIT.
                loop {
                    let mut message = MSG::default();
                    if GetMessageW(&mut message, None, 0, 0).0 > 0 {
                        let _ = TranslateMessage(&message);
                        DispatchMessageW(&message);
                    }
                }
            })?;
            let window = started.recv().map_err(|e| Error::new(Code::OpenFailed, e.to_string()))?.map_err(failed)?;
            Ok(Self { window, jobs })
        }
    }

    const CLASS: PCWSTR = w!("FolderaiShellMenu");

    unsafe extern "system" fn handle(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        match message {
            WAKE => {
                // The message may be left from an earlier menu, for which this
                // one did not wait. Only a later request closes this one.
                if BUSY.get().is_some_and(|request| request != REQUESTS.load(Ordering::SeqCst)) {
                    let _ = EndMenu();
                }
                while BUSY.get().is_none() {
                    let Some(slot) = JOBS.with(|jobs| jobs.get()?.try_recv().ok()) else { break };
                    let job = lock(&slot).take();
                    if let Some(job) = job {
                        job(window);
                    }
                }
                return LRESULT(0);
            }
            WM_INITMENUPOPUP | WM_DRAWITEM | WM_MEASUREITEM | WM_MENUCHAR => {
                let menu = SHOWN.with_borrow(Clone::clone);
                if let Some(result) = menu.and_then(|menu| menu.message(message, wparam, lparam)) {
                    return result;
                }
            }
            _ => {}
        }
        DefWindowProcW(window, message, wparam, lparam)
    }

    /// Runs shell work on the host. Once it has started, waits up to `limit`.
    fn run<T: Send + 'static>(
        limit: Duration,
        work: impl FnOnce(HWND, u64) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let request = REQUESTS.fetch_add(1, Ordering::SeqCst) + 1;
        let (send, result) = channel();
        let job: Job = Box::new(move |host| {
            let _ = send.send(work(host, request));
        });
        let slot = Arc::new(Mutex::new(Some(job)));
        let host = match &mut *lock(&HOST) {
            Some(host) => host.clone(),
            none => none.insert(Host::start()?).clone(),
        };
        let _ = host.jobs.send(Arc::clone(&slot));
        let _ = unsafe { PostMessageW(Some(HWND(host.window as _)), WAKE, WPARAM(0), LPARAM(0)) };
        let mut out = result.recv_timeout(PATIENCE);
        if matches!(out, Err(RecvTimeoutError::Timeout)) {
            let unstarted = lock(&slot).take();
            if unstarted.is_some() {
                return Err(Error::new(Code::InUse, "a shell extension is not responding"));
            }
            out = result.recv_timeout(limit);
        }
        out.unwrap_or_else(|e| Err(Error::new(Code::OpenFailed, e.to_string())))
    }

    struct Busy(HWND);

    impl Busy {
        fn new(host: HWND, request: u64) -> Self {
            BUSY.set(Some(request));
            Self(host)
        }
    }

    impl Drop for Busy {
        fn drop(&mut self) {
            BUSY.set(None);
            let _ = unsafe { PostMessageW(Some(self.0), WAKE, WPARAM(0), LPARAM(0)) };
        }
    }

    /// Returns 0 if nothing was chosen.
    unsafe fn track(menu: &Rc<Menu>, host: HWND, request: u64, x: i32, y: i32) -> u32 {
        let process = |window| {
            let mut id = 0;
            GetWindowThreadProcessId(window, Some(&mut id));
            id
        };
        // Slow extensions gave the user time to do something else. In another
        // program, the menu could not get the focus and would stay open. The
        // app itself is a different process, too.
        let front = process(GetForegroundWindow());
        let elsewhere = ![0, GetCurrentProcessId(), process(HWND(menu.window as _))].contains(&front);
        if elsewhere || request != REQUESTS.load(Ordering::SeqCst) {
            return 0;
        }
        // Otherwise the menu ignores the keyboard, and clicks outside it.
        let _ = SetForegroundWindow(host);
        SHOWN.set(Some(Rc::clone(menu)));
        let id = TrackPopupMenuEx(menu.popup, (TPM_RETURNCMD | TPM_RIGHTBUTTON).0, x, y, host, None).0;
        SHOWN.set(None);
        // Without this, the next menu may close at once.
        let _ = PostMessageW(Some(host), WM_NULL, WPARAM(0), LPARAM(0));
        if GetForegroundWindow() == host {
            let _ = SetForegroundWindow(HWND(menu.window as _));
        }
        id as u32
    }

    /// Shows the menu for files at a screen position in physical pixels, and
    /// waits until it closes. `extended` is for Shift. A later request closes
    /// this menu. Must not run on the thread that owns `window`.
    pub fn show(window: isize, target: Target, x: i32, y: i32, extended: bool, preview: Option<String>) -> Result<Chosen> {
        let items = find(&target)?;
        run(Duration::MAX, move |host, request| {
            let busy = Busy::new(host, request);
            let menu = Rc::new(Menu::with_items(window, target, items, extended)?);
            const PREVIEW: u32 = LAST + 1;
            if let Some(label) = preview.as_deref() {
                let label = windows::core::HSTRING::from(label);
                unsafe { InsertMenuW(menu.popup, 0, MF_BYPOSITION | MF_STRING, PREVIEW as usize, &label) }.map_err(failed)?;
            }
            let id = unsafe { track(&menu, host, request, x, y) };
            // Extensions may open dialogs, where other menus are possible.
            drop(busy);
            if id == PREVIEW && preview.is_some() { return Ok(Chosen::Preview); }
            menu.choose(id, x, y)
        })
    }

    /// Lets another process take the focus, if this one has it.
    pub fn allow_focus(process: u32) {
        let _ = unsafe { AllowSetForegroundWindow(process) };
    }

    /// Opens the Properties window. Must not run on the thread that owns
    /// `window`.
    pub fn properties(window: isize, target: &Target) -> Result<()> {
        let items = find(target)?;
        // The background's menu only knows this command once it is filled.
        let target = match target {
            Target::Background(dir) => Target::Items(vec![dir.clone()]),
            other => other.clone(),
        };
        run(PROPERTIES_LIMIT, move |_, _| unsafe {
            let (commands, _) = commands(window, &target, &items).map_err(failed)?;
            invoke(&commands, window, &target, (s!("properties"), w!("properties")), None).map_err(failed)
        })
    }

    /// Verbs that the app may run by name: what Explorer offers for drives
    /// and is not a command of the app's own.
    const VERBS: [&str; 1] = ["eject"];
    const VERB_LIMIT: Duration = Duration::from_secs(30);

    /// Runs an entry of the menu by its language-independent name, as if it had
    /// been chosen. Must not run on the thread that owns `window`.
    pub fn invoke_verb(window: isize, target: Target, verb: &str) -> Result<()> {
        let verb = verb.to_ascii_lowercase();
        if !VERBS.contains(&verb.as_str()) {
            return Err(Error::new(Code::Unsupported, verb));
        }
        let items = find(&target)?;
        run(VERB_LIMIT, move |_, _| {
            let menu = Menu::with_items(window, target, items, false)?;
            let id = unsafe { menu.entry_for(menu.popup, &verb) }.ok_or_else(|| Error::new(Code::Unsupported, verb.clone()))?;
            let offset = (id - FIRST) as usize;
            let verb = (PCSTR(offset as _), PCWSTR(offset as _));
            // As when chosen: the extension tells the user if it failed.
            let _ = unsafe { invoke(&menu.commands, menu.window, &menu.target, verb, None) };
            Ok(())
        })
    }

    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain([0]).collect()
    }

    fn one(target: &Target) -> Result<&Path> {
        let [PathKey(path)] = target.paths() else { return Err(Code::InvalidPath.into()) };
        crate::platform::check_shell_name(path, Code::OpenFailed)?;
        Ok(path)
    }

    /// Windows' window to choose the app that opens a file, which may also
    /// make it the default. Waits until it closes, and tells whether the
    /// file was opened.
    pub fn open_with(window: isize, target: &Target) -> Result<bool> {
        let file = wide(one(target)?);
        // It is modal, so it gets a thread of its own rather than the host's.
        crate::platform::on_sta(move || unsafe {
            let flags = OPEN_AS_INFO_FLAGS(OAIF_ALLOW_REGISTRATION.0 | OAIF_REGISTER_EXT.0 | OAIF_EXEC.0);
            let info = OPENASINFO { pcszFile: PCWSTR(file.as_ptr()), pcszClass: PCWSTR::null(), oaifInFlags: flags };
            match SHOpenWithDialog(Some(HWND(window as _)), &info) {
                Err(e) if e.code() == ERROR_CANCELLED.to_hresult() => Ok(false),
                done => done.map(|_| true).map_err(failed),
            }
        })
    }

    /// The list of details that Explorer's details pane shows for a type.
    const PREVIEW_DETAILS: PROPERTYKEY =
        PROPERTYKEY { fmtid: GUID::from_u128(0xc9944a21_a406_48fe_8225_aec7e24c211b), pid: 8 };
    /// What the app shows on its own.
    const OWN_DETAILS: [&str; 10] = [
        "System.ItemNameDisplay",
        "System.ItemTypeText",
        "System.ItemType",
        "System.DateModified",
        "System.DateCreated",
        "System.DateAccessed",
        "System.Size",
        "System.FileAttributes",
        "System.ItemFolderPathDisplay",
        "System.Link.TargetParsingPath",
    ];
    const DETAILS_LIMIT: usize = 40;

    fn take(raw: PWSTR) -> String {
        if raw.is_null() {
            return String::new();
        }
        unsafe {
            let text = String::from_utf16_lossy(raw.as_wide());
            CoTaskMemFree(Some(raw.0 as *const _));
            text
        }
    }

    /// Windows' own details of an item, such as a picture's dimensions or a
    /// song's artist, in the user's language. They come from other programs'
    /// property handlers.
    pub fn details(target: &Target) -> Result<Vec<Property>> {
        let file = wide(one(target)?);
        crate::platform::on_sta(move || unsafe {
            let item: IShellItem2 = SHCreateItemFromParsingName(PCWSTR(file.as_ptr()), None).map_err(failed)?;
            let list: IPropertyDescriptionList = item.GetPropertyDescriptionList(&PREVIEW_DETAILS).map_err(failed)?;
            let store: IPropertyStore =
                item.GetPropertyStore(GPS_DEFAULT).or_else(|_| item.GetPropertyStore(GPS_BESTEFFORT)).map_err(failed)?;
            let mut found = Vec::new();
            for i in 0..list.GetCount().map_err(failed)? {
                let Ok(description) = list.GetAt::<IPropertyDescription>(i) else { continue };
                let Ok(name) = description.GetCanonicalName().map(take) else { continue };
                if OWN_DETAILS.contains(&name.as_str()) {
                    continue;
                }
                let Ok(value) = PSFormatPropertyValue(&store, &description, PDFF_DEFAULT).map(take) else { continue };
                let value = value.trim();
                if value.is_empty() {
                    continue;
                }
                let label = description.GetDisplayName().map(take).ok().filter(|l| !l.trim().is_empty());
                found.push(Property { label: label.unwrap_or_else(|| name.clone()), name, value: value.to_owned() });
                if found.len() == DETAILS_LIMIT {
                    break;
                }
            }
            Ok(found)
        })
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn a_hung_extension_does_not_hang_callers() {
            let (release, hang) = channel::<()>();
            let (send, begun) = channel();
            let stuck = std::thread::spawn(move || {
                run(Duration::ZERO, move |_, _| {
                    let _ = send.send(());
                    let _ = hang.recv();
                    Ok(())
                })
            });
            begun.recv().unwrap();
            let refused = run(Duration::MAX, |_, _| -> Result<()> { panic!("ran after it was refused") });
            assert_eq!(refused.unwrap_err().code, Code::InUse);
            assert_eq!(stuck.join().unwrap().unwrap_err().code, Code::OpenFailed);
            drop(release);
            assert_eq!(run(Duration::MAX, |_, _| Ok(1)).unwrap(), 1);
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;
    use crate::Code;

    pub fn show(_window: isize, _target: Target, _x: i32, _y: i32, _extended: bool, _preview: Option<String>) -> Result<Chosen> {
        Err(Code::OpenFailed.into())
    }

    pub fn allow_focus(_process: u32) {}

    pub fn properties(_window: isize, _target: &Target) -> Result<()> {
        Err(Code::OpenFailed.into())
    }

    /// Only `eject` has a meaning here.
    pub fn invoke_verb(_window: isize, target: Target, verb: &str) -> Result<()> {
        match (&target, verb) {
            (Target::Items(items), "eject") if items.len() == 1 => crate::platform::eject(&items[0].0),
            _ => Err(Code::Unsupported.into()),
        }
    }

    /// The desktop's window to choose the app, as Windows has one. Finder
    /// only lists the apps, as `platform::apps_for` does.
    #[cfg(all(unix, not(target_os = "macos")))]
    pub fn open_with(_window: isize, target: &Target) -> Result<bool> {
        let Target::Items(items) = target else { return Err(Code::InvalidPath.into()) };
        let [crate::PathKey(path)] = items.as_slice() else { return Err(Code::InvalidPath.into()) };
        crate::platform::portal::open_with(path)
    }

    #[cfg(not(all(unix, not(target_os = "macos"))))]
    pub fn open_with(_window: isize, _target: &Target) -> Result<bool> {
        Err(Code::Unsupported.into())
    }

    /// Spotlight's details of a file. Elsewhere none are kept.
    pub fn details(target: &Target) -> Result<Vec<crate::details::Property>> {
        let Target::Items(items) = target else { return Ok(vec![]) };
        let [crate::PathKey(_path)] = items.as_slice() else { return Ok(vec![]) };
        #[cfg(target_os = "macos")]
        return Ok(crate::platform::spotlight::details(_path));
        #[cfg(not(target_os = "macos"))]
        Ok(vec![])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shell_never_changes_files_itself() {
        for (verb, command) in [
            ("cut", Command::Cut),
            ("copy", Command::Copy),
            ("paste", Command::Paste),
            ("link", Command::Link),
            ("Delete", Command::Delete),
            ("Windows.delete", Command::Delete),
            ("rename", Command::Rename),
            ("NewFolder", Command::NewFolder),
        ] {
            assert_eq!(handling(Some(verb), false, false), Handling::App(command), "{verb}");
        }
        for verb in ["Windows.PermanentDelete", "Windows.RecycleBin.Empty", "moveto", "copyto", "pastelink", "format", "undo"] {
            assert_eq!(handling(Some(verb), false, false), Handling::Never, "{verb}");
        }
        for verb in [None, Some(""), Some("copyaspath"), Some("properties"), Some(".txt"), Some("open")] {
            assert_eq!(handling(verb, false, false), Handling::Shell, "{verb:?}");
        }
        assert_eq!(handling(Some("open"), true, false), Handling::App(Command::Open));
    }

    #[test]
    fn drives_and_this_pc_are_not_changed() {
        for verb in ["cut", "Delete", "Windows.delete", "rename", "format"] {
            assert_eq!(handling(Some(verb), true, true), Handling::Never, "{verb}");
        }
        assert_eq!(handling(Some("link"), true, true), Handling::Shell);
        assert_eq!(handling(Some("paste"), true, true), Handling::App(Command::Paste));
        for folders in [false, true] {
            assert_eq!(handling(Some("open"), folders, true), Handling::App(Command::Open));
        }
    }
}
