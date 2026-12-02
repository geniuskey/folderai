//! Follows changes anywhere below a folder, for analyses kept up to date.
//!
//! An open folder keeps Windows from renaming the folders above it, so the
//! handle carries an oplock: when someone needs it closed, it is closed and
//! opened again shortly after. Whatever changed in between is unknown, so
//! that is reported as an overflow, as is a full change buffer.

use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TreeChange {
    /// Items that were added, removed, renamed or written to.
    Paths(Vec<PathBuf>),
    /// Changes were missed; everything may have changed.
    Overflow,
}

pub use imp::TreeWatcher;

#[cfg(windows)]
mod imp {
    use super::super::imp::{is_fixed, on_network, open, Event, PAUSE, POLL};
    use super::*;
    use crate::paths;
    use std::ffi::OsString;
    use std::fs::File;
    use std::os::windows::ffi::OsStringExt;
    use std::os::windows::io::AsRawHandle;
    use std::path::Path;
    use std::sync::Arc;
    use windows::Win32::Foundation::{ERROR_IO_PENDING, ERROR_NOTIFY_ENUM_DIR, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
    use windows::Win32::Storage::FileSystem::*;
    use windows::Win32::System::Ioctl::*;
    use windows::Win32::System::Threading::{ResetEvent, SetEvent, WaitForMultipleObjects, WaitForSingleObject, INFINITE};
    use windows::Win32::System::IO::{CancelIoEx, DeviceIoControl, GetOverlappedResult, OVERLAPPED};

    const FILTER: FILE_NOTIFY_CHANGE = FILE_NOTIFY_CHANGE(
        FILE_NOTIFY_CHANGE_FILE_NAME.0
            | FILE_NOTIFY_CHANGE_DIR_NAME.0
            | FILE_NOTIFY_CHANGE_SIZE.0
            | FILE_NOTIFY_CHANGE_LAST_WRITE.0,
    );

    /// Stops following when dropped.
    pub struct TreeWatcher {
        stop: Arc<Event>,
    }

    impl Drop for TreeWatcher {
        fn drop(&mut self) {
            let _ = unsafe { SetEvent(self.stop.handle()) };
        }
    }

    impl TreeWatcher {
        /// `None` for anything but fixed local drives, where a handle that
        /// stays open could keep a drive from being ejected or a server from
        /// being left. `changed` runs on a background thread.
        pub fn new(root: &Path, changed: impl Fn(TreeChange) + Send + 'static) -> Option<Self> {
            if on_network(root) != Some(false) {
                return None;
            }
            let io = paths::io(root);
            let dir = open(&io).filter(is_fixed)?;
            let stop = Arc::new(Event::new().ok()?);
            let (root, until) = (root.to_path_buf(), Arc::clone(&stop));
            std::thread::Builder::new()
                .name("tree-watch".into())
                .spawn(move || follow(dir, &io, &root, &until, &changed))
                .ok()?;
            Some(Self { stop })
        }
    }

    fn stopped_within(stop: &Event, time: std::time::Duration) -> bool {
        let millis = time.as_millis().try_into().unwrap_or(INFINITE - 1);
        unsafe { WaitForSingleObject(stop.handle(), millis) != WAIT_TIMEOUT }
    }

    fn follow(mut dir: File, io: &Path, root: &Path, stop: &Event, changed: &dyn Fn(TreeChange)) {
        loop {
            if !session(&dir, root, stop, changed) {
                return;
            }
            drop(dir);
            let mut pause = PAUSE;
            dir = loop {
                if stopped_within(stop, pause) {
                    return;
                }
                if let Some(d) = open(io) {
                    break d;
                }
                pause = POLL;
            };
            changed(TreeChange::Overflow);
        }
    }

    /// Follows changes until stopped (false) or until the handle must be
    /// closed (true).
    fn session(dir: &File, root: &Path, stop: &Event, changed: &dyn Fn(TreeChange)) -> bool {
        let (Ok(notified), Ok(broken)) = (Event::new(), Event::new()) else { return true };
        let h = HANDLE(dir.as_raw_handle());
        let request = REQUEST_OPLOCK_INPUT_BUFFER {
            StructureVersion: REQUEST_OPLOCK_CURRENT_VERSION as u16,
            StructureLength: size_of::<REQUEST_OPLOCK_INPUT_BUFFER>() as u16,
            RequestedOplockLevel: OPLOCK_LEVEL_CACHE_READ | OPLOCK_LEVEL_CACHE_HANDLE,
            Flags: REQUEST_OPLOCK_INPUT_FLAG_REQUEST,
        };
        let mut reply = REQUEST_OPLOCK_OUTPUT_BUFFER::default();
        let mut lock = OVERLAPPED { hEvent: broken.handle(), ..Default::default() };
        let mut locked = oplock(h, &request, &mut reply, &mut lock);
        // DWORDs, for the alignment the records need.
        let mut buffer = vec![0u32; 16 * 1024];
        let mut read = OVERLAPPED { hEvent: notified.handle(), ..Default::default() };
        let mut reading = false;
        let reopen = loop {
            if !reading {
                let _ = unsafe { ResetEvent(notified.handle()) };
                let started = unsafe {
                    ReadDirectoryChangesW(
                        h,
                        buffer.as_mut_ptr().cast(),
                        (buffer.len() * 4) as u32,
                        true,
                        FILTER,
                        None,
                        Some(&raw mut read),
                        None,
                    )
                };
                if started.is_err() {
                    break true;
                }
                reading = true;
            }
            let mut waits = vec![notified.handle(), stop.handle()];
            if locked {
                waits.push(broken.handle());
            }
            let woke = unsafe { WaitForMultipleObjects(&waits, false, INFINITE) };
            if woke == WAIT_OBJECT_0 {
                reading = false;
                let mut bytes = 0u32;
                match unsafe { GetOverlappedResult(h, &raw const read, &mut bytes, false) } {
                    Ok(()) if bytes > 0 => changed(TreeChange::Paths(names(&buffer, bytes as usize, root))),
                    Ok(()) => changed(TreeChange::Overflow),
                    Err(e) if e.code() == ERROR_NOTIFY_ENUM_DIR.to_hresult() => changed(TreeChange::Overflow),
                    Err(_) => break true,
                }
            } else if woke.0 == WAIT_OBJECT_0.0 + 1 {
                break false;
            } else {
                let _ = unsafe { GetOverlappedResult(h, &raw const lock, &mut 0, true) };
                // A change in the folder takes the whole oplock; someone who
                // needs the handle closed takes only handle caching.
                let level = reply.NewOplockLevel;
                if level != 0 && level & OPLOCK_LEVEL_CACHE_HANDLE == 0 {
                    locked = false;
                    break true;
                }
                let _ = unsafe { ResetEvent(broken.handle()) };
                if reply.Flags & REQUEST_OPLOCK_OUTPUT_FLAG_ACK_REQUIRED != 0 {
                    let ack = REQUEST_OPLOCK_INPUT_BUFFER {
                        RequestedOplockLevel: level,
                        Flags: REQUEST_OPLOCK_INPUT_FLAG_ACK,
                        ..request
                    };
                    locked = oplock(h, &ack, &mut reply, &mut lock);
                    if locked {
                        continue;
                    }
                }
                locked = oplock(h, &request, &mut reply, &mut lock);
                if !locked {
                    break true;
                }
            }
        };
        unsafe {
            let _ = CancelIoEx(h, None);
            if reading {
                let _ = GetOverlappedResult(h, &raw const read, &mut 0, true);
            }
            if locked {
                let _ = GetOverlappedResult(h, &raw const lock, &mut 0, true);
            }
        }
        reopen
    }

    /// True while the request is pending, which is when an oplock is held.
    fn oplock(
        h: HANDLE,
        request: &REQUEST_OPLOCK_INPUT_BUFFER,
        reply: &mut REQUEST_OPLOCK_OUTPUT_BUFFER,
        lock: &mut OVERLAPPED,
    ) -> bool {
        let answer = unsafe {
            DeviceIoControl(
                h,
                FSCTL_REQUEST_OPLOCK,
                Some((request as *const REQUEST_OPLOCK_INPUT_BUFFER).cast()),
                size_of::<REQUEST_OPLOCK_INPUT_BUFFER>() as u32,
                Some((reply as *mut REQUEST_OPLOCK_OUTPUT_BUFFER).cast()),
                size_of::<REQUEST_OPLOCK_OUTPUT_BUFFER>() as u32,
                None,
                Some(lock),
            )
        };
        answer.is_err_and(|e| e.code() == ERROR_IO_PENDING.to_hresult())
    }

    /// The items named in a buffer of change records, below `root`.
    fn names(buffer: &[u32], len: usize, root: &Path) -> Vec<PathBuf> {
        let bytes = unsafe { std::slice::from_raw_parts(buffer.as_ptr().cast::<u8>(), len.min(buffer.len() * 4)) };
        let mut out = Vec::new();
        let mut at = 0usize;
        while at + 12 <= bytes.len() {
            let word = |i: usize| u32::from_le_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]);
            let (next, name_len) = (word(at) as usize, word(at + 8) as usize);
            let name = bytes.get(at + 12..at + 12 + name_len).unwrap_or_default();
            let wide: Vec<u16> = name.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            let path = root.join(OsString::from_wide(&wide));
            if !out.contains(&path) {
                out.push(path);
            }
            if next == 0 {
                break;
            }
            at += next;
        }
        out
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;

    pub struct TreeWatcher;

    impl TreeWatcher {
        pub fn new(_root: &std::path::Path, _changed: impl Fn(TreeChange) + Send + 'static) -> Option<Self> {
            None
        }
    }
}
