//! Files exchanged with Explorer and other programs, by dragging or through
//! the clipboard. This only decides and reports what the user asked for. The
//! files themselves are always changed by `ops`, so a drop asks before it
//! replaces anything, and no other program deletes the originals for us.

use crate::ops::Mode;
use crate::virtual_files::Batch;
use crate::{lock, paths, platform, Code, Error, PathKey, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub use crate::virtual_files::{sweep, Staging};
pub use imp::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Action {
    Copy,
    Move,
    Link,
}

/// Wording next to the pointer. `%1` stands for the destination.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct Labels {
    pub copy: String,
    #[serde(rename = "move")]
    pub move_: String,
    pub link: String,
}

/// Positions are physical pixels within the page.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Event {
    Over { session: u64, x: i32, y: i32 },
    Leave { session: u64 },
    Drop { session: u64, x: i32, y: i32 },
}

#[derive(Debug, Serialize)]
pub struct Dropped {
    pub sources: Vec<PathKey>,
    pub action: Action,
    /// Dropped with the right button, so the user picks one of `actions`.
    pub ask: bool,
    pub actions: Vec<Action>,
}

#[derive(Debug, Serialize)]
pub struct Clip {
    pub mode: Mode,
    pub paths: Vec<PathKey>,
}

// OLE's values for the mouse buttons and modifier keys.
const RIGHT: u32 = 0x2;
const SHIFT: u32 = 0x4;
const CONTROL: u32 = 0x8;
const ALT: u32 = 0x20;

/// OLE's value for a drop effect.
const fn bit(action: Action) -> u32 {
    match action {
        Action::Copy => 1,
        Action::Move => 2,
        Action::Link => 4,
    }
}

fn permitted(allowed: u32) -> Vec<Action> {
    [Action::Copy, Action::Move, Action::Link].into_iter().filter(|a| allowed & bit(*a) != 0).collect()
}

/// A folder under the pointer, compared with what is being dragged.
/// Elsewhere than Windows the webview takes drops itself, and reads little of this.
#[derive(Clone, Debug)]
#[cfg_attr(not(windows), allow(dead_code))]
struct Spot {
    name: String,
    labels: Labels,
    same_volume: bool,
    same_folder: bool,
}

/// `None` where nothing can be dropped: on or inside a dragged item.
fn compare(sources: &[PathBuf], dest: &Path, name: String, labels: Labels) -> Option<Spot> {
    if sources.iter().any(|s| paths::is_within(dest, s)) {
        return None;
    }
    let same = |a: &Path, b: &Path| paths::is_within(a, b) && paths::is_within(b, a);
    Some(Spot {
        name,
        labels,
        // Explorer also goes by the first item.
        same_volume: sources.first().is_some_and(|first| platform::same_volume(first, dest)),
        same_folder: !sources.is_empty() && sources.iter().all(|s| s.parent().is_some_and(|p| same(p, dest))),
    })
}

/// Explorer's rules: move within a drive and copy to another one, unless
/// Ctrl (copy), Shift (move), or either Alt or Ctrl+Shift (shortcut) is down.
fn choose(keys: u32, allowed: u32, same_volume: bool) -> Option<Action> {
    let (ctrl, shift) = (keys & CONTROL != 0, keys & SHIFT != 0);
    let wanted = if keys & ALT != 0 || (ctrl && shift) {
        Action::Link
    } else if ctrl {
        Action::Copy
    } else if shift {
        Action::Move
    } else {
        let usual = if same_volume { Action::Move } else { Action::Copy };
        let permitted = permitted(allowed);
        return permitted.iter().copied().find(|a| *a == usual).or(permitted.first().copied());
    };
    (allowed & bit(wanted) != 0).then_some(wanted)
}

#[derive(Debug)]
enum Target {
    /// The page has not answered yet. A quick drop must still arrive.
    Unknown,
    Nothing,
    Folder(Spot),
    /// Takes note of the files, and leaves them alone.
    Attach,
}

#[derive(Debug)]
struct Drag {
    session: u64,
    /// Empty if there are only contents, which can only be copied, or if the
    /// files are `late`.
    sources: Vec<PathBuf>,
    /// The source only names its files once they are dropped, as programs for
    /// archives do: they extract them at that moment.
    late: bool,
    allowed: u32,
    keys: u32,
    target: Target,
    /// Newest answer from the page. Answers can arrive out of order.
    answer: u64,
}

impl Drag {
    fn action(&self, same_volume: bool) -> Option<Action> {
        if self.sources.is_empty() && !self.late {
            return (self.allowed & bit(Action::Copy) != 0).then_some(Action::Copy);
        }
        choose(self.keys, self.allowed, same_volume)
    }

    /// How the source is told that its files were attached. Whatever keys are
    /// down, it must not think they moved. Contents alone have no path to note.
    fn harmless(&self) -> Option<Action> {
        let wanted = [Action::Copy, Action::Link].into_iter().find(|a| self.allowed & bit(*a) != 0);
        wanted.filter(|_| self.late || !self.sources.is_empty())
    }

    /// What dropping here would do, and the folder to name next to the pointer.
    fn outcome(&self) -> (Option<Action>, Option<&Spot>) {
        match &self.target {
            Target::Unknown => (permitted(self.allowed).first().copied(), None),
            Target::Nothing => (None, None),
            Target::Attach => (self.harmless(), None),
            Target::Folder(spot) => {
                let action = self.action(spot.same_volume);
                // Moving within one folder changes nothing.
                let idle = spot.same_folder && action == Some(Action::Move);
                (action, (!idle).then_some(spot))
            }
        }
    }
}

#[derive(Default)]
struct Zone {
    sessions: u64,
    drops: u64,
    drag: Option<Drag>,
    dropped: Option<Drag>,
    /// Dropped contents by session, until they are released.
    batches: HashMap<u64, Arc<Batch>>,
}

/// The app's windows as drop targets. OLE wants its answers at once on the UI
/// thread, but only the page knows what is under the pointer. So the page is
/// told where the pointer is, and its latest answer is used. There is only one
/// pointer, so the windows share this.
#[derive(Default)]
pub struct DropZone(Mutex<Zone>);

impl DropZone {
    /// The page's answer: the folder under the pointer and its name, if any.
    pub fn hover(&self, session: u64, answer: u64, folder: Option<(PathBuf, String)>, labels: Labels) {
        let sources = match &lock(&self.0).drag {
            Some(drag) if drag.session == session => drag.sources.clone(),
            _ => return,
        };
        // This may wait for a disk, so nothing is locked here.
        let spot = folder.and_then(|(dest, name)| compare(&sources, &dest, name, labels));
        self.answer(session, answer, spot.map_or(Target::Nothing, Target::Folder));
    }

    /// The page's answer where files are only attached.
    pub fn hover_attach(&self, session: u64, answer: u64) {
        self.answer(session, answer, Target::Attach);
    }

    fn answer(&self, session: u64, answer: u64, target: Target) {
        if let Some(drag) = &mut lock(&self.0).drag {
            if drag.session == session && answer > drag.answer {
                drag.answer = answer;
                drag.target = target;
            }
        }
    }

    /// How many drops any of our windows has received.
    pub fn drops(&self) -> u64 {
        lock(&self.0).drops
    }

    /// Takes over what was dropped, once. The page finds `dest` at the exact
    /// place of the drop, so an earlier answer never decides where files go.
    /// This waits for contents to be saved, which may need the UI thread, so
    /// it must run on another one. `release` the session afterwards.
    pub fn take(&self, session: u64, dest: &Path) -> Result<Option<Dropped>> {
        let drag = self.dropped(session)?;
        let Some(spot) = compare(&drag.sources, dest, String::new(), Labels::default()) else {
            return Ok(None);
        };
        let Some(mut action) = drag.action(spot.same_volume) else { return Ok(None) };
        let mut actions = permitted(drag.allowed);
        let sources = if drag.sources.is_empty() {
            let Some(staging) = self.batch(session).and_then(|batch| batch.wait()) else { return Ok(None) };
            let staging = staging?;
            if staging.files.iter().any(|file| staging.contains(&file.0)) {
                // Our own copies, which are deleted afterwards.
                (action, actions) = (Action::Copy, vec![Action::Copy]);
            } else if staging.files.iter().any(|file| paths::is_within(dest, &file.0)) {
                return Ok(None);
            }
            staging.files.clone()
        } else {
            drag.sources.into_iter().map(PathKey).collect()
        };
        Ok(Some(Dropped { sources, action, ask: drag.keys & RIGHT != 0, actions }))
    }

    /// Like `take`, but only tells which files were dropped, without asking.
    /// `None` if they cannot be attached.
    pub fn attach(&self, session: u64) -> Result<Option<Vec<PathKey>>> {
        let drag = self.dropped(session)?;
        if drag.late {
            let Some(staging) = self.batch(session).and_then(|batch| batch.wait()) else { return Ok(None) };
            let staging = staging?;
            // Copies do not last, so there is no path to note.
            let lasting = !staging.files.iter().any(|file| staging.contains(&file.0));
            return Ok((lasting && drag.harmless().is_some()).then(|| staging.files.clone()));
        }
        Ok(drag.harmless().map(|_| drag.sources.into_iter().map(PathKey).collect()))
    }

    fn dropped(&self, session: u64) -> Result<Drag> {
        let drag = lock(&self.0).dropped.take_if(|d| d.session == session);
        drag.ok_or_else(|| Error::from(Code::Expired))
    }

    fn batch(&self, session: u64) -> Option<Arc<Batch>> {
        lock(&self.0).batches.get(&session).cloned()
    }

    /// The saved contents that hold any of these files. As long as this is
    /// kept, they are not deleted, even after they are released.
    pub fn staged(&self, files: &[PathKey]) -> Vec<Arc<Staging>> {
        let batches: Vec<_> = lock(&self.0).batches.values().cloned().collect();
        let staged = batches.iter().filter_map(|batch| batch.staging());
        staged.filter(|staging| files.iter().any(|file| staging.contains(&file.0))).collect()
    }

    /// Ends a drop, whether it was taken or not. Contents are no longer saved,
    /// and what was saved is deleted once nothing uses it.
    pub fn release(&self, session: u64) {
        let batch = lock(&self.0).batches.remove(&session);
        if let Some(batch) = batch {
            batch.release();
        }
    }

    /// Releases all drops when the app exits.
    pub fn release_all(&self) {
        let batches = std::mem::take(&mut lock(&self.0).batches);
        batches.values().for_each(|batch| batch.release());
    }
}

impl DropZone {
    fn enter(&self, sources: Vec<PathBuf>, late: bool, allowed: u32, keys: u32) {
        let mut zone = lock(&self.0);
        zone.sessions += 1;
        let session = zone.sessions;
        zone.drag = Some(Drag { session, sources, late, allowed, keys, target: Target::Unknown, answer: 0 });
    }

    fn over(&self, keys: u32) -> Option<(u64, Option<Action>, Option<Spot>)> {
        let mut zone = lock(&self.0);
        let drag = zone.drag.as_mut()?;
        drag.keys = keys;
        let (action, spot) = drag.outcome();
        Some((drag.session, action, spot.cloned()))
    }

    fn leave(&self) -> Option<u64> {
        lock(&self.0).drag.take().map(|d| d.session)
    }

    /// Returns the session, and the allowed effects if anything was dropped.
    /// If that has a `batch` now, its contents must be saved.
    fn finish(&self, keys: u32) -> Option<(u64, Option<u32>)> {
        let mut zone = lock(&self.0);
        let mut drag = zone.drag.take()?;
        // The button is already up, but which one it was still matters.
        drag.keys = keys | (drag.keys & RIGHT);
        let out = (drag.session, drag.outcome().0.map(|_| drag.allowed));
        if drag.sources.is_empty() && out.1.is_some() {
            zone.batches.insert(drag.session, Arc::default());
        }
        zone.drops += 1;
        let missed = zone.dropped.replace(drag);
        drop(zone);
        if let Some(missed) = missed {
            // It can no longer be taken.
            self.release(missed.session);
        }
        Some(out)
    }
}

/// Empties the clipboard after its files were moved, unless it has changed.
pub fn clear_clipboard(window: isize, moved: &[PathKey]) -> Result<()> {
    finish_cut(window, moved, moved)
}

/// If a cut came from history or the clipboard changed meanwhile, leave it
/// untouched. A skipped, failed or cancelled item remains available to retry.
fn remaining(clip: Option<Clip>, original: &[PathKey], moved: &[PathKey]) -> Option<Vec<PathKey>> {
    let mut clip = clip?;
    if clip.mode != Mode::Move || clip.paths != original || moved.is_empty() {
        return None;
    }
    let moved: std::collections::HashSet<_> = moved.iter().collect();
    clip.paths.retain(|path| !moved.contains(path));
    (clip.paths.len() != original.len()).then_some(clip.paths)
}

#[cfg(not(windows))]
pub fn finish_cut(window: isize, original: &[PathKey], moved: &[PathKey]) -> Result<()> {
    if let Some(left) = remaining(read_clipboard()?, original, moved) {
        write_clipboard(window, &left, Mode::Move)?;
    }
    Ok(())
}

#[cfg(windows)]
mod imp {
    use super::*;
    use crate::virtual_files;
    use std::cell::{Cell, RefCell};
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::rc::Rc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::SystemTime;
    use windows::core::{implement, w, Ref, BOOL, PCWSTR};
    use windows::Win32::Foundation::{
        GlobalFree, DRAGDROP_E_INVALIDHWND, HANDLE, HGLOBAL, HWND, LPARAM, POINT, POINTL, S_OK, WPARAM,
    };
    use windows::Win32::Graphics::Gdi::ScreenToClient;
    use windows::Win32::System::Com::*;
    use windows::Win32::System::DataExchange::*;
    use windows::Win32::System::Memory::*;
    use windows::Win32::System::Ole::*;
    use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, VK_ESCAPE, VK_LBUTTON, VK_RBUTTON,
    };
    use windows::Win32::UI::Shell::Common::ITEMIDLIST;
    use windows::Win32::UI::Shell::*;
    use windows::Win32::UI::WindowsAndMessaging::{EnumChildWindows, PostMessageW, WM_KEYDOWN};

    pub(crate) fn failed(e: windows::core::Error) -> Error {
        Error::new(Code::Io, e.to_string())
    }

    pub(crate) fn format(id: u16) -> FORMATETC {
        FORMATETC {
            cfFormat: id,
            ptd: std::ptr::null_mut(),
            dwAspect: DVASPECT_CONTENT.0,
            lindex: -1,
            tymed: TYMED_HGLOBAL.0 as u32,
        }
    }

    pub(crate) fn named(name: PCWSTR) -> u16 {
        unsafe { RegisterClipboardFormatW(name) as u16 }
    }

    /// Copies bytes to memory that can be handed to another program.
    fn shareable(bytes: &[u8]) -> Result<HGLOBAL> {
        unsafe {
            let memory = GlobalAlloc(GMEM_MOVEABLE, bytes.len()).map_err(failed)?;
            let to = GlobalLock(memory).cast::<u8>();
            if to.is_null() {
                let e = windows::core::Error::from_thread();
                let _ = GlobalFree(Some(memory));
                return Err(failed(e));
            }
            to.copy_from_nonoverlapping(bytes.as_ptr(), bytes.len());
            let _ = GlobalUnlock(memory);
            Ok(memory)
        }
    }

    /// Leaves out paths that the app cannot use, such as device names.
    unsafe fn file_names(files: HDROP) -> Vec<PathBuf> {
        let count = DragQueryFileW(files, u32::MAX, None);
        (0..count)
            .filter_map(|i| {
                let mut buf = vec![0u16; DragQueryFileW(files, i, None) as usize + 1];
                let len = DragQueryFileW(files, i, Some(&mut buf)) as usize;
                let path = PathKey(std::ffi::OsString::from_wide(&buf[..len]).into());
                PathKey::decode(&path.encode()).ok().map(|key| key.0)
            })
            .collect()
    }

    pub(crate) fn dragged_files(data: &IDataObject) -> Vec<PathBuf> {
        unsafe {
            let Ok(mut medium) = data.GetData(&format(CF_HDROP.0)) else { return vec![] };
            let files = file_names(HDROP(medium.u.hGlobal.0));
            ReleaseStgMedium(&mut medium);
            files
        }
    }

    /// Sets the text next to the pointer, such as "Move to Documents".
    fn describe(data: &IDataObject, action: Option<Action>, spot: Option<&Spot>) {
        let mut text = DROPDESCRIPTION { r#type: DROPIMAGE_INVALID, ..Default::default() };
        if let (Some(action), Some(spot)) = (action, spot) {
            let (image, message) = match action {
                Action::Copy => (DROPIMAGE_COPY, &spot.labels.copy),
                Action::Move => (DROPIMAGE_MOVE, &spot.labels.move_),
                Action::Link => (DROPIMAGE_LINK, &spot.labels.link),
            };
            let field = |value: &str| {
                let mut units = [0; 260];
                // The last unit stays zero.
                units[..259].iter_mut().zip(value.encode_utf16()).for_each(|(to, unit)| *to = unit);
                units
            };
            text = DROPDESCRIPTION { r#type: image, szMessage: field(message), szInsert: field(&spot.name) };
        } else if action.is_some() {
            text.r#type = DROPIMAGE_NOIMAGE;
        }
        let bytes = unsafe { std::slice::from_raw_parts((&raw const text).cast::<u8>(), size_of_val(&text)) };
        attach_data(data, CFSTR_DROPDESCRIPTION, bytes);
        if spot.is_some() {
            // Explorer hides the text over the folder where a drag starts, and
            // it stays hidden elsewhere until someone turns this off.
            attach_data(data, w!("DisableDragText"), &0u32.to_ne_bytes());
        }
    }

    fn attach_data(data: &IDataObject, name: PCWSTR, bytes: &[u8]) {
        let Ok(memory) = shareable(bytes) else { return };
        let mut medium = STGMEDIUM { tymed: TYMED_HGLOBAL.0 as u32, ..Default::default() };
        medium.u.hGlobal = memory;
        unsafe {
            if data.SetData(&format(named(name)), &medium, true).is_err() {
                ReleaseStgMedium(&mut medium);
            }
        }
    }

    #[implement(IDropTarget)]
    struct DropTarget {
        hwnd: HWND,
        zone: Arc<DropZone>,
        notify: Rc<dyn Fn(Event)>,
        /// Draws what is being dragged.
        image: Option<IDropTargetHelper>,
        data: RefCell<Option<IDataObject>>,
        at: Cell<Option<POINT>>,
        described: RefCell<Option<(Action, Option<String>)>>,
        /// When the drag arrived, if its files are only named once dropped.
        late: Cell<Option<SystemTime>>,
    }

    impl DropTarget {
        /// The same point on the screen and within the page.
        fn points(&self, pt: &POINTL) -> (POINT, POINT) {
            let screen = POINT { x: pt.x, y: pt.y };
            let mut page = screen;
            let _ = unsafe { ScreenToClient(self.hwnd, &mut page) };
            (screen, page)
        }

        fn update(&self, keys: u32, page: POINT) -> DROPEFFECT {
            let Some((session, action, spot)) = self.zone.over(keys) else { return DROPEFFECT_NONE };
            if self.at.replace(Some(page)) != Some(page) {
                (self.notify)(Event::Over { session, x: page.x, y: page.y });
            }
            let now = action.map(|a| (a, spot.as_ref().map(|s| s.name.clone())));
            if *self.described.borrow() != now {
                if let Some(data) = &*self.data.borrow() {
                    describe(data, action, spot.as_ref());
                }
                self.described.replace(now);
            }
            DROPEFFECT(action.map_or(0, bit))
        }

        fn end(&self) {
            if let Some(data) = self.data.take() {
                describe(&data, None, None);
            }
            self.at.set(None);
            self.described.replace(None);
        }
    }

    #[allow(non_snake_case)]
    impl IDropTarget_Impl for DropTarget_Impl {
        fn DragEnter(
            &self,
            data: Ref<'_, IDataObject>,
            keys: MODIFIERKEYS_FLAGS,
            pt: &POINTL,
            effect: *mut DROPEFFECT,
        ) -> windows::core::Result<()> {
            let data = data.ok()?;
            let (screen, page) = self.points(pt);
            // Only the shell's own objects are asked for their files already.
            // Others may extract them for it, which fails or takes long now.
            let shell = virtual_files::offers(data, &[named(CFSTR_SHELLIDLIST)]);
            let mut files = if shell { dragged_files(data) } else { vec![] };
            if files.first().is_some_and(|file| paths::io(file).symlink_metadata().is_err()) {
                files.clear();
            }
            // Some sources only answer when asked, and list nothing.
            let named_later = || {
                virtual_files::offers(data, &[CF_HDROP.0])
                    || unsafe { data.QueryGetData(&format(CF_HDROP.0)) } == S_OK
            };
            let late = files.is_empty() && named_later();
            self.late.set(late.then(SystemTime::now));
            unsafe {
                let contents = files.is_empty() && !late && virtual_files::offered(data);
                if files.is_empty() && !late && !contents {
                    *effect = DROPEFFECT_NONE;
                } else {
                    self.data.replace(Some(data.clone()));
                    let allowed = if contents { *effect & DROPEFFECT_COPY } else { *effect };
                    self.zone.enter(files, late, allowed.0, keys.0);
                    *effect = self.update(keys.0, page);
                }
                if let Some(image) = &self.image {
                    let _ = image.DragEnter(self.hwnd, data, &screen, *effect);
                }
            }
            Ok(())
        }

        fn DragOver(
            &self,
            keys: MODIFIERKEYS_FLAGS,
            pt: &POINTL,
            effect: *mut DROPEFFECT,
        ) -> windows::core::Result<()> {
            let (screen, page) = self.points(pt);
            unsafe {
                *effect = self.update(keys.0, page);
                if let Some(image) = &self.image {
                    let _ = image.DragOver(&screen, *effect);
                }
            }
            Ok(())
        }

        fn DragLeave(&self) -> windows::core::Result<()> {
            if let Some(image) = &self.image {
                let _ = unsafe { image.DragLeave() };
            }
            self.end();
            if let Some(session) = self.zone.leave() {
                (self.notify)(Event::Leave { session });
            }
            Ok(())
        }

        fn Drop(
            &self,
            data: Ref<'_, IDataObject>,
            keys: MODIFIERKEYS_FLAGS,
            pt: &POINTL,
            effect: *mut DROPEFFECT,
        ) -> windows::core::Result<()> {
            let data = data.ok()?;
            let (screen, page) = self.points(pt);
            let dropped = self.zone.finish(keys.0);
            // Never "move": the source would then delete its files itself,
            // before the user has confirmed anything.
            let allowed = dropped.and_then(|(_, allowed)| allowed).unwrap_or(0);
            let harmless = [DROPEFFECT_COPY, DROPEFFECT_LINK].into_iter().find(|e| allowed & e.0 != 0);
            let mut result = harmless.unwrap_or(DROPEFFECT_NONE);
            if let Some(image) = &self.image {
                let _ = unsafe { image.Drop(data, &screen, result) };
            }
            self.end();
            if let Some((session, _)) = dropped {
                (self.notify)(Event::Drop { session, x: page.x, y: page.y });
                let received = |batch: &Arc<Batch>| match self.late.get() {
                    Some(since) => virtual_files::receive_files(data, batch, since),
                    None => virtual_files::receive(data, batch),
                };
                if self.zone.batch(session).is_some_and(|batch| !received(&batch)) {
                    result = DROPEFFECT_NONE;
                }
            }
            unsafe { *effect = result };
            Ok(())
        }
    }

    /// Takes over as the drop target of the windows inside `parent`, where
    /// the browser shows the page. Must run on the thread that owns them.
    pub fn attach(parent: isize, zone: Arc<DropZone>, notify: impl Fn(Event) + 'static) {
        struct Shared(Arc<DropZone>, Rc<dyn Fn(Event)>);

        unsafe extern "system" fn each(hwnd: HWND, shared: LPARAM) -> BOOL {
            let Shared(zone, notify) = &*(shared.0 as *const Shared);
            let target: IDropTarget = DropTarget {
                hwnd,
                zone: Arc::clone(zone),
                notify: Rc::clone(notify),
                image: CoCreateInstance(&CLSID_DragDropHelper, None, CLSCTX_INPROC_SERVER).ok(),
                data: RefCell::default(),
                at: Cell::default(),
                described: RefCell::default(),
                late: Cell::default(),
            }
            .into();
            // Windows of the browser's other processes cannot be taken over.
            if RevokeDragDrop(hwnd) != Err(DRAGDROP_E_INVALIDHWND.into()) {
                let _ = RegisterDragDrop(hwnd, &target);
            }
            true.into()
        }

        let shared = Shared(zone, Rc::new(notify));
        unsafe {
            let _ = OleInitialize(None);
            let _ = EnumChildWindows(Some(HWND(parent as _)), Some(each), LPARAM((&raw const shared) as isize));
        }
    }

    /// Files as the shell identifies them.
    pub struct Items(Vec<*mut ITEMIDLIST>);

    // Plain memory that belongs to no particular thread.
    unsafe impl Send for Items {}

    impl Items {
        /// May wait for a disk, so it should not run on the UI thread.
        pub fn find(files: &[PathKey]) -> Result<Self> {
            platform::on_sta(|| {
                let mut items = Self(Vec::with_capacity(files.len()));
                for PathKey(path) in files {
                    platform::check_shell_name(path, Code::InvalidPath)?;
                    items.0.push(parse(path)?);
                }
                Ok(items)
            })
        }

        pub(crate) fn computer() -> Result<Self> {
            platform::on_sta(|| Ok(Self(vec![parse(Path::new(platform::THIS_PC))?])))
        }

        /// Only valid while these items are kept.
        pub(crate) fn ids(&self) -> Vec<*const ITEMIDLIST> {
            self.0.iter().map(|item| item.cast_const()).collect()
        }
    }

    fn parse(name: &Path) -> Result<*mut ITEMIDLIST> {
        let wide: Vec<u16> = name.as_os_str().encode_wide().chain([0]).collect();
        let mut item = std::ptr::null_mut();
        unsafe { SHParseDisplayName(PCWSTR(wide.as_ptr()), None, &mut item, 0, None) }
            .map_err(|e| Error::new(Code::NotFound, format!("{}: {e}", name.display())))?;
        Ok(item)
    }

    impl Drop for Items {
        fn drop(&mut self) {
            for item in &self.0 {
                unsafe { CoTaskMemFree(Some(item.cast_const().cast())) };
            }
        }
    }

    /// Drags files until the mouse button is released, and tells `done`
    /// whether anything accepted them. Must run on the UI thread, which
    /// keeps handling window messages meanwhile.
    pub fn drag(window: isize, items: Items, done: impl FnOnce(Result<bool>)) {
        done(drag_now(window, &items));
    }

    fn drag_now(window: isize, items: &Items) -> Result<bool> {
        unsafe {
            // If it was released already, dragging would drop at once.
            let held = [VK_LBUTTON, VK_RBUTTON].iter().any(|key| GetAsyncKeyState(i32::from(key.0)) < 0);
            if !held || items.0.is_empty() {
                return Ok(false);
            }
            let data: IDataObject = SHCreateShellItemArrayFromIDLists(&items.ids())
                .and_then(|items| items.BindToHandler(None, &BHID_DataObject))
                .map_err(failed)?;
            let allowed = DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK;
            // A target that answers "move" without moving the files expects
            // us to delete them. They are kept.
            let done = AtomicBool::new(false);
            let effect = std::thread::scope(|s| {
                s.spawn(|| pass_on_escape(window, &done));
                let effect = SHDoDragDrop(Some(HWND(window as _)), &data, None, allowed);
                done.store(true, Ordering::Relaxed);
                effect
            });
            Ok(effect.map_err(failed)? != DROPEFFECT_NONE)
        }
    }

    /// Dragging looks for Escape among this thread's messages, but the browser
    /// process has the keyboard focus and gets the key instead.
    fn pass_on_escape(window: isize, done: &AtomicBool) {
        let key = i32::from(VK_ESCAPE.0);
        unsafe {
            // Forgets an earlier press. Later ones count even if they are brief.
            GetAsyncKeyState(key);
            while !done.load(Ordering::Relaxed) {
                if GetAsyncKeyState(key) != 0 {
                    let _ = PostMessageW(Some(HWND(window as _)), WM_KEYDOWN, WPARAM(key as usize), LPARAM(0));
                }
                std::thread::sleep(std::time::Duration::from_millis(15));
            }
        }
    }

    struct Clipboard;

    impl Clipboard {
        fn open(window: isize) -> Result<Self> {
            let owner = (window != 0).then_some(HWND(window as _));
            // Other programs often hold it for a moment.
            for _ in 0..10 {
                if unsafe { OpenClipboard(owner) }.is_ok() {
                    return Ok(Self);
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            Err(Error::new(Code::InUse, windows::core::Error::from_thread().to_string()))
        }
    }

    impl Drop for Clipboard {
        fn drop(&mut self) {
            let _ = unsafe { CloseClipboard() };
        }
    }

    pub fn read_clipboard() -> Result<Option<Clip>> {
        if unsafe { IsClipboardFormatAvailable(u32::from(CF_HDROP.0)) }.is_err() {
            return Ok(None);
        }
        Ok(read_open(&Clipboard::open(0)?))
    }

    fn read_open(_open: &Clipboard) -> Option<Clip> {
        unsafe {
            let files = GetClipboardData(u32::from(CF_HDROP.0)).ok()?;
            let paths: Vec<PathKey> = file_names(HDROP(files.0)).into_iter().map(PathKey).collect();
            let mut effect = DROPEFFECT_COPY.0;
            if let Ok(data) = GetClipboardData(u32::from(named(CFSTR_PREFERREDDROPEFFECT))) {
                let memory = HGLOBAL(data.0);
                let from = GlobalLock(memory).cast::<u32>();
                if !from.is_null() {
                    if GlobalSize(memory) >= size_of::<u32>() {
                        effect = from.read_unaligned();
                    }
                    let _ = GlobalUnlock(memory);
                }
            }
            let mode = if effect & DROPEFFECT_MOVE.0 != 0 { Mode::Move } else { Mode::Copy };
            (!paths.is_empty()).then_some(Clip { mode, paths })
        }
    }

    /// Hold the clipboard from comparison through replacement. Another app's
    /// freshly copied text must not disappear between these two operations.
    pub fn finish_cut(window: isize, original: &[PathKey], moved: &[PathKey]) -> Result<()> {
        let open = Clipboard::open(window)?;
        if let Some(left) = remaining(read_open(&open), original, moved) {
            write_open(&open, &left, Mode::Move)?;
        }
        Ok(())
    }

    /// Puts files on the clipboard the way Explorer does. An empty list
    /// empties the clipboard.
    pub fn write_clipboard(window: isize, files: &[PathKey], mode: Mode) -> Result<()> {
        write_open(&Clipboard::open(window)?, files, mode)
    }

    fn write_open(_open: &Clipboard, files: &[PathKey], mode: Mode) -> Result<()> {
        let header = DROPFILES { pFiles: size_of::<DROPFILES>() as u32, fWide: true.into(), ..Default::default() };
        let mut list =
            unsafe { std::slice::from_raw_parts((&raw const header).cast::<u8>(), size_of_val(&header)) }.to_vec();
        for PathKey(path) in files {
            list.extend(path.as_os_str().encode_wide().chain([0]).flat_map(u16::to_ne_bytes));
        }
        list.extend([0, 0]);
        let effect = if mode == Mode::Move { DROPEFFECT_MOVE } else { DROPEFFECT_COPY | DROPEFFECT_LINK };
        let contents =
            [(named(CFSTR_PREFERREDDROPEFFECT), effect.0.to_ne_bytes().to_vec()), (CF_HDROP.0, list)];
        unsafe {
            EmptyClipboard().map_err(failed)?;
            if files.is_empty() {
                return Ok(());
            }
            for (id, bytes) in &contents {
                let memory = shareable(bytes)?;
                if let Err(e) = SetClipboardData(u32::from(*id), Some(HANDLE(memory.0))) {
                    let _ = GlobalFree(Some(memory));
                    return Err(failed(e));
                }
            }
        }
        Ok(())
    }
}

#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
use mac as imp;
#[cfg(all(unix, not(target_os = "macos")))]
mod gtk;
#[cfg(all(unix, not(target_os = "macos")))]
use gtk as imp;

/// Files to drag out of the app.
#[cfg(not(windows))]
pub struct Items(Vec<PathBuf>);

#[cfg(not(windows))]
impl Items {
    pub fn find(files: &[PathKey]) -> Result<Self> {
        for PathKey(path) in files {
            std::fs::symlink_metadata(path).map_err(|e| Error::new(Code::NotFound, format!("{}: {e}", path.display())))?;
        }
        Ok(Self(files.iter().map(|f| f.0.clone()).collect()))
    }
}

/// GNOME's list of copied or cut files, which most Linux file managers read.
#[cfg(all(unix, any(test, not(target_os = "macos"))))]
fn gnome_files(uris: &[String], mode: Mode) -> String {
    let verb = if mode == Mode::Move { "cut" } else { "copy" };
    std::iter::once(verb).chain(uris.iter().map(String::as_str)).collect::<Vec<_>>().join("\n")
}

#[cfg(all(unix, any(test, not(target_os = "macos"))))]
fn read_gnome_files(list: &[u8]) -> Option<Clip> {
    let list = std::str::from_utf8(list).ok()?;
    let mut lines = list.lines();
    let mode = match lines.next()?.trim() {
        "cut" => Mode::Move,
        "copy" => Mode::Copy,
        _ => return None,
    };
    let paths: Vec<PathKey> = lines.filter_map(|uri| uri_path(uri.trim())).map(PathKey).collect();
    (!paths.is_empty()).then_some(Clip { mode, paths })
}

/// The file a `file://` URI names on this computer.
#[cfg(all(unix, any(test, not(target_os = "macos"))))]
fn uri_path(uri: &str) -> Option<PathBuf> {
    url::Url::parse(uri).ok().filter(|url| url.scheme() == "file")?.to_file_path().ok()
}

/// Where the webview takes drops itself, it reports them like this.
/// Positions are physical pixels within the page.
#[cfg(not(windows))]
#[derive(Debug)]
pub enum Native {
    Enter { paths: Vec<PathBuf>, x: i32, y: i32 },
    Over { x: i32, y: i32 },
    Drop { x: i32, y: i32 },
    Leave,
}

#[cfg(not(windows))]
impl DropZone {
    /// What to tell the page about a drop the webview has reported. Must
    /// run on the UI thread, which knows the modifier keys.
    pub fn native(&self, event: Native) -> Option<Event> {
        self.received(event, imp::keys())
    }

    fn received(&self, event: Native, keys: u32) -> Option<Event> {
        match event {
            // Only files arrive, never contents to be saved first.
            Native::Enter { paths, .. } if paths.is_empty() => None,
            Native::Enter { paths, x, y } => {
                #[cfg(target_os = "macos")]
                let paths = paths.iter().map(|path| mac::stored(path)).collect();
                // The source never changes the files: `ops` copies or moves them.
                self.enter(paths, false, bit(Action::Copy) | bit(Action::Move) | bit(Action::Link), keys);
                self.over(keys).map(|(session, ..)| Event::Over { session, x, y })
            }
            Native::Over { x, y } => self.over(keys).map(|(session, ..)| Event::Over { session, x, y }),
            Native::Leave => self.leave().map(|session| Event::Leave { session }),
            Native::Drop { x, y } => self.finish(keys).map(|(session, _)| Event::Drop { session, x, y }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: u32 = 7;

    #[test]
    fn only_rewrite_the_original_cut_and_only_remove_what_moved() {
        let files = ["a", "b", "c"].map(|name| PathKey(PathBuf::from(name)));
        let clip = |mode| Some(Clip { mode, paths: files.to_vec() });
        assert_eq!(remaining(clip(Mode::Move), &files, &files[1..]), Some(files[..1].to_vec()));
        assert_eq!(remaining(clip(Mode::Move), &files, &files), Some(vec![]));
        assert_eq!(remaining(clip(Mode::Move), &files, &[]), None);
        assert_eq!(remaining(clip(Mode::Move), &files[1..], &files[1..]), None);
        assert_eq!(remaining(clip(Mode::Copy), &files, &files), None);
        assert_eq!(remaining(None, &files, &files), None);
    }

    #[test]
    fn modifier_keys_choose_like_explorer() {
        for same_volume in [true, false] {
            assert_eq!(choose(CONTROL, ALL, same_volume), Some(Action::Copy));
            assert_eq!(choose(SHIFT, ALL, same_volume), Some(Action::Move));
            assert_eq!(choose(CONTROL | SHIFT, ALL, same_volume), Some(Action::Link));
            assert_eq!(choose(ALT, ALL, same_volume), Some(Action::Link));
        }
        assert_eq!(choose(0, ALL, true), Some(Action::Move));
        assert_eq!(choose(0, ALL, false), Some(Action::Copy));
        // A source that only offers copies never loses its files.
        assert_eq!(choose(0, bit(Action::Copy), true), Some(Action::Copy));
        assert_eq!(choose(SHIFT, bit(Action::Copy), true), None);
        assert_eq!(choose(0, 0, true), None);
    }

    #[cfg(unix)]
    #[test]
    fn gnome_lists_round_trip() {
        let uris = ["/tmp/a b/한글.txt", "/tmp/100%"].map(|p| url::Url::from_file_path(p).unwrap().to_string());
        let list = gnome_files(&uris, Mode::Move);
        assert_eq!(list, "cut\nfile:///tmp/a%20b/%ED%95%9C%EA%B8%80.txt\nfile:///tmp/100%25");
        let clip = read_gnome_files(list.as_bytes()).unwrap();
        assert_eq!(clip.mode, Mode::Move);
        assert_eq!(clip.paths, [PathKey("/tmp/a b/한글.txt".into()), PathKey("/tmp/100%".into())]);
        // Some programs end it with a newline, or name only other things.
        assert_eq!(read_gnome_files(b"copy\nfile:///tmp/a\n").unwrap().mode, Mode::Copy);
        assert!(read_gnome_files(b"copy\nhttps://example.com/a").is_none());
        assert!(read_gnome_files(b"file:///tmp/a").is_none());
        assert_eq!(uri_path("file://localhost/tmp/a"), Some("/tmp/a".into()));
        assert_eq!(uri_path("file://elsewhere/tmp/a"), None);
    }

    #[cfg(not(windows))]
    #[test]
    fn the_webview_reports_drops_like_windows() {
        let dir = tempfile::tempdir().unwrap();
        let zone = DropZone::default();
        // Text or pictures from a browser are not files.
        assert_eq!(zone.received(Native::Enter { paths: vec![], x: 1, y: 2 }, 0), None);
        assert_eq!(zone.received(Native::Over { x: 1, y: 2 }, 0), None);
        let paths = vec![dir.path().join("a")];
        let Some(Event::Over { session, x: 1, y: 2 }) = zone.received(Native::Enter { paths, x: 1, y: 2 }, 0) else {
            panic!("not over")
        };
        assert_eq!(zone.received(Native::Over { x: 3, y: 4 }, 0), Some(Event::Over { session, x: 3, y: 4 }));
        assert_eq!(zone.received(Native::Leave, 0), Some(Event::Leave { session }));
        assert_eq!(zone.received(Native::Leave, 0), None);

        let paths = vec![dir.path().join("folder").join("a")];
        let Some(Event::Over { session, .. }) = zone.received(Native::Enter { paths, x: 0, y: 0 }, 0) else {
            panic!("not over")
        };
        zone.hover(session, 1, Some((dir.path().into(), "dir".into())), Labels::default());
        assert_eq!(zone.received(Native::Drop { x: 5, y: 6 }, CONTROL), Some(Event::Drop { session, x: 5, y: 6 }));
        let dropped = zone.take(session, dir.path()).unwrap().unwrap();
        assert_eq!(dropped.action, Action::Copy);
        assert_eq!(dropped.sources, [PathKey(dir.path().join("folder").join("a"))]);
        assert!(!dropped.ask);
        assert_eq!(zone.drops(), 1);
    }

    fn drag(zone: &DropZone, dir: &Path) -> u64 {
        zone.enter(vec![dir.join("folder"), dir.join("file")], false, ALL, 0);
        zone.over(0).unwrap().0
    }

    fn hover(zone: &DropZone, session: u64, answer: u64, dest: Option<&Path>) {
        zone.hover(session, answer, dest.map(|d| (d.into(), "name".into())), Labels::default());
    }

    #[test]
    fn nothing_is_dropped_into_itself_or_twice() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let zone = DropZone::default();
        for inside in [dir.join("folder"), dir.join("folder").join("deeper")] {
            let session = drag(&zone, dir);
            hover(&zone, session, 1, Some(&inside));
            assert_eq!(zone.over(0).unwrap().1, None);
            assert_eq!(zone.finish(0), Some((session, None)));
            assert!(zone.take(session, &inside).unwrap().is_none());
        }
        let session = drag(&zone, dir);
        assert_eq!(zone.finish(CONTROL), Some((session, Some(ALL))));
        assert_eq!(zone.take(session + 1, dir).unwrap_err().code, Code::Expired);
        let dropped = zone.take(session, dir).unwrap().unwrap();
        assert_eq!((dropped.action, dropped.sources.len(), dropped.ask), (Action::Copy, 2, false));
        assert_eq!(zone.take(session, dir).unwrap_err().code, Code::Expired);
    }

    #[test]
    fn late_answers_are_ignored() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let zone = DropZone::default();
        let old = drag(&zone, dir);
        assert_eq!(zone.leave(), Some(old));
        let session = drag(&zone, dir);
        hover(&zone, old, 9, None);
        assert!(zone.over(0).unwrap().1.is_some(), "an answer for another drag was used");
        hover(&zone, session, 2, Some(dir));
        hover(&zone, session, 1, None);
        let (_, action, spot) = zone.over(0).unwrap();
        assert!(action == Some(Action::Move) && spot.is_none(), "a move to the same folder needs no text");
        assert!(zone.over(CONTROL).unwrap().2.is_some());
    }

    #[test]
    fn the_right_button_still_asks_once_it_is_up() {
        let tmp = tempfile::tempdir().unwrap();
        let zone = DropZone::default();
        zone.enter(vec![tmp.path().join("a")], false, bit(Action::Copy), RIGHT);
        let session = zone.over(RIGHT).unwrap().0;
        zone.finish(0);
        let dropped = zone.take(session, &tmp.path().join("b")).unwrap().unwrap();
        assert!(dropped.ask);
        assert_eq!(dropped.actions, [Action::Copy]);
    }

    #[test]
    fn attaching_never_moves_whatever_keys_are_down() {
        let (copy, move_, link) = (bit(Action::Copy), bit(Action::Move), bit(Action::Link));
        let effects = [
            (ALL, Some(Action::Copy)),
            (copy, Some(Action::Copy)),
            (move_ | link, Some(Action::Link)),
            (move_, None),
            (0, None),
        ];
        for (allowed, action) in effects {
            for keys in [0, CONTROL, SHIFT, CONTROL | SHIFT, ALT, RIGHT] {
                let zone = DropZone::default();
                zone.enter(vec!["a".into(), "b".into()], false, allowed, keys);
                let session = zone.over(keys).unwrap().0;
                zone.hover_attach(session, 1);
                let (_, shown, spot) = zone.over(keys).unwrap();
                assert!(shown == action && spot.is_none(), "{allowed} {keys}: {shown:?}");
                assert_eq!(zone.finish(keys), Some((session, action.map(|_| allowed))));
                let files = action.map(|_| vec![PathKey("a".into()), PathKey("b".into())]);
                assert_eq!(zone.attach(session).unwrap(), files);
            }
        }
    }

    #[test]
    fn contents_without_files_are_not_attached() {
        for answered in [true, false] {
            let zone = DropZone::default();
            zone.enter(vec![], false, bit(Action::Copy), 0);
            let session = zone.over(0).unwrap().0;
            if answered {
                zone.hover_attach(session, 1);
                assert_eq!(zone.over(0).unwrap().1, None);
            }
            zone.finish(0);
            // A quick drop may already be saving them, which is not waited for.
            assert_eq!(zone.batch(session).is_none(), answered);
            assert_eq!(zone.attach(session).unwrap(), None);
            zone.release(session);
            assert!(zone.batch(session).is_none());
        }
    }

    #[test]
    fn a_drop_is_attached_once_and_not_put_into_a_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let zone = DropZone::default();
        let session = drag(&zone, dir);
        zone.hover_attach(session, 2);
        hover(&zone, session, 1, Some(dir));
        assert_eq!(zone.over(SHIFT).unwrap().1, Some(Action::Copy), "a late answer was used");
        // It still counts as dropped on us, not handed over to another program.
        let drops = zone.drops();
        zone.finish(SHIFT);
        assert_eq!(zone.drops(), drops + 1);
        assert_eq!(zone.attach(session + 1).unwrap_err().code, Code::Expired);
        assert_eq!(zone.attach(session).unwrap().unwrap().len(), 2);
        assert_eq!(zone.attach(session).unwrap_err().code, Code::Expired);
        assert_eq!(zone.take(session, &dir.join("other")).unwrap_err().code, Code::Expired);

        let session = drag(&zone, dir);
        zone.hover_attach(session, 1);
        hover(&zone, session, 2, None);
        assert_eq!(zone.over(0).unwrap().1, None);
    }
}
