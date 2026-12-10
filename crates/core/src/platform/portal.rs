//! The desktop's own dialogs on Linux, through xdg-desktop-portal. They work
//! the same inside Flatpak's sandbox, where the apps on the computer cannot
//! be listed.

use crate::{Code, Error, Result};
use gtk::gio::{self, prelude::*};
use gtk::glib::variant::{Handle, ToVariant};
use gtk::glib::{self, VariantDict, VariantTy};
use std::cell::Cell;
use std::fs::OpenOptions;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};

const DESKTOP: &str = "org.freedesktop.portal.Desktop";
const OBJECT: &str = "/org/freedesktop/portal/desktop";

fn failed(e: glib::Error) -> Error {
    let code = if e.matches(gio::DBusError::ServiceUnknown) || e.matches(gio::DBusError::UnknownMethod) {
        Code::Unsupported
    } else {
        Code::OpenFailed
    };
    Error::new(code, e.to_string())
}

/// The desktop's window to choose the app that opens a file. Waits until it
/// closes, and tells whether the file was opened.
pub fn open_with(path: &Path) -> Result<bool> {
    // The portal opens what this names, so a file renamed meanwhile is still the one.
    let file = OpenOptions::new().read(true).custom_flags(libc::O_PATH | libc::O_CLOEXEC).open(path)?;
    let context = glib::MainContext::new();
    let asked = context.with_thread_default(|| {
        let request = Request::new()?;
        let options = VariantDict::new(None);
        options.insert("handle_token", &request.token);
        options.insert("ask", true);
        let fds = gio::UnixFDList::new();
        let fd = fds.append(&file).map_err(failed)?;
        // No parent window: the page's cannot be named from here.
        let parameters = glib::Variant::tuple_from_iter(["".to_variant(), Handle(fd).to_variant(), options.end()]);
        let reply = request.bus.call_with_unix_fd_list_sync(
            Some(DESKTOP),
            OBJECT,
            "org.freedesktop.portal.OpenURI",
            "OpenFile",
            Some(&parameters),
            Some(VariantTy::new("(o)").expect("a valid type")),
            gio::DBusCallFlags::NONE,
            -1,
            Some(&fds),
            gio::Cancellable::NONE,
        );
        reply.map_err(failed)?;
        Ok(request.answer(&context) == DONE)
    });
    asked.map_err(|e| Error::new(Code::OpenFailed, e.to_string()))?
}

/// Makes a picture the desktop's background, without the desktop asking first.
pub fn set_wallpaper(path: &Path) -> Result<()> {
    let file = OpenOptions::new().read(true).custom_flags(libc::O_PATH | libc::O_CLOEXEC).open(path)?;
    let context = glib::MainContext::new();
    let answer = context.with_thread_default(|| {
        let request = Request::new()?;
        let options = VariantDict::new(None);
        options.insert("handle_token", &request.token);
        options.insert("show-preview", false);
        options.insert("set-on", "background");
        let fds = gio::UnixFDList::new();
        let fd = fds.append(&file).map_err(failed)?;
        let parameters = glib::Variant::tuple_from_iter(["".to_variant(), Handle(fd).to_variant(), options.end()]);
        let reply = request.bus.call_with_unix_fd_list_sync(
            Some(DESKTOP),
            OBJECT,
            "org.freedesktop.portal.Wallpaper",
            "SetWallpaperFile",
            Some(&parameters),
            Some(VariantTy::new("(o)").expect("a valid type")),
            gio::DBusCallFlags::NONE,
            -1,
            Some(&fds),
            gio::Cancellable::NONE,
        );
        reply.map_err(failed)?;
        Ok::<_, Error>(request.answer(&context))
    });
    match answer.map_err(|e| Error::new(Code::OpenFailed, e.to_string()))?? {
        DONE => Ok(()),
        CANCELLED => Err(Code::Cancelled.into()),
        _ => Err(Error::new(Code::OpenFailed, path.display().to_string())),
    }
}

/// A portal's answers: done, cancelled by the user, or else failed.
const DONE: u32 = 0;
const CANCELLED: u32 = 1;
const FAILED: u32 = 2;

/// A call to a portal, which answers later.
struct Request {
    bus: gio::DBusConnection,
    token: String,
    answer: Rc<Cell<Option<u32>>>,
    _listening: gio::SignalSubscription,
}

impl Request {
    /// Listens before asking, so that an answer that comes at once is not
    /// missed. Must run where a context of the thread's own is the default.
    fn new() -> Result<Self> {
        static TOKENS: AtomicU32 = AtomicU32::new(0);
        let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).map_err(failed)?;
        let sender = bus.unique_name().ok_or_else(|| Error::from(Code::OpenFailed))?;
        let token = format!("folderai_{}_{}", std::process::id(), TOKENS.fetch_add(1, Ordering::Relaxed));
        // Where the answer comes from, as the portal names it.
        let path = format!("{OBJECT}/request/{}/{token}", sender.trim_start_matches(':').replace('.', "_"));
        let answer = Rc::new(Cell::new(None));
        let answered = Rc::clone(&answer);
        let _listening = bus.subscribe_to_signal(
            None,
            Some("org.freedesktop.portal.Request"),
            Some("Response"),
            Some(&path),
            None,
            gio::DBusSignalFlags::NONE,
            move |signal| answered.set(Some(signal.parameters.child_value(0).get::<u32>().unwrap_or(FAILED))),
        );
        Ok(Self { bus, token, answer, _listening })
    }

    /// Waits as long as the user takes.
    fn answer(&self, context: &glib::MainContext) -> u32 {
        loop {
            if let Some(answer) = self.answer.get() {
                return answer;
            }
            context.iteration(true);
        }
    }
}
