//! Drops of contents that are not files yet, such as mail attachments. The
//! source lives on its own thread, so COM treats it like another program.
#![cfg(windows)]

use folderai_core::progress::Progress;
use folderai_core::ops::{self, Mode, OnConflict};
use folderai_core::transfer::{self, Action, DropZone, Event, Labels};
use folderai_core::{lock, paths, Code, PathKey};
use std::cell::{Cell, RefCell};
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{mpsc, Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};
use windows::core::{implement, w, AgileReference, Interface, Ref, Result, BOOL, HRESULT, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL};
use windows::Win32::System::Com::StructuredStorage::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::DataExchange::RegisterClipboardFormatW;
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Ole::*;
use windows::Win32::System::SystemServices::*;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const ALL: DROPEFFECT = DROPEFFECT(7);

// ---- The source

#[derive(Clone)]
enum Contents {
    Stream(Vec<u8>),
    /// Fails after some bytes.
    Broken(Vec<u8>),
    /// Waits for a signal before each read.
    Slow(Vec<u8>),
    Memory(Vec<u8>),
    Storage,
    Nothing,
}

#[derive(Clone)]
struct Item {
    name: String,
    contents: Contents,
    size: Option<u64>,
    time: Option<FILETIME>,
    dir: bool,
}

fn item(name: &str, contents: Contents) -> Item {
    Item { name: name.into(), contents, size: None, time: None, dir: false }
}

fn stream(name: &str, text: &str) -> Item {
    item(name, Contents::Stream(text.into()))
}

#[derive(Default)]
struct Log {
    /// How often contents and their list were asked for.
    contents: AtomicUsize,
    lists: AtomicUsize,
    /// The result and effect that ended an asynchronous operation.
    ended: Mutex<Option<(HRESULT, u32)>>,
}

#[derive(Default)]
struct Offer {
    items: Vec<Item>,
    /// Other formats, each with its raw contents.
    others: Vec<(u16, Vec<u8>)>,
    /// A file that is only written once the list of files is asked for.
    extract: Option<PathBuf>,
    asynchronous: bool,
    go: Option<mpsc::Receiver<()>>,
}

fn id(name: PCWSTR) -> u16 {
    unsafe { RegisterClipboardFormatW(name) as u16 }
}

fn format(id: u16, tymed: TYMED) -> FORMATETC {
    FORMATETC {
        cfFormat: id,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: tymed.0 as u32,
    }
}

fn memory(bytes: &[u8]) -> STGMEDIUM {
    let mut medium = STGMEDIUM { tymed: TYMED_HGLOBAL.0 as u32, ..Default::default() };
    unsafe {
        let memory = GlobalAlloc(GMEM_MOVEABLE, bytes.len()).unwrap();
        if !bytes.is_empty() {
            GlobalLock(memory).cast::<u8>().copy_from_nonoverlapping(bytes.as_ptr(), bytes.len());
            let _ = GlobalUnlock(memory);
        }
        medium.u.hGlobal = memory;
    }
    medium
}

fn raw<T>(value: &T) -> &[u8] {
    unsafe { std::slice::from_raw_parts((&raw const *value).cast::<u8>(), size_of_val(value)) }
}

fn list(items: &[Item]) -> Vec<u8> {
    let mut out = (items.len() as u32).to_ne_bytes().to_vec();
    for item in items {
        let mut d = FILEDESCRIPTORW { dwFlags: FD_ATTRIBUTES.0 as u32, ..Default::default() };
        d.dwFileAttributes = if item.dir { FILE_ATTRIBUTE_DIRECTORY.0 } else { FILE_ATTRIBUTE_NORMAL.0 };
        let mut name = [0; 260];
        name.iter_mut().zip(item.name.encode_utf16()).for_each(|(to, unit)| *to = unit);
        d.cFileName = name;
        if let Some(size) = item.size {
            d.dwFlags |= FD_FILESIZE.0 as u32;
            d.nFileSizeHigh = (size >> 32) as u32;
            d.nFileSizeLow = size as u32;
        }
        if let Some(time) = item.time {
            d.dwFlags |= FD_WRITESTIME.0 as u32;
            d.ftLastWriteTime = time;
        }
        out.extend(raw(&d));
    }
    out
}

unsafe fn message_file() -> Result<IStorage> {
    let bytes = CreateILockBytesOnHGlobal(None, true)?;
    let mode = STGM_CREATE | STGM_READWRITE | STGM_SHARE_EXCLUSIVE;
    let storage = StgCreateDocfileOnILockBytes(&bytes, mode, 0)?;
    storage.CreateStream(w!("subject"), mode, 0, 0)?.Write(b"hello".as_ptr().cast(), 5, None).ok()?;
    storage.Commit(STGC_DEFAULT.0 as u32)?;
    Ok(storage)
}

#[implement(IDataObject, IDataObjectAsyncCapability, Agile = false)]
struct Source {
    offer: RefCell<Offer>,
    log: Arc<Log>,
    busy: Cell<bool>,
}

#[allow(non_snake_case)]
impl IDataObject_Impl for Source_Impl {
    fn GetData(&self, wanted: *const FORMATETC) -> Result<STGMEDIUM> {
        let wanted = unsafe { *wanted };
        let mut offer = self.offer.borrow_mut();
        if wanted.cfFormat == CF_HDROP.0 {
            if let Some(file) = offer.extract.take() {
                fs::write(file, "extracted").unwrap();
            }
        }
        if let Some((_, bytes)) = offer.others.iter().find(|(id, _)| *id == wanted.cfFormat) {
            return Ok(memory(bytes));
        }
        if wanted.cfFormat == id(CFSTR_FILEDESCRIPTORW) && !offer.items.is_empty() {
            self.log.lists.fetch_add(1, SeqCst);
            return Ok(memory(&list(&offer.items)));
        }
        if wanted.cfFormat != id(CFSTR_FILECONTENTS) {
            return Err(DV_E_FORMATETC.into());
        }
        self.log.contents.fetch_add(1, SeqCst);
        let index = usize::try_from(wanted.lindex).map_err(|_| DV_E_LINDEX)?;
        let contents = offer.items.get(index).ok_or(DV_E_LINDEX)?.contents.clone();
        let (bytes, end, go) = match contents {
            Contents::Stream(bytes) => (bytes, S_FALSE, None),
            Contents::Broken(bytes) => (bytes, E_FAIL, None),
            Contents::Slow(bytes) => (bytes, S_FALSE, offer.go.take()),
            Contents::Memory(bytes) => return Ok(memory(&bytes)),
            Contents::Storage => {
                let mut medium = STGMEDIUM { tymed: TYMED_ISTORAGE.0 as u32, ..Default::default() };
                medium.u.pstg = std::mem::ManuallyDrop::new(Some(unsafe { message_file() }?));
                return Ok(medium);
            }
            Contents::Nothing => return Err(DV_E_FORMATETC.into()),
        };
        let at = Cell::new(bytes.len());
        let mut medium = STGMEDIUM { tymed: TYMED_ISTREAM.0 as u32, ..Default::default() };
        medium.u.pstm = std::mem::ManuallyDrop::new(Some(Reader { bytes, at, end, go }.into()));
        Ok(medium)
    }

    fn GetDataHere(&self, _: *const FORMATETC, _: *mut STGMEDIUM) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn QueryGetData(&self, _: *const FORMATETC) -> HRESULT {
        E_NOTIMPL
    }

    fn GetCanonicalFormatEtc(&self, _: *const FORMATETC, _: *mut FORMATETC) -> HRESULT {
        E_NOTIMPL
    }

    fn SetData(&self, _: *const FORMATETC, _: *const STGMEDIUM, _: BOOL) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn EnumFormatEtc(&self, _: u32) -> Result<IEnumFORMATETC> {
        let offer = self.offer.borrow();
        let mut formats: Vec<_> = offer.others.iter().map(|(id, _)| format(*id, TYMED_HGLOBAL)).collect();
        if !offer.items.is_empty() {
            formats.push(format(id(CFSTR_FILECONTENTS), TYMED_ISTREAM));
            formats.push(format(id(CFSTR_FILEDESCRIPTORW), TYMED_HGLOBAL));
        }
        unsafe { SHCreateStdEnumFmtEtc(&formats) }
    }

    fn DAdvise(&self, _: *const FORMATETC, _: u32, _: Ref<'_, IAdviseSink>) -> Result<u32> {
        Err(E_NOTIMPL.into())
    }

    fn DUnadvise(&self, _: u32) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn EnumDAdvise(&self) -> Result<IEnumSTATDATA> {
        Err(E_NOTIMPL.into())
    }
}

#[allow(non_snake_case)]
impl IDataObjectAsyncCapability_Impl for Source_Impl {
    fn SetAsyncMode(&self, _: BOOL) -> Result<()> {
        Ok(())
    }

    fn GetAsyncMode(&self) -> Result<BOOL> {
        // Many sources answer VARIANT_TRUE.
        Ok(BOOL(if self.offer.borrow().asynchronous { -1 } else { 0 }))
    }

    fn StartOperation(&self, _: Ref<'_, IBindCtx>) -> Result<()> {
        assert!(!self.busy.replace(true));
        Ok(())
    }

    fn InOperation(&self) -> Result<BOOL> {
        Ok(self.busy.get().into())
    }

    fn EndOperation(&self, result: HRESULT, _: Ref<'_, IBindCtx>, effect: u32) -> Result<()> {
        assert!(self.busy.replace(false));
        *lock(&self.log.ended) = Some((result, effect));
        Ok(())
    }
}

/// Starts at its end, like a stream that has just been written.
#[implement(IStream, Agile = false)]
struct Reader {
    bytes: Vec<u8>,
    at: Cell<usize>,
    /// What reading returns at the end.
    end: HRESULT,
    go: Option<mpsc::Receiver<()>>,
}

#[allow(non_snake_case)]
impl ISequentialStream_Impl for Reader_Impl {
    fn Read(&self, to: *mut core::ffi::c_void, len: u32, read: *mut u32) -> HRESULT {
        if let Some(go) = &self.go {
            let _ = go.recv_timeout(Duration::from_secs(20));
        }
        let rest = &self.bytes[self.at.get()..];
        // Getting less than was asked for does not mean it is the end.
        let count = rest.len().min(len as usize).min(70_000);
        unsafe {
            to.cast::<u8>().copy_from_nonoverlapping(rest.as_ptr(), count);
            if !read.is_null() {
                *read = count as u32;
            }
        }
        self.at.set(self.at.get() + count);
        if count == 0 { self.end } else { S_OK }
    }

    fn Write(&self, _: *const core::ffi::c_void, _: u32, _: *mut u32) -> HRESULT {
        E_NOTIMPL
    }
}

#[allow(non_snake_case)]
impl IStream_Impl for Reader_Impl {
    fn Seek(&self, to: i64, origin: STREAM_SEEK, now: *mut u64) -> Result<()> {
        assert_eq!((to, origin), (0, STREAM_SEEK_SET));
        self.at.set(0);
        if !now.is_null() {
            unsafe { *now = 0 };
        }
        Ok(())
    }

    fn SetSize(&self, _: u64) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn CopyTo(&self, _: Ref<'_, IStream>, _: u64, _: *mut u64, _: *mut u64) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn Commit(&self, _: &STGC) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn Revert(&self) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn LockRegion(&self, _: u64, _: u64, _: &LOCKTYPE) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn UnlockRegion(&self, _: u64, _: u64, _: u32) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn Stat(&self, _: *mut STATSTG, _: &STATFLAG) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn Clone(&self) -> Result<IStream> {
        Err(E_NOTIMPL.into())
    }
}

/// The source's thread. Its data object can only be reached through COM.
struct Program {
    data: Option<IDataObject>,
    log: Arc<Log>,
    thread: u32,
    join: Option<JoinHandle<()>>,
}

impl Program {
    fn new(offer: Offer) -> Self {
        unsafe { OleInitialize(None).unwrap() };
        let log = Arc::new(Log::default());
        let (send, receive) = mpsc::channel();
        let shared = Arc::clone(&log);
        let join = std::thread::spawn(move || unsafe {
            OleInitialize(None).unwrap();
            let source = Source { offer: RefCell::new(offer), log: shared, busy: Cell::new(false) };
            let data: IDataObject = source.into();
            let mut message = MSG::default();
            // Creates the queue that other threads post to.
            let _ = PeekMessageW(&mut message, None, 0, 0, PM_NOREMOVE);
            send.send((AgileReference::new(&data).unwrap(), GetCurrentThreadId())).unwrap();
            drop(data);
            while GetMessageW(&mut message, None, 0, 0).as_bool() {
                DispatchMessageW(&message);
            }
            OleUninitialize();
        });
        let (data, thread) = receive.recv().unwrap();
        Self { data: Some(data.resolve().unwrap()), log, thread, join: Some(join) }
    }

    fn of(items: Vec<Item>) -> Self {
        Self::new(Offer { items, ..Offer::default() })
    }

    fn data(&self) -> &IDataObject {
        self.data.as_ref().unwrap()
    }

    fn contents(&self) -> usize {
        self.log.contents.load(SeqCst)
    }

    fn ended(&self) -> (HRESULT, u32) {
        eventually(|| lock(&self.log.ended).is_some());
        lock(&self.log.ended).unwrap()
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        self.data = None;
        unsafe { PostThreadMessageW(self.thread, WM_QUIT, WPARAM(0), LPARAM(0)) }.unwrap();
        let ended = self.join.take().unwrap().join();
        assert!(ended.is_ok() || std::thread::panicking());
    }
}

// ---- The window

struct Window {
    parent: HWND,
    target: IDropTarget,
    zone: Arc<DropZone>,
    events: Rc<RefCell<Vec<Event>>>,
    /// Folders that other programs, such as the app itself, left or still use.
    before: Vec<PathBuf>,
    /// Tests compare these folders, so they take turns.
    _turn: MutexGuard<'static, ()>,
}

fn staging_folders() -> Vec<PathBuf> {
    let entries = fs::read_dir(std::env::temp_dir()).unwrap().flatten();
    let ours = entries.filter(|e| e.file_name().to_string_lossy().starts_with("folderai-drop-"));
    ours.map(|e| e.path()).collect()
}

impl Window {
    fn new() -> Self {
        static TURN: Mutex<()> = Mutex::new(());
        let turn = lock(&TURN);
        let events = Rc::new(RefCell::new(Vec::new()));
        let zone = Arc::new(DropZone::default());
        unsafe {
            OleInitialize(None).unwrap();
            let window = |style, parent| {
                let name = w!("STATIC");
                CreateWindowExW(WINDOW_EX_STYLE(0), name, None, style, 0, 0, 9, 9, parent, None, None, None).unwrap()
            };
            let parent = window(WS_POPUP, None);
            let child = window(WS_CHILD, Some(parent));
            let seen = Rc::clone(&events);
            transfer::attach(parent.0 as isize, Arc::clone(&zone), move |e| seen.borrow_mut().push(e));
            // OLE keeps the registered target here.
            let raw = GetPropW(child, w!("OleDropTargetInterface")).0;
            let target = IDropTarget::from_raw_borrowed(&raw).expect("no drop target").clone();
            Self { parent, target, zone, events, before: staging_folders(), _turn: turn }
        }
    }

    /// Returns the session and the effect.
    fn enter(&self, data: &IDataObject, keys: MODIFIERKEYS_FLAGS) -> (u64, DROPEFFECT) {
        let mut effect = ALL;
        unsafe { self.target.DragEnter(data, keys, POINTL::default(), &mut effect) }.unwrap();
        let Some(Event::Over { session, .. }) = self.events.borrow().last().copied() else { panic!("no session") };
        (session, effect)
    }

    fn over(&self, keys: MODIFIERKEYS_FLAGS) -> DROPEFFECT {
        let mut effect = ALL;
        unsafe { self.target.DragOver(keys, POINTL::default(), &mut effect) }.unwrap();
        effect
    }

    fn release_button(&self, data: &IDataObject) -> DROPEFFECT {
        let mut effect = ALL;
        unsafe { self.target.Drop(data, MODIFIERKEYS_FLAGS(0), POINTL::default(), &mut effect) }.unwrap();
        effect
    }

    /// Returns the session and the effect.
    fn drop(&self, data: &IDataObject) -> (u64, DROPEFFECT) {
        let (session, _) = self.enter(data, MK_LBUTTON);
        (session, self.release_button(data))
    }

    /// Takes a drop on another thread, as the app does.
    fn take(&self, session: u64, dest: &Path) -> JoinHandle<folderai_core::Result<Option<transfer::Dropped>>> {
        let (zone, dest) = (Arc::clone(&self.zone), dest.to_path_buf());
        std::thread::spawn(move || zone.take(session, &dest))
    }

    /// Folders for what was dropped here.
    fn staged(&self) -> Vec<PathBuf> {
        staging_folders().into_iter().filter(|f| !self.before.contains(f)).collect()
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        let _ = unsafe { DestroyWindow(self.parent) };
        self.zone.release_all();
        if !std::thread::panicking() {
            eventually(|| self.staged().is_empty());
        }
    }
}

#[track_caller]
fn eventually(check: impl Fn() -> bool) {
    let start = Instant::now();
    while !check() {
        assert!(start.elapsed() < Duration::from_secs(10), "still waiting");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn mark(file: &Path) -> Option<String> {
    let mut stream = file.as_os_str().to_os_string();
    stream.push(":Zone.Identifier");
    fs::read_to_string(stream).ok()
}

/// Copies the files the way the app does.
fn copy(files: &[PathKey], dest: &Path) {
    let plan = ops::plan_paste(files, dest, Mode::Copy).unwrap();
    let report = ops::run_paste(plan, OnConflict::Skip, &Progress::default());
    assert!(report.failures.is_empty() && report.done == files.len(), "{report:?}");
}

fn temp() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

// ---- Tests

#[test]
fn every_kind_of_contents_is_saved_whole_and_copied() {
    let big: Vec<u8> = (0..1_000_000u32).map(|n| (n % 251) as u8).collect();
    let new_year_2001 = 978_307_200;
    let ticks = (new_year_2001 + 11_644_473_600) * 10_000_000;
    let time = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    let memory = |name: &str, bytes: &[u8], size| Item { size, ..item(name, Contents::Memory(bytes.into())) };
    let window = Window::new();
    let program = Program::of(vec![
        // The size is only a hint here.
        Item { time: Some(time), size: Some(5), ..item("큰 파일 📎.bin", Contents::Stream(big.clone())) },
        memory("cut.txt", b"hello and more", Some(5)),
        memory("small.txt", b"short", Some(1 << 40)),
        memory("whole.bin", &[7; 4096], None),
        memory("empty.txt", b"", Some(0)),
        stream("empty stream.txt", ""),
        item("메시지.msg", Contents::Storage),
    ]);
    let (session, effect) = window.drop(program.data());
    assert_eq!((effect, *lock(&program.log.ended)), (DROPEFFECT_COPY, None));

    let dest = temp();
    let dropped = window.zone.take(session, dest.path()).unwrap().unwrap();
    assert_eq!((dropped.action, dropped.ask), (Action::Copy, false));
    let staged = window.zone.staged(&dropped.sources);
    assert!(staged.len() == 1 && staged[0].failures.is_empty(), "{staged:?}");
    copy(&dropped.sources, dest.path());
    let file = |name: &str| dest.path().join(name);
    let read = |name: &str| fs::read(file(name)).unwrap();
    assert!(read("큰 파일 📎.bin") == big);
    let modified = fs::metadata(file("큰 파일 📎.bin")).unwrap().modified().unwrap();
    assert_eq!(modified, SystemTime::UNIX_EPOCH + Duration::from_secs(new_year_2001));
    assert_eq!((read("cut.txt"), read("empty.txt")), (b"hello".to_vec(), vec![]));
    // Windows may give out more memory than was asked for.
    assert!(read("small.txt").starts_with(b"short") && read("small.txt").len() < 100);
    assert!(read("whole.bin").starts_with(&[7; 4096]) && read("empty stream.txt").is_empty());
    unsafe {
        let name: Vec<u16> = file("메시지.msg").to_str().unwrap().encode_utf16().chain([0]).collect();
        let mode = STGM_READ | STGM_SHARE_EXCLUSIVE;
        let storage = StgOpenStorage(PCWSTR(name.as_ptr()), None, mode, None, 0).unwrap();
        let (mut text, mut len) = ([0u8; 9], 0);
        let subject = storage.OpenStream(w!("subject"), None, mode, 0).unwrap();
        subject.Read(text.as_mut_ptr().cast(), 9, Some(&mut len)).unwrap();
        assert_eq!(&text[..len as usize], b"hello");
    }
    for entry in fs::read_dir(dest.path()).unwrap() {
        let path = entry.unwrap().path();
        assert!(mark(&path).is_some_and(|mark| mark.contains("ZoneId=3")), "{path:?}");
    }
}

#[test]
fn hovering_only_offers_to_copy_and_asks_for_no_contents() {
    let window = Window::new();
    let program = Program::of(vec![stream("a.txt", "a")]);
    let dest = temp();
    let folder = || Some((dest.path().to_path_buf(), "Target".to_owned()));
    let (session, effect) = window.enter(program.data(), MK_LBUTTON);
    assert_eq!(effect, DROPEFFECT_COPY);
    window.zone.hover(session, 1, folder(), Labels::default());
    for keys in [MK_LBUTTON, MK_SHIFT, MK_CONTROL, MK_CONTROL | MK_SHIFT, MODIFIERKEYS_FLAGS(0x20)] {
        assert_eq!(window.over(keys), DROPEFFECT_COPY, "{keys:?}");
    }
    window.zone.hover(session, 2, None, Labels::default());
    assert_eq!(window.over(MK_LBUTTON), DROPEFFECT_NONE);
    unsafe { window.target.DragLeave() }.unwrap();

    // Not over a folder, so nothing is saved.
    let (session, _) = window.enter(program.data(), MK_LBUTTON);
    window.zone.hover(session, 1, None, Labels::default());
    assert_eq!(window.release_button(program.data()), DROPEFFECT_NONE);
    assert!(window.zone.take(session, dest.path()).unwrap().is_none());

    let (session, _) = window.enter(program.data(), MK_RBUTTON);
    window.zone.hover(session, 1, folder(), Labels::default());
    assert_eq!(window.over(MK_RBUTTON), DROPEFFECT_COPY);
    assert_eq!(program.contents(), 0);
    assert_eq!(window.release_button(program.data()), DROPEFFECT_COPY);
    assert_eq!(program.contents(), 1);
    let dropped = window.zone.take(session, dest.path()).unwrap().unwrap();
    assert!(dropped.ask && dropped.action == Action::Copy && dropped.actions == [Action::Copy]);

    // A source that does not allow copying is refused.
    let mut effect = DROPEFFECT_MOVE | DROPEFFECT_LINK;
    unsafe { window.target.DragEnter(program.data(), MK_LBUTTON, POINTL::default(), &mut effect) }.unwrap();
    assert_eq!(effect, DROPEFFECT_NONE);
    unsafe { window.target.DragLeave() }.unwrap();
}

#[test]
fn bad_names_and_broken_contents_cost_only_their_own_file() {
    let dir = |name: &str| Item { dir: true, ..item(name, Contents::Nothing) };
    let outside = temp();
    let absolute = outside.path().join("evil.txt");
    let bad = [
        absolute.to_str().unwrap(), r"\evil", r"\\server\share\evil", r"..\evil", r"폴더\..\..\evil", "../evil",
        "C:evil", r"\\?\C:\evil", r"\\.\NUL", "NUL", r"폴더\COM1.txt", "b:stream", "evil.", "evil ", r"x\\evil", "", "?",
    ];
    let mut items = vec![
        dir("폴더"),
        dir(r"폴더\empty\"),
        dir(r"..\evil"),
        item(r"폴더\half.bin", Contents::Broken(vec![1; 300_000])),
        stream(r"폴더\a.txt", "1"),
        stream(r"폴더\A.TXT", "2"),
        stream("b", "3"),
        stream("b", "4"),
        // Its folder is only created once there is a file for it.
        item(r"lost\c.txt", Contents::Nothing),
    ];
    items.extend(bad.iter().map(|name| stream(name, "evil")));
    let window = Window::new();
    let program = Program::of(items);
    let (session, effect) = window.drop(program.data());
    assert_eq!(effect, DROPEFFECT_COPY);
    let dest = temp();
    let dropped = window.zone.take(session, dest.path()).unwrap().unwrap();
    let staged = window.zone.staged(&dropped.sources);
    let failures: Vec<_> = staged[0].failures.iter().map(|f| (f.path.as_str(), f.error.code)).collect();
    let mut expected =
        vec![(r"..\evil", Code::InvalidName), (r"폴더\half.bin", Code::Io), (r"lost\c.txt", Code::Io)];
    expected.extend(bad.iter().map(|name| (*name, Code::InvalidName)));
    assert_eq!(failures, expected);

    copy(&dropped.sources, dest.path());
    let mut found = vec![];
    let mut dirs = vec![dest.path().to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let name = path.strip_prefix(dest.path()).unwrap().to_str().unwrap().to_owned();
            found.push((name, fs::read_to_string(&path).unwrap_or_default()));
            if path.is_dir() {
                dirs.push(path);
            }
        }
    }
    found.sort();
    let expected = [
        ("b", "3"), ("b (2)", "4"), ("폴더", ""), (r"폴더\A (2).TXT", "2"), (r"폴더\a.txt", "1"), (r"폴더\empty", ""),
    ];
    assert_eq!(found, expected.map(|(name, text)| (name.to_owned(), text.to_owned())));
    assert!(!absolute.exists());
    let beside: Vec<_> = fs::read_dir(&window.staged()[0]).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(beside, ["files"], "something incomplete or misplaced was left");
}

#[test]
fn a_drop_without_anything_usable_fails_clearly() {
    let window = Window::new();
    let dest = temp();
    let mut cut_short = list(&[stream("a", "a")]);
    cut_short[0] = 200;
    let others = vec![(id(CFSTR_FILEDESCRIPTORW), cut_short), (id(CFSTR_FILECONTENTS), vec![])];
    let offers = [
        Offer { items: vec![item("a", Contents::Broken(vec![1; 10])), stream("..", "x")], ..Offer::default() },
        Offer { others, ..Offer::default() },
    ];
    for offer in offers {
        let program = Program::new(offer);
        let (session, effect) = window.drop(program.data());
        assert_eq!(effect, DROPEFFECT_NONE);
        assert_eq!(window.zone.take(session, dest.path()).unwrap_err().code, Code::Io);
        assert!(window.staged().is_empty());
    }
}

/// A list of files as in `CF_HDROP`.
fn names(file: &Path) -> (u16, Vec<u8>) {
    file_list(&[file])
}

fn file_list(paths: &[&Path]) -> (u16, Vec<u8>) {
    let header = DROPFILES { pFiles: size_of::<DROPFILES>() as u32, fWide: true.into(), ..Default::default() };
    let mut files = raw(&header).to_vec();
    for file in paths {
        files.extend(file.to_str().unwrap().encode_utf16().chain([0]).flat_map(u16::to_ne_bytes));
    }
    files.extend(0u16.to_ne_bytes());
    (CF_HDROP.0, files)
}

/// Programs for archives extract files when they are dropped, and delete them
/// right after that.
#[test]
fn files_that_are_extracted_by_the_drop_are_kept() {
    let window = Window::new();
    let (dir, dest) = (temp(), temp());
    let file = dir.path().join("문서.txt");
    let offer = Offer { others: vec![names(&file)], extract: Some(file.clone()), ..Offer::default() };
    let program = Program::new(offer);
    let (session, effect) = window.enter(program.data(), MK_LBUTTON);
    assert_eq!(effect, DROPEFFECT_COPY);
    window.zone.hover(session, 1, Some((dest.path().into(), "Target".into())), Labels::default());
    assert_eq!(window.over(MK_LBUTTON), DROPEFFECT_COPY);
    assert!(!file.exists(), "it was extracted before the drop");
    assert_eq!(window.release_button(program.data()), DROPEFFECT_COPY);
    fs::remove_file(&file).unwrap();
    let dropped = window.zone.take(session, dest.path()).unwrap().unwrap();
    assert_eq!((dropped.action, dropped.actions), (Action::Copy, vec![Action::Copy]));
    copy(&dropped.sources, dest.path());
    assert_eq!(fs::read_to_string(dest.path().join("문서.txt")).unwrap(), "extracted");
}

#[test]
fn temporary_files_with_the_same_name_survive_the_drop() {
    let window = Window::new();
    let (one, two, dest) = (temp(), temp(), temp());
    let (a, b) = (one.path().join("보고서.txt"), two.path().join("보고서.txt"));
    fs::write(&a, "first").unwrap();
    fs::write(&b, "second").unwrap();
    let program = Program::new(Offer { others: vec![file_list(&[&a, &b])], ..Offer::default() });
    let (session, effect) = window.drop(program.data());
    assert_eq!(effect, DROPEFFECT_COPY);
    drop((one, two));
    let dropped = window.zone.take(session, dest.path()).unwrap().unwrap();
    assert_eq!(dropped.actions, [Action::Copy]);
    copy(&dropped.sources, dest.path());
    assert_eq!(fs::read_to_string(dest.path().join("보고서.txt")).unwrap(), "first");
    assert_eq!(fs::read_to_string(dest.path().join("보고서 (2).txt")).unwrap(), "second");
    window.zone.release(session);
    assert!(window.staged().is_empty());
}

#[test]
fn real_files_win_over_contents() {
    // Not among the temporary files, which would be copied.
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let file = dir.path().join("real.txt");
    fs::write(&file, "real").unwrap();
    let others = vec![names(&file)];
    let window = Window::new();
    let program = Program::new(Offer { items: vec![stream("a", "a")], others, ..Offer::default() });
    let (session, _) = window.drop(program.data());
    let dest = temp();
    let dropped = window.zone.take(session, dest.path()).unwrap().unwrap();
    assert_eq!((&dropped.sources, dropped.actions.len()), (&vec![PathKey(file)], 3));
    assert_eq!((program.log.lists.load(SeqCst), program.contents()), (0, 0));
    // They are used where they are, and nothing is left behind.
    assert!(window.zone.staged(&dropped.sources).is_empty());
    window.zone.release(session);
    assert!(window.staged().is_empty());
}

#[test]
fn files_remember_the_zone_they_come_from() {
    let window = Window::new();
    let dest = temp();
    let zone = |n: u32| (id(CFSTR_ZONEIDENTIFIER), n.to_ne_bytes().to_vec());
    let untrusted = || (id(CFSTR_UNTRUSTEDDRAGDROP), 0u32.to_ne_bytes().to_vec());
    let cases = [
        (vec![], Some(3)),
        (vec![zone(0)], None),
        (vec![zone(3)], Some(3)),
        (vec![zone(4), untrusted()], Some(4)),
        (vec![zone(0), untrusted()], Some(3)),
        (vec![zone(99)], Some(3)),
    ];
    for (others, expected) in cases {
        let program = Program::new(Offer { items: vec![stream("a", "a")], others, ..Offer::default() });
        let (session, _) = window.drop(program.data());
        let dropped = window.zone.take(session, dest.path()).unwrap().unwrap();
        let expected = expected.map(|zone| format!("[ZoneTransfer]\r\nZoneId={zone}\r\n"));
        assert_eq!(mark(&dropped.sources[0].0), expected);
        window.zone.release(session);
    }
}

#[test]
fn saved_files_last_exactly_as_long_as_they_are_needed() {
    let window = Window::new();
    let dest = temp();
    let program = Program::of(vec![stream("a", "a")]);
    let count = || window.staged().len();

    // Never taken.
    let (session, _) = window.drop(program.data());
    assert_eq!(count(), 1);
    window.zone.release(session);
    assert_eq!(count(), 0);
    assert!(window.zone.take(session, dest.path()).unwrap().is_none());

    // The next drop ends one that was never taken, but not one that was.
    let (taken, _) = window.drop(program.data());
    let dropped = window.zone.take(taken, dest.path()).unwrap().unwrap();
    let (missed, _) = window.drop(program.data());
    assert_eq!(count(), 2);
    let (last, _) = window.drop(program.data());
    assert_eq!(count(), 2);
    assert_eq!(window.zone.take(missed, dest.path()).unwrap_err().code, Code::Expired);
    window.zone.release(last);

    // A plan keeps its files even after the page has released them.
    let plan = window.zone.staged(&dropped.sources);
    assert_eq!((plan.len(), window.zone.staged(&[PathKey(dest.path().into())]).len()), (1, 0));
    window.zone.release(taken);
    assert!(window.zone.staged(&dropped.sources).is_empty());
    let folder = window.staged().remove(0);
    assert!(fs::rename(&folder, folder.with_extension("moved")).is_err(), "it was replaced while in use");
    copy(&dropped.sources, dest.path());
    drop(plan);
    assert_eq!(count(), 0);

    // The app exits while a plan is still running.
    let (session, _) = window.drop(program.data());
    let dropped = window.zone.take(session, dest.path()).unwrap().unwrap();
    let plan = window.zone.staged(&dropped.sources);
    window.drop(program.data());
    window.zone.release_all();
    assert!(count() == 1 && dropped.sources[0].0.exists());
    drop(plan);
    assert_eq!(count(), 0);
}

/// The thread that receives the drops handles no messages here, so this also
/// shows that nothing waits for it.
#[test]
fn a_source_can_deliver_after_the_drop() {
    let window = Window::new();
    let dest = temp();
    let slow = || {
        let items = vec![item("slow.txt", Contents::Slow(b"slow".into())), item("메시지.msg", Contents::Storage)];
        let (go, wait) = mpsc::channel::<()>();
        (go, Program::new(Offer { items, asynchronous: true, go: Some(wait), ..Offer::default() }))
    };
    let (go, program) = slow();
    let (session, effect) = window.drop(program.data());
    assert_eq!((effect, *lock(&program.log.ended)), (DROPEFFECT_COPY, None));
    let taking = window.take(session, dest.path());
    // Another drop does not disturb one that has been taken.
    std::thread::sleep(Duration::from_millis(100));
    let (hang, hanging) = slow();
    let (hung, _) = window.drop(hanging.data());
    eventually(|| window.staged().len() == 2);
    assert!(!taking.is_finished());
    drop(go);
    let dropped = taking.join().unwrap().unwrap().unwrap();
    assert_eq!((dropped.sources.len(), program.ended()), (2, (S_OK, DROPEFFECT_COPY.0)));
    copy(&dropped.sources, dest.path());
    assert_eq!(fs::read_to_string(dest.path().join("slow.txt")).unwrap(), "slow");

    // Releasing it ends the wait at once, even if the source hangs.
    let taking = window.take(hung, dest.path());
    std::thread::sleep(Duration::from_millis(100));
    window.zone.release(hung);
    assert!(taking.join().unwrap().unwrap().is_none());
    assert_eq!((window.staged().len(), *lock(&hanging.log.ended)), (2, None));
    drop(hang);
    assert_eq!(hanging.ended(), (E_FAIL, DROPEFFECT_NONE.0));
    eventually(|| window.staged().len() == 1);

    let items = vec![item("a", Contents::Broken(vec![1]))];
    let program = Program::new(Offer { items, asynchronous: true, ..Offer::default() });
    let (session, _) = window.drop(program.data());
    assert_eq!(window.zone.take(session, dest.path()).unwrap_err().code, Code::Io);
    assert_eq!(program.ended(), (E_FAIL, DROPEFFECT_NONE.0));
}

#[test]
fn items_inside_a_zip_file_can_be_dropped() {
    let tmp = temp();
    // The shell wants a long path, not one with a name such as `RUNNER~1`.
    let dir = paths::parse_user_path(tmp.path().canonicalize().unwrap().to_str().unwrap()).unwrap();
    let folder = dir.join("in").join("folder");
    fs::create_dir_all(folder.join("하위")).unwrap();
    fs::write(folder.join("하위").join("문서 📄.txt"), "in a ZIP").unwrap();
    fs::write(folder.join("big.bin"), vec![5; 3_000_000]).unwrap();
    let zip = dir.join("test.zip");
    let script = format!(
        "Add-Type -AssemblyName System.IO.Compression.FileSystem; \
         [IO.Compression.ZipFile]::CreateFromDirectory('{}', '{}')",
        dir.join("in").display(),
        zip.display(),
    );
    let out = std::process::Command::new("powershell").args(["-NoProfile", "-Command", &script]).output().unwrap();
    assert!(out.status.success(), "{out:?}");

    let window = Window::new();
    let dest = temp();
    for (asynchronous, to) in [(false, "now"), (true, "later")] {
        let dest = dest.path().join(to);
        fs::create_dir(&dest).unwrap();
        let data: IDataObject = unsafe {
            let path: Vec<u16> = zip.join("folder").to_str().unwrap().encode_utf16().chain([0]).collect();
            let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(path.as_ptr()), None).unwrap();
            item.BindToHandler(None, &BHID_DataObject).unwrap()
        };
        if asynchronous {
            let source: IDataObjectAsyncCapability = data.cast().unwrap();
            unsafe { source.SetAsyncMode(true) }.unwrap();
        }
        let (session, _) = window.enter(&data, MK_LBUTTON);
        let labels = Labels { copy: "copy %1".into(), ..Labels::default() };
        window.zone.hover(session, 1, Some((dest.clone(), "Target".into())), labels);
        window.over(MK_SHIFT);
        unsafe {
            let mut medium = data.GetData(&format(id(CFSTR_DROPDESCRIPTION), TYMED_HGLOBAL)).unwrap();
            let text = *(medium.u.hGlobal.0 as *const *const DROPDESCRIPTION);
            let text = text.read_unaligned();
            ReleaseStgMedium(&mut medium);
            let (image, message, insert) = (text.r#type, text.szMessage, text.szInsert);
            assert_eq!(image, DROPIMAGE_COPY);
            assert!(String::from_utf16_lossy(&message).starts_with("copy %1\0"));
            assert!(String::from_utf16_lossy(&insert).starts_with("Target\0"));
        }
        assert_eq!(window.release_button(&data), DROPEFFECT_COPY);
        let taking = window.take(session, &dest);
        // This source belongs to this thread, which must handle its messages.
        eventually(|| {
            let mut message = MSG::default();
            while unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
                unsafe { DispatchMessageW(&message) };
            }
            taking.is_finished()
        });
        let dropped = taking.join().unwrap().unwrap().unwrap();
        let staged = window.zone.staged(&dropped.sources);
        assert!(staged[0].failures.is_empty(), "{staged:?}");
        copy(&dropped.sources, &dest);
        let copied = dest.join("folder");
        assert_eq!(fs::read_to_string(copied.join("하위").join("문서 📄.txt")).unwrap(), "in a ZIP");
        assert!(fs::read(copied.join("big.bin")).unwrap() == vec![5; 3_000_000]);
        // The shell does not say where the ZIP file comes from.
        assert!(mark(&copied.join("big.bin")).is_some_and(|mark| mark.contains("ZoneId=3")));
    }
}
