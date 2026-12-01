//! Drops and the clipboard, through the same interfaces other programs use.
#![cfg(windows)]

use folderai_core::ops::{self, Mode};
use folderai_core::transfer::{self, Action, DropZone, Event, Items, Labels};
use folderai_core::{paths, PathKey};
use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use windows::core::{w, Interface};
use windows::Win32::Foundation::{HWND, POINTL};
use windows::Win32::System::Com::{IDataObject, DVASPECT_CONTENT, FORMATETC, TYMED_HGLOBAL};
use windows::Win32::System::DataExchange::RegisterClipboardFormatW;
use windows::Win32::System::Ole::*;
use windows::Win32::System::SystemServices::{MK_CONTROL, MK_LBUTTON, MODIFIERKEYS_FLAGS};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

fn key(p: &Path) -> PathKey {
    PathKey(p.to_path_buf())
}

/// Other programs may turn a short name such as `RUNNER~1` into this.
fn long(p: &Path) -> PathBuf {
    paths::parse_user_path(p.canonicalize().unwrap().to_str().unwrap()).unwrap()
}

unsafe fn window(parent: Option<HWND>) -> HWND {
    let style = if parent.is_some() { WS_CHILD } else { WS_POPUP };
    CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), None, style, 0, 0, 100, 100, parent, None, None, None).unwrap()
}

/// What Explorer puts into a drag of one file.
unsafe fn shell_data(path: &Path) -> IDataObject {
    let path: Vec<u16> = path.to_str().unwrap().encode_utf16().chain([0]).collect();
    let item: IShellItem = SHCreateItemFromParsingName(windows::core::PCWSTR(path.as_ptr()), None).unwrap();
    item.BindToHandler(None, &BHID_DataObject).unwrap()
}

unsafe fn description(data: &IDataObject) -> DROPDESCRIPTION {
    let format = FORMATETC {
        cfFormat: RegisterClipboardFormatW(CFSTR_DROPDESCRIPTION) as u16,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    };
    let mut medium = data.GetData(&format).unwrap();
    let text = *(medium.u.hGlobal.0 as *const *const DROPDESCRIPTION);
    let text = std::ptr::read_unaligned(text);
    ReleaseStgMedium(&mut medium);
    text
}

#[test]
fn a_drop_from_explorer_is_described_and_never_asks_it_to_delete() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = long(tmp.path());
    let (file, dest) = (dir.join("원본 📄.txt"), dir.join("받는 곳"));
    fs::write(&file, "x").unwrap();
    fs::create_dir(&dest).unwrap();
    unsafe {
        OleInitialize(None).unwrap();
        let parent = window(None);
        let child = window(Some(parent));
        let zone = Arc::new(DropZone::default());
        let events = Rc::new(RefCell::new(Vec::new()));
        let seen = Rc::clone(&events);
        transfer::attach(parent.0 as isize, Arc::clone(&zone), move |e| seen.borrow_mut().push(e));
        // OLE keeps the registered target here.
        let raw = GetPropW(child, w!("OleDropTargetInterface")).0;
        let target = IDropTarget::from_raw_borrowed(&raw).expect("no drop target").clone();

        let data = shell_data(&file);
        let at = POINTL { x: 10, y: 20 };
        let all = DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK;
        let mut effect = all;
        target.DragEnter(&data, MK_LBUTTON, at, &mut effect).unwrap();
        let Event::Over { session, .. } = events.borrow()[0] else { panic!("{events:?}") };
        let labels = || Labels { copy: "copy %1".into(), move_: "move %1".into(), link: "link %1".into() };
        zone.hover(session, 1, Some((dest.clone(), "Target".into())), labels());

        let over = |keys: MODIFIERKEYS_FLAGS| {
            let mut effect = all;
            target.DragOver(keys, at, &mut effect).unwrap();
            let text = description(&data);
            let (image, message, insert) = (text.r#type, text.szMessage, text.szInsert);
            let string = |s: [u16; 260]| String::from_utf16_lossy(&s).trim_end_matches('\0').to_owned();
            (effect, image, string(message), string(insert))
        };
        assert_eq!(over(MK_LBUTTON), (DROPEFFECT_MOVE, DROPIMAGE_MOVE, "move %1".into(), "Target".into()));
        let copy = over(MK_LBUTTON | MK_CONTROL);
        assert_eq!(copy, (DROPEFFECT_COPY, DROPIMAGE_COPY, "copy %1".into(), "Target".into()));
        zone.hover(session, 2, None, labels());
        assert_eq!(over(MK_LBUTTON).0, DROPEFFECT_NONE);
        zone.hover(session, 3, Some((dest.clone(), "Target".into())), labels());
        assert_eq!(over(MK_LBUTTON).0, DROPEFFECT_MOVE);

        let mut effect = all;
        target.Drop(&data, MODIFIERKEYS_FLAGS(0), at, &mut effect).unwrap();
        assert_eq!(effect, DROPEFFECT_COPY, "the source would delete its own files");
        assert!(matches!(events.borrow().last(), Some(Event::Drop { session: s, .. }) if *s == session));
        let dropped = zone.take(session, &dest).unwrap().unwrap();
        assert_eq!((dropped.action, dropped.ask), (Action::Move, false));
        assert_eq!(dropped.sources, [key(&file)]);
        assert!(file.exists());

        // Something that holds no files is refused.
        let empty: IDataObject = SHCreateDataObject(None, None, None::<&IDataObject>).unwrap();
        let mut effect = all;
        let before = events.borrow().len();
        target.DragEnter(&empty, MK_LBUTTON, at, &mut effect).unwrap();
        assert_eq!((effect, events.borrow().len()), (DROPEFFECT_NONE, before));
        target.DragLeave().unwrap();
        DestroyWindow(parent).unwrap();
    }
}

#[test]
fn shortcuts_point_to_their_target_and_replace_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("문서.txt");
    fs::write(&file, "x").unwrap();
    for name in ["문서.txt - 바로 가기.lnk", "문서.txt - 바로 가기 (2).lnk"] {
        let report = ops::create_shortcuts(&[key(&file)], tmp.path(), "{0} - 바로 가기");
        assert_eq!(report.created, [key(&tmp.path().join(name))], "{report:?}");
    }
    assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 3, "a temporary file was left behind");
    // WScript.Shell would be simpler, but it cannot read Korean names everywhere.
    let script = format!(
        "(New-Object -ComObject Shell.Application).Namespace('{}').ParseName('{}').GetLink.Path",
        tmp.path().display(),
        "문서.txt - 바로 가기.lnk",
    );
    let utf8 = format!("[Console]::OutputEncoding = [Text.Encoding]::UTF8; {script}");
    let out = std::process::Command::new("powershell").args(["-NoProfile", "-Command", &utf8]).output().unwrap();
    let target = String::from_utf8(out.stdout).unwrap();
    assert!(target.trim().ends_with("문서.txt"), "{target}");
}

#[test]
fn missing_files_cannot_be_dragged() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("a.txt");
    fs::write(&file, "x").unwrap();
    assert!(Items::find(&[key(&file)]).is_ok());
    assert!(Items::find(&[key(&file), key(&tmp.path().join("missing"))]).is_err());
    // The shell would take this for "a.txt".
    assert!(Items::find(&[key(&tmp.path().join("a.txt."))]).is_err());
}

#[test]
#[ignore = "replaces what is on the clipboard"]
fn the_clipboard_is_shared_with_explorer() {
    let powershell = |script: &str| {
        let utf8 = format!("[Console]::OutputEncoding = [Text.Encoding]::UTF8; {script}");
        let out =
            std::process::Command::new("powershell").args(["-NoProfile", "-STA", "-Command", &utf8]).output().unwrap();
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    let tmp = tempfile::tempdir().unwrap();
    let file = long(tmp.path()).join("문서 📄.txt");
    fs::write(&file, "x").unwrap();
    let files = [key(&file)];
    let owner = unsafe { window(None) };
    for mode in [Mode::Copy, Mode::Move] {
        transfer::write_clipboard(owner.0 as isize, &files, mode).unwrap();
        assert_eq!(powershell("(Get-Clipboard -Format FileDropList).FullName"), file.to_str().unwrap());
        let clip = transfer::read_clipboard().unwrap().unwrap();
        assert_eq!((clip.mode, clip.paths), (mode, files.to_vec()));
    }
    transfer::clear_clipboard(owner.0 as isize, &[key(tmp.path())]).unwrap();
    assert!(transfer::read_clipboard().unwrap().is_some(), "other files were cleared");
    transfer::clear_clipboard(owner.0 as isize, &files).unwrap();
    assert!(transfer::read_clipboard().unwrap().is_none());
    powershell(&format!("Set-Clipboard -Path '{}'", file.display()));
    let clip = transfer::read_clipboard().unwrap().unwrap();
    assert_eq!((clip.mode, clip.paths), (Mode::Copy, files.to_vec()));
    powershell("Set-Clipboard -Value 'text'");
    assert!(transfer::read_clipboard().unwrap().is_none());
}
