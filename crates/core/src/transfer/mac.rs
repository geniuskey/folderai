//! Files dragged out of the app and put on the clipboard through AppKit, as
//! Finder does.

use super::{Clip, Items, ALT, CONTROL, SHIFT};
use crate::ops::Mode;
use crate::{lock, Code, Error, PathKey, Result};
use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{define_class, msg_send, AnyThread, ClassType, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSApp, NSDragOperation, NSDraggingContext, NSDraggingItem, NSDraggingSession, NSDraggingSource, NSEvent,
    NSEventModifierFlags, NSEventType, NSPasteboard, NSPasteboardWriting, NSWindow, NSWorkspace,
};
use objc2_foundation::{NSArray, NSPoint, NSRect, NSSize, NSString, NSURL};
use std::cell::{Cell, RefCell};
use std::ffi::{CString, OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use std::ptr::NonNull;
use std::sync::Mutex;

/// The modifier keys as Finder reads them: Option copies, Command moves,
/// and both make an alias.
pub fn keys() -> u32 {
    let flags = NSEvent::modifierFlags_class();
    match (flags.contains(NSEventModifierFlags::Option), flags.contains(NSEventModifierFlags::Command)) {
        (true, true) => ALT,
        (true, false) => CONTROL,
        (false, true) => SHIFT,
        (false, false) => 0,
    }
}

type Done = Box<dyn FnOnce(Result<bool>)>;

struct Ivars {
    done: Cell<Option<Done>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "FolderaiDragSource"]
    #[ivars = Ivars]
    struct Source;

    unsafe impl NSObjectProtocol for Source {}

    unsafe impl NSDraggingSource for Source {
        #[unsafe(method(draggingSession:sourceOperationMaskForDraggingContext:))]
        fn operations(&self, _session: &NSDraggingSession, _context: NSDraggingContext) -> NSDragOperation {
            // Finder moves within a disk and copies to another one, as we do.
            // Delete lets the Dock's Trash take them.
            NSDragOperation::Copy
                | NSDragOperation::Link
                | NSDragOperation::Generic
                | NSDragOperation::Move
                | NSDragOperation::Delete
        }

        #[unsafe(method(draggingSession:endedAtPoint:operation:))]
        fn ended(&self, _session: &NSDraggingSession, _at: NSPoint, operation: NSDragOperation) {
            if let Some(done) = self.ivars().done.take() {
                done(Ok(operation != NSDragOperation::None));
            }
        }
    }
);

impl Source {
    fn new(done: Option<Done>, mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Ivars { done: Cell::new(done) });
        unsafe { msg_send![super(this), init] }
    }
}

thread_local! {
    /// AppKit does not promise to keep the source of a drag, so the latest
    /// one is kept here until the next.
    static LAST: RefCell<Option<Retained<Source>>> = const { RefCell::new(None) };
}

/// The size of the icons under the pointer, in points.
const SIDE: f64 = 48.0;
/// How many of them are shown, a little apart, as Finder shows a pile.
const SHOWN: usize = 5;

/// Drags files until the mouse button is released, and then tells `done`
/// whether anything accepted them. Must run on the main thread, and
/// returns at once: AppKit drags while its events go on.
pub fn drag(window: isize, items: Items, done: impl FnOnce(Result<bool>) + 'static) {
    let mut done: Option<Done> = Some(Box::new(done));
    let begun = begin(window, &items, &mut done);
    if let Some(done) = done.take() {
        done(begun.map(|()| false));
    }
}

/// Takes `done` once the drag has begun.
fn begin(window: isize, items: &Items, done: &mut Option<Done>) -> Result<()> {
    let mtm = MainThreadMarker::new().ok_or_else(|| Error::from(Code::Unsupported))?;
    // If it was released already, dragging would drop at once.
    if NSEvent::pressedMouseButtons() & 1 == 0 || items.0.is_empty() || window == 0 {
        return Ok(());
    }
    // SAFETY: `handle` gives the window's NSWindow, which lives as long as it.
    let window = unsafe { &*(window as *const NSWindow) };
    let view = window.contentView().ok_or_else(|| Error::from(Code::OpenFailed))?;
    let pointer = window.mouseLocationOutsideOfEventStream();
    let at = view.convertPoint_fromView(pointer, None);
    let workspace = NSWorkspace::sharedWorkspace();
    let mut dragged = Vec::with_capacity(items.0.len());
    for (i, path) in items.0.iter().enumerate() {
        let url = file_url(path)?;
        let item = NSDraggingItem::initWithPasteboardWriter(NSDraggingItem::alloc(), ProtocolObject::from_ref(&*url));
        let shift = (i.min(SHOWN - 1) * 4) as f64;
        let origin = NSPoint::new(at.x - SIDE / 2.0 + shift, at.y - SIDE / 2.0 - shift);
        let frame = NSRect::new(origin, NSSize::new(SIDE, SIDE));
        let icon = (i < SHOWN).then(|| workspace.iconForFile(&NSString::from_str(&path.to_string_lossy())));
        // SAFETY: the contents of a dragged item are an NSImage, or none.
        unsafe { item.setDraggingFrame_contents(frame, icon.as_deref().map(|icon| icon.as_ref())) };
        dragged.push(item);
    }
    let time = NSApp(mtm).currentEvent().map_or(0.0, |event| event.timestamp());
    // The drag goes on from the press the page saw, which AppKit no longer has.
    let event = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        NSEventType::LeftMouseDragged,
        pointer,
        NSEventModifierFlags::empty(),
        time,
        window.windowNumber(),
        None,
        0,
        1,
        1.0,
    )
    .ok_or_else(|| Error::from(Code::OpenFailed))?;
    let source = Source::new(done.take(), mtm);
    view.beginDraggingSessionWithItems_event_source(
        &NSArray::from_retained_slice(&dragged),
        &event,
        ProtocolObject::from_ref(&*source),
    );
    LAST.with(|last| last.replace(Some(source)));
    Ok(())
}

/// From the path's own bytes: `fileURLWithPath` would decompose Hangul and
/// accents, and the paths read back would no longer equal ours.
pub(crate) fn file_url(path: &Path) -> Result<Retained<NSURL>> {
    let name = CString::new(path.as_os_str().as_bytes()).map_err(|_| Error::new(Code::InvalidPath, path.display().to_string()))?;
    // SAFETY: a path that ends with its nul.
    Ok(unsafe { NSURL::fileURLWithFileSystemRepresentation_isDirectory_relativeToURL(NonNull::from(&*name).cast(), path.is_dir(), None) })
}

fn url_path(url: &NSURL) -> Option<PathBuf> {
    // Resolves references such as file:///.file/id=…
    let url = url.isFileURL().then(|| url.filePathURL()).flatten()?;
    Some(stored(Path::new(&url.path()?.to_string())))
}

/// The path as the disk spells it. APFS finds a name however its Hangul or
/// accents are composed, and other programs often decompose them, but the
/// app compares names as they are.
pub fn stored(path: &Path) -> PathBuf {
    let mut looked = PathBuf::new();
    let mut out = PathBuf::new();
    for part in path.components() {
        looked.push(part);
        match part {
            Component::Normal(name) if !name.as_bytes().is_ascii() => {
                out.push(stored_name(&looked).as_deref().unwrap_or(name));
            }
            _ => out.push(part),
        }
    }
    out
}

/// The last name in `path`, as the disk has it. A link is not followed.
fn stored_name(path: &Path) -> Option<OsString> {
    let path = CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut wanted = libc::attrlist {
        bitmapcount: libc::ATTR_BIT_MAP_COUNT,
        reserved: 0,
        commonattr: libc::ATTR_CMN_NAME,
        volattr: 0,
        dirattr: 0,
        fileattr: 0,
        forkattr: 0,
    };
    // Its whole length, an attrreference_t, and the name it points to,
    // which may be 255 characters of three bytes each.
    let mut got = [0u8; 4 + 8 + 1024];
    // SAFETY: both buffers are as long as they are said to be.
    let failed = unsafe {
        libc::getattrlist(path.as_ptr(), (&raw mut wanted).cast(), got.as_mut_ptr().cast(), got.len(), libc::FSOPT_NOFOLLOW)
    };
    if failed != 0 {
        return None;
    }
    let word = |at: usize| got.get(at..at + 4).and_then(|b| b.try_into().ok());
    // The offset counts from the reference itself, and the length ends with a nul.
    let start = 4 + usize::try_from(i32::from_ne_bytes(word(4)?)).ok()?;
    let length = usize::try_from(u32::from_ne_bytes(word(8)?)).ok()?.checked_sub(1)?;
    let name = got.get(start..start + length)?;
    (!name.is_empty()).then(|| OsStr::from_bytes(name).to_owned())
}

/// Finder cannot cut files, only move what was copied. So the pasteboard's
/// count of changes is kept when we put files there to move them, and
/// they are moved only while that is still what it holds.
static MOVING: Mutex<Option<isize>> = Mutex::new(None);

pub fn read_clipboard() -> Result<Option<Clip>> {
    let board = NSPasteboard::generalPasteboard();
    let classes = NSArray::from_slice(&[NSURL::class()]);
    // SAFETY: NSURL can be read from a pasteboard, and no options are given.
    let objects = unsafe { board.readObjectsForClasses_options(&classes, None) };
    let urls = objects.iter().flat_map(|objects| objects.iter());
    let paths: Vec<PathKey> = urls
        .filter_map(|object| object.downcast_ref::<NSURL>().and_then(url_path).map(PathKey))
        .collect();
    let mode = if *lock(&MOVING) == Some(board.changeCount()) { Mode::Move } else { Mode::Copy };
    Ok((!paths.is_empty()).then_some(Clip { mode, paths }))
}

/// Puts files on the pasteboard as Finder does. An empty list empties it.
pub fn write_clipboard(_window: isize, files: &[PathKey], mode: Mode) -> Result<()> {
    let urls = files.iter().map(|f| file_url(&f.0)).collect::<Result<Vec<_>>>()?;
    let board = NSPasteboard::generalPasteboard();
    let mut moving = lock(&MOVING);
    *moving = None;
    board.clearContents();
    if urls.is_empty() {
        return Ok(());
    }
    let objects: Vec<&ProtocolObject<dyn NSPasteboardWriting>> =
        urls.iter().map(|url| ProtocolObject::from_ref(&**url)).collect();
    if !board.writeObjects(&NSArray::from_slice(&objects)) {
        return Err(Error::from(Code::InUse));
    }
    if mode == Mode::Move {
        *moving = Some(board.changeCount());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_spelled_as_on_the_disk() {
        let dir = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(dir.path()).unwrap();
        // 한글 폴더/é, composed, as most programs make them.
        let composed = base.join("\u{d55c}\u{ae00} \u{d3f4}\u{b354}").join("caf\u{e9}");
        std::fs::create_dir_all(&composed).unwrap();
        let decomposed = base.join("\u{1112}\u{1161}\u{11ab}\u{1100}\u{1173}\u{11af} \u{1111}\u{1169}\u{11af}\u{1103}\u{1165}").join("cafe\u{301}");
        assert!(decomposed.exists());
        assert_eq!(stored(&decomposed), composed);
        assert_eq!(stored(&composed), composed);
        // What is missing, and links, keep their names.
        assert_eq!(stored(&decomposed.join("없음")), composed.join("없음"));
        let link = base.join("link");
        std::os::unix::fs::symlink(&composed, &link).unwrap();
        assert_eq!(stored(&link), link);
        assert_eq!(stored(Path::new("/")), Path::new("/"));
    }
}
