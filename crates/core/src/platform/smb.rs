//! Mounting shared folders outside Windows. The system asks for the name and
//! password, and offers to keep them: in the Keychain on macOS, in the
//! desktop's keyring on Linux. The app never sees them.

use crate::network::Share;
use crate::{Code, Error, Result};
use std::path::PathBuf;

/// Where the share is mounted, without asking the server: by the system's
/// own SMB client, or on Linux also by GVfs, as GNOME's Files mounts it.
pub fn share_mount(share: &Share) -> Option<PathBuf> {
    super::mounts::share_mount(share).or_else(|| gvfs::mounted(share))
}

#[cfg(target_os = "macos")]
pub use netfs::{mount_share, pick_share};
#[cfg(not(target_os = "macos"))]
pub use gvfs::{mount_share, server_shares};

/// Finder shows its own window to pick a share instead.
#[cfg(target_os = "macos")]
pub fn server_shares(_window: isize, _host: &str) -> Result<Vec<String>> {
    Err(Code::Unsupported.into())
}

/// GNOME's Files lists the shares as folders instead.
#[cfg(not(target_os = "macos"))]
pub fn pick_share(_window: isize, _url: &str) -> Result<PathBuf> {
    Err(Code::Unsupported.into())
}

/// Finder's way: NetFS mounts it under /Volumes, showing its own sign-in
/// window if the server wants one.
#[cfg(target_os = "macos")]
mod netfs {
    use super::*;
    use objc2::rc::Retained;
    use objc2_foundation::{NSArray, NSMutableDictionary, NSString, NSURL};
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};

    #[link(name = "NetFS", kind = "framework")]
    unsafe extern "C" {
        fn NetFSMountURLSync(
            url: *const c_void,
            mountpath: *const c_void,
            user: *const c_void,
            passwd: *const c_void,
            open_options: *const c_void,
            mount_options: *const c_void,
            mountpoints: *mut *mut c_void,
        ) -> i32;
    }

    /// `userCanceledErr`, when the sign-in window is dismissed.
    const USER_CANCELED: i32 = -128;

    pub fn mount_share(_window: isize, share: &Share) -> Result<PathBuf> {
        mount(&share.url()?, || super::super::mounts::share_mount(share))
    }

    /// `smb://host` without a share: NetFS shows the shares to pick from,
    /// as Finder's "Connect to Server" does, and mounts the one picked.
    pub fn pick_share(_window: isize, url: &str) -> Result<PathBuf> {
        mount(url, || None)
    }

    /// Where `address` was mounted; `mounted` finds it if NetFS says only
    /// that it already was.
    fn mount(address: &str, mounted: impl FnOnce() -> Option<PathBuf>) -> Result<PathBuf> {
        let address = address.to_owned();
        let url = NSURL::URLWithString(&NSString::from_str(&address)).ok_or_else(|| Error::new(Code::InvalidPath, address.clone()))?;
        // `kNAUIOptionKey`: `kNAUIOptionAllowUI`, so that it may ask for a password.
        let open: Retained<NSMutableDictionary<NSString, NSString>> = NSMutableDictionary::new();
        open.insert(&*NSString::from_str("UIOption"), &NSString::from_str("AllowUI"));
        let mut points: *mut c_void = null_mut();
        let code = unsafe {
            NetFSMountURLSync(
                Retained::as_ptr(&url).cast(),
                null(),
                null(),
                null(),
                Retained::as_ptr(&open).cast(),
                null(),
                &mut points,
            )
        };
        // Made for the caller, which releases it.
        let points = unsafe { Retained::<NSArray<NSString>>::from_raw(points.cast()) };
        let first = points.and_then(|p| p.firstObject()).map(|p| PathBuf::from(p.to_string()));
        match code {
            0 | libc::EEXIST => first.or_else(mounted).ok_or_else(|| Error::new(Code::OpenFailed, address)),
            USER_CANCELED | libc::ECANCELED => Err(Code::Cancelled.into()),
            c if c > 0 => Err(Error::new(Code::OpenFailed, format!("{address}: {}", std::io::Error::from_raw_os_error(c)))),
            c => Err(Error::new(Code::OpenFailed, format!("{address}: {c}"))),
        }
    }
}

/// GNOME's way, which other desktops share: GVfs mounts it, GTK asks for
/// the password, and its FUSE bridge gives it a path under /run/user.
mod gvfs {
    use super::*;

    #[cfg(target_os = "macos")]
    pub fn mounted(_share: &Share) -> Option<PathBuf> {
        None
    }

    #[cfg(not(target_os = "macos"))]
    pub use imp::*;

    #[cfg(not(target_os = "macos"))]
    mod imp {
        use super::*;
        use gtk::glib::translate::FromGlibPtrNone;
        use gtk::prelude::*;
        use gtk::{gio, glib};
        use std::sync::mpsc;

        /// Asks GVfs, which knows without asking the server.
        pub fn mounted(share: &Share) -> Option<PathBuf> {
            let file = gio::File::for_uri(&share.url().ok()?);
            file.find_enclosing_mount(gio::Cancellable::NONE).ok()?;
            file.path()
        }

        pub fn mount_share(window: isize, share: &Share) -> Result<PathBuf> {
            let address = share.url()?;
            mount(window, &address)?;
            // Without GVfs's FUSE bridge it has no path to open.
            gio::File::for_uri(&address).path().ok_or_else(|| Error::new(Code::Gvfs, address))
        }

        /// The shares of `smb://host/`, which GVfs lists as its folders once
        /// it has browsed the server, asking for a password if it must.
        pub fn server_shares(window: isize, host: &str) -> Result<Vec<String>> {
            let address = crate::network::server_url(host)?;
            let list = || -> std::result::Result<Vec<String>, glib::Error> {
                let children = gio::File::for_uri(&address).enumerate_children(
                    "standard::name,standard::display-name",
                    gio::FileQueryInfoFlags::NONE,
                    gio::Cancellable::NONE,
                )?;
                let names = children.filter_map(|info| info.ok()).map(|info| info.display_name().to_string());
                Ok(names.filter(|n| !n.ends_with('$')).collect())
            };
            match list() {
                Ok(names) => return Ok(names),
                Err(e) if e.matches(gio::IOErrorEnum::NotMounted) => {}
                Err(e) if e.matches(gio::IOErrorEnum::NotSupported) => return Err(Error::new(Code::Gvfs, e.message())),
                Err(e) => return Err(Error::new(Code::OpenFailed, format!("{address}: {}", e.message()))),
            }
            mount(window, &address)?;
            list().map_err(|e| Error::new(Code::OpenFailed, format!("{address}: {}", e.message())))
        }

        fn mount(window: isize, address: &str) -> Result<()> {
            let (done, result) = mpsc::channel();
            let uri = address.to_owned();
            // GTK's sign-in window belongs on the main thread.
            glib::MainContext::default().invoke(move || {
                let parent = (window != 0 && gtk::is_initialized_main_thread())
                    // SAFETY: `handle` gives the window's GtkWindow, which lives as long as it.
                    .then(|| unsafe { gtk::Window::from_glib_none(window as *mut gtk::ffi::GtkWindow) });
                let asking = gtk::MountOperation::new(parent.as_ref());
                gio::File::for_uri(&uri).mount_enclosing_volume(gio::MountMountFlags::NONE, Some(&asking), gio::Cancellable::NONE, move |r| {
                    let _ = done.send(r.map_err(|e| (e.kind::<gio::IOErrorEnum>(), e.message().to_owned())));
                });
            });
            match result.recv() {
                Ok(Ok(())) | Ok(Err((Some(gio::IOErrorEnum::AlreadyMounted), _))) => {}
                Ok(Err((Some(gio::IOErrorEnum::FailedHandled | gio::IOErrorEnum::Cancelled), _))) => return Err(Code::Cancelled.into()),
                Ok(Err((Some(gio::IOErrorEnum::NotSupported), message))) => return Err(Error::new(Code::Gvfs, message)),
                Ok(Err((_, message))) => return Err(Error::new(Code::OpenFailed, format!("{address}: {message}"))),
                Err(_) => return Err(Error::new(Code::OpenFailed, address.to_owned())),
            }
            Ok(())
        }
    }
}
