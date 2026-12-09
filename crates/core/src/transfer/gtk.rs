//! Files dragged out of the app and put on the clipboard through GTK, as
//! GNOME's Files does.

use super::{gnome_files, read_gnome_files, uri_path, Clip, Items, CONTROL, RIGHT, SHIFT};
use crate::ops::Mode;
use crate::{Code, Error, PathKey, Result};
use gtk::glib::translate::FromGlibPtrNone;
use gtk::glib::{self, Propagation};
use gtk::prelude::*;
use gtk::{gdk, gio, TargetEntry, TargetFlags};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::mpsc;
use std::time::Duration;

/// The modifier keys as Files reads them: Ctrl copies, Shift moves, both
/// make a link, and Alt asks.
pub fn keys() -> u32 {
    let Some(keymap) = gdk::Display::default().and_then(|display| gdk::Keymap::for_display(&display)) else {
        return 0;
    };
    let state = gdk::ModifierType::from_bits_truncate(keymap.modifier_state());
    [(gdk::ModifierType::CONTROL_MASK, CONTROL), (gdk::ModifierType::SHIFT_MASK, SHIFT), (gdk::ModifierType::MOD1_MASK, RIGHT)]
        .into_iter()
        .filter(|(mask, _)| state.contains(*mask))
        .fold(0, |keys, (_, key)| keys | key)
}

type Done = Box<dyn FnOnce(Result<bool>)>;

/// Drags files until the mouse button is released, and then tells `done`
/// whether anything accepted them. Must run on the main thread, and
/// returns at once: GTK drags while its events go on.
pub fn drag(window: isize, items: Items, done: impl FnOnce(Result<bool>) + 'static) {
    let mut done: Option<Done> = Some(Box::new(done));
    let begun = begin(window, &items, &mut done);
    if let Some(done) = done.take() {
        done(begun.map(|()| false));
    }
}

/// Takes `done` once the drag has begun.
fn begin(window: isize, items: &Items, done: &mut Option<Done>) -> Result<()> {
    if window == 0 || items.0.is_empty() || !gtk::is_initialized_main_thread() {
        return Ok(());
    }
    // SAFETY: `handle` gives the window's GtkWindow, which lives as long as it.
    let window: gtk::Window = unsafe { gtk::Window::from_glib_none(window as *mut gtk::ffi::GtkWindow) };
    // If it was released already, dragging would drop at once.
    let pointer = window.display().default_seat().and_then(|seat| seat.pointer());
    let held = window.window().zip(pointer).is_some_and(|(surface, pointer)| {
        surface.device_position(&pointer).3.contains(gdk::ModifierType::BUTTON1_MASK)
    });
    if !held {
        return Ok(());
    }
    let uris: Vec<String> = items.0.iter().filter_map(|path| url::Url::from_file_path(path).ok()).map(String::from).collect();
    let targets = gtk::TargetList::new(&[]);
    targets.add_uri_targets(0);
    let handlers = Rc::new(RefCell::new(Vec::new()));
    let failed = Rc::new(Cell::new(false));
    handlers.borrow_mut().push(window.connect_drag_data_get(move |_, _, data, _, _| {
        data.set_uris(&uris.iter().map(String::as_str).collect::<Vec<_>>());
    }));
    let failing = Rc::clone(&failed);
    handlers.borrow_mut().push(window.connect_drag_failed(move |_, _, _| {
        failing.set(true);
        Propagation::Proceed
    }));
    let actions = gdk::DragAction::COPY | gdk::DragAction::MOVE | gdk::DragAction::LINK | gdk::DragAction::ASK;
    let Some(context) = window.drag_begin_with_coordinates(&targets, actions, 1, None, -1, -1) else {
        handlers.borrow_mut().drain(..).for_each(|handler| window.disconnect(handler));
        return Err(Error::from(Code::OpenFailed));
    };
    let icon = gio::File::for_path(&items.0[0])
        .query_info("standard::icon", gio::FileQueryInfoFlags::NONE, gio::Cancellable::NONE)
        .ok()
        .and_then(|info| info.icon());
    if let Some(icon) = icon {
        context.drag_set_icon_gicon(&icon, 0, 0);
    }
    let done = Cell::new(done.take());
    let (source, all) = (window.clone(), Rc::clone(&handlers));
    handlers.borrow_mut().push(window.connect_drag_end(move |_, _| {
        all.borrow_mut().drain(..).for_each(|handler| source.disconnect(handler));
        if let Some(done) = done.take() {
            done(Ok(!failed.get()));
        }
    }));
    Ok(())
}

const GNOME: &str = "x-special/gnome-copied-files";
/// KDE's mark of cut files, next to their list.
const KDE_CUT: &str = "application/x-kde-cutselection";

/// Runs `ask` on the main thread, which owns the clipboard, and waits for
/// its answer. Must not be called from the main thread.
fn on_main<T: Send + 'static>(ask: impl FnOnce(mpsc::Sender<T>) + Send + 'static) -> Result<T> {
    let (answer, answered) = mpsc::channel();
    glib::MainContext::default().invoke(move || ask(answer));
    // The program that holds the clipboard may never answer.
    answered.recv_timeout(Duration::from_secs(3)).map_err(|_| Error::from(Code::InUse))
}

fn board() -> gtk::Clipboard {
    gtk::Clipboard::get(&gdk::SELECTION_CLIPBOARD)
}

pub fn read_clipboard() -> Result<Option<Clip>> {
    on_main(|answer| {
        board().request_contents(&gdk::Atom::intern(GNOME), move |board, data| {
            if let Some(clip) = (data.length() > 0).then(|| read_gnome_files(&data.data())).flatten() {
                let _ = answer.send(Some(clip));
                return;
            }
            board.request_uris(move |board, uris| {
                let paths: Vec<PathKey> = uris.iter().filter_map(|uri| uri_path(uri)).map(PathKey).collect();
                if paths.is_empty() {
                    let _ = answer.send(None);
                    return;
                }
                board.request_contents(&gdk::Atom::intern(KDE_CUT), move |_, data| {
                    let cut = data.length() > 0 && data.data().starts_with(b"1");
                    let _ = answer.send(Some(Clip { mode: if cut { Mode::Move } else { Mode::Copy }, paths }));
                });
            });
        });
    })
}

/// Puts files on the clipboard as Files does, and as KDE marks cut ones.
/// An empty list empties it, if the files there are ours.
pub fn write_clipboard(_window: isize, files: &[PathKey], mode: Mode) -> Result<()> {
    let uris: Vec<String> = files.iter().filter_map(|f| url::Url::from_file_path(&f.0).ok()).map(String::from).collect();
    let gnome = gnome_files(&uris, mode);
    let text = files.iter().map(|f| f.0.to_string_lossy()).collect::<Vec<_>>().join("\n");
    let set = on_main(move |answer| {
        let board = board();
        if uris.is_empty() {
            board.clear();
            let _ = answer.send(true);
            return;
        }
        let mut targets = vec![
            TargetEntry::new(GNOME, TargetFlags::empty(), 0),
            TargetEntry::new("text/uri-list", TargetFlags::empty(), 1),
            TargetEntry::new("UTF8_STRING", TargetFlags::empty(), 2),
            TargetEntry::new("text/plain;charset=utf-8", TargetFlags::empty(), 2),
            TargetEntry::new("text/plain", TargetFlags::empty(), 2),
        ];
        if mode == Mode::Move {
            targets.push(TargetEntry::new(KDE_CUT, TargetFlags::empty(), 3));
        }
        let set = board.set_with_data(&targets, move |_, data, info| match info {
            0 => data.set(&data.target(), 8, gnome.as_bytes()),
            1 => drop(data.set_uris(&uris.iter().map(String::as_str).collect::<Vec<_>>())),
            2 => drop(data.set_text(&text)),
            _ => data.set(&data.target(), 8, b"1"),
        });
        let _ = answer.send(set);
    })?;
    if set { Ok(()) } else { Err(Error::from(Code::InUse)) }
}
