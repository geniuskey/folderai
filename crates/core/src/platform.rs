//! Operating system calls: Windows, and macOS and Linux in the other branch.

#[cfg_attr(any(target_os = "macos", target_os = "linux"), allow(unused_imports))]
use crate::icon::{Icon, Pixels};
use crate::listing::{Cloud, Mark};
#[cfg(windows)]
use crate::progress::Progress;
use crate::{Code, Error, Result};
use serde::Serialize;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Drive {
    pub path: crate::PathKey,
    pub label: String,
    pub total: Option<u64>,
    pub free: Option<u64>,
    /// It takes disks or cards, and has none.
    pub empty: bool,
    pub kind: DriveKind,
}

/// When, and with what camera, a picture or video says it was taken.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Shot {
    pub taken: Option<i64>,
    pub make: Option<String>,
    pub model: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum DriveKind {
    Fixed,
    Removable,
    Optical,
    Network,
    Other,
}

/// The system accent color as `#rrggbb`, in the shades used on each theme.
#[derive(Clone, Debug, Serialize)]
pub struct Accent {
    pub light: String,
    pub dark: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct InstalledApp {
    pub id: String,
    pub name: String,
}

/// An app that can open a file, as the system knows it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct OpenApp {
    pub name: String,
    pub path: crate::PathKey,
    pub default: bool,
}

pub use imp::*;

#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
pub(crate) mod spotlight;
#[cfg(not(windows))]
mod desktop;
#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) mod portal;
#[cfg(not(windows))]
mod bin;
#[cfg(not(windows))]
mod copy;
#[cfg(not(windows))]
mod mounts;
#[cfg(not(windows))]
mod smb;
#[cfg(not(windows))]
mod xdg_icons;

#[cfg(windows)]
mod imp {
    use super::*;
    use crate::icon_source as source;
    use std::cell::{Cell, RefCell};
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::fs::{File, OpenOptions};
    use std::io::Read;
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use std::os::windows::io::AsRawHandle;
    use std::path::{Component, Prefix};
    use windows::core::{implement, ComObject, Interface, Ref, HRESULT, PCWSTR, PWSTR};
    use windows::Win32::Foundation::{
        LocalFree, FILETIME, SYSTEMTIME, ERROR_CANCELLED, ERROR_FILE_NOT_FOUND, ERROR_NOT_READY, ERROR_NOT_SAME_DEVICE, ERROR_NO_MEDIA_IN_DRIVE, ERROR_SUCCESS,
        E_ABORT, HANDLE, HLOCAL, PROPERTYKEY, SIZE,
    };
    use windows::Win32::Globalization::{
        GetACP, GetUserDefaultUILanguage, MultiByteToWideChar, CP_ACP, MB_ERR_INVALID_CHARS,
    };
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::Security::Authorization::{GetSecurityInfo, SetSecurityInfo, SE_FILE_OBJECT};
    use windows::Win32::Security::{DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR};
    use windows::Win32::Storage::FileSystem::*;
    use windows::Win32::System::Com::*;
    use windows::Win32::System::Diagnostics::Debug::{
        SetErrorMode, SetThreadErrorMode, SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX,
    };
    use windows::Win32::System::Ioctl::IOCTL_STORAGE_CHECK_VERIFY2;
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION, JOB_OBJECT_LIMIT_PROCESS_MEMORY,
    };
    use windows::Win32::System::Threading::{
        GetCurrentProcess, SetPriorityClass, BELOW_NORMAL_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS,
    };
    use windows::Win32::System::Registry::{
        RegDeleteKeyW, RegDeleteKeyValueW, RegDeleteTreeW, RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, REG_SZ, RRF_RT_REG_DWORD,
        RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ,
    };
    use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTimeEx};
    use windows::Win32::System::IO::DeviceIoControl;
    use windows::Win32::UI::Shell::*;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateIconFromResourceEx, DestroyIcon, GetIconInfo, ICONINFO, LR_DEFAULTCOLOR, SHOW_WINDOW_CMD, SW_SHOWNORMAL,
    };
    use windows::UI::ViewManagement::{UIColorType, UISettings};

    const ATTR_READONLY: u32 = 0x1;
    const ATTR_HIDDEN: u32 = 0x2;
    const ATTR_SYSTEM: u32 = 0x4;
    const ATTR_COMPRESSED: u32 = 0x800;
    const ATTR_OFFLINE: u32 = 0x1000;
    const ATTR_ENCRYPTED: u32 = 0x4000;
    const ATTR_RECALL_ON_OPEN: u32 = 0x0004_0000;
    const ATTR_PINNED: u32 = 0x0008_0000;
    const ATTR_UNPINNED: u32 = 0x0010_0000;
    const ATTR_RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;
    /// What the Cloud Files API says of a file no sync provider looks after.
    const NOT_A_CLOUD_FILE: i32 = 376;

    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain([0]).collect()
    }

    /// Frees a path that the shell allocated.
    fn take_path(raw: PWSTR) -> PathBuf {
        unsafe {
            let path = std::ffi::OsString::from_wide(raw.as_wide());
            CoTaskMemFree(Some(raw.0 as *const _));
            path.into()
        }
    }

    /// Opens the item itself, even if it is a link.
    fn open_item(path: &Path, access: FILE_ACCESS_RIGHTS) -> std::io::Result<File> {
        OpenOptions::new()
            .access_mode(access.0)
            .custom_flags((FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT).0)
            .open(crate::paths::io(path))
    }

    fn os_error(e: &windows::core::Error) -> std::io::Error {
        // HRESULT_FROM_WIN32 keeps the Win32 code in the low 16 bits.
        let hr = e.code().0 as u32;
        std::io::Error::from_raw_os_error(if hr >> 16 == 0x8007 { (hr & 0xffff) as i32 } else { hr as i32 })
    }

    pub fn is_hidden(_name: &std::ffi::OsStr, meta: &std::fs::Metadata) -> bool {
        meta.file_attributes() & ATTR_HIDDEN != 0
    }

    /// Windows' own protected files are also hidden.
    pub fn is_system(meta: &std::fs::Metadata) -> bool {
        meta.file_attributes() & ATTR_SYSTEM != 0
    }

    pub fn mark(meta: &std::fs::Metadata) -> Option<Mark> {
        mark_of(meta.file_attributes())
    }

    fn mark_of(attributes: u32) -> Option<Mark> {
        match attributes {
            a if a & ATTR_ENCRYPTED != 0 => Some(Mark::Encrypted),
            a if a & ATTR_COMPRESSED != 0 => Some(Mark::Compressed),
            _ => None,
        }
    }

    /// Opening or listing such an item makes a sync provider fetch it.
    pub fn needs_recall(meta: &std::fs::Metadata) -> bool {
        recalls(meta.file_attributes())
    }

    pub(crate) fn recalls(attributes: u32) -> bool {
        attributes & (ATTR_RECALL_ON_OPEN | ATTR_RECALL_ON_DATA_ACCESS) != 0
    }

    /// From the attributes the folder listing already has. A file that is
    /// neither pinned nor in the cloud is only known to be on this device
    /// under a sync provider's folder (`synced`); a folder's own attributes
    /// say nothing of what it holds unless it is pinned or left in the cloud.
    pub fn cloud(meta: &std::fs::Metadata, synced: bool) -> Option<Cloud> {
        cloud_of(meta.file_attributes(), meta.is_dir(), synced)
    }

    fn cloud_of(attributes: u32, dir: bool, synced: bool) -> Option<Cloud> {
        match attributes {
            a if a & ATTR_PINNED != 0 => Some(Cloud::Pinned),
            a if recalls(a) || a & ATTR_OFFLINE != 0 || (dir && a & ATTR_UNPINNED != 0) => Some(Cloud::Online),
            _ if synced && !dir => Some(Cloud::Local),
            _ => None,
        }
    }

    /// Whether a sync provider such as OneDrive looks after `path`. One call
    /// for a whole folder, which reads nothing from the cloud.
    pub fn is_synced(path: &Path) -> bool {
        use windows::Win32::Storage::CloudFilters::{CfGetSyncRootInfoByPath, CF_SYNC_ROOT_INFO_BASIC};
        let path = wide(path);
        let mut info = [0u64; 2];
        let size = std::mem::size_of_val(&info) as u32;
        let mut len = 0;
        unsafe {
            CfGetSyncRootInfoByPath(PCWSTR(path.as_ptr()), CF_SYNC_ROOT_INFO_BASIC, info.as_mut_ptr().cast(), size, Some(&mut len))
        }
        .is_ok()
    }

    /// Marks an item to be kept on this device, or to have its space freed,
    /// as `attrib +P -U` and `attrib -P +U` do. The provider follows it.
    pub(crate) fn set_pinned(path: &Path, pinned: bool) -> std::io::Result<()> {
        let now = std::fs::symlink_metadata(crate::paths::io(path))?.file_attributes();
        let (on, off) = if pinned { (ATTR_PINNED, ATTR_UNPINNED) } else { (ATTR_UNPINNED, ATTR_PINNED) };
        let wanted = (now | on) & !off;
        if wanted == now {
            return Ok(());
        }
        let path = wide(&crate::paths::io(path));
        unsafe { SetFileAttributesW(PCWSTR(path.as_ptr()), FILE_FLAGS_AND_ATTRIBUTES(wanted)) }.map_err(|e| os_error(&e))
    }

    /// Downloads all of a file that is only in the cloud. A file that no
    /// provider looks after is left as it is.
    pub(crate) fn hydrate(path: &Path) -> std::io::Result<()> {
        use windows::Win32::Storage::CloudFilters::{CfHydratePlaceholder, CF_HYDRATE_FLAG_NONE};
        let file = open_placeholder(path, FILE_READ_ATTRIBUTES | FILE_READ_DATA)?;
        let handle = HANDLE(file.as_raw_handle());
        cloud_call(unsafe { CfHydratePlaceholder(handle, 0, -1, CF_HYDRATE_FLAG_NONE, None) })
    }

    /// Leaves only the file's name and details on this device. A read-only
    /// file can't be opened for writing; changing its permissions also does.
    pub(crate) fn dehydrate(path: &Path) -> std::io::Result<()> {
        use windows::Win32::Storage::CloudFilters::{CfDehydratePlaceholder, CF_DEHYDRATE_FLAG_NONE};
        let file = open_placeholder(path, FILE_READ_ATTRIBUTES | FILE_WRITE_DATA)
            .or_else(|_| open_placeholder(path, FILE_READ_ATTRIBUTES | WRITE_DAC))?;
        let handle = HANDLE(file.as_raw_handle());
        cloud_call(unsafe { CfDehydratePlaceholder(handle, 0, -1, CF_DEHYDRATE_FLAG_NONE, None) })
    }

    /// Other programs may keep the file open meanwhile.
    fn open_placeholder(path: &Path, access: FILE_ACCESS_RIGHTS) -> std::io::Result<File> {
        OpenOptions::new()
            .access_mode(access.0)
            .share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE).0)
            .open(crate::paths::io(path))
    }

    fn cloud_call(result: windows::core::Result<()>) -> std::io::Result<()> {
        match result.map_err(|e| os_error(&e)) {
            Err(e) if e.raw_os_error() == Some(NOT_A_CLOUD_FILE) => Ok(()),
            other => other,
        }
    }

    /// The shell reads desktop.ini only in folders marked this way.
    pub fn may_be_customized(meta: &std::fs::Metadata) -> bool {
        customizable(meta.file_attributes())
    }

    fn customizable(attributes: u32) -> bool {
        attributes & (ATTR_READONLY | ATTR_SYSTEM) != 0
    }

    /// Year, month and day where the user is, with the clock as it was then.
    pub fn local_date(ms: i64) -> Option<(u16, u16, u16)> {
        local_clock(ms).map(|[y, m, d, ..]| (y, m, d))
    }

    /// Year, month, day, hour, minute and second where the user is.
    pub fn local_clock(ms: i64) -> Option<[u16; 6]> {
        // Windows counts in 100 ns from 1601.
        let ticks = u64::try_from(ms.checked_add(11_644_473_600_000)?.checked_mul(10_000)?).ok()?;
        let time = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
        let (mut utc, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
        unsafe {
            FileTimeToSystemTime(&time, &mut utc).ok()?;
            SystemTimeToTzSpecificLocalTimeEx(None, &utc, &mut local).ok()?;
        }
        Some([local.wYear, local.wMonth, local.wDay, local.wHour, local.wMinute, local.wSecond])
    }

    pub fn is_korean_system() -> Option<bool> {
        Some(unsafe { GetUserDefaultUILanguage() } & 0x3ff == 0x12)
    }

    /// Renames without ever replacing an existing destination. Both paths must
    /// already be in I/O form.
    pub fn rename_noreplace(from: &Path, to: &Path) -> std::io::Result<()> {
        let (from, to) = (wide(from), wide(to));
        unsafe { MoveFileExW(PCWSTR(from.as_ptr()), PCWSTR(to.as_ptr()), MOVE_FILE_FLAGS(0)) }
            .map_err(|e| os_error(&e))
    }

    unsafe extern "system" fn copy_progress(
        _size: i64,
        copied: i64,
        _stream_size: i64,
        _stream_copied: i64,
        _stream: u32,
        _reason: LPPROGRESS_ROUTINE_CALLBACK_REASON,
        _from: HANDLE,
        _to: HANDLE,
        data: *const core::ffi::c_void,
    ) -> COPYPROGRESSROUTINE_PROGRESS {
        let (progress, seen) = &*data.cast::<(&Progress, Cell<u64>)>();
        let copied = copied as u64;
        progress.copied(copied.saturating_sub(seen.replace(copied)));
        if progress.is_cancelled() { PROGRESS_CANCEL } else { PROGRESS_CONTINUE }
    }

    /// Copies a file to a new name. Both paths must be in I/O form.
    pub(crate) fn copy_file(from: &Path, to: &Path, progress: &Progress) -> std::io::Result<()> {
        let (from, to) = (wide(from), wide(to));
        let data = (progress, Cell::new(0u64));
        let data = (&raw const data).cast();
        let (from, to) = (PCWSTR(from.as_ptr()), PCWSTR(to.as_ptr()));
        unsafe { CopyFileExW(from, to, Some(copy_progress), Some(data), None, COPY_FILE_FAIL_IF_EXISTS) }
            .map_err(|e| os_error(&e))
    }

    pub fn is_cross_device(e: &std::io::Error) -> bool {
        e.raw_os_error() == Some(ERROR_NOT_SAME_DEVICE.0 as i32)
    }

    fn volume(path: &Path) -> Option<Vec<u16>> {
        let path = wide(&crate::paths::io(path));
        let mut buf = vec![0u16; 32768];
        unsafe { GetVolumePathNameW(PCWSTR(path.as_ptr()), &mut buf) }.ok()?;
        let len = buf.iter().position(|c| *c == 0)?;
        buf.truncate(len);
        Some(buf)
    }

    pub fn same_volume(a: &Path, b: &Path) -> bool {
        match (volume(a), volume(b)) {
            (Some(a), Some(b)) => {
                crate::paths::same_name(&std::ffi::OsString::from_wide(&a), &std::ffi::OsString::from_wide(&b))
            }
            _ => false,
        }
    }

    /// Windows keeps no Recycle Bin on removable drives or network shares.
    /// Where that cannot be told, recycling is tried, and refused if it fails.
    pub fn has_recycle_bin(path: &Path) -> bool {
        const REMOVABLE: u32 = 2;
        const REMOTE: u32 = 4;
        let Some(mut root) = volume(path) else { return true };
        root.push(0);
        let kind = unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) };
        kind != REMOVABLE && kind != REMOTE
    }

    pub(crate) const THIS_PC: &str = "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}";

    /// The shell drops trailing dots and spaces, so `a.` would act on `a`.
    pub(crate) fn check_shell_name(path: &Path, code: Code) -> Result<()> {
        let altered = path.components().any(|c| {
            matches!(c, std::path::Component::Normal(n)
                if matches!(n.encode_wide().last(), Some(0x2e | 0x20)))
        });
        if altered { Err(Error::new(code, path.display().to_string())) } else { Ok(()) }
    }

    /// Runs shell work on its own thread: the shell wants an STA, while the
    /// app's worker threads are shared and uninitialized.
    pub(crate) fn on_sta<T: Send>(f: impl FnOnce() -> Result<T> + Send) -> Result<T> {
        std::thread::scope(|s| {
            s.spawn(|| {
                let init = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
                let out = f();
                if init.is_ok() {
                    unsafe { CoUninitialize() };
                }
                out
            })
            .join()
            .unwrap_or_else(|_| Err(Error::new(Code::Io, "shell thread stopped")))
        })
    }

    /// Set by the shell when the item is going to the Recycle Bin. Its absence
    /// in `PreDeleteItem` means the shell is about to delete permanently.
    const RECYCLE_IF_POSSIBLE: u32 = TSF_DELETE_RECYCLE_IF_POSSIBLE.0 as u32;

    #[derive(Default)]
    struct Outcome {
        refused: bool,
        recycled: bool,
        content: Option<PathBuf>,
        failure: Option<HRESULT>,
    }

    #[implement(IFileOperationProgressSink)]
    struct RecycleOnly(RefCell<Outcome>);

    #[allow(non_snake_case)]
    impl IFileOperationProgressSink_Impl for RecycleOnly_Impl {
        fn PreDeleteItem(&self, flags: u32, _item: Ref<'_, IShellItem>) -> windows::core::Result<()> {
            if flags & RECYCLE_IF_POSSIBLE == 0 {
                self.0.borrow_mut().refused = true;
                return Err(E_ABORT.into());
            }
            Ok(())
        }
        fn PostDeleteItem(
            &self,
            _flags: u32,
            _item: Ref<'_, IShellItem>,
            result: HRESULT,
            created: Ref<'_, IShellItem>,
        ) -> windows::core::Result<()> {
            let mut out = self.0.borrow_mut();
            if result.is_err() {
                out.failure = Some(result);
            } else if let Some(created) = created.as_ref() {
                // The new item is the entry inside the Recycle Bin.
                out.recycled = true;
                out.content = unsafe { created.GetDisplayName(SIGDN_FILESYSPATH) }.ok().map(take_path);
            }
            Ok(())
        }
        fn StartOperations(&self) -> windows::core::Result<()> {
            Ok(())
        }
        fn FinishOperations(&self, _: HRESULT) -> windows::core::Result<()> {
            Ok(())
        }
        fn PreRenameItem(&self, _: u32, _: Ref<'_, IShellItem>, _: &PCWSTR) -> windows::core::Result<()> {
            Ok(())
        }
        fn PostRenameItem(
            &self,
            _: u32,
            _: Ref<'_, IShellItem>,
            _: &PCWSTR,
            _: HRESULT,
            _: Ref<'_, IShellItem>,
        ) -> windows::core::Result<()> {
            Ok(())
        }
        fn PreMoveItem(
            &self,
            _: u32,
            _: Ref<'_, IShellItem>,
            _: Ref<'_, IShellItem>,
            _: &PCWSTR,
        ) -> windows::core::Result<()> {
            Ok(())
        }
        fn PostMoveItem(
            &self,
            _: u32,
            _: Ref<'_, IShellItem>,
            _: Ref<'_, IShellItem>,
            _: &PCWSTR,
            _: HRESULT,
            _: Ref<'_, IShellItem>,
        ) -> windows::core::Result<()> {
            Ok(())
        }
        fn PreCopyItem(
            &self,
            _: u32,
            _: Ref<'_, IShellItem>,
            _: Ref<'_, IShellItem>,
            _: &PCWSTR,
        ) -> windows::core::Result<()> {
            Ok(())
        }
        fn PostCopyItem(
            &self,
            _: u32,
            _: Ref<'_, IShellItem>,
            _: Ref<'_, IShellItem>,
            _: &PCWSTR,
            _: HRESULT,
            _: Ref<'_, IShellItem>,
        ) -> windows::core::Result<()> {
            Ok(())
        }
        fn PreNewItem(&self, _: u32, _: Ref<'_, IShellItem>, _: &PCWSTR) -> windows::core::Result<()> {
            Ok(())
        }
        fn PostNewItem(
            &self,
            _: u32,
            _: Ref<'_, IShellItem>,
            _: &PCWSTR,
            _: &PCWSTR,
            _: u32,
            _: HRESULT,
            _: Ref<'_, IShellItem>,
        ) -> windows::core::Result<()> {
            Ok(())
        }
        fn UpdateProgress(&self, _: u32, _: u32) -> windows::core::Result<()> {
            Ok(())
        }
        fn ResetTimer(&self) -> windows::core::Result<()> {
            Ok(())
        }
        fn PauseTimer(&self) -> windows::core::Result<()> {
            Ok(())
        }
        fn ResumeTimer(&self) -> windows::core::Result<()> {
            Ok(())
        }
    }

    /// Where a recycled item is now. `None` if it is in a bin laid out in a way
    /// this does not know, as on some network folders.
    #[derive(Clone, Debug)]
    pub struct Recycled(Option<Entry>);

    /// An item in a bin: a `$R…` file or folder, and a `$I…` file describing it.
    #[derive(Clone, Debug)]
    struct Entry {
        content: PathBuf,
        id: [u32; 3],
        /// All of the `$I…` file. Its path and time of deletion tell this
        /// entry from others, even if one is ever given the same name.
        record: Vec<u8>,
        before: FILE_BASIC_INFO,
    }

    /// The `$I…` file for a `$R…` item directly inside a user's bin.
    fn record_path(content: &Path) -> Option<PathBuf> {
        let mut name: Vec<u16> = content.file_name()?.encode_wide().collect();
        if !name.starts_with(&[b'$' as u16, b'R' as u16]) {
            return None;
        }
        name[1] = b'I' as u16;
        let user = content.parent()?;
        let bin = user.parent()?;
        // Not always a drive: a volume can also be mounted in a folder.
        let root = PathBuf::from(std::ffi::OsString::from_wide(&volume(bin)?));
        let valid = user.file_name()?.to_str()?.starts_with("S-1-")
            && bin.file_name()?.eq_ignore_ascii_case("$Recycle.Bin")
            && crate::paths::io(bin.parent()?) == root
            // False for links.
            && [bin, user].iter().all(|p| std::fs::symlink_metadata(crate::paths::io(p)).is_ok_and(|m| m.is_dir()));
        valid.then(|| user.join(std::ffi::OsString::from_wide(&name)))
    }

    fn read_record(file: &mut File) -> std::io::Result<Vec<u8>> {
        // Version 2: a 28-byte header ending in the length of the path, which
        // is at most 32767 characters long, then the path.
        const HEADER: usize = 28;
        let mut out = Vec::new();
        file.take(1 << 17).read_to_end(&mut out)?;
        let valid = out.len() > HEADER && out[..8] == 2u64.to_le_bytes() && {
            let len = u32::from_le_bytes([out[24], out[25], out[26], out[27]]);
            out.len() as u64 == HEADER as u64 + u64::from(len) * 2
        };
        if valid { Ok(out) } else { Err(std::io::ErrorKind::InvalidData.into()) }
    }

    fn file_id(item: &File) -> std::io::Result<[u32; 3]> {
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        unsafe { GetFileInformationByHandle(HANDLE(item.as_raw_handle()), &mut info) }.map_err(|e| os_error(&e))?;
        Ok([info.dwVolumeSerialNumber, info.nFileIndexHigh, info.nFileIndexLow])
    }

    fn find_entry(content: PathBuf, before: FILE_BASIC_INFO) -> Option<Entry> {
        let record = read_record(&mut open_item(&record_path(&content)?, FILE_GENERIC_READ).ok()?).ok()?;
        let id = file_id(&open_item(&content, FILE_ACCESS_RIGHTS(0)).ok()?).ok()?;
        Some(Entry { content, id, record, before })
    }

    fn set_info<T>(file: &File, class: FILE_INFO_BY_HANDLE_CLASS, info: &T) -> windows::core::Result<()> {
        let handle = HANDLE(file.as_raw_handle());
        unsafe { SetFileInformationByHandle(handle, class, (&raw const *info).cast(), size_of::<T>() as u32) }
    }

    /// Puts the item back at exactly `original`. Never replaces or merges with
    /// anything, never shows UI. If this fails, the item is still in the bin.
    ///
    /// The shell is not used: without UI it replaces what is there, and it
    /// leaves the `$I…` file behind.
    pub fn restore(item: &Recycled, original: &Path) -> Result<()> {
        let entry = item.0.as_ref().ok_or(Code::RecycleUnavailable)?;
        let gone = || Error::new(Code::NotFound, entry.content.display().to_string());
        // Opened first, so that nothing has moved if it cannot be deleted.
        let mut record = open_item(&record_path(&entry.content).ok_or_else(gone)?, FILE_GENERIC_READ | DELETE)?;
        let content = open_item(&entry.content, FILE_ACCESS_RIGHTS(0))?;
        if read_record(&mut record)? != entry.record || file_id(&content)? != entry.id {
            return Err(gone());
        }
        let access = FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES | READ_CONTROL | WRITE_DAC;
        let content = open_item(&entry.content, access).unwrap_or(content);
        rename_noreplace(&crate::paths::io(&entry.content), &crate::paths::io(original))?;

        // The item is back, so nothing below may fail the whole operation.
        let now = FILE_DISPOSITION_FLAG_DELETE.0 | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS.0;
        let now = FILE_DISPOSITION_INFO_EX { Flags: FILE_DISPOSITION_INFO_EX_FLAGS(now) };
        if set_info(&record, FileDispositionInfoEx, &now).is_err() {
            let _ = set_info(&record, FileDispositionInfo, &FILE_DISPOSITION_INFO { DeleteFile: true });
        }
        inherit_permissions(&content);
        let _ = set_info(&content, FileBasicInfo, &entry.before);
        Ok(())
    }

    /// The shell replaces inherited permissions with those of the bin. This
    /// takes them from the item's folder again; its own are kept.
    fn inherit_permissions(item: &File) {
        let handle = HANDLE(item.as_raw_handle());
        let (mut dacl, mut descriptor) = (std::ptr::null_mut(), PSECURITY_DESCRIPTOR::default());
        unsafe {
            let (kind, part) = (SE_FILE_OBJECT, DACL_SECURITY_INFORMATION);
            let _ = GetSecurityInfo(handle, kind, part, None, None, Some(&mut dacl), None, Some(&mut descriptor));
            // A missing list, unlike an empty one, lets everyone in.
            if !dacl.is_null() {
                let _ = SetSecurityInfo(handle, kind, part, None, None, Some(dacl), None);
            }
            LocalFree(Some(HLOCAL(descriptor.0)));
        }
    }

    /// Moves one item to the Recycle Bin, or fails leaving it in place.
    pub fn recycle(path: &Path) -> Result<Recycled> {
        check_shell_name(path, Code::RecycleUnavailable)?;
        let shown = path.display().to_string();
        // Moving a file sets its archive attribute. Moving it back may also
        // change its creation time: for a while, Windows gives a file that of
        // the last one with the same path.
        let meta = std::fs::symlink_metadata(crate::paths::io(path))?;
        let before = FILE_BASIC_INFO {
            CreationTime: meta.creation_time() as i64,
            FileAttributes: meta.file_attributes(),
            ..Default::default()
        };
        let path = wide(path);
        on_sta(move || {
            let shell = |e: windows::core::Error| Error::new(Code::RecycleUnavailable, format!("{shown}: {e}"));
            unsafe {
                let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL).map_err(shell)?;
                op.SetOperationFlags(FOF_NO_UI | FOF_ALLOWUNDO | FOFX_RECYCLEONDELETE | FOFX_EARLYFAILURE)
                    .map_err(shell)?;
                let item: IShellItem =
                    SHCreateItemFromParsingName(PCWSTR(path.as_ptr()), None).map_err(shell)?;
                let sink = ComObject::new(RecycleOnly(RefCell::default()));
                let events: IFileOperationProgressSink = sink.to_interface();
                op.DeleteItem(&item, &events).map_err(shell)?;
                let performed = op.PerformOperations();
                let aborted = op.GetAnyOperationsAborted().map(|b| b.as_bool()).unwrap_or(true);
                let mut out = sink.0.borrow_mut();
                if out.refused {
                    return Err(Error::new(Code::RecycleUnavailable, shown.clone()));
                }
                if let Some(hr) = out.failure {
                    return Err(shell(hr.into()));
                }
                performed.map_err(shell)?;
                if aborted || !out.recycled {
                    return Err(Error::new(Code::RecycleUnavailable, shown.clone()));
                }
                Ok(Recycled(out.content.take().and_then(|content| find_entry(content, before))))
            }
        })
    }

    pub fn open_default(path: &Path) -> Result<()> {
        check_shell_name(path, Code::OpenFailed)?;
        let shown = path.display().to_string();
        let (file, dir) = (wide(path), wide(path.parent().unwrap_or(path)));
        on_sta(move || {
            // No verb runs the type's default one, as Explorer does: fonts,
            // for one, have "preview" and no "open".
            let code = unsafe {
                ShellExecuteW(
                    None,
                    PCWSTR::null(),
                    PCWSTR(file.as_ptr()),
                    PCWSTR::null(),
                    PCWSTR(dir.as_ptr()),
                    SW_SHOWNORMAL,
                )
            };
            // Values above 32 mean success.
            let opened = match code.0 as usize {
                n if n > 32 => Ok(()),
                // Some associations have no command ShellExecute can find,
                // such as a font viewer picked with "Open with" (31, no
                // association). Explorer opens through the item's shortcut
                // menu instead, whose default entry those still have.
                n => {
                    let mut info = SHELLEXECUTEINFOW {
                        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
                        fMask: SEE_MASK_INVOKEIDLIST | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
                        lpFile: PCWSTR(file.as_ptr()),
                        lpDirectory: PCWSTR(dir.as_ptr()),
                        nShow: SW_SHOWNORMAL.0,
                        ..Default::default()
                    };
                    unsafe { ShellExecuteExW(&mut info) }
                        .map_err(|e| Error::new(Code::OpenFailed, format!("{shown} ({n}): {e}")))
                }
            };
            if opened.is_ok() {
                // As Explorer does, so that it is listed among recent items.
                unsafe { SHAddToRecentDocs(SHARD_PATHW.0 as u32, Some(file.as_ptr().cast())) };
            }
            opened
        })
    }

    /// Windows' settings page with "Show recently opened items", which
    /// decides whether the Recent folder is kept at all.
    pub fn open_recent_settings() -> Result<()> {
        on_sta(|| {
            let code = unsafe {
                ShellExecuteW(
                    None,
                    windows::core::w!("open"),
                    windows::core::w!("ms-settings:personalization-start"),
                    PCWSTR::null(),
                    PCWSTR::null(),
                    SW_SHOWNORMAL,
                )
            };
            match code.0 as usize {
                n if n > 32 => Ok(()),
                n => Err(Error::new(Code::OpenFailed, format!("ms-settings ({n})"))),
            }
        })
    }

    /// In the default browser. Only callers that checked the address use it.
    pub fn open_url(url: &str) -> Result<()> {
        let wide_url: Vec<u16> = url.encode_utf16().chain([0]).collect();
        on_sta(move || {
            let code = unsafe {
                ShellExecuteW(None, windows::core::w!("open"), PCWSTR(wide_url.as_ptr()), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL)
            };
            match code.0 as usize {
                n if n > 32 => Ok(()),
                n => Err(Error::new(Code::OpenFailed, format!("browser ({n})"))),
            }
        })
    }

    /// Starts a program as an administrator, once the user agrees to it.
    pub fn run_as_admin(path: &Path) -> Result<()> {
        check_shell_name(path, Code::OpenFailed)?;
        let shown = path.display().to_string();
        let (file, dir) = (wide(path), wide(path.parent().unwrap_or(path)));
        on_sta(move || {
            let mut info = SHELLEXECUTEINFOW {
                cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
                fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
                lpVerb: windows::core::w!("runas"),
                lpFile: PCWSTR(file.as_ptr()),
                lpDirectory: PCWSTR(dir.as_ptr()),
                nShow: SW_SHOWNORMAL.0,
                ..Default::default()
            };
            unsafe { ShellExecuteExW(&mut info) }.map_err(|e| {
                let cancelled = e.code() == ERROR_CANCELLED.to_hresult();
                Error::new(if cancelled { Code::Cancelled } else { Code::OpenFailed }, format!("{shown}: {e}"))
            })
        })
    }

    /// Makes a picture the background of every monitor.
    pub fn set_wallpaper(path: &Path) -> Result<()> {
        check_shell_name(path, Code::OpenFailed)?;
        let file = wide(path);
        on_sta(move || unsafe {
            let failed = |e: windows::core::Error| Error::new(Code::OpenFailed, e.to_string());
            let wallpaper: IDesktopWallpaper = CoCreateInstance(&DesktopWallpaper, None, CLSCTX_ALL).map_err(failed)?;
            wallpaper.SetWallpaper(PCWSTR::null(), PCWSTR(file.as_ptr())).map_err(failed)
        })
    }

    /// Where a shortcut file points, as it says. Nothing is searched for, so
    /// a missing target does not keep anyone waiting.
    pub fn shortcut_target(link: &Path) -> Option<PathBuf> {
        shortcut_targets(&[link.to_path_buf()]).pop().flatten()
    }

    /// As `shortcut_target`, for many on one shell thread.
    pub(crate) fn shortcut_targets(links: &[PathBuf]) -> Vec<Option<PathBuf>> {
        let links: Vec<Vec<u16>> = links.iter().map(|l| wide(l)).collect();
        let found = on_sta(|| unsafe {
            let failed = |e: windows::core::Error| Error::new(Code::OpenFailed, e.to_string());
            let shortcut: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).map_err(failed)?;
            let file: IPersistFile = shortcut.cast().map_err(failed)?;
            let mut buf = vec![0u16; 32_768];
            let target = |link: &Vec<u16>, buf: &mut [u16]| -> Option<PathBuf> {
                file.Load(PCWSTR(link.as_ptr()), STGM_READ).ok()?;
                buf[0] = 0;
                shortcut.GetPath(buf, std::ptr::null_mut(), 0).ok()?;
                let len = buf.iter().position(|c| *c == 0).unwrap_or(0);
                (len > 0).then(|| PathBuf::from(std::ffi::OsString::from_wide(&buf[..len])))
            };
            Ok(links.iter().map(|link| target(link, &mut buf)).collect())
        });
        found.unwrap_or_else(|_| vec![None; links.len()])
    }

    /// The folder where Windows keeps a shortcut to each file and folder
    /// opened lately.
    pub fn recent_folder() -> Option<PathBuf> {
        known(&FOLDERID_Recent, KF_FLAG_DEFAULT)
    }

    struct AppEntry {
        app: InstalledApp,
        // A Shell item ID list copied from Windows. Keep it aligned for the Shell API.
        pidl: Vec<u16>,
    }

    type AppCatalog = std::collections::HashMap<String, AppEntry>;
    static APPS: std::sync::Mutex<Option<AppCatalog>> = std::sync::Mutex::new(None);

    fn read_apps() -> Result<AppCatalog> {
        on_sta(|| unsafe {
            let shell_error = |e: windows::core::Error| Error::new(Code::Io, e.to_string());
            let folder: IShellItem = SHCreateItemFromParsingName(windows::core::w!("shell:AppsFolder"), None).map_err(shell_error)?;
            let items: IEnumShellItems = folder.BindToHandler(None, &BHID_EnumItems).map_err(shell_error)?;
            let mut apps = AppCatalog::new();
            loop {
                let mut next = [None];
                items.Next(&mut next, None).map_err(shell_error)?;
                let Some(item) = next[0].take() else { break };
                let entry = (|| {
                    let id = take_path(item.GetDisplayName(SIGDN_PARENTRELATIVEPARSING).ok()?).into_os_string().into_string().ok()?;
                    let name = take_path(item.GetDisplayName(SIGDN_NORMALDISPLAY).ok()?).to_string_lossy().into_owned();
                    let raw = SHGetIDListFromObject(&item).ok()?;
                    if raw.is_null() { return None; }
                    let len = ILGetSize(Some(raw)) as usize;
                    let mut pidl = vec![0_u16; len.div_ceil(2)];
                    std::ptr::copy_nonoverlapping(raw.cast::<u8>(), pidl.as_mut_ptr().cast(), len);
                    CoTaskMemFree(Some(raw.cast()));
                    (!id.is_empty() && !name.is_empty() && len > 2).then_some(AppEntry { app: InstalledApp { id, name }, pidl })
                })();
                if let Some(entry) = entry {
                    apps.entry(entry.app.id.clone()).or_insert(entry);
                }
            }
            Ok(apps)
        })
    }

    fn with_apps<T>(refresh: bool, read: impl FnOnce(&AppCatalog) -> T) -> Result<T> {
        let mut apps = crate::lock(&APPS);
        if refresh || apps.is_none() {
            *apps = Some(read_apps()?);
        }
        Ok(read(apps.as_ref().unwrap()))
    }

    pub fn installed_apps(refresh: bool) -> Result<Vec<InstalledApp>> {
        with_apps(refresh, |apps| apps.values().map(|item| item.app.clone()).collect())
    }

    fn app_pidl(id: &str) -> Result<Vec<u16>> {
        with_apps(false, |apps| apps.get(id).map(|entry| entry.pidl.clone()))?.ok_or_else(|| Code::NotFound.into())
    }

    pub fn launch_app(id: &str) -> Result<()> {
        let pidl = app_pidl(id)?;
        on_sta(move || {
            let mut info = SHELLEXECUTEINFOW {
                cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
                fMask: SEE_MASK_INVOKEIDLIST | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
                lpIDList: pidl.as_ptr().cast_mut().cast(),
                nShow: SW_SHOWNORMAL.0,
                ..Default::default()
            };
            unsafe { ShellExecuteExW(&mut info) }.map_err(|e| Error::new(Code::OpenFailed, e.to_string()))
        })
    }

    /// On a drive of this computer, as its letter tells, so that reading it
    /// can't wait for a network. Nothing on the drive is read.
    pub(crate) fn is_on_local_drive(path: &Path) -> bool {
        match path.components().next() {
            Some(Component::Prefix(prefix)) => match prefix.kind() {
                Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => is_local_drive(letter as char),
                _ => false,
            },
            _ => false,
        }
    }

    /// Windows' "Map network drive" window. Cancelling it is no error.
    pub fn map_drive(window: isize) -> Result<()> {
        network_dialog(window, true)
    }

    /// Windows' "Disconnect network drives" window.
    pub fn disconnect_drive(window: isize) -> Result<()> {
        network_dialog(window, false)
    }

    fn network_dialog(window: isize, connect: bool) -> Result<()> {
        use windows::Win32::NetworkManagement::WNet::{WNetConnectionDialog, WNetDisconnectDialog, RESOURCETYPE_DISK};
        // Its "Browse" button needs COM.
        on_sta(move || {
            let owner = windows::Win32::Foundation::HWND(window as _);
            let code = unsafe {
                if connect {
                    WNetConnectionDialog(owner, RESOURCETYPE_DISK.0)
                } else {
                    WNetDisconnectDialog(Some(owner), RESOURCETYPE_DISK.0)
                }
            };
            match code {
                ERROR_SUCCESS | ERROR_CANCELLED => Ok(()),
                // What the connection window returns when it is closed.
                c if c.0 == u32::MAX => Ok(()),
                c => Err(Error::new(Code::OpenFailed, format!("{:#x}", c.0))),
            }
        })
    }

    /// Connects a network folder, as drive `letter` that comes back at sign-in
    /// or without a drive. Windows asks for a name and password if needed.
    pub fn connect_network(window: isize, unc: &str, letter: Option<char>) -> Result<()> {
        use windows::Win32::NetworkManagement::WNet::{
            WNetAddConnection3W, CONNECT_INTERACTIVE, CONNECT_PROMPT, CONNECT_UPDATE_PROFILE, NETRESOURCEW, NET_CONNECT_FLAGS, RESOURCETYPE_DISK,
        };
        let mut remote: Vec<u16> = unc.encode_utf16().chain([0]).collect();
        let mut local: Option<Vec<u16>> = letter.map(|l| format!("{l}:").encode_utf16().chain([0]).collect());
        let resource = NETRESOURCEW {
            dwType: RESOURCETYPE_DISK,
            lpLocalName: local.as_mut().map_or(PWSTR::null(), |l| PWSTR(l.as_mut_ptr())),
            lpRemoteName: PWSTR(remote.as_mut_ptr()),
            ..Default::default()
        };
        let keep = if letter.is_some() { CONNECT_UPDATE_PROFILE } else { NET_CONNECT_FLAGS(0) };
        let owner = windows::Win32::Foundation::HWND(window as _);
        let code = unsafe { WNetAddConnection3W(Some(owner), &resource, None, None, CONNECT_INTERACTIVE | CONNECT_PROMPT | keep) };
        match code {
            ERROR_SUCCESS => Ok(()),
            ERROR_CANCELLED => Err(Code::Cancelled.into()),
            windows::Win32::Foundation::ERROR_SESSION_CREDENTIAL_CONFLICT => Err(Error::new(Code::CredentialConflict, unc)),
            c => Err(Error::new(Code::OpenFailed, format!("{unc}: {}", std::io::Error::from_raw_os_error(c.0 as i32)))),
        }
    }

    /// The folders `\\host` shares, as Explorer lists them: disks only,
    /// without the hidden ones such as `C$`. When the server wants a name
    /// and password, Windows asks for them once, as it does for a path.
    pub fn server_shares(window: isize, host: &str) -> Result<Vec<String>> {
        use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_LOGON_FAILURE};
        match list_shares(host) {
            Err(c) if c == ERROR_ACCESS_DENIED.0 || c == ERROR_LOGON_FAILURE.0 => {
                connect_network(window, &format!(r"\\{host}\IPC$"), None)?;
                list_shares(host)
            }
            listed => listed,
        }
        .map_err(|c| {
            let e = std::io::Error::from_raw_os_error(c as i32);
            Error::new(if e.kind() == std::io::ErrorKind::NotFound { Code::NotFound } else { Code::OpenFailed }, format!(r"\\{host}: {e}"))
        })
    }

    fn list_shares(host: &str) -> std::result::Result<Vec<String>, u32> {
        use windows::Win32::NetworkManagement::NetManagement::{NetApiBufferFree, MAX_PREFERRED_LENGTH};
        use windows::Win32::Storage::FileSystem::{NetShareEnum, SHARE_INFO_1, STYPE_DISKTREE, STYPE_MASK, STYPE_SPECIAL};
        let server: Vec<u16> = format!(r"\\{host}").encode_utf16().chain([0]).collect();
        let mut buffer: *mut u8 = std::ptr::null_mut();
        let (mut read, mut total) = (0_u32, 0_u32);
        let code = unsafe { NetShareEnum(PCWSTR(server.as_ptr()), 1, &mut buffer, MAX_PREFERRED_LENGTH, &mut read, &mut total, None) };
        let shares = if buffer.is_null() {
            Vec::new()
        } else {
            // SAFETY: level 1 fills the buffer with `read` SHARE_INFO_1, freed below.
            let all = unsafe { std::slice::from_raw_parts(buffer as *const SHARE_INFO_1, read as usize) };
            let disks = all.iter().filter(|s| s.shi1_type.0 & STYPE_MASK.0 == STYPE_DISKTREE.0 && s.shi1_type.0 & STYPE_SPECIAL.0 == 0);
            let names = disks.filter_map(|s| unsafe { s.shi1_netname.to_string() }.ok()).filter(|n| !n.ends_with('$')).collect();
            unsafe { NetApiBufferFree(Some(buffer.cast())) };
            names
        };
        if code == 0 { Ok(shares) } else { Err(code) }
    }

    /// Finder's own window to pick a share; Windows lists them instead.
    pub fn pick_share(_window: isize, _url: &str) -> Result<PathBuf> {
        Err(Code::Unsupported.into())
    }

    /// The folder on disk that `shell:startup` and the like name, and any
    /// folders after it. Virtual ones, such as the Recycle Bin, have none
    /// and are left to Windows.
    pub fn shell_folder(text: &str) -> Option<PathBuf> {
        let text = text.trim().trim_matches('"');
        if !text.get(..6)?.eq_ignore_ascii_case("shell:") {
            return None;
        }
        let (name, rest) = text.split_once(['\\', '/']).unwrap_or((text, ""));
        if name.len() <= 6 || name.starts_with("shell:::") {
            return None;
        }
        let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
        let folder = on_sta(move || unsafe {
            let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None).map_err(|_| Error::from(Code::NotFound))?;
            Ok(take_path(item.GetDisplayName(SIGDN_FILESYSPATH).map_err(|_| Error::from(Code::NotFound))?))
        })
        .ok()?;
        let mut path = folder;
        for part in rest.split(['\\', '/']).filter(|p| !p.is_empty() && *p != ".") {
            if part == ".." {
                path.pop();
            } else {
                path.push(part);
            }
        }
        Some(path)
    }

    /// Shared folders are reached by their UNC paths here, never mounted.
    pub fn share_mount(_share: &crate::network::Share) -> Option<PathBuf> {
        None
    }

    pub fn mount_share(_window: isize, _share: &crate::network::Share) -> Result<PathBuf> {
        Err(Code::Unsupported.into())
    }

    /// Whether the service that reaches WebDAV sites is running.
    pub fn web_client_running() -> bool {
        use windows::Win32::System::Services::{
            CloseServiceHandle, OpenSCManagerW, OpenServiceW, QueryServiceStatus, SC_MANAGER_CONNECT, SERVICE_QUERY_STATUS, SERVICE_RUNNING,
            SERVICE_STATUS,
        };
        unsafe {
            let Ok(manager) = OpenSCManagerW(None, None, SC_MANAGER_CONNECT) else { return false };
            let mut status = SERVICE_STATUS::default();
            let running = match OpenServiceW(manager, windows::core::w!("WebClient"), SERVICE_QUERY_STATUS) {
                Ok(service) => {
                    let ok = QueryServiceStatus(service, &mut status).is_ok();
                    let _ = CloseServiceHandle(service);
                    ok && status.dwCurrentState == SERVICE_RUNNING
                }
                Err(_) => false,
            };
            let _ = CloseServiceHandle(manager);
            running
        }
    }

    /// Starts a program, or opens a URI. `file` must be absolute: otherwise
    /// the shell would look for it, also in the folder it is started in.
    pub(crate) fn start(file: &Path, args: &str, dir: Option<&Path>, show: SHOW_WINDOW_CMD) -> Result<()> {
        let shown = file.display().to_string();
        let (file, args) = (wide(file), wide(Path::new(args)));
        let dir = dir.map(wide);
        on_sta(move || {
            let mut info = SHELLEXECUTEINFOW {
                cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
                fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
                lpFile: PCWSTR(file.as_ptr()),
                lpParameters: PCWSTR(args.as_ptr()),
                lpDirectory: dir.as_ref().map_or(PCWSTR::null(), |d| PCWSTR(d.as_ptr())),
                nShow: show.0,
                ..Default::default()
            };
            unsafe { ShellExecuteExW(&mut info) }.map_err(|e| {
                let cancelled = e.code() == ERROR_CANCELLED.to_hresult();
                Error::new(if cancelled { Code::Cancelled } else { Code::OpenFailed }, format!("{shown}: {e}"))
            })
        })
    }

    /// Where programs have registered that they are, the user's own first.
    pub(crate) fn app_paths(name: &str) -> Vec<String> {
        let key = wide(Path::new(&format!(r"Software\Microsoft\Windows\CurrentVersion\App Paths\{name}")));
        let read = |root| {
            let mut buf = [0u16; 2048];
            let mut len = size_of_val(&buf) as u32;
            let (types, data) = (RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ, buf.as_mut_ptr().cast());
            let found = unsafe {
                RegGetValueW(root, PCWSTR(key.as_ptr()), PCWSTR::null(), types, None, Some(data), Some(&mut len))
            };
            let len = buf.iter().position(|c| *c == 0)?;
            (found == ERROR_SUCCESS).then(|| String::from_utf16(&buf[..len]).ok())?
        };
        [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE].into_iter().filter_map(read).collect()
    }

    /// Writes a shortcut file, replacing whatever `link` is.
    pub fn create_shortcut(target: &Path, link: &Path) -> Result<()> {
        check_shell_name(target, Code::InvalidPath)?;
        let (file, dir, link) = (wide(target), wide(target.parent().unwrap_or(target)), wide(link));
        on_sta(move || {
            let shell = |e: windows::core::Error| Error::from(os_error(&e));
            unsafe {
                let shortcut: IShellLinkW =
                    CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).map_err(shell)?;
                shortcut.SetPath(PCWSTR(file.as_ptr())).map_err(shell)?;
                shortcut.SetWorkingDirectory(PCWSTR(dir.as_ptr())).map_err(shell)?;
                let file: IPersistFile = shortcut.cast().map_err(shell)?;
                file.Save(PCWSTR(link.as_ptr()), true).map_err(shell)
            }
        })
    }

    /// Whether this is a local device, not a network or substituted drive.
    /// Reads only what the letter stands for.
    fn is_local_drive(letter: char) -> bool {
        let drive = wide(Path::new(&format!("{letter}:")));
        let mut target = [0u16; 1024];
        unsafe { QueryDosDeviceW(PCWSTR(drive.as_ptr()), Some(&mut target)) };
        let len = target.iter().position(|c| *c == 0).unwrap_or(0);
        source::is_local_device(&String::from_utf16_lossy(&target[..len]))
    }

    /// Keeps Windows from asking this thread's user to insert a disk.
    pub(crate) fn no_disk_prompts() {
        unsafe {
            let _ = SetThreadErrorMode(SEM_FAILCRITICALERRORS, None);
        }
    }

    /// Sets limits to this process, a helper that reads files nobody vouches
    /// for: it ends when it takes too much memory, and without a message.
    pub(crate) fn contain() {
        const MEMORY: usize = 1 << 30;
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION { ProcessMemoryLimit: MEMORY, ..Default::default() };
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_PROCESS_MEMORY | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION;
        unsafe {
            SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX);
            // The job is there for as long as the process is, so it is not closed.
            if let Ok(job) = CreateJobObjectW(None, PCWSTR::null()) {
                let size = std::mem::size_of_val(&limits) as u32;
                let _ = SetInformationJobObject(job, JobObjectExtendedLimitInformation, std::ptr::from_ref(&limits).cast(), size);
                let _ = AssignProcessToJobObject(job, GetCurrentProcess());
            }
        }
    }

    /// Lets the programs the user works with go before this helper, or no longer.
    pub(crate) fn give_way(on: bool) {
        let class = if on { BELOW_NORMAL_PRIORITY_CLASS } else { NORMAL_PRIORITY_CLASS };
        let _ = unsafe { SetPriorityClass(GetCurrentProcess(), class) };
    }

    /// Asks the device itself: a file system would first have to be mounted.
    fn has_no_medium(letter: char) -> bool {
        let device = OpenOptions::new().access_mode(FILE_READ_ATTRIBUTES.0).open(format!(r"\\.\{letter}:"));
        let ready = device.and_then(|device| {
            let handle = HANDLE(device.as_raw_handle());
            unsafe { DeviceIoControl(handle, IOCTL_STORAGE_CHECK_VERIFY2, None, 0, None, 0, None, None) }
                .map_err(|e| os_error(&e))
        });
        let code = ready.err().and_then(|e| e.raw_os_error());
        [ERROR_NOT_READY, ERROR_NO_MEDIA_IN_DRIVE].iter().any(|e| code == Some(e.0 as i32))
    }

    /// Bytes and items in the drive's Recycle Bin.
    pub fn recycle_bin(root: &Path) -> Option<(u64, u64)> {
        let w = wide(root);
        let mut info = SHQUERYRBINFO { cbSize: size_of::<SHQUERYRBINFO>() as u32, ..Default::default() };
        unsafe { SHQueryRecycleBinW(PCWSTR(w.as_ptr()), &mut info) }.ok()?;
        Some((u64::try_from(info.i64Size).ok()?, u64::try_from(info.i64NumItems).ok()?))
    }

    /// Empties the drive's Recycle Bin for good. Only after the user agreed to it.
    pub fn empty_recycle_bin(root: &Path) -> Result<()> {
        let w = wide(root);
        on_sta(move || {
            unsafe { SHEmptyRecycleBinW(None, PCWSTR(w.as_ptr()), SHERB_NOCONFIRMATION | SHERB_NOSOUND) }
                .map_err(|e| Error::new(Code::Io, e.to_string()))
        })
    }

    /// Opens the Recycle Bin in Explorer.
    pub fn open_recycle_bin() -> Result<()> {
        open_url("shell:RecycleBinFolder")
    }

    /// Windows' Disk Cleanup for the drive. It asks for an administrator's
    /// rights itself, and only when the user chooses system files.
    pub fn open_disk_cleanup(root: &Path) -> Result<()> {
        let windows = std::env::var_os("SystemRoot").map(PathBuf::from).ok_or_else(|| Error::from(Code::NotFound))?;
        let letter = root.to_string_lossy().chars().next().filter(char::is_ascii_alphabetic).ok_or_else(|| Error::from(Code::InvalidPath))?;
        start(&windows.join(r"System32\cleanmgr.exe"), &format!("/d {letter}"), None, SW_SHOWNORMAL)
    }

    /// WSL distributions, by name, with the folder of their disk.
    pub fn wsl_distros() -> Vec<(String, PathBuf)> {
        use windows::Win32::System::Registry::{RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, HKEY, KEY_READ};
        const LXSS: &str = r"Software\Microsoft\Windows\CurrentVersion\Lxss";
        let text = |key: &str, value: &str| {
            let (key, value) = (wide(Path::new(key)), wide(Path::new(value)));
            let mut buf = [0u16; 1024];
            let mut len = size_of_val(&buf) as u32;
            let found = unsafe {
                RegGetValueW(HKEY_CURRENT_USER, PCWSTR(key.as_ptr()), PCWSTR(value.as_ptr()), RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ, None, Some(buf.as_mut_ptr().cast()), Some(&mut len))
            };
            let len = buf.iter().position(|c| *c == 0)?;
            (found == ERROR_SUCCESS).then(|| String::from_utf16_lossy(&buf[..len]))
        };
        let mut key = HKEY::default();
        let lxss = wide(Path::new(LXSS));
        if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(lxss.as_ptr()), None, KEY_READ, &mut key) } != ERROR_SUCCESS {
            return vec![];
        }
        let mut out = Vec::new();
        for i in 0.. {
            let mut name = [0u16; 256];
            let mut len = name.len() as u32;
            if unsafe { RegEnumKeyExW(key, i, Some(PWSTR(name.as_mut_ptr())), &mut len, None, None, None, None) } != ERROR_SUCCESS {
                break;
            }
            let sub = format!(r"{LXSS}\{}", String::from_utf16_lossy(&name[..len as usize]));
            if let (Some(distro), Some(base)) = (text(&sub, "DistributionName"), text(&sub, "BasePath")) {
                out.push((distro, PathBuf::from(base.trim_start_matches(r"\\?\"))));
            }
        }
        let _ = unsafe { RegCloseKey(key) };
        out
    }

    /// The size and free space of the volume holding `path`, in bytes. Only
    /// for local paths: a disconnected network drive can hang.
    pub fn disk_space(path: &Path) -> Option<(u64, u64)> {
        let w = wide(path);
        let (mut free, mut total) = (0u64, 0u64);
        unsafe { GetDiskFreeSpaceExW(PCWSTR(w.as_ptr()), Some(&mut free), Some(&mut total), None) }.ok()?;
        Some((total, free))
    }

    pub fn drives() -> Vec<Drive> {
        const REMOVABLE: u32 = 2;
        const FIXED: u32 = 3;
        const REMOTE: u32 = 4;
        const OPTICAL: u32 = 5;
        no_disk_prompts();
        let mask = unsafe { GetLogicalDrives() };
        (0..26u8)
            .filter(|i| mask >> i & 1 == 1)
            .map(|i| {
                let letter = (b'A' + i) as char;
                let root = format!("{letter}:\\");
                let w = wide(Path::new(&root));
                let p = PCWSTR(w.as_ptr());
                let kind = unsafe { GetDriveTypeW(p) };
                let mut drive = Drive {
                    path: crate::PathKey(root.into()),
                    label: String::new(),
                    total: None,
                    free: None,
                    empty: [REMOVABLE, OPTICAL].contains(&kind) && is_local_drive(letter) && has_no_medium(letter),
                    kind: match kind {
                        REMOVABLE => DriveKind::Removable,
                        FIXED => DriveKind::Fixed,
                        REMOTE => DriveKind::Network,
                        OPTICAL => DriveKind::Optical,
                        _ => DriveKind::Other,
                    },
                };
                // Asking a disconnected network drive for its size can hang.
                if [FIXED, REMOVABLE].contains(&kind) && !drive.empty {
                    let mut name = [0u16; 261];
                    if unsafe { GetVolumeInformationW(p, Some(&mut name), None, None, None, None) }.is_ok() {
                        let len = name.iter().position(|c| *c == 0).unwrap_or(0);
                        drive.label = String::from_utf16_lossy(&name[..len]);
                    }
                    let (mut free, mut total) = (0u64, 0u64);
                    if unsafe { GetDiskFreeSpaceExW(p, Some(&mut free), Some(&mut total), None) }.is_ok() {
                        (drive.free, drive.total) = (Some(free), Some(total));
                    }
                }
                drive
            })
            .collect()
    }

    /// The shell's name for a type of file. Reads only the registry.
    pub fn type_name(ext: &str) -> Option<String> {
        let ext: Vec<u16> = format!(".{ext}").encode_utf16().chain([0]).collect();
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        let found = unsafe {
            AssocQueryStringW(
                ASSOCF_NONE,
                ASSOCSTR_FRIENDLYDOCNAME,
                PCWSTR(ext.as_ptr()),
                PCWSTR::null(),
                Some(PWSTR(buf.as_mut_ptr())),
                &mut len,
            )
        };
        let name = &buf[..buf.iter().position(|c| *c == 0)?];
        (found.is_ok() && !name.is_empty()).then(|| String::from_utf16_lossy(name))
    }

    pub fn accent() -> Option<Accent> {
        let settings = UISettings::new().ok()?;
        let hex = |kind| {
            let c = settings.GetColorValue(kind).ok()?;
            Some(format!("#{:02x}{:02x}{:02x}", c.R, c.G, c.B))
        };
        Some(Accent { light: hex(UIColorType::AccentDark1)?, dark: hex(UIColorType::AccentLight2)? })
    }

    /// Whether apps are set to the dark theme. Read from the registry, which
    /// is quick enough to ask before the first window is made.
    pub fn is_dark() -> Option<bool> {
        let (key, value) = (wide(Path::new(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize")), wide(Path::new("AppsUseLightTheme")));
        let mut light = 0u32;
        let mut len = size_of_val(&light) as u32;
        let found = unsafe {
            RegGetValueW(HKEY_CURRENT_USER, PCWSTR(key.as_ptr()), PCWSTR(value.as_ptr()), RRF_RT_REG_DWORD, None, Some((&raw mut light).cast()), Some(&mut len))
        };
        (found == ERROR_SUCCESS).then_some(light == 0)
    }

    /// Runs this command when the user signs in, or no longer does.
    /// This app is the file manager here, and Explorer's own dialog opens files with another app.
    pub fn reveal(_paths: &[PathBuf]) -> Result<()> {
        Err(Code::Unsupported.into())
    }

    pub fn apps_for(_path: &Path) -> Vec<super::OpenApp> {
        Vec::new()
    }

    pub fn open_with_app(_path: &Path, _app: &Path) -> Result<()> {
        Err(Code::Unsupported.into())
    }

    pub fn run_at_login(name: &str, command: Option<&str>) -> Result<()> {
        let (key, name) = (wide(Path::new(r"Software\Microsoft\Windows\CurrentVersion\Run")), wide(Path::new(name)));
        let done = match command {
            Some(command) => {
                let data = wide(Path::new(command));
                unsafe {
                    RegSetKeyValueW(
                        HKEY_CURRENT_USER, PCWSTR(key.as_ptr()), PCWSTR(name.as_ptr()), REG_SZ.0,
                        Some(data.as_ptr().cast()), (data.len() * 2) as u32,
                    )
                }
            }
            None => match unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, PCWSTR(key.as_ptr()), PCWSTR(name.as_ptr())) } {
                ERROR_FILE_NOT_FOUND => ERROR_SUCCESS,
                other => other,
            },
        };
        Ok(done.ok().map_err(std::io::Error::from)?)
    }

    /// What Win+E and the taskbar's File Explorer open, for this user only.
    const EXPLORER: &str = r"Software\Classes\CLSID\{52205fd8-5dfb-447d-801a-d0b52f2e83e1}";
    const EXPLORER_COMMAND: &str = r"shell\opennewwindow\command";
    /// Marks the command as this app's, so that only its own is taken away.
    const EXPLORER_MARK: &str = "FolderAI";

    /// Makes Win+E and the taskbar's File Explorer run `command`, or gives
    /// them back to File Explorer. Another program's command is left alone
    /// when giving back.
    pub fn take_explorer(command: Option<&str>) -> Result<()> {
        let key = wide(Path::new(&format!(r"{EXPLORER}\{EXPLORER_COMMAND}")));
        let set = |name: &str, value: &str| {
            let (name, data) = (wide(Path::new(name)), wide(Path::new(value)));
            let name = if name.len() <= 1 { PCWSTR::null() } else { PCWSTR(name.as_ptr()) };
            unsafe {
                RegSetKeyValueW(HKEY_CURRENT_USER, PCWSTR(key.as_ptr()), name, REG_SZ.0, Some(data.as_ptr().cast()), (data.len() * 2) as u32)
            }
            .ok()
            .map_err(std::io::Error::from)
        };
        if let Some(command) = command {
            set("", command)?;
            // Empty, so that the command above runs instead of the shell's own handler.
            set("DelegateExecute", "")?;
            set(EXPLORER_MARK, "1")?;
            return Ok(());
        }
        let mark = wide(Path::new(EXPLORER_MARK));
        let mut buf = [0u16; 8];
        let mut len = size_of_val(&buf) as u32;
        let found = unsafe {
            RegGetValueW(HKEY_CURRENT_USER, PCWSTR(key.as_ptr()), PCWSTR(mark.as_ptr()), RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr().cast()), Some(&mut len))
        };
        if found != ERROR_SUCCESS {
            return Ok(());
        }
        let verb = wide(Path::new(&format!(r"{EXPLORER}\shell\opennewwindow")));
        unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(verb.as_ptr())) }.ok().map_err(std::io::Error::from)?;
        // The keys above go too if nothing else is in them.
        for empty in [format!(r"{EXPLORER}\shell\opennewwindow"), format!(r"{EXPLORER}\shell"), EXPLORER.to_owned()] {
            let k = wide(Path::new(&empty));
            let _ = unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, PCWSTR(k.as_ptr())) };
        }
        Ok(())
    }

    /// Makes the shell take an item's attributes from here, not from the disk.
    #[implement(IFileSystemBindData)]
    struct Pretend(Cell<WIN32_FIND_DATAW>);

    #[allow(non_snake_case)]
    impl IFileSystemBindData_Impl for Pretend_Impl {
        fn SetFindData(&self, data: *const WIN32_FIND_DATAW) -> windows::core::Result<()> {
            self.0.set(unsafe { *data });
            Ok(())
        }
        fn GetFindData(&self, data: *mut WIN32_FIND_DATAW) -> windows::core::Result<()> {
            unsafe { *data = self.0.get() };
            Ok(())
        }
    }

    fn pretend(attributes: FILE_FLAGS_AND_ATTRIBUTES) -> windows::core::Result<IBindCtx> {
        let data = WIN32_FIND_DATAW { dwFileAttributes: attributes.0, ..Default::default() };
        let data: IFileSystemBindData = Pretend(Cell::new(data)).into();
        let options =
            BIND_OPTS { cbStruct: size_of::<BIND_OPTS>() as u32, grfMode: STGM_CREATE.0, ..Default::default() };
        unsafe {
            let ctx = CreateBindCtx(0)?;
            ctx.SetBindOptions(&options)?;
            ctx.RegisterObjectParam(STR_FILE_SYS_BIND_DATA, &data)?;
            Ok(ctx)
        }
    }

    /// A file or folder that is not there, standing in for any of its type.
    /// It is in a folder that is there, on this computer, so that the shell
    /// treats it like the files Explorer shows, whose icons follow the app
    /// the user chose for their type. Only administrators can add files to
    /// the Windows folder. That matters because, even when pretending, the
    /// shell opens files of types such as exe to look for an icon inside.
    fn stand_in() -> Option<&'static str> {
        static PATH: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
        PATH.get_or_init(|| {
            let folder = known(&FOLDERID_Windows, KF_FLAG_DEFAULT)?;
            folder.join("FolderAI type icon").into_os_string().into_string().ok()
        })
        .as_deref()
    }

    /// Attributes of an existing item that can be reached without a network
    /// or a download. Goes down from the drive, so that each step is known to
    /// be no link before Windows passes through it.
    fn local_attributes(path: &Path) -> Option<u32> {
        // Cloud placeholders are reparse points too, but not links.
        const CLOUD_TAG: u32 = 0x9000_001a;
        const CLOUD_MASK: u32 = 0xffff_0fff;
        let Component::Prefix(prefix) = path.components().next()? else { return None };
        let Prefix::Disk(letter) = prefix.kind() else { return None };
        if !is_local_drive(letter as char) {
            return None;
        }
        let mut steps: Vec<&Path> = path.ancestors().collect();
        steps.reverse();
        let mut attributes = 0;
        for step in steps {
            let item = open_item(step, FILE_ACCESS_RIGHTS(0)).ok()?;
            let mut info = FILE_ATTRIBUTE_TAG_INFO::default();
            let len = size_of_val(&info) as u32;
            let handle = HANDLE(item.as_raw_handle());
            unsafe {
                GetFileInformationByHandleEx(handle, FileAttributeTagInfo, (&raw mut info).cast(), len).ok()?;
            }
            attributes = info.FileAttributes;
            let link = attributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 && info.ReparseTag & CLOUD_MASK != CLOUD_TAG;
            if link || recalls(attributes) {
                return None;
            }
        }
        Some(attributes)
    }

    /// As `local_attributes`, for a path that may come from within a file.
    fn strict_attributes(path: &Path) -> Option<u32> {
        local_attributes(&source::local_path(path.to_str()?)?)
    }

    pub fn is_local(path: &Path) -> bool {
        strict_attributes(path).is_some()
    }

    /// Unlike `is_local`, this accepts any name and length.
    pub(crate) fn is_on_local_disk(path: &Path) -> bool {
        local_attributes(path).is_some()
    }

    /// Whether all of a file's contents are on the disk.
    pub(crate) fn is_present(meta: &std::fs::Metadata) -> bool {
        present(meta.file_attributes())
    }

    /// A cache key for file contents. Unlike the last write time, the change
    /// time also changes when a writer puts the old timestamp back.
    pub(crate) fn file_revision(path: &Path, meta: &std::fs::Metadata) -> [u64; 3] {
        let flags = FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_OPEN_NO_RECALL;
        let file = OpenOptions::new().access_mode(FILE_READ_ATTRIBUTES.0).custom_flags(flags.0).open(crate::paths::io(path));
        let fallback = [0, meta.creation_time(), meta.last_write_time()];
        let Ok(file) = file else { return fallback };
        let handle = HANDLE(file.as_raw_handle());
        let mut id = BY_HANDLE_FILE_INFORMATION::default();
        if unsafe { GetFileInformationByHandle(handle, &mut id) }.is_err() {
            return fallback;
        }
        let index = (u64::from(id.nFileIndexHigh) << 32) | u64::from(id.nFileIndexLow);
        let mut info = FILE_BASIC_INFO::default();
        let len = std::mem::size_of_val(&info) as u32;
        let read = unsafe { GetFileInformationByHandleEx(handle, FileBasicInfo, (&raw mut info).cast(), len) };
        let change = if read.is_ok() && info.ChangeTime != 0 { info.ChangeTime as u64 } else { meta.creation_time() };
        [id.dwVolumeSerialNumber.into(), index, change]
    }

    pub(crate) fn present(attributes: u32) -> bool {
        !recalls(attributes) && attributes & ATTR_OFFLINE == 0
    }

    /// The long form of a path that may use 8.3 short names. Only a path that
    /// exists can be expanded.
    pub(crate) fn long_path(path: &Path) -> Option<PathBuf> {
        let short = wide(path);
        let mut buf = vec![0u16; 512];
        loop {
            let n = unsafe { GetLongPathNameW(PCWSTR(short.as_ptr()), Some(&mut buf)) } as usize;
            if n == 0 {
                return None;
            }
            if n < buf.len() {
                return Some(PathBuf::from(std::ffi::OsString::from_wide(&buf[..n])));
            }
            buf.resize(n, 0);
        }
    }

    /// Opens a file for reading once. Even if its contents have just been
    /// moved to the cloud, reading it does not bring them back.
    pub(crate) fn open_present(path: &Path) -> std::io::Result<File> {
        let flags = FILE_FLAG_OPEN_NO_RECALL | FILE_FLAG_SEQUENTIAL_SCAN;
        OpenOptions::new().read(true).custom_flags(flags.0).open(crate::paths::io(path))
    }

    fn open_local(path: &Path) -> Option<File> {
        let file = strict_attributes(path)? & FILE_ATTRIBUTE_DIRECTORY.0 == 0;
        file.then(|| File::open(crate::paths::io(path)).ok())?
    }

    fn read_local(path: &Path) -> Option<Vec<u8>> {
        const MAX: u64 = 1 << 20;
        let mut out = Vec::new();
        open_local(path)?.take(MAX + 1).read_to_end(&mut out).ok()?;
        (out.len() as u64 <= MAX).then_some(out)
    }

    fn ansi(bytes: &[u8]) -> Option<String> {
        if bytes.is_empty() {
            return Some(String::new());
        }
        let mut out = vec![0u16; bytes.len()];
        let len = unsafe { MultiByteToWideChar(CP_ACP, MB_ERR_INVALID_CHARS, bytes, Some(&mut out)) };
        String::from_utf16(&out[..len as usize]).ok().filter(|s| !s.is_empty())
    }

    /// Text in the system's code page, such as CP949 on Korean Windows.
    pub fn ansi_text(bytes: &[u8]) -> Option<String> {
        ansi(bytes)
    }

    /// The system's code page, if it is one that text can be written in.
    pub fn ansi_encoding() -> Option<&'static encoding_rs::Encoding> {
        crate::text::code_page(unsafe { GetACP() })
    }

    /// The thumbnail that Windows shows for a file, which its thumbnail
    /// handler makes from the contents, or for a folder with pictures in it,
    /// drawn with one of them peeking out. Only on a local disk, so that a
    /// slow network can't hold it up.
    pub fn thumbnail(path: &Path, size: u32) -> Option<Pixels> {
        if strict_attributes(path)? & FILE_ATTRIBUTE_DIRECTORY.0 != 0 && !crate::thumbs::has_pictures(path) {
            return None;
        }
        let path = wide(path);
        on_sta(move || {
            let shell = |e: windows::core::Error| Error::new(Code::Io, e.to_string());
            let size = SIZE { cx: size as i32, cy: size as i32 };
            unsafe {
                let item: IShellItemImageFactory =
                    SHCreateItemFromParsingName(PCWSTR(path.as_ptr()), None).map_err(shell)?;
                let bitmap = item.GetImage(size, SIIGBF_THUMBNAILONLY).map_err(shell)?;
                let pixels = read_bitmap(bitmap);
                let _ = DeleteObject(bitmap.into());
                let mut pixels = pixels.ok_or_else(|| Error::from(Code::Io))?;
                pixels.fill_missing_alpha();
                Ok(pixels)
            }
        })
        .ok()
    }

    /// When, and with what, a picture or video was taken, as Windows' own
    /// property handlers read it, such as from HEIC, RAW or MP4 files. Only
    /// for files on a local disk, as `thumbnail`.
    pub(crate) fn shot(path: &Path, video: bool) -> Option<Shot> {
        const PHOTO: windows::core::GUID = windows::core::GUID::from_u128(0x14b81da1_0135_4d31_96d9_6cbfc9671a99);
        const TAKEN: PROPERTYKEY = PROPERTYKEY { fmtid: PHOTO, pid: 36867 };
        const MAKE: PROPERTYKEY = PROPERTYKEY { fmtid: PHOTO, pid: 271 };
        const MODEL: PROPERTYKEY = PROPERTYKEY { fmtid: PHOTO, pid: 272 };
        const ENCODED: PROPERTYKEY =
            PROPERTYKEY { fmtid: windows::core::GUID::from_u128(0x2e4b640d_5019_46d8_8881_55414cc5caa0), pid: 100 };
        if strict_attributes(path)? & FILE_ATTRIBUTE_DIRECTORY.0 != 0 {
            return None;
        }
        let path = wide(path);
        on_sta(move || {
            let shell = |e: windows::core::Error| Error::new(Code::Io, e.to_string());
            unsafe {
                let item: IShellItem2 = SHCreateItemFromParsingName(PCWSTR(path.as_ptr()), None).map_err(shell)?;
                let text = |key: &PROPERTYKEY| {
                    let raw = item.GetString(key).ok()?;
                    let text = String::from_utf16_lossy(raw.as_wide());
                    CoTaskMemFree(Some(raw.0 as *const _));
                    Some(text.trim().to_owned()).filter(|t| !t.is_empty())
                };
                let time = item.GetFileTime(if video { &ENCODED } else { &TAKEN }).ok();
                let taken = time.map(|t| (u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime)) as i64);
                // Windows counts in 100 ns from 1601.
                let taken = taken.filter(|&t| t > 0).map(|t| t / 10_000 - 11_644_473_600_000);
                Ok(Shot { taken, make: text(&MAKE), model: text(&MODEL) })
            }
        })
        .ok()
        .filter(|shot| *shot != Shot::default())
    }

    /// The icon of a real item. Its path never reaches the shell, which would
    /// follow whatever the item refers to. See `icon_source`.
    fn item_icon(path: &Path, size: u32) -> Option<Pixels> {
        let attributes = strict_attributes(path)?;
        if attributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0 {
            if !customizable(attributes) {
                return None;
            }
            let icons = source::parse_desktop_ini(&read_local(&path.join("desktop.ini"))?, ansi)?;
            return first_icon(&icons, Some(path), size);
        }
        match source::extension(path).as_str() {
            "lnk" => shortcut_icon(&source::parse_shortcut(&read_local(path)?, ansi)?, size),
            "exe" | "scr" | "ico" | "cur" => file_icon(path, 0, size),
            _ => None,
        }
    }

    /// Every location must be acceptable, though only the first one is used.
    fn first_icon(icons: &[(String, i32)], folder: Option<&Path>, size: u32) -> Option<Pixels> {
        let found: Vec<PathBuf> = icons
            .iter()
            .map(|(text, _)| source::referenced_path(text, folder).filter(|p| source::holds_icons(p) && is_local(p)))
            .collect::<Option<_>>()?;
        file_icon(found.first()?, icons[0].1, size)
    }

    fn shortcut_icon(link: &source::Shortcut, size: u32) -> Option<Pixels> {
        let targets: Vec<PathBuf> = link
            .targets
            .iter()
            .map(|text| source::referenced_path(text, None).filter(|p| is_local(p)))
            .collect::<Option<_>>()?;
        let target = targets.first()?;
        if targets.iter().any(|t| ["lnk", "url"].contains(&source::extension(t).as_str())) {
            return None;
        }
        if !link.icons.is_empty() {
            let icons: Vec<_> = link.icons.iter().map(|i| (i.clone(), link.icon_index)).collect();
            return first_icon(&icons, None, size);
        }
        match source::extension(target) {
            // A target folder's desktop.ini is not read.
            _ if link.to_folder => icon(&Icon::Folder, size),
            ext if ["exe", "scr", "ico", "cur"].contains(&ext.as_str()) => file_icon(target, 0, size),
            ext => icon(&Icon::File(ext), size),
        }
    }

    fn file_icon(path: &Path, index: i32, size: u32) -> Option<Pixels> {
        let image = source::read_image(&mut open_local(path)?, index, size).or_else(|| {
            // Windows keeps the icons of its own files in separate ones.
            let mut name = path.file_name()?.to_os_string();
            name.push(".mun");
            let moved = path.ancestors().skip(1).take(2).map(|dir| dir.join("SystemResources").join(&name));
            let mut file = moved.into_iter().find_map(|p| open_local(&p))?;
            source::read_image(&mut file, index, size)
        })?;
        const VERSION: u32 = 0x0003_0000;
        unsafe {
            let px = size as i32;
            let icon = CreateIconFromResourceEx(&image, true, VERSION, px, px, LR_DEFAULTCOLOR).ok()?;
            let mut info = ICONINFO::default();
            let found = GetIconInfo(icon, &mut info);
            let _ = DestroyIcon(icon);
            found.ok()?;
            let color = read_bitmap(info.hbmColor);
            let mask = read_bitmap(info.hbmMask);
            let _ = DeleteObject(info.hbmColor.into());
            let _ = DeleteObject(info.hbmMask.into());
            let (mut color, mask) = (color?, mask?);
            color.apply_mask(&mask);
            Some(color)
        }
    }

    /// Where the picture that a handler draws over its files' icons is.
    pub type OverlayIcon = (String, i32);

    /// A file to ask about, and what to do with the answer.
    pub type OverlayAsk = (PathBuf, Box<dyn FnOnce(Option<OverlayIcon>) + Send>);

    /// Handlers that mark some files with a small picture over their icon, as
    /// DRM and version control software do in Explorer. They are code from
    /// other programs, and some crash or are not safe on several threads, as
    /// Fasoo DRM's `f_ioh.dll` was: so they are only ever loaded in a helper
    /// process, created once, and asked from a single thread, as Explorer
    /// does. Not `Send`, since they belong to the thread that made them.
    pub struct Overlays {
        handlers: Vec<(IShellIconOverlayIdentifier, OverlayIcon)>,
    }

    impl Overlays {
        /// Answers each path sent until the sender is dropped, on this thread,
        /// which it makes a single-threaded apartment for good: leaving it
        /// would unload the handlers' code.
        pub fn serve(asks: std::sync::mpsc::Receiver<OverlayAsk>) {
            let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
            let overlays = Self::load();
            for (path, answer) in asks {
                answer(overlays.of(&path));
            }
        }

        /// Sync providers' marks are left out: the app shows their state itself.
        pub fn load() -> Self {
            use windows::Win32::System::Registry::{RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, HKEY, KEY_READ};
            const KEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\ShellIconOverlayIdentifiers";
            // Explorer has room for this many, given to them in order of name.
            const SLOTS: usize = 15;
            let mut key = HKEY::default();
            let path = wide(Path::new(KEY));
            if unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, PCWSTR(path.as_ptr()), None, KEY_READ, &mut key) } != ERROR_SUCCESS {
                return Self { handlers: vec![] };
            }
            let mut names = Vec::new();
            for i in 0.. {
                let mut name = [0u16; 256];
                let mut len = name.len() as u32;
                if unsafe { RegEnumKeyExW(key, i, Some(PWSTR(name.as_mut_ptr())), &mut len, None, None, None, None) } != ERROR_SUCCESS {
                    break;
                }
                names.push(String::from_utf16_lossy(&name[..len as usize]));
            }
            let _ = unsafe { RegCloseKey(key) };
            names.sort();
            let mut found: Vec<(i32, (IShellIconOverlayIdentifier, OverlayIcon))> = names
                .iter()
                .take(SLOTS)
                .filter(|name| !name.trim().to_lowercase().starts_with("onedrive"))
                .filter_map(|name| unsafe {
                    let sub = wide(Path::new(&format!(r"{KEY}\{name}")));
                    let mut buf = [0u16; 64];
                    let mut len = size_of_val(&buf) as u32;
                    let read = RegGetValueW(
                        HKEY_LOCAL_MACHINE,
                        PCWSTR(sub.as_ptr()),
                        None,
                        RRF_RT_REG_SZ,
                        None,
                        Some(buf.as_mut_ptr().cast()),
                        Some(&mut len),
                    );
                    if read != ERROR_SUCCESS {
                        return None;
                    }
                    let clsid = CLSIDFromString(PCWSTR(buf.as_ptr())).ok()?;
                    let handler: IShellIconOverlayIdentifier = CoCreateInstance(&clsid, None, CLSCTX_INPROC_SERVER).ok()?;
                    let mut file = [0u16; 260];
                    let (mut index, mut flags) = (0, 0);
                    handler.GetOverlayInfo(&mut file, &mut index, &mut flags).ok()?;
                    if flags & ISIOI_ICONFILE == 0 {
                        return None;
                    }
                    let len = file.iter().position(|c| *c == 0)?;
                    let index = if flags & ISIOI_ICONINDEX == 0 { 0 } else { index };
                    let icon = (String::from_utf16_lossy(&file[..len]), index);
                    Some((handler.GetPriority().unwrap_or(100), (handler, icon)))
                })
                .collect();
            found.sort_by_key(|(priority, _)| *priority);
            Self { handlers: found.into_iter().map(|(_, h)| h).collect() }
        }

        /// The mark Explorer draws over a file's icon, such as the lock of a
        /// file a DRM product encrypted. Only for a plain file on a local disk.
        pub fn of(&self, path: &Path) -> Option<OverlayIcon> {
            if self.handlers.is_empty() {
                return None;
            }
            let attributes = strict_attributes(path)?;
            if attributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0 {
                return None;
            }
            let path = wide(path);
            let (_, icon) = self.handlers.iter().find(|(handler, _)| unsafe {
                // S_FALSE, for not a member, also counts as success.
                let asked = (Interface::vtable(handler).IsMemberOf)(handler.as_raw(), PCWSTR(path.as_ptr()), attributes);
                asked == windows::Win32::Foundation::S_OK
            })?;
            Some(icon.clone())
        }
    }

    /// The picture a handler named for its files, which only the app's own
    /// code reads.
    pub fn overlay_icon(icon: &OverlayIcon, size: u32) -> Option<Pixels> {
        first_icon(std::slice::from_ref(icon), None, size)
    }

    /// The shell shows a drive with the icon named in these files, if any.
    /// It would read them itself, and load what they name from anywhere.
    fn is_plain_local_drive(root: &Path) -> bool {
        let missing = |name: &str| {
            let found = std::fs::symlink_metadata(crate::paths::io(&root.join(name)));
            found.is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        };
        is_local(root) && missing("autorun.inf") && missing("desktop.ini")
    }

    pub fn icon(icon: &Icon, size: u32) -> Option<Pixels> {
        let (path, attributes): (std::ffi::OsString, _) = match icon {
            Icon::File(ext) => (format!("{}.{ext}", stand_in()?).into(), Some(FILE_ATTRIBUTE_NORMAL)),
            Icon::Folder => (stand_in()?.into(), Some(FILE_ATTRIBUTE_DIRECTORY)),
            Icon::Pc => (THIS_PC.into(), None),
            Icon::App(id) => {
                let pidl = app_pidl(id).ok()?;
                return on_sta(move || unsafe {
                    let index: IShellItemImageFactory = SHCreateItemFromIDList(pidl.as_ptr().cast())
                        .map_err(|e| Error::new(Code::Io, e.to_string()))?;
                    icon_pixels(&index, size)
                }).ok();
            }
            Icon::Path(key) if key.0.parent().is_some() => return item_icon(&key.0, size),
            Icon::Path(key) => return drive_icon(&key.0, size),
            // Asked of `Overlays` in a helper process, and drawn with `overlay_icon`.
            Icon::Overlay(_) => return None,
        };
        shell_icon(Path::new(&path), attributes, size)
    }

    /// A drive's icon as Explorer shows it. Where the shell would read the
    /// drive's own files, the icon they name is found here instead: the one
    /// set for its letter in the registry, then its autorun.inf's. Failing
    /// those, the usual icon of its kind of drive, never a folder's.
    fn drive_icon(root: &Path, size: u32) -> Option<Pixels> {
        // A UNC share's root is for its server to describe, if anyone.
        source::local_path(root.to_str()?)?;
        if is_plain_local_drive(root) {
            if let Some(pixels) = shell_icon(root, None, size) {
                return Some(pixels);
            }
        } else if let Some(pixels) = registry_drive_icon(root, size).or_else(|| autorun_icon(root, size)) {
            return Some(pixels);
        }
        stock_drive_icon(root, size)
    }

    /// `DriveIcons\X\DefaultIcon`, which Explorer honors before autorun.inf.
    fn registry_drive_icon(root: &Path, size: u32) -> Option<Pixels> {
        let letter = root.to_str()?.chars().next().filter(char::is_ascii_alphabetic)?.to_ascii_uppercase();
        let key = format!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\DriveIcons\{letter}\DefaultIcon");
        let key = wide(Path::new(&key));
        let read = |root| {
            let mut buf = [0u16; 1024];
            let mut len = size_of_val(&buf) as u32;
            let (types, data) = (RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ, buf.as_mut_ptr().cast());
            let found = unsafe {
                RegGetValueW(root, PCWSTR(key.as_ptr()), PCWSTR::null(), types, None, Some(data), Some(&mut len))
            };
            let len = buf.iter().position(|c| *c == 0)?;
            (found == ERROR_SUCCESS).then(|| String::from_utf16(&buf[..len]).ok())?
        };
        let text = read(HKEY_CURRENT_USER).or_else(|| read(HKEY_LOCAL_MACHINE))?;
        first_icon(&[source::icon_location(&text)?], None, size)
    }

    fn autorun_icon(root: &Path, size: u32) -> Option<Pixels> {
        let (text, index) = source::parse_autorun_inf(&read_local(&root.join("autorun.inf"))?, ansi)?;
        let path = source::on_drive(&text, root).filter(|p| source::holds_icons(p) && is_local(p))?;
        file_icon(&path, index, size)
    }

    /// The shell's own picture of a fixed, removable, optical or network drive.
    fn stock_drive_icon(root: &Path, size: u32) -> Option<Pixels> {
        const REMOVABLE: u32 = 2;
        const REMOTE: u32 = 4;
        const CDROM: u32 = 5;
        const RAMDISK: u32 = 6;
        let kind = unsafe { GetDriveTypeW(PCWSTR(wide(root).as_ptr())) };
        let id = match kind {
            REMOVABLE => SIID_DRIVEREMOVE,
            REMOTE => SIID_DRIVENET,
            CDROM => SIID_DRIVECD,
            RAMDISK => SIID_DRIVERAM,
            _ => SIID_DRIVEFIXED,
        };
        let mut info = SHSTOCKICONINFO { cbSize: size_of::<SHSTOCKICONINFO>() as u32, ..Default::default() };
        unsafe { SHGetStockIconInfo(id, SHGSI_ICONLOCATION, &mut info) }.ok()?;
        let len = info.szPath.iter().position(|c| *c == 0)?;
        let path = PathBuf::from(std::ffi::OsString::from_wide(&info.szPath[..len]));
        let path = source::local_path(path.to_str()?).filter(|p| source::holds_icons(p))?;
        file_icon(&path, info.iIcon, size)
    }

    /// The icon the shell gives an item, which is taken to have these
    /// attributes, and so not read, if they are given.
    fn shell_icon(path: &Path, attributes: Option<FILE_FLAGS_AND_ATTRIBUTES>, size: u32) -> Option<Pixels> {
        let path = wide(path);
        on_sta(move || {
            let shell = |e: windows::core::Error| Error::new(Code::Io, e.to_string());
            unsafe {
                let ctx = attributes.map(pretend).transpose().map_err(shell)?;
                let item: IShellItemImageFactory =
                    SHCreateItemFromParsingName(PCWSTR(path.as_ptr()), ctx.as_ref()).map_err(shell)?;
                icon_pixels(&item, size)
            }
        })
        .ok()
    }

    /// One at a time: threads that ask together, as for the first icons the
    /// app shows, are told by the shell to come back later, or given a blank
    /// page instead.
    fn icon_pixels(item: &IShellItemImageFactory, size: u32) -> Result<Pixels> {
        static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let size = SIZE { cx: size as i32, cy: size as i32 };
        let bitmap = {
            let _one = crate::lock(&ONE);
            // Without ICONONLY, making a thumbnail would read the file.
            unsafe { item.GetImage(size, SIIGBF_ICONONLY) }.map_err(|e| Error::new(Code::Io, e.to_string()))?
        };
        let pixels = unsafe { read_bitmap(bitmap) };
        let _ = unsafe { DeleteObject(bitmap.into()) };
        let mut pixels = pixels.ok_or_else(|| Error::from(Code::Io))?;
        pixels.fill_missing_alpha();
        Ok(pixels)
    }

    unsafe fn read_bitmap(bitmap: HBITMAP) -> Option<Pixels> {
        let mut info = BITMAP::default();
        let info_len = size_of::<BITMAP>() as i32;
        if GetObjectW(bitmap.into(), info_len, Some((&raw mut info).cast())) != info_len {
            return None;
        }
        let (width, height) = (info.bmWidth, info.bmHeight);
        let mut pixels = Pixels {
            width: u32::try_from(width).ok()?,
            height: u32::try_from(height).ok()?,
            bgra: vec![0; width as usize * height as usize * 4],
        };
        // A positive height asks for the bottom row first.
        let mut format = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: height,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let dc = CreateCompatibleDC(None);
        let bits = pixels.bgra.as_mut_ptr().cast();
        let rows = GetDIBits(dc, bitmap, 0, height as u32, Some(bits), &mut format, DIB_RGB_COLORS);
        let _ = DeleteDC(dc);
        (rows == height).then_some(pixels)
    }

    fn known(id: &windows::core::GUID, flags: KNOWN_FOLDER_FLAG) -> Option<PathBuf> {
        unsafe { SHGetKnownFolderPath(id, flags, None) }.ok().map(take_path)
    }

    pub fn home() -> Option<PathBuf> {
        known(&FOLDERID_Profile, KF_FLAG_DEFAULT)
    }

    /// Asks the shell, since OneDrive often relocates these. They may be on an
    /// unreachable server, so this does not check that they exist.
    pub fn known_folders() -> Vec<(&'static str, PathBuf)> {
        [
            ("profile", FOLDERID_Profile),
            ("desktop", FOLDERID_Desktop),
            ("downloads", FOLDERID_Downloads),
            ("documents", FOLDERID_Documents),
            ("pictures", FOLDERID_Pictures),
            ("music", FOLDERID_Music),
            ("videos", FOLDERID_Videos),
        ]
        .iter()
        .filter_map(|(name, id)| Some((*name, known(id, KF_FLAG_DONT_VERIFY)?)))
        .collect()
    }

    /// The user's and everyone's Startup folders, whose items run at sign-in.
    pub fn autostart_folders() -> Vec<PathBuf> {
        [FOLDERID_Startup, FOLDERID_CommonStartup].iter().filter_map(|id| known(id, KF_FLAG_DONT_VERIFY)).collect()
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn runs_at_login_until_taken_away() {
            let name = "FolderAI test run at login";
            let read = || {
                let out = std::process::Command::new("reg")
                    .args(["query", r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run", "/v", name])
                    .output()
                    .unwrap();
                String::from_utf8_lossy(&out.stdout).into_owned()
            };
            run_at_login(name, Some(r#""C:\폴더 이름pp.exe" --background"#)).unwrap();
            assert!(read().contains("--background"));
            run_at_login(name, None).unwrap();
            run_at_login(name, None).unwrap();
            assert!(!read().contains("--background"));
        }

        /// A type's icon is the one the shell gives a real file of the type,
        /// also for a type that only this user's programs are registered for.
        #[test]
        fn type_icons_are_those_of_real_files() {
            const EXT: &str = "folderaiicontest";
            const CLASS: &str = r"HKCU\Software\Classes\FolderAI.IconTest";
            let reg = |args: &[&str]| {
                let out = std::process::Command::new("reg").args(args).output().unwrap();
                assert!(out.status.success(), "reg {args:?}: {}", String::from_utf8_lossy(&out.stderr));
            };
            struct Unregister(String);
            impl Drop for Unregister {
                fn drop(&mut self) {
                    for key in [self.0.as_str(), CLASS] {
                        let _ = std::process::Command::new("reg").args(["delete", key, "/f"]).output();
                    }
                }
            }
            let type_key = format!(r"HKCU\Software\Classes\.{EXT}");
            let _unregister = Unregister(type_key.clone());
            reg(&["add", &type_key, "/ve", "/d", "FolderAI.IconTest", "/f"]);
            let icon_key = format!(r"{CLASS}\DefaultIcon");
            reg(&["add", &icon_key, "/ve", "/t", "REG_EXPAND_SZ", "/d", r"%SystemRoot%\System32\imageres.dll,-183", "/f"]);

            let tmp = tempfile::tempdir().unwrap();
            for ext in ["txt", "html", "zip", "png", "bat", EXT] {
                let real = tmp.path().join(format!("a.{ext}"));
                std::fs::write(&real, "").unwrap();
                for size in [16, 48] {
                    let want = shell_icon(&real, None, size).unwrap_or_else(|| panic!("{ext} {size}"));
                    let got = icon(&Icon::File(ext.into()), size).unwrap_or_else(|| panic!("{ext} {size}"));
                    assert!(got.bgra == want.bgra, "{ext} {size}");
                }
            }
            let blank = icon(&Icon::File(String::new()), 48).unwrap();
            assert!(icon(&Icon::File(EXT.into()), 48).unwrap().bgra != blank.bgra);
        }

        /// Really encrypting a file would give the user a new certificate.
        #[test]
        fn encryption_is_marked_before_compression() {
            assert_eq!(mark_of(ATTR_HIDDEN), None);
            assert_eq!(mark_of(ATTR_COMPRESSED), Some(Mark::Compressed));
            assert_eq!(mark_of(ATTR_ENCRYPTED | ATTR_COMPRESSED), Some(Mark::Encrypted));
        }

        #[test]
        fn cloud_state_comes_from_the_attributes() {
            const NORMAL: u32 = 0x80;
            assert_eq!(cloud_of(NORMAL, false, false), None);
            assert_eq!(cloud_of(NORMAL, false, true), Some(Cloud::Local));
            assert_eq!(cloud_of(ATTR_RECALL_ON_DATA_ACCESS | ATTR_OFFLINE, false, false), Some(Cloud::Online));
            assert_eq!(cloud_of(ATTR_UNPINNED | ATTR_RECALL_ON_DATA_ACCESS, false, true), Some(Cloud::Online));
            assert_eq!(cloud_of(ATTR_PINNED, false, true), Some(Cloud::Pinned));
            // Being freed, but still here.
            assert_eq!(cloud_of(ATTR_UNPINNED, false, true), Some(Cloud::Local));
            // A folder holds a mix unless it is pinned or left in the cloud.
            assert_eq!(cloud_of(0x10, true, true), None);
            assert_eq!(cloud_of(0x10 | ATTR_PINNED, true, true), Some(Cloud::Pinned));
            assert_eq!(cloud_of(0x10 | ATTR_UNPINNED, true, true), Some(Cloud::Online));
        }

        #[test]
        fn records_are_only_looked_for_in_a_bin() {
            let tmp = tempfile::tempdir().unwrap();
            let drive = tmp.path().ancestors().last().unwrap();
            let users = std::fs::read_dir(drive.join("$Recycle.Bin")).unwrap();
            let user = users.map(|e| e.unwrap().path()).find(|p| p.is_dir()).unwrap();
            assert_eq!(record_path(&user.join("$R1.txt")), Some(user.join("$I1.txt")));
            let fake = tmp.path().join("$Recycle.Bin").join("S-1-5-18");
            std::fs::create_dir_all(&fake).unwrap();
            for wrong in [
                user.join("$I1.txt"),
                user.join("R1.txt"),
                user.join("$R1").join("$R1.txt"),
                user.join("..").join("$R1.txt"),
                user.clone(),
                user.with_file_name("$R1.txt"),
                user.with_file_name("S-1-0").join("$R1.txt"),
                fake.join("$R1.txt"),
                drive.join("$R1.txt"),
            ] {
                assert_eq!(record_path(&wrong), None, "{wrong:?}");
            }
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;
    use std::ffi::CString;
    use std::os::unix::{ffi::OsStrExt, fs::MetadataExt};

    pub fn is_hidden(name: &std::ffi::OsStr, _meta: &std::fs::Metadata) -> bool {
        name.as_bytes().starts_with(b".")
    }

    pub fn is_system(_meta: &std::fs::Metadata) -> bool {
        false
    }

    pub fn mark(_meta: &std::fs::Metadata) -> Option<Mark> {
        None
    }

    pub fn needs_recall(_meta: &std::fs::Metadata) -> bool {
        false
    }

    pub fn is_local(_path: &Path) -> bool {
        false
    }

    pub(crate) fn is_on_local_disk(_path: &Path) -> bool {
        false
    }

    pub(crate) fn is_present(_meta: &std::fs::Metadata) -> bool {
        true
    }

    #[cfg(unix)]
    pub(crate) fn file_revision(_path: &Path, meta: &std::fs::Metadata) -> [u64; 3] {
        use std::os::unix::fs::MetadataExt;
        let change = meta.ctime().wrapping_mul(1_000_000_000).wrapping_add(meta.ctime_nsec());
        [meta.dev(), meta.ino(), change as u64]
    }

    #[cfg(not(unix))]
    pub(crate) fn file_revision(_path: &Path, _meta: &std::fs::Metadata) -> [u64; 3] {
        [0; 3]
    }

    pub(crate) fn long_path(_path: &Path) -> Option<PathBuf> {
        None
    }

    pub(crate) fn open_present(path: &Path) -> std::io::Result<std::fs::File> {
        std::fs::File::open(path)
    }

    pub(crate) fn no_disk_prompts() {}

    pub(crate) fn contain() {}

    pub(crate) fn give_way(_on: bool) {}

    pub fn may_be_customized(_meta: &std::fs::Metadata) -> bool {
        false
    }

    pub fn type_name(_ext: &str) -> Option<String> {
        None
    }

    pub fn accent() -> Option<Accent> {
        None
    }

    pub fn is_dark() -> Option<bool> {
        None
    }

    pub use super::desktop::{apps_for, eject, open_with_app, reveal, run_at_login};

    pub fn take_explorer(_command: Option<&str>) -> Result<()> {
        Ok(())
    }

    #[cfg(target_os = "macos")]
    pub use super::mac::{icon, thumbnail};

    #[cfg(target_os = "linux")]
    pub use super::xdg_icons::icon;

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    pub fn icon(_icon: &Icon, _size: u32) -> Option<Pixels> {
        None
    }

    pub fn ansi_text(_bytes: &[u8]) -> Option<String> {
        None
    }

    pub fn ansi_encoding() -> Option<&'static encoding_rs::Encoding> {
        None
    }

    #[cfg(not(target_os = "macos"))]
    pub fn thumbnail(_path: &Path, _size: u32) -> Option<Pixels> {
        None
    }

    pub(crate) fn shot(_path: &Path, _video: bool) -> Option<Shot> {
        None
    }

    pub fn local_date(_ms: i64) -> Option<(u16, u16, u16)> {
        None
    }

    pub fn local_clock(_ms: i64) -> Option<[u16; 6]> {
        None
    }

    /// From the locale variables, as the webview reads them, and on a Mac
    /// from the preferred languages, which apps opened from Finder go by.
    pub fn is_korean_system() -> Option<bool> {
        static KOREAN: std::sync::OnceLock<Option<bool>> = std::sync::OnceLock::new();
        *KOREAN.get_or_init(|| {
            let vars = ["LANGUAGE", "LC_ALL", "LC_MESSAGES", "LANG"].map(|v| std::env::var(v).ok());
            let from_env = locale_is_korean(vars.iter().flatten().map(String::as_str));
            #[cfg(target_os = "macos")]
            if from_env.is_none() {
                let out = std::process::Command::new("defaults").args(["read", "-g", "AppleLanguages"]).output().ok()?;
                let text = String::from_utf8_lossy(&out.stdout);
                let first = text.split(|c: char| matches!(c, '(' | ')' | ',' | '"') || c.is_whitespace()).find(|s| !s.is_empty());
                return locale_is_korean(first.into_iter());
            }
            from_env
        })
    }

    /// The first locale that is set decides, as `C` and `POSIX` mean English.
    pub(crate) fn locale_is_korean<'a>(values: impl Iterator<Item = &'a str>) -> Option<bool> {
        let first = values.flat_map(|v| v.split(':')).map(str::trim).find(|v| !v.is_empty())?;
        Some(first.to_ascii_lowercase().starts_with("ko"))
    }

    #[cfg(test)]
    #[test]
    fn the_first_set_locale_decides() {
        assert_eq!(locale_is_korean(["", "ko_KR.UTF-8", "en_US.UTF-8"].into_iter()), Some(true));
        assert_eq!(locale_is_korean(["en:ko"].into_iter()), Some(false));
        assert_eq!(locale_is_korean(["C.UTF-8"].into_iter()), Some(false));
        assert_eq!(locale_is_korean(["", " "].into_iter()), None);
        assert_eq!(locale_is_korean(["ko-KR"].into_iter()), Some(true));
    }

    pub fn rename_noreplace(from: &Path, to: &Path) -> std::io::Result<()> {
        let c = |p: &Path| CString::new(p.as_os_str().as_bytes()).map_err(std::io::Error::other);
        let (from, to) = (c(from)?, c(to)?);
        #[cfg(target_os = "macos")]
        let rc = unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) };
        #[cfg(not(target_os = "macos"))]
        let rc = unsafe {
            libc::renameat2(libc::AT_FDCWD, from.as_ptr(), libc::AT_FDCWD, to.as_ptr(), libc::RENAME_NOREPLACE)
        };
        if rc == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
    }

    pub(crate) use super::copy::copy_file;

    pub fn is_cross_device(e: &std::io::Error) -> bool {
        e.raw_os_error() == Some(libc::EXDEV)
    }

    /// By the device of each path, or of the nearest folder above it that
    /// exists, as Windows goes by the drive a path names.
    pub fn same_volume(a: &Path, b: &Path) -> bool {
        let device = |p: &Path, first: fn(&Path) -> std::io::Result<std::fs::Metadata>| {
            first(p).ok().or_else(|| p.ancestors().skip(1).find_map(|up| up.metadata().ok())).map(|m| m.dev())
        };
        match (device(a, |p| p.symlink_metadata()), device(b, |p| p.metadata())) {
            (Some(a), Some(b)) => a == b,
            _ => false,
        }
    }

    /// Whether the trash takes an item is only found out by trying.
    pub fn has_recycle_bin(_: &Path) -> bool {
        true
    }

    pub use super::bin::{recycle, restore, Recycled};

    pub fn open_recent_settings() -> Result<()> {
        Err(Code::Unsupported.into())
    }

    pub fn open_url(url: &str) -> Result<()> {
        open_default(Path::new(url))
    }

    pub fn open_default(path: &Path) -> Result<()> {
        let tool = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
        match std::process::Command::new(tool).arg(path).status() {
            Ok(s) if s.success() => Ok(()),
            _ => Err(Error::new(Code::OpenFailed, path.display().to_string())),
        }
    }

    pub fn create_shortcut(target: &Path, link: &Path) -> Result<()> {
        Ok(std::os::unix::fs::symlink(target, link)?)
    }

    pub fn run_as_admin(_path: &Path) -> Result<()> {
        Err(Code::Unsupported.into())
    }

    /// On every screen. AppKit's side runs on the main thread only.
    #[cfg(target_os = "macos")]
    pub fn set_wallpaper(path: &Path) -> Result<()> {
        super::mac::set_wallpaper(path)
    }

    /// Finder's Share menu, by the pointer. Must run on the main thread.
    #[cfg(target_os = "macos")]
    pub fn share(window: isize, items: &[PathBuf]) -> Result<()> {
        super::mac::share(window, items)
    }

    /// Through the portal, which GNOME and KDE answer, in Flatpak's sandbox too.
    #[cfg(not(target_os = "macos"))]
    pub fn set_wallpaper(path: &Path) -> Result<()> {
        super::portal::set_wallpaper(path)
    }

    pub fn shortcut_target(_link: &Path) -> Option<PathBuf> {
        None
    }

    /// Links stand in for shortcuts here.
    pub(crate) fn shortcut_targets(links: &[PathBuf]) -> Vec<Option<PathBuf>> {
        links.iter().map(|l| std::fs::read_link(l).ok()).collect()
    }

    pub fn recent_folder() -> Option<PathBuf> {
        None
    }

    pub fn installed_apps(_refresh: bool) -> Result<Vec<InstalledApp>> {
        Ok(Vec::new())
    }

    pub fn launch_app(_id: &str) -> Result<()> {
        Err(Code::Unsupported.into())
    }

    pub(crate) fn is_on_local_drive(path: &Path) -> bool {
        path.is_absolute()
    }

    pub fn cloud(_meta: &std::fs::Metadata, _synced: bool) -> Option<Cloud> {
        None
    }

    pub fn is_synced(_path: &Path) -> bool {
        false
    }

    pub(crate) fn set_pinned(_path: &Path, _pinned: bool) -> std::io::Result<()> {
        Err(std::io::ErrorKind::Unsupported.into())
    }

    pub(crate) fn hydrate(_path: &Path) -> std::io::Result<()> {
        Ok(())
    }

    pub(crate) fn dehydrate(_path: &Path) -> std::io::Result<()> {
        Ok(())
    }

    pub fn connect_network(_window: isize, _unc: &str, _letter: Option<char>) -> Result<()> {
        Err(Code::Unsupported.into())
    }

    pub use super::smb::{mount_share, pick_share, server_shares, share_mount};

    /// Windows' own names for folders, such as `shell:startup`.
    pub fn shell_folder(_text: &str) -> Option<PathBuf> {
        None
    }

    pub fn web_client_running() -> bool {
        false
    }

    pub fn map_drive(_window: isize) -> Result<()> {
        Err(Code::Unsupported.into())
    }

    pub fn disconnect_drive(_window: isize) -> Result<()> {
        Err(Code::Unsupported.into())
    }

    pub use super::mounts::disk_space;

    pub fn recycle_bin(_root: &Path) -> Option<(u64, u64)> {
        None
    }

    pub fn empty_recycle_bin(_root: &Path) -> Result<()> {
        Err(Code::Unsupported.into())
    }

    pub fn open_recycle_bin() -> Result<()> {
        Err(Code::Unsupported.into())
    }

    pub fn open_disk_cleanup(_root: &Path) -> Result<()> {
        Err(Code::Unsupported.into())
    }

    pub fn wsl_distros() -> Vec<(String, PathBuf)> {
        Vec::new()
    }

    pub fn drives() -> Vec<Drive> {
        super::mounts::drives_from(super::mounts::mounts())
    }

    pub fn home() -> Option<PathBuf> {
        std::env::var_os("HOME").map(PathBuf::from)
    }

    pub fn known_folders() -> Vec<(&'static str, PathBuf)> {
        let Some(home) = home() else { return vec![] };
        let subs = [
            ("desktop", "Desktop"),
            ("downloads", "Downloads"),
            ("documents", "Documents"),
            ("pictures", "Pictures"),
            ("music", "Music"),
            ("videos", if cfg!(target_os = "macos") { "Movies" } else { "Videos" }),
        ]
        .map(|(name, dir)| (name, home.join(dir)));
        std::iter::once(("profile", home)).chain(subs).collect()
    }

    /// Folders whose items start when someone signs in.
    pub fn autostart_folders() -> Vec<PathBuf> {
        let home = home().filter(|h| h.is_absolute());
        if cfg!(target_os = "macos") {
            let mut folders: Vec<PathBuf> = home.map(|h| h.join("Library/LaunchAgents")).into_iter().collect();
            folders.extend(["/Library/LaunchAgents", "/Library/LaunchDaemons"].map(PathBuf::from));
            return folders;
        }
        let config = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|c| c.is_absolute());
        let mut folders: Vec<PathBuf> = config.into_iter().chain(home.map(|h| h.join(".config"))).map(|c| c.join("autostart")).collect();
        folders.push(PathBuf::from("/etc/xdg/autostart"));
        folders
    }
}
