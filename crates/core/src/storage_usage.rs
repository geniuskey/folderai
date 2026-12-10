//! Allocated disk space for a selection, without reading file contents.
use crate::{listing::Cloud, paths, platform, progress::Progress, PathKey, Result};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::fs::{self, Metadata};
use std::io;
use std::path::Path;

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Usage {
    logical: u64,
    allocated: u64,
    reclaimable: u64,
    cloud_only: u64,
    skipped: u64,
}

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
struct Identity(u64, u128);

#[cfg(windows)]
fn traits(path: &Path, meta: &Metadata) -> io::Result<Option<(Identity, u64, u32)>> {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows::Win32::{Foundation::HANDLE, Storage::FileSystem::*};
    let file = fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES.0)
        .custom_flags(
            (FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_OPEN_NO_RECALL | FILE_FLAG_BACKUP_SEMANTICS)
                .0,
        )
        .open(paths::io(path))?;
    let handle = HANDLE(file.as_raw_handle());
    let read = |class, target, size| {
        unsafe { GetFileInformationByHandleEx(handle, class, target, size) }
            .map_err(|error| io::Error::from_raw_os_error(error.code().0 & 0xffff))
    };
    let mut tag = FILE_ATTRIBUTE_TAG_INFO::default();
    read(
        FileAttributeTagInfo,
        (&raw mut tag).cast(),
        std::mem::size_of_val(&tag) as u32,
    )?;
    // Junctions, mount points and symbolic links refer elsewhere.
    if tag.ReparseTag & 0x2000_0000 != 0 || meta.is_dir() {
        return Ok(None);
    }
    let mut id = FILE_ID_INFO::default();
    let mut standard = FILE_STANDARD_INFO::default();
    read(
        FileStandardInfo,
        (&raw mut standard).cast(),
        std::mem::size_of_val(&standard) as u32,
    )?;
    let identity = if read(
        FileIdInfo,
        (&raw mut id).cast(),
        std::mem::size_of_val(&id) as u32,
    )
    .is_ok()
    {
        Identity(
            id.VolumeSerialNumber,
            u128::from_le_bytes(id.FileId.Identifier),
        )
    } else {
        let mut basic = BY_HANDLE_FILE_INFORMATION::default();
        unsafe { GetFileInformationByHandle(handle, &mut basic) }
            .map_err(|error| io::Error::from_raw_os_error(error.code().0 & 0xffff))?;
        Identity(
            basic.dwVolumeSerialNumber.into(),
            (u128::from(basic.nFileIndexHigh) << 32) | u128::from(basic.nFileIndexLow),
        )
    };
    Ok(Some((
        identity,
        standard.AllocationSize.max(0) as u64,
        standard.NumberOfLinks,
    )))
}

#[cfg(unix)]
fn traits(_path: &Path, meta: &Metadata) -> io::Result<Option<(Identity, u64, u32)>> {
    use std::os::unix::fs::MetadataExt;
    Ok(meta.is_file().then(|| {
        (
            Identity(meta.dev(), meta.ino().into()),
            meta.blocks() * 512,
            meta.nlink() as u32,
        )
    }))
}

#[cfg(windows)]
pub(crate) fn is_directory_link(path: &Path, meta: &Metadata) -> io::Result<bool> {
    use std::os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    };
    use windows::Win32::{Foundation::HANDLE, Storage::FileSystem::*};
    if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0 {
        return Ok(false);
    }
    let file = fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES.0)
        .custom_flags(
            (FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_OPEN_NO_RECALL | FILE_FLAG_BACKUP_SEMANTICS)
                .0,
        )
        .open(paths::io(path))?;
    let mut tag = FILE_ATTRIBUTE_TAG_INFO::default();
    unsafe {
        GetFileInformationByHandleEx(
            HANDLE(file.as_raw_handle()),
            FileAttributeTagInfo,
            (&raw mut tag).cast(),
            std::mem::size_of_val(&tag) as u32,
        )
    }
    .map_err(|error| io::Error::from_raw_os_error(error.code().0 & 0xffff))?;
    Ok(tag.ReparseTag & 0x2000_0000 != 0)
}

#[cfg(unix)]
pub(crate) fn is_directory_link(_path: &Path, _meta: &Metadata) -> io::Result<bool> {
    Ok(false)
}

pub fn measure(paths: Vec<PathKey>, progress: &Progress) -> Result<Usage> {
    let key = |path: &Path| {
        if cfg!(windows) {
            path.to_string_lossy().to_lowercase()
        } else {
            path.to_string_lossy().into_owned()
        }
    };
    let selected: HashSet<_> = paths.iter().map(|item| key(&item.0)).collect();
    let mut seen_roots = HashSet::new();
    let mut stack: Vec<_> = paths
        .into_iter()
        .map(|item| item.0)
        .filter(|path| {
            seen_roots.insert(key(path))
                && !path
                    .ancestors()
                    .skip(1)
                    .any(|parent| selected.contains(&key(parent)))
        })
        .collect();
    let mut usage = Usage::default();
    let mut files = HashMap::<Identity, (u64, u32, u32)>::new();
    while let Some(path) = stack.pop() {
        progress.check()?;
        let Ok(meta) = fs::symlink_metadata(paths::io(&path)) else {
            usage.skipped += 1;
            continue;
        };
        if meta.is_symlink() {
            continue;
        }
        if platform::needs_recall(&meta) || platform::cloud(&meta, false) == Some(Cloud::Online) {
            usage.logical += meta.len();
            usage.cloud_only += meta.len();
            usage.skipped += u64::from(meta.is_dir());
            continue;
        }
        if meta.is_dir() {
            match is_directory_link(&path, &meta) {
                Ok(true) => continue,
                Err(_) => {
                    usage.skipped += 1;
                    continue;
                }
                Ok(false) => {}
            }
            match fs::read_dir(paths::io(&path)) {
                Ok(entries) => {
                    for entry in entries {
                        progress.check()?;
                        match entry {
                            Ok(entry) => stack.push(path.join(entry.file_name())),
                            Err(_) => usage.skipped += 1,
                        }
                    }
                }
                Err(_) => usage.skipped += 1,
            }
        } else if meta.is_file() {
            usage.logical += meta.len();
            match traits(&path, &meta) {
                Ok(Some((_, bytes, 1))) => {
                    usage.allocated += bytes;
                    usage.reclaimable += bytes;
                }
                Ok(Some((id, bytes, links))) => {
                    let selected = files.entry(id).or_insert((bytes, links, 0));
                    selected.2 += 1;
                }
                Ok(None) => {}
                Err(_) => usage.skipped += 1,
            }
        }
    }
    for (bytes, links, selected) in files.into_values() {
        usage.allocated += bytes;
        if selected == links {
            usage.reclaimable += bytes;
        }
    }
    Ok(usage)
}
