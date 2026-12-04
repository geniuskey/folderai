//! The shell's real menus. They are only ever shown on another desktop, where
//! nobody sees them and they get no input.
#![cfg(windows)]

use folderai_core::shell_menu::{self, Chosen, Command, Menu, Target};
use folderai_core::ops::Mode;
use folderai_core::{paths, transfer, Code, PathKey};
use std::fs;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::channel;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};
use windows::core::{w, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::System::Ole::OleInitialize;
use windows::Win32::System::StationsAndDesktops::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Input::KeyboardAndMouse::{VIRTUAL_KEY, VK_ESCAPE, VK_RETURN, VK_RIGHT, VK_UP};
use windows::Win32::UI::WindowsAndMessaging::*;

/// Some extensions, such as Beyond Compare 5's, crash when two threads use
/// them at once. The app only ever uses one.
fn alone() -> MutexGuard<'static, ()> {
    static ALONE: Mutex<()> = Mutex::new(());
    folderai_core::lock(&ALONE)
}

fn key(p: &Path) -> PathKey {
    PathKey(p.to_path_buf())
}

/// The shell may turn a short name such as `RUNNER~1` into this.
fn long(p: &Path) -> PathBuf {
    paths::parse_user_path(p.canonicalize().unwrap().to_str().unwrap()).unwrap()
}

fn items(paths: &[&Path]) -> Target {
    Target::Items(paths.iter().map(|p| key(p)).collect())
}

fn system_drive() -> Target {
    items(&[Path::new(&(std::env::var("SystemDrive").unwrap() + "\\"))])
}

struct Sample {
    _tmp: tempfile::TempDir,
    dir: PathBuf,
    file: PathBuf,
    other: PathBuf,
    folder: PathBuf,
}

fn sample() -> Sample {
    let tmp = tempfile::tempdir().unwrap();
    let dir = long(tmp.path()).join("받는 곳 📁");
    let (file, other, folder) = (dir.join("문서 📄.txt"), dir.join("b.txt"), dir.join("폴더 📁"));
    fs::create_dir_all(&folder).unwrap();
    fs::write(&file, "x").unwrap();
    fs::write(&other, "y").unwrap();
    Sample { _tmp: tmp, dir, file, other, folder }
}

fn open(target: Target, extended: bool) -> Menu {
    unsafe { OleInitialize(None).unwrap() };
    Menu::new(0, target, extended).unwrap()
}

struct Entry {
    id: u32,
    verb: String,
    submenu: HMENU,
}

/// Opens one level of the menu. Separators are `None`.
fn level(menu: &Menu, popup: HMENU) -> Vec<Option<Entry>> {
    menu.message(WM_INITMENUPOPUP, WPARAM(popup.0 as usize), LPARAM(0));
    let entry = |i: i32| {
        let mut info = MENUITEMINFOW {
            cbSize: size_of::<MENUITEMINFOW>() as u32,
            fMask: MIIM_FTYPE | MIIM_ID | MIIM_SUBMENU,
            ..Default::default()
        };
        unsafe { GetMenuItemInfoW(popup, i as u32, true, &mut info).unwrap() };
        let verb = menu.verb(info.wID).unwrap_or_default();
        (!info.fType.contains(MFT_SEPARATOR)).then_some(Entry { id: info.wID, verb, submenu: info.hSubMenu })
    };
    (0..unsafe { GetMenuItemCount(Some(popup)) }).map(entry).collect()
}

/// Opens every submenu.
fn entries(menu: &Menu, popup: HMENU) -> Vec<Entry> {
    let mut out = Vec::new();
    for entry in level(menu, popup).into_iter().flatten() {
        let submenu = entry.submenu;
        out.push(entry);
        if !submenu.is_invalid() {
            out.extend(entries(menu, submenu));
        }
    }
    out
}

fn find(menu: &Menu, verb: &str) -> Option<u32> {
    entries(menu, menu.popup()).iter().find(|e| e.verb.eq_ignore_ascii_case(verb)).map(|e| e.id)
}

#[test]
fn the_app_does_what_could_lose_files() {
    let _alone = alone();
    let s = sample();
    for (target, extended) in [
        (items(&[&s.file]), false),
        (items(&[&s.file]), true),
        (items(&[&s.file, &s.other]), false),
        (items(&[&s.file, &s.folder]), true),
        (items(&[&s.folder]), true),
    ] {
        let menu = open(target.clone(), extended);
        for (verb, command) in [
            ("cut", Command::Cut),
            ("copy", Command::Copy),
            ("link", Command::Link),
            ("delete", Command::Delete),
            ("rename", Command::Rename),
        ] {
            let id = find(&menu, verb).unwrap_or_else(|| panic!("no {verb} for {target:?}"));
            assert_eq!(menu.choose(id, 0, 0).unwrap(), Chosen::Own(command));
        }
        assert!(find(&menu, "properties").is_some());
        for outside in [0, 0x8000, u32::MAX] {
            assert_eq!(menu.choose(outside, 0, 0).unwrap(), Chosen::Nothing);
        }
    }
    assert_eq!(fs::read_dir(&s.dir).unwrap().count(), 3);
}

#[test]
fn folders_open_in_the_app() {
    let _alone = alone();
    let s = sample();
    let menu = open(items(&[&s.folder]), false);
    let id = find(&menu, "open").unwrap();
    assert_eq!(menu.choose(id, 0, 0).unwrap(), Chosen::Own(Command::Open));
}

#[test]
fn drives_cannot_be_formatted() {
    let _alone = alone();
    let menu = open(system_drive(), true);
    assert!(find(&menu, "properties").is_some());
    assert_eq!(find(&menu, "format"), None);
    let entries = level(&menu, menu.popup());
    assert!(entries.windows(2).all(|pair| pair[0].is_some() || pair[1].is_some()), "two separators in a row");
}

/// Their "link" is the shell's, so it must never be chosen here.
#[test]
fn drives_and_this_pc_open_in_the_app_and_are_not_changed() {
    let _alone = alone();
    for target in [system_drive(), Target::Computer] {
        for extended in [false, true] {
            let menu = open(target.clone(), extended);
            let id = find(&menu, "open").unwrap_or_else(|| panic!("no open for {target:?}"));
            assert_eq!(menu.choose(id, 0, 0).unwrap(), Chosen::Own(Command::Open));
            for verb in ["link", "properties"] {
                assert!(find(&menu, verb).is_some(), "no {verb} for {target:?}");
            }
            for verb in ["cut", "delete", "rename", "format"] {
                assert_eq!(find(&menu, verb), None, "{verb} for {target:?}");
            }
        }
    }
}

#[test]
fn the_background_makes_new_items_and_replaces_none() {
    let _alone = alone();
    let s = sample();
    let menu = open(Target::Background(key(&s.dir)), true);
    for needs_view in ["view", "arrange", "groupby", "refresh", "undo", "redo"] {
        assert_eq!(find(&menu, needs_view), None);
    }
    let folder = find(&menu, "NewFolder").unwrap();
    assert_eq!(menu.choose(folder, 0, 0).unwrap(), Chosen::Own(Command::NewFolder));
    assert_eq!(fs::read_dir(&s.dir).unwrap().count(), 3);

    let usual = [".txt", ".bmp", ".zip"];
    let (verb, id) = usual.iter().find_map(|v| Some((v, find(&menu, v)?))).expect("no file to make");
    let made = || match menu.choose(id, 0, 0).unwrap() {
        Chosen::Created(PathKey(path)) => path,
        other => panic!("{other:?}"),
    };
    let first = made();
    assert_eq!((first.parent(), first.extension()), (Some(s.dir.as_path()), Some(verb[1..].as_ref())));
    fs::write(&first, "kept").unwrap();
    let second = made();
    assert_ne!(first, second);
    assert_eq!(fs::read_to_string(&first).unwrap(), "kept");
    assert_eq!(fs::read_dir(&s.dir).unwrap().count(), 5);
}

#[test]
fn unusable_targets_are_refused() {
    let _alone = alone();
    let s = sample();
    let inside = s.folder.join("b.txt");
    fs::write(&inside, "z").unwrap();
    for (target, code) in [
        (items(&[]), Code::InvalidPath),
        // The shell would take the second one for the "b.txt" next to the first.
        (items(&[&s.file, &inside]), Code::InvalidPath),
        (items(&[&s.dir.join("b.txt.")]), Code::InvalidPath),
        (Target::Background(key(&s.dir.join("폴더 "))), Code::InvalidPath),
        (items(&[&s.dir.join("missing")]), Code::NotFound),
    ] {
        assert_eq!(shell_menu::properties(0, &target).unwrap_err().code, code, "{target:?}");
        assert_eq!(shell_menu::show(0, target, 0, 0, false, None).unwrap_err().code, code);
    }
}

const HIDDEN: &str = "folderai-hidden-";
/// Only ever in a window station of its own, which has its own clipboard.
const ISOLATED: &str = "folderai-isolated-";

unsafe fn name_of(object: HANDLE) -> String {
    let mut name = [0u16; 64];
    let len = size_of_val(&name) as u32;
    GetUserObjectInformationW(object, UOI_NAME, Some(name.as_mut_ptr().cast()), len, None).unwrap();
    String::from_utf16_lossy(&name).trim_end_matches('\0').to_owned()
}

fn is_on(desktop: &str) -> bool {
    unsafe { name_of(HANDLE(GetThreadDesktop(GetCurrentThreadId()).unwrap().0)) }.starts_with(desktop)
}

/// Runs one test of this file again, on a new desktop. Menus cannot be shown
/// on the isolated one, and making it must not disturb other tests.
fn run_on(desktop: &str, test: &str) {
    const DESKTOP_ALL_ACCESS: u32 = 0x01ff;
    const WINSTA_ALL_ACCESS: u32 = 0x037f;
    unsafe {
        let usual = GetProcessWindowStation().unwrap();
        let station = (desktop == ISOLATED).then(|| {
            assert!(is_on(HIDDEN));
            let station = CreateWindowStationW(None, 0, WINSTA_ALL_ACCESS, None).unwrap();
            SetProcessWindowStation(station).unwrap();
            station
        });
        static MADE: AtomicU32 = AtomicU32::new(0);
        let name = format!("{desktop}{}-{}", std::process::id(), MADE.fetch_add(1, Ordering::Relaxed));
        let no_flags = DESKTOP_CONTROL_FLAGS(0);
        let desktop = CreateDesktopW(&HSTRING::from(&name), None, None, no_flags, DESKTOP_ALL_ACCESS, None);
        SetProcessWindowStation(usual).unwrap();
        let desktop = desktop.unwrap();
        let path = format!("{}\\{name}", name_of(HANDLE(station.unwrap_or(usual).0)));
        let exe = std::env::current_exe().unwrap();
        let command = format!("\"{}\" {test} --exact --nocapture", exe.display());
        let mut command: Vec<u16> = command.encode_utf16().chain([0]).collect();
        let mut path: Vec<u16> = path.encode_utf16().chain([0]).collect();
        let startup = STARTUPINFOW {
            cb: size_of::<STARTUPINFOW>() as u32,
            lpDesktop: PWSTR(path.as_mut_ptr()),
            dwFlags: STARTF_USESTDHANDLES,
            hStdOutput: HANDLE(std::io::stdout().as_raw_handle()),
            hStdError: HANDLE(std::io::stderr().as_raw_handle()),
            ..Default::default()
        };
        let mut process = PROCESS_INFORMATION::default();
        let text = Some(PWSTR(command.as_mut_ptr()));
        let flags = PROCESS_CREATION_FLAGS(0);
        CreateProcessW(PCWSTR::null(), text, None, None, true, flags, None, None, &startup, &mut process).unwrap();
        if WaitForSingleObject(process.hProcess, 120_000) != WAIT_OBJECT_0 {
            TerminateProcess(process.hProcess, 2).unwrap();
            WaitForSingleObject(process.hProcess, INFINITE);
        }
        let mut code = 0;
        GetExitCodeProcess(process.hProcess, &mut code).unwrap();
        CloseHandle(process.hThread).unwrap();
        CloseHandle(process.hProcess).unwrap();
        CloseDesktop(desktop).unwrap();
        if let Some(station) = station {
            CloseWindowStation(station).unwrap();
        }
        assert_eq!(code, 0);
    }
}

fn wait_for<T>(what: &str, mut found: impl FnMut() -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        if let Some(found) = found() {
            return found;
        }
        assert!(start.elapsed() < Duration::from_secs(20), "waited too long for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The menus on screen, with the innermost first.
fn shown() -> Vec<HMENU> {
    const MN_GETHMENU: u32 = 0x1e1;
    let mut out = Vec::new();
    let mut last = None;
    while let Ok(window) = unsafe { FindWindowExW(None, last, w!("#32768"), None) } {
        if unsafe { IsWindowVisible(window) }.as_bool() {
            out.push(HMENU(unsafe { SendMessageW(window, MN_GETHMENU, None, None) }.0 as _));
        }
        last = Some(window);
    }
    out
}

/// The menu takes keys from its thread's messages.
fn press(keys: &[VIRTUAL_KEY]) {
    let host = unsafe { FindWindowW(w!("FolderaiShellMenu"), None).unwrap() };
    for key in keys {
        unsafe { PostMessageW(Some(host), WM_KEYDOWN, WPARAM(usize::from(key.0)), LPARAM(1)).unwrap() };
    }
}

fn sheet() -> Option<HWND> {
    let window = unsafe { FindWindowW(w!("#32770"), None) }.ok()?;
    unsafe { IsWindowVisible(window) }.as_bool().then_some(window)
}

/// Closes a property sheet, some time after the call that opened it.
fn close_sheet() {
    let window = wait_for("a property sheet", sheet);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(sheet(), Some(window), "the sheet closed by itself");
    unsafe { PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0)).unwrap() };
    wait_for("the sheet to close", || sheet().is_none().then_some(()));
}

#[test]
fn menus_are_shown_one_at_a_time_and_windows_stay_open() {
    let _alone = alone();
    if !is_on(HIDDEN) {
        return run_on(HIDDEN, "menus_are_shown_one_at_a_time_and_windows_stay_open");
    }
    let s = sample();
    let (send, app) = channel();
    std::thread::spawn(move || unsafe {
        let (style, class) = (WS_OVERLAPPEDWINDOW | WS_VISIBLE, w!("STATIC"));
        let window =
            CreateWindowExW(WINDOW_EX_STYLE(0), class, w!("app"), style, 0, 0, 300, 300, None, None, None, None);
        send.send(window.unwrap().0 as isize).unwrap();
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).as_bool() {
            DispatchMessageW(&message);
        }
    });
    let app = app.recv().unwrap();
    let show = |target: Target| {
        let (send, result) = channel();
        std::thread::spawn(move || send.send(shell_menu::show(app, target, 40, 40, false, None)));
        result
    };
    let one = || shown().first().copied();
    // Must be called while no menu is shown, as that uses another thread.
    let keys_to = |target: Target, verb: &str| {
        let menu = open(target, false);
        let from_end = level(&menu, menu.popup()).iter().rev().flatten().position(|e| e.verb == verb).unwrap();
        vec![VK_UP; from_end + 1]
    };
    let file = || items(&[&s.file]);
    let seconds = Duration::from_secs(20);

    let first = show(file());
    wait_for("a menu", one);
    assert!(first.try_recv().is_err(), "returned before the menu closed");
    let second = show(items(&[&s.folder]));
    assert_eq!(first.recv_timeout(seconds).unwrap().unwrap(), Chosen::Nothing);
    wait_for("the second menu", one);
    std::thread::sleep(Duration::from_millis(500));
    assert!(one().is_some(), "the second menu closed on its own");
    press(&[VK_ESCAPE]);
    assert_eq!(second.recv_timeout(seconds).unwrap().unwrap(), Chosen::Nothing);
    wait_for("the menu to close", || shown().is_empty().then_some(()));

    let computer = show(Target::Computer);
    wait_for("the menu of This PC", one);
    press(&[VK_ESCAPE]);
    assert_eq!(computer.recv_timeout(seconds).unwrap().unwrap(), Chosen::Nothing);
    wait_for("the menu to close", || shown().is_empty().then_some(()));

    let to_delete = keys_to(file(), "delete");
    let chosen = show(file());
    wait_for("a menu", one);
    press(&to_delete);
    press(&[VK_RETURN]);
    assert_eq!(chosen.recv_timeout(seconds).unwrap().unwrap(), Chosen::Own(Command::Delete));
    assert!(s.file.exists());

    // The submenu is empty until it opens.
    let to_new = keys_to(Target::Background(key(&s.dir)), "New");
    let chosen = show(Target::Background(key(&s.dir)));
    wait_for("a menu", one);
    press(&to_new);
    press(&[VK_RIGHT]);
    wait_for("the submenu", || (shown().len() == 2).then_some(()));
    assert!(unsafe { GetMenuItemCount(one()) } > 2);
    press(&[VK_RETURN]);
    assert_eq!(chosen.recv_timeout(seconds).unwrap().unwrap(), Chosen::Own(Command::NewFolder));

    let mixed = items(&[&s.file, &s.folder]);
    for target in [file(), mixed, Target::Background(key(&s.dir)), system_drive()] {
        let chosen = show(target.clone());
        wait_for("a menu", one);
        press(&[VK_UP, VK_RETURN]);
        assert_eq!(chosen.recv_timeout(seconds).unwrap().unwrap(), Chosen::Done);
        close_sheet();

        shell_menu::properties(app, &target).unwrap();
        close_sheet();
    }
}

#[test]
fn the_app_pastes() {
    let _alone = alone();
    if !is_on(ISOLATED) {
        return run_on(if is_on(HIDDEN) { ISOLATED } else { HIDDEN }, "the_app_pastes");
    }
    let s = sample();
    transfer::write_clipboard(0, &[key(&s.file)], Mode::Copy).unwrap();
    for target in [items(&[&s.folder]), system_drive()] {
        let menu = open(target, true);
        let paste = find(&menu, "paste").unwrap();
        assert_eq!(menu.choose(paste, 0, 0).unwrap(), Chosen::Own(Command::Paste));
        assert_eq!(find(&menu, "pastelink"), None);
    }
    assert_eq!(find(&open(Target::Computer, true), "paste"), None);
    assert_eq!(fs::read_dir(&s.folder).unwrap().count(), 0);
}
