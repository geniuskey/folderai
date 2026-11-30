//! Operating system calls. Windows is the product target; the other branch
//! exists so the app can be developed elsewhere.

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
}

pub use imp::*;

#[cfg(windows)]
mod imp {
    use super::*;
    use std::cell::RefCell;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::os::windows::fs::MetadataExt;
    use windows::core::{implement, ComObject, Ref, HRESULT, PCWSTR};
    use windows::Win32::Foundation::{ERROR_NOT_SAME_DEVICE, E_ABORT};
    use windows::Win32::Globalization::GetUserDefaultUILanguage;
    use windows::Win32::Storage::FileSystem::*;
    use windows::Win32::System::Com::*;
    use windows::Win32::UI::Shell::*;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    const ATTR_HIDDEN: u32 = 0x2;
    const ATTR_RECALL_ON_OPEN: u32 = 0x0004_0000;
    const ATTR_RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;

    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain([0]).collect()
    }

    fn os_error(e: &windows::core::Error) -> std::io::Error {
        // HRESULT_FROM_WIN32 keeps the Win32 code in the low 16 bits.
        let hr = e.code().0 as u32;
        std::io::Error::from_raw_os_error(if hr >> 16 == 0x8007 { (hr & 0xffff) as i32 } else { hr as i32 })
    }

    pub fn is_hidden(_name: &std::ffi::OsStr, meta: &std::fs::Metadata) -> bool {
        meta.file_attributes() & ATTR_HIDDEN != 0
    }

    /// Opening or listing such an item makes a sync provider fetch it.
    pub fn needs_recall(meta: &std::fs::Metadata) -> bool {
        meta.file_attributes() & (ATTR_RECALL_ON_OPEN | ATTR_RECALL_ON_DATA_ACCESS) != 0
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

    /// The shell drops trailing dots and spaces, so `a.` would act on `a`.
    fn check_shell_name(path: &Path, code: Code) -> Result<()> {
        let altered = path.components().any(|c| {
            matches!(c, std::path::Component::Normal(n)
                if matches!(n.encode_wide().last(), Some(0x2e | 0x20)))
        });
        if altered { Err(Error::new(code, path.display().to_string())) } else { Ok(()) }
    }

    /// Runs shell work on its own thread: the shell wants an STA, while the
    /// app's worker threads are shared and uninitialized.
    fn on_sta<T: Send>(f: impl FnOnce() -> Result<T> + Send) -> Result<T> {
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
            } else if created.is_some() {
                // The new item is the entry inside the Recycle Bin.
                out.recycled = true;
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

    /// Moves one item to the Recycle Bin, or fails leaving it in place.
    pub fn recycle(path: &Path) -> Result<()> {
        check_shell_name(path, Code::RecycleUnavailable)?;
        let shown = path.display().to_string();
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
                let out = sink.0.borrow();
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
                Ok(())
            }
        })
    }

    pub fn open_default(path: &Path) -> Result<()> {
        check_shell_name(path, Code::OpenFailed)?;
        let shown = path.display().to_string();
        let (file, dir) = (wide(path), wide(path.parent().unwrap_or(path)));
        on_sta(move || {
            let code = unsafe {
                ShellExecuteW(
                    None,
                    windows::core::w!("open"),
                    PCWSTR(file.as_ptr()),
                    PCWSTR::null(),
                    PCWSTR(dir.as_ptr()),
                    SW_SHOWNORMAL,
                )
            };
            // Values above 32 mean success.
            match code.0 as usize {
                n if n > 32 => Ok(()),
                n => Err(Error::new(Code::OpenFailed, format!("{shown} ({n})"))),
            }
        })
    }

    pub fn drives() -> Vec<Drive> {
        const FIXED_OR_REMOVABLE: [u32; 2] = [3, 2];
        let mask = unsafe { GetLogicalDrives() };
        (0..26u8)
            .filter(|i| mask >> i & 1 == 1)
            .map(|i| {
                let root = format!("{}:\\", (b'A' + i) as char);
                let w = wide(Path::new(&root));
                let p = PCWSTR(w.as_ptr());
                let mut drive = Drive {
                    path: crate::PathKey(root.into()),
                    label: String::new(),
                    total: None,
                    free: None,
                };
                // Asking a disconnected network drive for its size can hang.
                if FIXED_OR_REMOVABLE.contains(&unsafe { GetDriveTypeW(p) }) {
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

    fn known(id: &windows::core::GUID) -> Option<PathBuf> {
        unsafe {
            let raw = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
            let path = std::ffi::OsString::from_wide(raw.as_wide());
            CoTaskMemFree(Some(raw.0 as *const _));
            Some(path.into())
        }
    }

    pub fn home() -> Option<PathBuf> {
        known(&FOLDERID_Profile)
    }

    /// Asks the shell, since OneDrive often relocates these.
    pub fn known_folders() -> Vec<PathBuf> {
        [FOLDERID_Profile, FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads]
            .iter()
            .filter_map(known)
            .collect()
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

    pub fn needs_recall(_meta: &std::fs::Metadata) -> bool {
        false
    }

    pub fn is_korean_system() -> Option<bool> {
        None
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

    pub fn is_cross_device(e: &std::io::Error) -> bool {
        e.raw_os_error() == Some(libc::EXDEV)
    }

    pub fn same_volume(a: &Path, b: &Path) -> bool {
        match (a.symlink_metadata(), b.metadata()) {
            (Ok(a), Ok(b)) => a.dev() == b.dev(),
            _ => false,
        }
    }

    pub fn recycle(path: &Path) -> Result<()> {
        trash::delete(path).map_err(|e| Error::new(Code::RecycleUnavailable, e.to_string()))
    }

    pub fn open_default(path: &Path) -> Result<()> {
        let tool = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
        match std::process::Command::new(tool).arg(path).status() {
            Ok(s) if s.success() => Ok(()),
            _ => Err(Error::new(Code::OpenFailed, path.display().to_string())),
        }
    }

    pub fn drives() -> Vec<Drive> {
        vec![Drive { path: crate::PathKey("/".into()), label: String::new(), total: None, free: None }]
    }

    pub fn home() -> Option<PathBuf> {
        std::env::var_os("HOME").map(PathBuf::from)
    }

    pub fn known_folders() -> Vec<PathBuf> {
        let Some(home) = home() else { return vec![] };
        let subs = ["Desktop", "Documents", "Downloads"].map(|s| home.join(s));
        std::iter::once(home).chain(subs).filter(|p| p.is_dir()).collect()
    }
}
