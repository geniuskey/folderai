//! Files that another program offers as contents instead of paths, such as
//! mail attachments or items inside a ZIP file. They are saved to a private
//! folder first, and `ops` then copies them from there like any other files.

use crate::ops::Failure;
#[cfg(windows)]
use crate::Error;
use crate::{lock, paths, platform, Code, PathKey, Result};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, PoisonError};

#[cfg_attr(not(windows), allow(unused_imports))]
pub use imp::*;

const PREFIX: &str = "folderai-drop-";

/// Saved files. Their folder is deleted with the last reference.
#[derive(Debug, Default)]
pub struct Staging {
    /// A source may supply ordinary paths only after the drop. Those need
    /// neither a temporary folder nor cleanup.
    folder: Option<Temporary>,
    pub files: Vec<PathKey>,
    /// What could not be saved. None of it is among `files`.
    pub failures: Vec<Failure>,
}

impl Staging {
    pub(crate) fn contains(&self, path: &Path) -> bool {
        self.folder.as_ref().is_some_and(|dir| paths::is_within(path, &dir.path))
    }
}

#[derive(Debug)]
struct Temporary {
    path: PathBuf,
    /// Keeps the folder from being deleted or replaced while it is in use.
    held: Option<File>,
}

impl Drop for Temporary {
    fn drop(&mut self) {
        drop(self.held.take());
        // This does not follow links. `sweep` gets what cannot be deleted now.
        let _ = fs::remove_dir_all(paths::io(&self.path));
    }
}

#[derive(Debug, Default)]
enum State {
    #[default]
    Arriving,
    Arrived(Result<Arc<Staging>>),
    Released,
}

/// The contents of one drop, which may still be arriving.
#[derive(Debug, Default)]
pub struct Batch {
    state: Mutex<State>,
    changed: Condvar,
}

impl Batch {
    /// Once released, it stays released.
    fn set(&self, new: State) {
        let mut state = lock(&self.state);
        let old = if matches!(*state, State::Released) { new } else { std::mem::replace(&mut *state, new) };
        drop(state);
        self.changed.notify_all();
        // This may delete files, so nothing is locked here.
        drop(old);
    }

    fn arrived(&self, result: Result<Staging>) {
        self.set(State::Arrived(result.map(Arc::new)));
    }

    /// Stops saving, and stops anyone waiting for it.
    pub fn release(&self) {
        self.set(State::Released);
    }

    fn released(&self) -> bool {
        matches!(*lock(&self.state), State::Released)
    }

    /// `None` if the batch is released.
    pub fn wait(&self) -> Option<Result<Arc<Staging>>> {
        let arriving = |state: &mut State| matches!(state, State::Arriving);
        let state = self.changed.wait_while(lock(&self.state), arriving).unwrap_or_else(PoisonError::into_inner);
        match &*state {
            State::Arrived(result) => Some(result.clone()),
            _ => None,
        }
    }

    pub fn staging(&self) -> Option<Arc<Staging>> {
        match &*lock(&self.state) {
            State::Arrived(Ok(staging)) => Some(Arc::clone(staging)),
            _ => None,
        }
    }
}

/// Splits the name another program gave a file, which may be in subfolders.
/// Invalid names are not corrected, since two could become the same.
fn split(name: &str) -> Result<Vec<&str>> {
    let parts: Vec<&str> = name.split(['\\', '/']).collect();
    parts.iter().try_for_each(|part| paths::validate_name(part))?;
    Ok(parts)
}

/// Creates the folders that are missing, and never goes through a link.
fn create_dirs(root: &Path, parts: &[&str]) -> Result<PathBuf> {
    let mut dir = root.to_path_buf();
    for part in parts {
        dir.push(part);
        if let Err(e) = fs::create_dir(paths::io(&dir)) {
            if !fs::symlink_metadata(paths::io(&dir)).is_ok_and(|m| m.is_dir()) {
                return Err(e.into());
            }
        }
    }
    Ok(dir)
}

/// Moves a complete file to its place, with a number if the name is taken.
fn place(from: &Path, root: &Path, parts: &[&str]) -> Result<()> {
    let (name, dirs) = parts.split_last().ok_or(Code::InvalidName)?;
    let target = create_dirs(root, dirs)?.join(name);
    let (stem, ext) = match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem, format!(".{ext}")),
        _ => (*name, String::new()),
    };
    let numbered = (2..10_000).map(|n| target.with_file_name(format!("{stem} ({n}){ext}")));
    for to in std::iter::once(target.clone()).chain(numbered) {
        match platform::rename_noreplace(&paths::io(from), &paths::io(&to)) {
            Err(_) if fs::symlink_metadata(paths::io(&to)).is_ok() => {}
            result => return Ok(result?),
        }
    }
    Err(Code::AlreadyExists.into())
}

/// Deletes what earlier runs left in the folder for temporary files.
pub fn sweep(temp: &Path) {
    let Ok(entries) = fs::read_dir(paths::io(temp)) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let id = name.to_str().and_then(|name| name.strip_prefix(PREFIX));
        if id.is_some_and(|id| id.len() == 32 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))) {
            remove_abandoned(&entry.path());
        }
    }
}

#[cfg(windows)]
mod imp {
    use super::*;
    use crate::transfer::{dragged_files, failed, format, named};
    use std::io::Write;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::OpenOptionsExt;
    use std::panic::{catch_unwind, AssertUnwindSafe};
    use std::time::{Duration, SystemTime};
    use windows::core::{w, AgileReference, Interface, GUID, HRESULT, PCWSTR};
    use windows::Win32::Foundation::{LocalFree, E_FAIL, E_NOTIMPL, FILETIME, HGLOBAL, HLOCAL, S_OK};
    use windows::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
    use windows::Win32::Storage::FileSystem::*;
    use windows::Win32::System::Com::StructuredStorage::*;
    use windows::Win32::System::Com::*;
    use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
    use windows::Win32::System::Ole::{ReleaseStgMedium, DROPEFFECT_COPY, DROPEFFECT_NONE};
    use windows::Win32::UI::Shell::*;

    /// Windows' numbers for where a file comes from.
    const INTERNET: u32 = 3;
    const RESTRICTED: u32 = 4;

    fn open_folder(path: &Path, access: FILE_ACCESS_RIGHTS, share: FILE_SHARE_MODE) -> std::io::Result<File> {
        File::options()
            .access_mode(access.0)
            .share_mode(share.0)
            .custom_flags((FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT).0)
            .open(paths::io(path))
    }

    impl Temporary {
        fn create() -> Result<Self> {
            let id = GUID::new().map_err(failed)?.to_u128();
            let path = std::env::temp_dir().join(format!("{PREFIX}{id:032x}"));
            let wide: Vec<u16> = paths::io(&path).as_os_str().encode_wide().chain([0]).collect();
            unsafe {
                // Only for its owner and the system, wherever %TEMP% is.
                let mut access = PSECURITY_DESCRIPTOR::default();
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    w!("D:P(A;OICI;FA;;;OW)(A;OICI;FA;;;SY)"),
                    SDDL_REVISION_1,
                    &mut access,
                    None,
                )
                .map_err(failed)?;
                let security = SECURITY_ATTRIBUTES {
                    nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                    lpSecurityDescriptor: access.0,
                    ..Default::default()
                };
                let created = CreateDirectoryW(PCWSTR(wide.as_ptr()), Some(&security));
                LocalFree(Some(HLOCAL(access.0)));
                created.map_err(failed)?;
            }
            let mut staging = Self { path, held: None };
            let share = FILE_SHARE_READ | FILE_SHARE_WRITE;
            staging.held = Some(open_folder(&staging.path, FILE_LIST_DIRECTORY, share)?);
            fs::create_dir(paths::io(&staging.root()))?;
            Ok(staging)
        }

        /// Holds only complete files. Unfinished ones are beside it.
        fn root(&self) -> PathBuf {
            self.path.join("files")
        }
    }

    pub(super) fn remove_abandoned(path: &Path) {
        // Fails if a running app holds the folder. Until this is closed again,
        // no app can start to hold it either.
        let share = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
        let Ok(folder) = open_folder(path, DELETE | FILE_READ_ATTRIBUTES, share) else { return };
        if folder.metadata().is_ok_and(|m| m.is_dir()) {
            let _ = fs::remove_dir_all(path);
        }
    }

    struct Medium(STGMEDIUM);

    impl Drop for Medium {
        fn drop(&mut self) {
            unsafe { ReleaseStgMedium(&mut self.0) };
        }
    }

    fn get(data: &IDataObject, format: &FORMATETC) -> Result<Medium> {
        unsafe { data.GetData(format) }.map(Medium).map_err(failed)
    }

    /// Runs `f` with the contents of shared memory.
    unsafe fn read<T>(memory: HGLOBAL, f: impl FnOnce(&[u8]) -> T) -> Result<T> {
        let from = GlobalLock(memory).cast::<u8>();
        if from.is_null() {
            return Err(failed(windows::core::Error::from_thread()));
        }
        let result = f(std::slice::from_raw_parts(from, GlobalSize(memory)));
        let _ = GlobalUnlock(memory);
        Ok(result)
    }

    fn read_format(data: &IDataObject, name: PCWSTR) -> Result<Vec<u8>> {
        let medium = get(data, &format(named(name)))?;
        if medium.0.tymed != TYMED_HGLOBAL.0 as u32 {
            return Err(Code::Io.into());
        }
        unsafe { read(medium.0.u.hGlobal, <[u8]>::to_vec) }
    }

    /// Whether there are contents to save. Does not ask for any of them.
    pub fn offered(data: &IDataObject) -> bool {
        offers(data, &[named(CFSTR_FILEDESCRIPTORW), named(CFSTR_FILECONTENTS)])
    }

    /// Whether the source lists all these formats. Does not ask for any data.
    pub fn offers(data: &IDataObject, wanted: &[u16]) -> bool {
        let mut missing = wanted.to_vec();
        unsafe {
            let Ok(formats) = data.EnumFormatEtc(DATADIR_GET.0 as u32) else { return false };
            let mut next = [FORMATETC::default()];
            while !missing.is_empty() && formats.Next(&mut next, None) == S_OK {
                missing.retain(|id| *id != next[0].cfFormat);
                CoTaskMemFree(Some(next[0].ptd.cast_const().cast()));
            }
        }
        missing.is_empty()
    }

    fn descriptors(data: &IDataObject) -> Result<Vec<FILEDESCRIPTORW>> {
        let bytes = read_format(data, CFSTR_FILEDESCRIPTORW)?;
        let (count, rest) = bytes.split_first_chunk().ok_or(Code::Io)?;
        let count = u32::from_ne_bytes(*count) as usize;
        let (items, _) = rest.as_chunks::<{ size_of::<FILEDESCRIPTORW>() }>();
        if items.len() < count {
            return Err(Error::new(Code::Io, "the list of files is cut short"));
        }
        // Any bytes are valid, and they need no alignment.
        Ok(items[..count].iter().map(|item| unsafe { item.as_ptr().cast::<FILEDESCRIPTORW>().read_unaligned() }).collect())
    }

    /// Where the files come from, which Windows remembers to warn before
    /// opening them. The source should know. If it does not say, it could
    /// still be a mail program or a browser.
    fn zone(data: &IDataObject) -> u32 {
        let value = |name| read_format(data, name).ok()?.first_chunk().map(|bytes| u32::from_ne_bytes(*bytes));
        let zone = value(CFSTR_ZONEIDENTIFIER).filter(|zone| *zone <= RESTRICTED).unwrap_or(INTERNET);
        if value(CFSTR_UNTRUSTEDDRAGDROP).is_some() { zone.max(INTERNET) } else { zone }
    }

    /// Saves everything to a new folder.
    fn save(data: &IDataObject, batch: &Batch) -> Result<Staging> {
        let (zone, items) = (zone(data), descriptors(data)?);
        let mut staging = Staging::default();
        let folder = staging.folder.insert(Temporary::create()?);
        let root = folder.root();
        for (index, item) in items.iter().enumerate() {
            if batch.released() {
                break;
            }
            let part = folder.path.join(index.to_string());
            let name = item.cFileName;
            let name = &name[..name.iter().position(|c| *c == 0).unwrap_or(name.len())];
            let saved = String::from_utf16(name).map_err(|_| Code::InvalidName.into()).and_then(|name| {
                if item.dwFlags & FD_ATTRIBUTES.0 as u32 != 0
                    && item.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0
                {
                    return create_dirs(&root, &split(name.strip_suffix(['\\', '/']).unwrap_or(&name))?).map(drop);
                }
                let parts = split(&name)?;
                write(data, index, item, &part, batch)?;
                finish(item, zone, &part)?;
                place(&part, &root, &parts)
            });
            if let Err(error) = saved {
                let _ = fs::remove_file(paths::io(&part));
                staging.failures.push(Failure { path: String::from_utf16_lossy(name), error });
            }
        }
        for entry in fs::read_dir(paths::io(&root))? {
            staging.files.push(PathKey(root.join(entry?.file_name())));
        }
        if !staging.files.is_empty() {
            return Ok(staging);
        }
        Err(match staging.failures.first() {
            Some(Failure { path, error }) => Error::new(error.code, format!("{path}: {}", error.detail)),
            None => Code::NotFound.into(),
        })
    }

    /// Writes one file's contents to `part`, which must not exist yet.
    fn write(data: &IDataObject, index: usize, item: &FILEDESCRIPTORW, part: &Path, batch: &Batch) -> Result<()> {
        let wanted = FORMATETC {
            lindex: i32::try_from(index).map_err(|_| Code::Io)?,
            tymed: (TYMED_ISTREAM.0 | TYMED_HGLOBAL.0 | TYMED_ISTORAGE.0) as u32,
            ..format(named(CFSTR_FILECONTENTS))
        };
        let medium = get(data, &wanted)?;
        let create = || File::create_new(paths::io(part));
        let missing = || Error::new(Code::Io, "there are no contents");
        unsafe {
            match TYMED(medium.0.tymed as i32) {
                TYMED_ISTREAM => {
                    let stream = (*medium.0.u.pstm).as_ref().ok_or_else(missing)?;
                    copy_stream(stream, &mut create()?, batch)
                }
                TYMED_HGLOBAL => {
                    let size = u64::from(item.nFileSizeHigh) << 32 | u64::from(item.nFileSizeLow);
                    let size = (item.dwFlags & FD_FILESIZE.0 as u32 != 0).then_some(size);
                    if size == Some(0) {
                        // Empty memory cannot be read.
                        create()?;
                        return Ok(());
                    }
                    read(medium.0.u.hGlobal, |bytes| {
                        // The memory can be larger than the file.
                        let size = size.and_then(|size| usize::try_from(size).ok());
                        create()?.write_all(size.and_then(|size| bytes.get(..size)).unwrap_or(bytes))
                    })??;
                    Ok(())
                }
                TYMED_ISTORAGE => {
                    let storage = (*medium.0.u.pstg).as_ref().ok_or_else(missing)?;
                    copy_storage(storage, part).map_err(failed)
                }
                _ => Err(missing()),
            }
        }
    }

    unsafe fn copy_stream(from: &IStream, to: &mut File, batch: &Batch) -> Result<()> {
        // Some sources leave it at the end. Others cannot seek and need not.
        let _ = from.Seek(0, STREAM_SEEK_SET, None);
        let mut buf = vec![0u8; 256 * 1024];
        while !batch.released() {
            let mut len = 0;
            from.Read(buf.as_mut_ptr().cast(), buf.len() as u32, Some(&mut len)).ok().map_err(failed)?;
            if len == 0 {
                return Ok(());
            }
            to.write_all(buf.get(..len as usize).ok_or(Code::Io)?)?;
        }
        Err(Code::Expired.into())
    }

    /// Outlook offers messages like this. They become .msg files.
    unsafe fn copy_storage(from: &IStorage, to: &Path) -> windows::core::Result<()> {
        let to: Vec<u16> = paths::io(to).as_os_str().encode_wide().chain([0]).collect();
        let mut storage = None::<IStorage>;
        // Without STGM_CREATE, this never replaces a file.
        StgCreateStorageEx(
            PCWSTR(to.as_ptr()),
            STGM_READWRITE | STGM_SHARE_EXCLUSIVE,
            STGFMT_DOCFILE,
            0,
            None,
            None,
            &IStorage::IID,
            (&raw mut storage).cast(),
        )?;
        let storage = storage.ok_or(E_FAIL)?;
        from.CopyTo(None, None, &storage)?;
        storage.Commit(STGC_DEFAULT.0 as u32)
    }

    /// Sets what comes with a file besides its contents.
    fn finish(item: &FILEDESCRIPTORW, zone: u32, part: &Path) -> Result<()> {
        if zone >= INTERNET {
            let mut stream = paths::io(part).into_os_string();
            stream.push(":Zone.Identifier");
            fs::write(stream, format!("[ZoneTransfer]\r\nZoneId={zone}\r\n"))?;
        }
        if item.dwFlags & FD_WRITESTIME.0 as u32 != 0 {
            if let Some(time) = system_time(item.ftLastWriteTime) {
                // Not worth losing the file for.
                let _ = File::options().write(true).open(paths::io(part))?.set_modified(time);
            }
        }
        Ok(())
    }

    fn system_time(time: FILETIME) -> Option<SystemTime> {
        let ticks = u64::from(time.dwHighDateTime) << 32 | u64::from(time.dwLowDateTime);
        let ticks = ticks.checked_sub(116_444_736_000_000_000)?;
        SystemTime::UNIX_EPOCH.checked_add(Duration::new(ticks / 10_000_000, (ticks % 10_000_000) as u32 * 100))
    }

    /// Takes the files that a source names now that they are dropped. It may
    /// delete those it only made for this as soon as the drop has ended, so
    /// they are copied before that. Others stay where they are.
    fn save_files(files: Vec<PathBuf>, batch: &Batch, since: SystemTime) -> Result<Staging> {
        if files.is_empty() {
            return Err(Code::NotFound.into());
        }
        let mut staging = Staging::default();
        let temp = fs::canonicalize(std::env::temp_dir())?;
        for file in files {
            if batch.released() {
                break;
            }
            if !passing(&file, &temp, since) {
                staging.files.push(PathKey(file));
                continue;
            }
            let Some(name) = file.file_name() else { continue };
            let folder = match &staging.folder {
                Some(folder) => folder,
                None => staging.folder.insert(Temporary::create()?),
            };
            // Two directories in an archive may each supply a file of the
            // same name. Never copy the second over the first.
            let to = folder.root().join(name);
            let to = if fs::symlink_metadata(paths::io(&to)).is_ok() { crate::ops::free_name(&to)? } else { to };
            keep(&file, &to, batch, &mut staging.failures);
            if fs::symlink_metadata(paths::io(&to)).is_ok() {
                staging.files.push(PathKey(to));
            }
        }
        if !staging.files.is_empty() {
            return Ok(staging);
        }
        Err(match staging.failures.first() {
            Some(Failure { path, error }) => Error::new(error.code, format!("{path}: {}", error.detail)),
            None => Code::NotFound.into(),
        })
    }

    /// Whether a file was probably only made for this drop: it is among the
    /// temporary files, or is newer than the drag.
    fn passing(file: &Path, temp: &Path, since: SystemTime) -> bool {
        let Ok(real) = fs::canonicalize(paths::io(file)) else { return true };
        // A copy of the temporary root (or one of its ancestors) would
        // contain its own staging folder and recurse into itself.
        if paths::is_within(temp, &real) {
            return false;
        }
        let new = |path: &Path| fs::metadata(path).and_then(|m| m.created()).is_ok_and(|time| time >= since);
        paths::is_within(&real, temp) || new(&real) || real.parent().is_some_and(new)
    }

    #[test]
    fn never_stage_a_parent_of_the_staging_folder() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("temp");
        fs::create_dir(&dir).unwrap();
        let temp = fs::canonicalize(&dir).unwrap();
        let file = dir.join("new.txt");
        fs::write(&file, "hello").unwrap();
        assert!(!passing(root.path(), &temp, SystemTime::UNIX_EPOCH));
        assert!(!passing(&dir, &temp, SystemTime::UNIX_EPOCH));
        assert!(passing(&file, &temp, SystemTime::UNIX_EPOCH));
    }

    /// Copies a file or folder, and notes what cannot be copied. Links are not
    /// followed.
    fn keep(from: &Path, to: &Path, batch: &Batch, failures: &mut Vec<Failure>) {
        if batch.released() {
            return;
        }
        let mut copy = || -> Result<()> {
            let kind = fs::symlink_metadata(paths::io(from))?.file_type();
            if kind.is_symlink() {
                return Err(Error::new(Code::Io, "links are not copied"));
            }
            if !kind.is_dir() {
                if let Err(e) = fs::copy(paths::io(from), paths::io(to)) {
                    let _ = fs::remove_file(paths::io(to));
                    return Err(e.into());
                }
                return Ok(());
            }
            fs::create_dir(paths::io(to))?;
            for entry in fs::read_dir(paths::io(from))? {
                let name = entry?.file_name();
                keep(&from.join(&name), &to.join(&name), batch, failures);
            }
            Ok(())
        };
        if let Err(error) = copy() {
            failures.push(Failure { path: from.to_string_lossy().into_owned(), error });
        }
    }

    /// Like `receive`, for files that are only named once they are dropped.
    /// `since` is when the drag arrived.
    pub fn receive_files(data: &IDataObject, batch: &Arc<Batch>, since: SystemTime) -> bool {
        let files = dragged_files(data);
        if files.is_empty() && offered(data) {
            return receive(data, batch);
        }
        deliver(batch, || save_files(files, batch, since))
    }

    fn save_into(data: &IDataObject, batch: &Batch) -> bool {
        deliver(batch, || save(data, batch))
    }

    fn deliver(batch: &Batch, save: impl FnOnce() -> Result<Staging>) -> bool {
        let result = catch_unwind(AssertUnwindSafe(save));
        let result = result.unwrap_or_else(|_| Err(Error::new(Code::Io, "saving stopped")));
        let saved = result.is_ok() && !batch.released();
        batch.arrived(result);
        saved
    }

    /// Saves what was dropped, and returns false if nothing was saved. If the
    /// source allows it, this goes on after the drop, so that neither window
    /// freezes. Otherwise the contents are gone once the drop has ended.
    pub fn receive(data: &IDataObject, batch: &Arc<Batch>) -> bool {
        receive_later(data, batch).is_ok() || save_into(data, batch)
    }

    fn receive_later(data: &IDataObject, batch: &Arc<Batch>) -> windows::core::Result<()> {
        unsafe {
            let source: IDataObjectAsyncCapability = data.cast()?;
            if !source.GetAsyncMode()?.as_bool() {
                return Err(E_NOTIMPL.into());
            }
            let shared = AgileReference::new(data)?;
            source.StartOperation(None)?;
            let batch = Arc::clone(batch);
            let work = move || {
                // Not an STA, which would have to handle messages.
                let init = CoInitializeEx(None, COINIT_MULTITHREADED);
                match shared.resolve() {
                    Ok(data) => {
                        let saved = save_into(&data, &batch);
                        end(&data, if saved { S_OK } else { E_FAIL });
                    }
                    Err(e) => batch.arrived(Err(failed(e))),
                }
                drop(shared);
                if init.is_ok() {
                    CoUninitialize();
                }
            };
            if std::thread::Builder::new().spawn(work).is_err() {
                end(data, E_FAIL);
                return Err(E_FAIL.into());
            }
            Ok(())
        }
    }

    /// Never reports a move, so the source keeps its files.
    unsafe fn end(data: &IDataObject, result: HRESULT) {
        let effect = if result.is_ok() { DROPEFFECT_COPY } else { DROPEFFECT_NONE };
        if let Ok(source) = data.cast::<IDataObjectAsyncCapability>() {
            let _ = source.EndOperation(result, None, effect.0);
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;

    pub(super) fn remove_abandoned(_path: &Path) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    fn junction(link: &Path, target: &Path) {
        let out = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).args([link, target]).output().unwrap();
        assert!(out.status.success(), "{out:?}");
    }

    #[test]
    fn only_plain_relative_names_are_accepted() {
        assert_eq!(split("메일 📎.eml").unwrap(), ["메일 📎.eml"]);
        assert_eq!(split(r"a\b/c.txt").unwrap(), ["a", "b", "c.txt"]);
        for name in ["", r"\a", "/a", r"\\server\share\a", r"a\\b", r"a\", "..", r"..\a", r"a\..\b", r".\a", "a\0b"] {
            assert!(split(name).is_err(), "{name:?}");
        }
        #[cfg(windows)]
        for name in [r"C:\a", "C:a", "a:stream", r"\\?\C:\a", r"\\.\NUL", "NUL", r"a\con.txt", "COM1", "a.", r"a \b"] {
            assert!(split(name).is_err(), "{name:?}");
        }
    }

    #[test]
    fn nothing_is_replaced_and_links_are_not_followed() {
        let tmp = tempfile::tempdir().unwrap();
        let (root, part) = (tmp.path().join("files"), tmp.path().join("0"));
        fs::create_dir(&root).unwrap();
        for name in ["a.txt", "a (2).txt", "a (3).txt"] {
            fs::write(&part, name).unwrap();
            place(&part, &root, &["a.txt"]).unwrap();
        }
        for name in ["a.txt", "a (2).txt", "a (3).txt"] {
            assert_eq!(fs::read_to_string(root.join(name)).unwrap(), name);
        }
        fs::create_dir(root.join("b.txt")).unwrap();
        fs::write(&part, "b").unwrap();
        place(&part, &root, &["b.txt"]).unwrap();
        assert!(root.join("b.txt").is_dir() && root.join("b (2).txt").is_file());
        assert_eq!(create_dirs(&root, &["a.txt", "b"]).unwrap_err().code, Code::AlreadyExists);

        #[cfg(windows)]
        {
            let outside = tmp.path().join("outside");
            fs::create_dir(&outside).unwrap();
            junction(&root.join("link"), &outside);
            fs::write(&part, "c").unwrap();
            assert!(place(&part, &root, &["link", "c"]).is_err());
            assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
        }
    }

    #[cfg(windows)]
    #[test]
    fn only_abandoned_folders_are_swept() {
        use std::os::windows::fs::OpenOptionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let dir = |id: &str| tmp.path().join(format!("{PREFIX}{id}"));
        let filled = |id: &str| {
            fs::create_dir_all(dir(id).join("files")).unwrap();
            fs::write(dir(id).join("files").join("a"), "a").unwrap();
            dir(id)
        };
        let (abandoned, used) = (filled(&"a".repeat(32)), filled(&"b".repeat(32)));
        let others = [filled("mine"), filled(&"D".repeat(32)), filled(&"g".repeat(32))];
        let link = dir(&"c".repeat(32));
        junction(&link, &others[0]);
        let backup_semantics = 0x0200_0000;
        let held = File::options().read(true).share_mode(3).custom_flags(backup_semantics).open(&used).unwrap();

        sweep(tmp.path());
        assert!(!abandoned.exists());
        assert!(others.iter().chain([&used, &link]).all(|dir| dir.join("files").join("a").exists()));
        drop(held);
        sweep(tmp.path());
        assert!(!used.exists());
    }
}
