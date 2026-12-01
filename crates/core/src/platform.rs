//! Operating system calls. Windows is the product target; the other branch
//! exists so the app can be developed elsewhere.

use crate::icon::{Icon, Pixels};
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

/// The system accent color as `#rrggbb`, in the shades used on each theme.
#[derive(Clone, Debug, Serialize)]
pub struct Accent {
    pub light: String,
    pub dark: String,
}

pub use imp::*;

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
    use windows::core::{implement, ComObject, Interface, Ref, HRESULT, PCWSTR, PWSTR};
    use windows::Win32::Foundation::{ERROR_NOT_SAME_DEVICE, E_ABORT, HANDLE, SIZE};
    use windows::Win32::Globalization::{
        GetUserDefaultUILanguage, MultiByteToWideChar, CP_ACP, MB_ERR_INVALID_CHARS,
    };
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::Storage::FileSystem::*;
    use windows::Win32::System::Com::*;
    use windows::Win32::UI::Shell::*;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateIconFromResourceEx, DestroyIcon, GetIconInfo, ICONINFO, LR_DEFAULTCOLOR, SW_SHOWNORMAL,
    };
    use windows::UI::ViewManagement::{UIColorType, UISettings};

    const ATTR_READONLY: u32 = 0x1;
    const ATTR_HIDDEN: u32 = 0x2;
    const ATTR_SYSTEM: u32 = 0x4;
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
        recalls(meta.file_attributes())
    }

    fn recalls(attributes: u32) -> bool {
        attributes & (ATTR_RECALL_ON_OPEN | ATTR_RECALL_ON_DATA_ACCESS) != 0
    }

    /// The shell reads desktop.ini only in folders marked this way.
    pub fn may_be_customized(meta: &std::fs::Metadata) -> bool {
        customizable(meta.file_attributes())
    }

    fn customizable(attributes: u32) -> bool {
        attributes & (ATTR_READONLY | ATTR_SYSTEM) != 0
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

    /// Even when pretending, the shell opens files of types such as exe to look
    /// for an icon inside. On an unused drive that fails without any I/O. High
    /// letters are avoided: they may be disconnected network drives.
    fn unreachable_path() -> Option<String> {
        let mask = unsafe { GetLogicalDrives() };
        let free = (0..26u8).find(|i| mask >> i & 1 == 0)?;
        Some(format!(r"{}:\icon", (b'A' + free) as char))
    }

    /// Attributes of an existing item that can be reached without a network
    /// or a download. Goes down from the drive, so that each step is known to
    /// be no link before Windows passes through it.
    fn local_attributes(path: &Path) -> Option<u32> {
        // Cloud placeholders are reparse points too, but not links.
        const CLOUD_TAG: u32 = 0x9000_001a;
        const CLOUD_MASK: u32 = 0xffff_0fff;
        let path = source::local_path(path.to_str()?)?;
        let drive: Vec<u16> = path.to_str()?[..2].encode_utf16().chain([0]).collect();
        let mut target = [0u16; 1024];
        unsafe { QueryDosDeviceW(PCWSTR(drive.as_ptr()), Some(&mut target)) };
        let len = target.iter().position(|c| *c == 0)?;
        if !source::is_local_device(&String::from_utf16_lossy(&target[..len])) {
            return None;
        }
        let mut steps: Vec<&Path> = path.ancestors().collect();
        steps.reverse();
        let mut attributes = 0;
        for step in steps {
            let item = OpenOptions::new()
                .access_mode(0)
                .custom_flags((FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT).0)
                .open(crate::paths::io(step))
                .ok()?;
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

    pub fn is_local(path: &Path) -> bool {
        local_attributes(path).is_some()
    }

    fn open_local(path: &Path) -> Option<File> {
        let file = local_attributes(path)? & FILE_ATTRIBUTE_DIRECTORY.0 == 0;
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

    /// The icon of a real item. Its path never reaches the shell, which would
    /// follow whatever the item refers to. See `icon_source`.
    fn item_icon(path: &Path, size: u32) -> Option<Pixels> {
        let attributes = local_attributes(path)?;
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

    /// The shell shows a drive with the icon named in these files, if any.
    fn is_plain_local_drive(root: &Path) -> bool {
        let missing = |name: &str| {
            let found = std::fs::symlink_metadata(crate::paths::io(&root.join(name)));
            found.is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        };
        is_local(root) && missing("autorun.inf") && missing("desktop.ini")
    }

    pub fn icon(icon: &Icon, size: u32) -> Option<Pixels> {
        let (path, attributes) = match icon {
            Icon::File(ext) => (format!("{}.{ext}", unreachable_path()?).into(), Some(FILE_ATTRIBUTE_NORMAL)),
            Icon::Folder => (unreachable_path()?.into(), Some(FILE_ATTRIBUTE_DIRECTORY)),
            Icon::Pc => ("::{20D04FE0-3AEA-1069-A2D8-08002B30309D}".into(), None),
            Icon::Path(key) if key.0.parent().is_some() => return item_icon(&key.0, size),
            Icon::Path(key) if is_plain_local_drive(&key.0) => (key.0.clone().into_os_string(), None),
            Icon::Path(_) => return None,
        };
        let path = wide(Path::new(&path));
        on_sta(move || {
            let shell = |e: windows::core::Error| Error::new(Code::Io, e.to_string());
            let size = SIZE { cx: size as i32, cy: size as i32 };
            unsafe {
                let ctx = attributes.map(pretend).transpose().map_err(shell)?;
                let item: IShellItemImageFactory =
                    SHCreateItemFromParsingName(PCWSTR(path.as_ptr()), ctx.as_ref()).map_err(shell)?;
                // Without ICONONLY, making a thumbnail would read the file.
                let bitmap = item.GetImage(size, SIIGBF_ICONONLY).map_err(shell)?;
                let pixels = read_bitmap(bitmap);
                let _ = DeleteObject(bitmap.into());
                let mut pixels = pixels.ok_or_else(|| Error::from(Code::Io))?;
                pixels.fill_missing_alpha();
                Ok(pixels)
            }
        })
        .ok()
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
        unsafe {
            let raw = SHGetKnownFolderPath(id, flags, None).ok()?;
            let path = std::ffi::OsString::from_wide(raw.as_wide());
            CoTaskMemFree(Some(raw.0 as *const _));
            Some(path.into())
        }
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

    pub fn is_local(_path: &Path) -> bool {
        false
    }

    pub fn may_be_customized(_meta: &std::fs::Metadata) -> bool {
        false
    }

    pub fn type_name(_ext: &str) -> Option<String> {
        None
    }

    pub fn accent() -> Option<Accent> {
        None
    }

    pub fn icon(_icon: &Icon, _size: u32) -> Option<Pixels> {
        None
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

    pub fn create_shortcut(target: &Path, link: &Path) -> Result<()> {
        Ok(std::os::unix::fs::symlink(target, link)?)
    }

    pub fn drives() -> Vec<Drive> {
        vec![Drive { path: crate::PathKey("/".into()), label: String::new(), total: None, free: None }]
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
}
