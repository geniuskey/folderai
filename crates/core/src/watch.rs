//! Notices when something changes in a folder that is open on screen.

use std::path::PathBuf;

pub use imp::Watcher;
pub use tree::{TreeChange, TreeWatcher};

mod tree;

/// Other handles on a folder, including the shell's own change notifications,
/// keep Windows from renaming the folders above it. An oplock does not: Windows
/// asks its owner to close the handle, and the rename waits until it has. It
/// also ends on any change in the folder, so it is all that is needed here.
#[cfg(windows)]
mod imp {
    use super::*;
    use crate::{lock, paths};
    use std::ffi::OsString;
    use std::fs::{File, OpenOptions};
    use std::hash::{DefaultHasher, Hash, Hasher};
    use std::os::windows::ffi::OsStringExt;
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::path::{Component, Path, Prefix};
    use std::sync::mpsc::{channel, Sender};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};
    use windows::core::HSTRING;
    use windows::Win32::Foundation::{ERROR_IO_PENDING, HANDLE, WAIT_TIMEOUT};
    use windows::Win32::Storage::FileSystem::*;
    use windows::Win32::System::Ioctl::*;
    use windows::Win32::System::Threading::{
        CreateEventW, SetEvent, WaitForMultipleObjects, WaitForSingleObject, INFINITE,
    };
    use windows::Win32::System::IO::{CancelIoEx, DeviceIoControl, GetOverlappedResult, OVERLAPPED};

    /// Changes this close together are reported as one.
    pub(super) const PAUSE: Duration = Duration::from_millis(300);
    pub(super) const POLL: Duration = Duration::from_secs(1);
    /// Servers are asked less often, and their folders are never kept open.
    const NETWORK_POLL: Duration = Duration::from_secs(5);
    /// Polling a large folder takes about one part in this many of the time.
    const POLL_SHARE: u32 = 20;

    pub(super) struct Event(OwnedHandle);

    impl Event {
        pub(super) fn new() -> windows::core::Result<Self> {
            unsafe { Ok(Self(OwnedHandle::from_raw_handle(CreateEventW(None, true, false, None)?.0))) }
        }
        pub(super) fn handle(&self) -> HANDLE {
            HANDLE(self.0.as_raw_handle())
        }
    }

    struct Folder {
        path: PathBuf,
        stop: Event,
    }

    impl Folder {
        /// Comparing as paths would ignore differences such as a final slash.
        fn is(&self, path: &Path) -> bool {
            self.path.as_os_str() == path.as_os_str()
        }

        fn stopped_within(&self, time: Duration) -> bool {
            let millis = time.as_millis().try_into().unwrap_or(INFINITE - 1);
            unsafe { WaitForSingleObject(self.stop.handle(), millis) != WAIT_TIMEOUT }
        }
    }

    /// Reports changes directly inside the watched folders.
    pub struct Watcher {
        folders: Mutex<Vec<Arc<Folder>>>,
        changes: Sender<Arc<Folder>>,
    }

    impl Watcher {
        /// `changed` runs on a background thread, with the folders exactly as
        /// given to `set`. A call already under way may outlast `set` or a drop.
        pub fn new(changed: impl Fn(Vec<PathBuf>) + Send + Sync + 'static) -> Self {
            let (changes, received) = channel::<Arc<Folder>>();
            // Not on the folders' threads: while one is busy, a rename waits.
            std::thread::spawn(move || {
                while let Ok(first) = received.recv() {
                    let mut paths: Vec<PathBuf> = Vec::new();
                    for folder in std::iter::once(first).chain(received.try_iter()) {
                        if !folder.stopped_within(Duration::ZERO) && !paths.iter().any(|p| folder.is(p)) {
                            paths.push(folder.path.clone());
                        }
                    }
                    if !paths.is_empty() {
                        changed(paths);
                    }
                }
            });
            Self { folders: Mutex::default(), changes }
        }

        /// Replaces the set of watched folders, without waiting until they are
        /// being watched.
        pub fn set(&self, paths: Vec<PathBuf>) {
            let mut folders = lock(&self.folders);
            folders.retain(|folder| {
                let keep = paths.iter().any(|p| folder.is(p));
                if !keep {
                    let _ = unsafe { SetEvent(folder.stop.handle()) };
                }
                keep
            });
            for path in paths {
                if folders.iter().any(|f| f.is(&path)) {
                    continue;
                }
                let Ok(stop) = Event::new() else { continue };
                let folder = Arc::new(Folder { path, stop });
                folders.push(folder.clone());
                let changes = self.changes.clone();
                // One thread each, so that a drive that hangs holds up no other.
                std::thread::spawn(move || watch(&folder, &changes));
            }
        }
    }

    impl Drop for Watcher {
        fn drop(&mut self) {
            self.set(Vec::new());
        }
    }

    fn watch(folder: &Arc<Folder>, changes: &Sender<Arc<Folder>>) {
        let Some(network) = on_network(&folder.path) else { return };
        let path = paths::io(&folder.path);
        let report = || drop(changes.send(folder.clone()));
        let mut changed = false;
        // What polling found last; inside, `None` stands for a missing folder.
        let mut polled: Option<Option<u64>> = None;
        while !folder.stopped_within(Duration::ZERO) {
            let mut pause = PAUSE;
            let dir = if network { None } else { open(&path).filter(is_fixed) };
            let held = dir.is_some_and(|dir| {
                hold(&dir, &folder.stop, || {
                    // Only now, so that no later change can go unnoticed.
                    if changed || polled.take().is_some() {
                        report();
                    }
                })
            });
            if held {
                changed = true;
            } else {
                let start = Instant::now();
                let found = fingerprint(&path);
                if changed || polled.is_some_and(|p| p != found) {
                    report();
                }
                (changed, polled) = (false, Some(found));
                pause = if network { NETWORK_POLL } else { POLL }.max(start.elapsed() * POLL_SHARE);
            }
            if folder.stopped_within(pause) {
                return;
            }
        }
    }

    /// `None` for anything but drives and shares.
    pub(super) fn on_network(path: &Path) -> Option<bool> {
        const REMOTE: u32 = 4;
        let Some(Component::Prefix(prefix)) = path.components().next() else { return None };
        match prefix.kind() {
            Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
                Some(unsafe { GetDriveTypeW(&HSTRING::from(format!(r"{}:\", letter as char))) } == REMOTE)
            }
            Prefix::UNC(..) | Prefix::VerbatimUNC(..) => Some(true),
            _ => None,
        }
    }

    pub(super) fn open(path: &Path) -> Option<File> {
        OpenOptions::new()
            .access_mode((FILE_LIST_DIRECTORY | SYNCHRONIZE).0)
            .custom_flags((FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED).0)
            .open(path)
            .ok()
    }

    /// An open handle could keep a drive from being ejected. Asks the volume
    /// that the folder is really on, since links can lead to another one.
    pub(super) fn is_fixed(dir: &File) -> bool {
        const VOLUME: usize = r"\\?\Volume{00000000-0000-0000-0000-000000000000}".len();
        let mut path = vec![0u16; 32768];
        let len = unsafe { GetFinalPathNameByHandleW(HANDLE(dir.as_raw_handle()), &mut path, VOLUME_NAME_GUID) };
        if !(VOLUME..path.len()).contains(&(len as usize)) {
            return false;
        }
        let volume = OsString::from_wide(&path[..VOLUME]);
        let Ok(volume) = OpenOptions::new().access_mode(0).open(volume) else { return false };
        let mut info = STORAGE_HOTPLUG_INFO::default();
        let answer = unsafe {
            DeviceIoControl(
                HANDLE(volume.as_raw_handle()),
                IOCTL_STORAGE_GET_HOTPLUG_INFO,
                None,
                0,
                Some((&raw mut info).cast()),
                size_of::<STORAGE_HOTPLUG_INFO>() as u32,
                Some(&mut 0),
                None,
            )
        };
        answer.is_ok() && !(info.MediaRemovable || info.MediaHotplug || info.DeviceHotplug)
    }

    /// Calls `ready` once an oplock is in place, then waits until it breaks or
    /// `stop` is set. False if the file system does not grant one. The caller
    /// must close `dir` right away, since others may be waiting for that.
    fn hold(dir: &File, stop: &Event, ready: impl FnOnce()) -> bool {
        let Ok(broken) = Event::new() else { return false };
        let dir = HANDLE(dir.as_raw_handle());
        let request = REQUEST_OPLOCK_INPUT_BUFFER {
            StructureVersion: REQUEST_OPLOCK_CURRENT_VERSION as u16,
            StructureLength: size_of::<REQUEST_OPLOCK_INPUT_BUFFER>() as u16,
            RequestedOplockLevel: OPLOCK_LEVEL_CACHE_READ | OPLOCK_LEVEL_CACHE_HANDLE,
            Flags: REQUEST_OPLOCK_INPUT_FLAG_REQUEST,
        };
        let mut reply = REQUEST_OPLOCK_OUTPUT_BUFFER::default();
        let mut pending = OVERLAPPED { hEvent: broken.handle(), ..Default::default() };
        let pending = &raw mut pending;
        unsafe {
            let granted = DeviceIoControl(
                dir,
                FSCTL_REQUEST_OPLOCK,
                Some((&raw const request).cast()),
                size_of::<REQUEST_OPLOCK_INPUT_BUFFER>() as u32,
                Some((&raw mut reply).cast()),
                size_of::<REQUEST_OPLOCK_OUTPUT_BUFFER>() as u32,
                None,
                Some(pending),
            );
            if !granted.is_err_and(|e| e.code() == ERROR_IO_PENDING.to_hresult()) {
                return false;
            }
            ready();
            WaitForMultipleObjects(&[broken.handle(), stop.handle()], false, INFINITE);
            // Until this has ended, Windows may still write to both buffers.
            let _ = CancelIoEx(dir, Some(pending));
            let _ = GetOverlappedResult(dir, pending, &mut 0, true);
        }
        true
    }

    /// The folder's own time is not enough: writing to a file in it does not
    /// change that, and on FAT drives nothing does.
    fn fingerprint(path: &Path) -> Option<u64> {
        let mut hasher = DefaultHasher::new();
        for entry in std::fs::read_dir(path).ok()?.flatten() {
            entry.file_name().hash(&mut hasher);
            if let Ok(meta) = entry.metadata() {
                (meta.file_attributes(), meta.file_size(), meta.last_write_time()).hash(&mut hasher);
            }
        }
        Some(hasher.finish())
    }
}

/// FSEvents on macOS and inotify on Linux, through `notify`. Neither keeps a
/// folder from being renamed, unlike handles on Windows.
#[cfg(not(windows))]
mod imp {
    use super::*;
    use crate::lock;
    use notify::{RecommendedWatcher, RecursiveMode, Watcher as _};
    use std::path::Path;
    use std::sync::mpsc::{channel, RecvTimeoutError};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    /// Changes this close together are reported as one.
    const PAUSE: Duration = Duration::from_millis(300);

    /// Reports changes directly inside the watched folders.
    pub struct Watcher {
        watcher: Mutex<Option<RecommendedWatcher>>,
        /// The folders exactly as given to `set`.
        folders: Arc<Mutex<Vec<PathBuf>>>,
    }

    impl Watcher {
        /// `changed` runs on a background thread, with the folders exactly as
        /// given to `set`. A call already under way may outlast `set` or a drop.
        pub fn new(changed: impl Fn(Vec<PathBuf>) + Send + Sync + 'static) -> Self {
            let folders: Arc<Mutex<Vec<PathBuf>>> = Arc::default();
            let (events, received) = channel::<Vec<PathBuf>>();
            let watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                if let Ok(event) = event {
                    let _ = events.send(event.paths);
                }
            })
            .ok();
            let shared = folders.clone();
            std::thread::spawn(move || {
                while let Ok(first) = received.recv() {
                    let mut touched = first;
                    let until = Instant::now() + PAUSE;
                    loop {
                        match received.recv_timeout(until.saturating_duration_since(Instant::now())) {
                            Ok(more) => touched.extend(more),
                            Err(RecvTimeoutError::Timeout) => break,
                            Err(RecvTimeoutError::Disconnected) => return,
                        }
                    }
                    let paths: Vec<PathBuf> = lock(&shared)
                        .iter()
                        .filter(|folder| touched.iter().any(|p| is_in(p, folder)))
                        .cloned()
                        .collect();
                    if !paths.is_empty() {
                        changed(paths);
                    }
                }
            });
            Self { watcher: Mutex::new(watcher), folders }
        }

        /// Replaces the set of watched folders.
        pub fn set(&self, paths: Vec<PathBuf>) {
            let mut folders = lock(&self.folders);
            let mut watcher = lock(&self.watcher);
            let Some(watcher) = watcher.as_mut() else { return };
            for old in folders.iter().filter(|f| !paths.contains(f)) {
                let _ = watcher.unwatch(old);
            }
            for path in paths.iter().filter(|p| !folders.contains(p)) {
                let _ = watcher.watch(path, RecursiveMode::NonRecursive);
            }
            *folders = paths;
        }
    }

    /// The folder itself, or an item directly inside it. FSEvents reports
    /// resolved paths, such as /private/tmp for /tmp.
    fn is_in(path: &Path, folder: &Path) -> bool {
        let same = |a: &Path, b: &Path| a == b || a.canonicalize().ok().zip(b.canonicalize().ok()).is_some_and(|(a, b)| a == b);
        path == folder || path.parent().is_some_and(|parent| same(parent, folder)) || same(path, folder)
    }
}

#[cfg(all(test, not(windows)))]
mod tests {
    use super::Watcher;
    use std::sync::mpsc::channel;
    use std::time::Duration;

    #[test]
    fn reports_a_change_inside_a_watched_folder_only() {
        let tmp = tempfile::tempdir().unwrap();
        let (watched, other) = (tmp.path().join("watched"), tmp.path().join("other"));
        std::fs::create_dir_all(watched.join("deeper")).unwrap();
        std::fs::create_dir(&other).unwrap();
        let (sent, reports) = channel();
        let watcher = Watcher::new(move |paths| sent.send(paths).unwrap());
        watcher.set(vec![watched.clone()]);
        // FSEvents may still pass on the folders' own creation.
        while reports.recv_timeout(Duration::from_secs(1)).is_ok() {}

        std::fs::write(other.join("a.txt"), "x").unwrap();
        std::fs::write(watched.join("deeper/b.txt"), "x").unwrap();
        let early = reports.recv_timeout(Duration::from_secs(2));
        assert!(early.is_err(), "only direct changes count: {early:?}");

        std::fs::write(watched.join("c.txt"), "x").unwrap();
        assert_eq!(reports.recv_timeout(Duration::from_secs(5)).unwrap(), vec![watched.clone()]);

        watcher.set(vec![]);
        std::thread::sleep(Duration::from_millis(500));
        while reports.try_recv().is_ok() {}
        std::fs::write(watched.join("d.txt"), "x").unwrap();
        assert!(reports.recv_timeout(Duration::from_secs(2)).is_err(), "no longer watched");
    }
}
