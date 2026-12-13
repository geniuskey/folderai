//! Tags and memos on files and folders, kept in a file in the app's data folder.
//!
//! An item is known by its volume serial and file ID. Both stay the same when
//! it is renamed, moved within its volume or recycled, also by other programs,
//! so its tags follow it. The path is the fallback: for volumes without lasting
//! IDs such as FAT, and for files whose ID changed because a saved copy took
//! their place. The app's own moves to other volumes, which give new IDs, are
//! followed through the changes that it records for undo.

use crate::history::{Chain, Change};
use crate::{paths, settings, Code, Error, PathKey, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

/// How long an item that was recycled, or went missing, may still come back.
const RECYCLED_MS: i64 = 30 * 24 * 60 * 60 * 1000;
const MAX_NAME: usize = 40;
pub const MAX_MEMO: usize = 2000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Color {
    Red,
    Orange,
    Yellow,
    Green,
    Blue,
    Purple,
    Gray,
}

const PALETTE: [Color; 7] =
    [Color::Red, Color::Orange, Color::Yellow, Color::Green, Color::Blue, Color::Purple, Color::Gray];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tag {
    pub name: String,
    pub color: Color,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TagCount {
    #[serde(flatten)]
    pub tag: Tag,
    pub count: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FileId {
    volume: u64,
    file: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Item {
    path: PathKey,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    id: Option<FileId>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    memo: Option<String>,
    /// When it was sent to the Recycle Bin, by the app or another program,
    /// or went missing where its ID can't be looked up. It may come back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    recycled: Option<i64>,
}

impl Item {
    fn is_empty(&self) -> bool {
        self.tags.is_empty() && self.memo.is_none()
    }
}

/// What an item has: its tags and its memo.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Marks {
    pub tags: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memo: Option<String>,
}

#[derive(Default, Serialize, Deserialize)]
struct Data {
    tags: Vec<Tag>,
    items: Vec<Item>,
}

enum Step<'a> {
    Added(&'a Path),
    Recycled(&'a Path),
    Moved(&'a Path, &'a Path),
}

pub struct TagStore {
    file: PathBuf,
    data: Data,
    /// The file was there but could not be read, so it is not written over.
    unread: bool,
}

fn same(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// A name that can be searched for as `tag:"name"`.
fn checked(name: &str) -> Result<&str> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > MAX_NAME || name.chars().any(|c| c.is_control() || c == '"') {
        return Err(Error::new(Code::InvalidName, name.to_owned()));
    }
    Ok(name)
}

impl TagStore {
    /// A missing file means no tags, and a damaged one is kept as `.bad`.
    pub fn load(file: &Path) -> Self {
        let data = settings::read_kept(file, &settings::READ_WAITS);
        Self { file: file.to_path_buf(), unread: data.is_none(), data: data.unwrap_or_default() }
    }

    /// Reads the file again if it could not be read before. Until it is,
    /// nothing changes.
    fn ready(&mut self) -> Result<()> {
        if self.unread {
            self.data = settings::read_kept(&self.file, &[]).ok_or(Code::Unread)?;
            self.unread = false;
        }
        Ok(())
    }

    fn save(&self) -> Result<()> {
        if self.unread {
            return Err(Code::Unread.into());
        }
        if let Some(dir) = self.file.parent() {
            fs::create_dir_all(dir)?;
        }
        let tmp = self.file.with_extension("json.tmp");
        let mut f = fs::File::create(&tmp)?;
        f.write_all(&serde_json::to_vec(&self.data).map_err(std::io::Error::from)?)?;
        f.sync_all()?;
        drop(f);
        Ok(fs::rename(tmp, &self.file)?)
    }

    fn tag(&self, name: &str) -> Option<&Tag> {
        self.data.tags.iter().find(|t| same(&t.name, name))
    }

    /// Every tag with the number of items that have it.
    pub fn list(&mut self, now_ms: i64) -> Vec<TagCount> {
        let _ = self.ready();
        self.prune(now_ms);
        let count = |name: &str| self.data.items.iter().filter(|i| i.recycled.is_none() && i.tags.iter().any(|t| same(t, name))).count();
        self.data.tags.iter().map(|tag| TagCount { tag: tag.clone(), count: count(&tag.name) }).collect()
    }

    /// Creates a tag, or changes its color. A new one without a color gets
    /// the first one that no other tag has.
    pub fn define(&mut self, name: &str, color: Option<Color>) -> Result<Tag> {
        self.ready()?;
        let name = checked(name)?;
        let tag = match self.data.tags.iter_mut().find(|t| same(&t.name, name)) {
            Some(tag) => {
                tag.color = color.unwrap_or(tag.color);
                tag.clone()
            }
            None => {
                let used = |c: &Color| self.data.tags.iter().any(|t| t.color == *c);
                let free = PALETTE.into_iter().find(|c| !used(c));
                let color = color.or(free).unwrap_or(PALETTE[self.data.tags.len() % PALETTE.len()]);
                let tag = Tag { name: name.to_owned(), color };
                self.data.tags.push(tag.clone());
                tag
            }
        };
        self.save()?;
        Ok(tag)
    }

    /// Gives a tag a new name. If another tag has that name, the two become
    /// one, with the other's color.
    pub fn rename(&mut self, from: &str, to: &str) -> Result<Tag> {
        self.ready()?;
        let to = checked(to)?;
        let at = self.data.tags.iter().position(|t| same(&t.name, from)).ok_or_else(|| Error::from(Code::NotFound))?;
        let other = self.data.tags.iter().position(|t| same(&t.name, to)).filter(|&i| i != at);
        let old = self.data.tags[at].name.clone();
        let tag = match other {
            Some(i) => {
                self.data.tags.remove(at);
                self.data.tags[if i > at { i - 1 } else { i }].clone()
            }
            None => {
                self.data.tags[at].name = to.to_owned();
                self.data.tags[at].clone()
            }
        };
        // Where it was, once, even on items that had both.
        for item in &mut self.data.items {
            let mut kept = false;
            item.tags.retain_mut(|t| {
                if !same(t, &old) && !same(t, &tag.name) {
                    return true;
                }
                t.clone_from(&tag.name);
                !std::mem::replace(&mut kept, true)
            });
        }
        self.save()?;
        Ok(tag)
    }

    /// Removes a tag from the list and from every item.
    pub fn delete(&mut self, name: &str) -> Result<()> {
        self.ready()?;
        self.data.tags.retain(|t| !same(&t.name, name));
        for item in &mut self.data.items {
            item.tags.retain(|t| !same(t, name));
        }
        self.data.items.retain(|i| !i.is_empty());
        self.save()
    }

    /// Adds a tag to items, or takes it away. Adding defines a new tag.
    pub fn assign(&mut self, items: &[PathKey], name: &str, on: bool) -> Result<()> {
        self.ready()?;
        let name = match (on, self.tag(name)) {
            (_, Some(tag)) => tag.name.clone(),
            (true, None) => self.define(name, None)?.name,
            (false, None) => return Ok(()),
        };
        for PathKey(path) in items {
            let id = file_id(path);
            let found = self.find(path, id);
            match (found, on) {
                (Some(i), true) => {
                    let item = &mut self.data.items[i];
                    (item.path, item.id, item.recycled) = (PathKey(path.clone()), id.or(item.id), None);
                    if !item.tags.iter().any(|t| same(t, &name)) {
                        item.tags.push(name.clone());
                    }
                }
                (None, true) if fs::symlink_metadata(paths::io(path)).is_ok() => {
                    self.data.items.push(Item { path: PathKey(path.clone()), id, tags: vec![name.clone()], memo: None, recycled: None });
                }
                (None, true) => {}
                (Some(i), false) => self.data.items[i].tags.retain(|t| !same(t, &name)),
                (None, false) => {}
            }
        }
        self.data.items.retain(|i| !i.is_empty());
        self.save()
    }

    /// Gives an item a memo, or takes it away when the text is blank.
    pub fn set_memo(&mut self, PathKey(path): &PathKey, text: &str) -> Result<()> {
        let text = text.trim();
        if text.chars().count() > MAX_MEMO {
            return Err(Code::TooLarge.into());
        }
        let memo = (!text.is_empty()).then(|| text.replace("\r\n", "\n"));
        self.ready()?;
        let id = file_id(path);
        match self.find(path, id) {
            Some(i) => {
                let item = &mut self.data.items[i];
                (item.path, item.id, item.recycled, item.memo) = (PathKey(path.clone()), id.or(item.id), None, memo);
            }
            None if memo.is_some() && fs::symlink_metadata(paths::io(path)).is_ok() => {
                self.data.items.push(Item { path: PathKey(path.clone()), id, tags: Vec::new(), memo, recycled: None });
            }
            None if memo.is_some() => return Err(Code::NotFound.into()),
            None => {}
        }
        self.data.items.retain(|i| !i.is_empty());
        self.save()
    }

    /// Items with a memo that has this text, or with any memo when it is blank.
    pub fn with_memo(&mut self, text: &str, now_ms: i64) -> Vec<PathBuf> {
        self.prune(now_ms);
        let text = text.to_lowercase();
        let has = |i: &&Item| {
            i.recycled.is_none() && i.memo.as_ref().is_some_and(|m| m.to_lowercase().contains(&text))
        };
        self.data.items.iter().filter(has).map(|i| i.path.0.clone()).collect()
    }

    /// Every memo, by the item's path.
    pub fn memos(&mut self, now_ms: i64) -> HashMap<PathBuf, String> {
        self.prune(now_ms);
        let noted = self.data.items.iter().filter(|i| i.recycled.is_none());
        noted.filter_map(|i| Some((i.path.0.clone(), i.memo.clone()?))).collect()
    }

    fn find(&self, path: &Path, id: Option<FileId>) -> Option<usize> {
        let by_id = id.and_then(|id| self.data.items.iter().position(|i| i.id == Some(id)));
        by_id.or_else(|| self.data.items.iter().position(|i| i.path.0 == path))
    }

    /// The tags of each item.
    pub fn of(&mut self, items: &[PathBuf]) -> Vec<Vec<String>> {
        self.marks(items).into_iter().map(|m| m.tags).collect()
    }

    /// The tags and memo of each item. Items that moved without the app are
    /// found by their ID, and their paths are updated.
    pub fn marks(&mut self, items: &[PathBuf]) -> Vec<Marks> {
        if self.data.items.is_empty() {
            return vec![Marks::default(); items.len()];
        }
        let by_id: HashMap<FileId, usize> =
            self.data.items.iter().enumerate().filter_map(|(n, i)| Some((i.id?, n))).collect();
        let by_path: HashMap<PathBuf, usize> =
            self.data.items.iter().enumerate().map(|(n, i)| (i.path.0.clone(), n)).collect();
        let mut changed = false;
        let out = items
            .iter()
            .map(|path| {
                let id = file_id(path);
                let follows = |n: &&usize| may_follow(&self.data.items[**n], path);
                let Some(&n) = id.and_then(|id| by_id.get(&id)).filter(follows).or_else(|| by_path.get(path)) else {
                    return Marks::default();
                };
                let item = &mut self.data.items[n];
                if item.path.0 != *path || (id.is_some() && item.id != id) || item.recycled.is_some() {
                    (item.path, item.id, item.recycled) = (PathKey(path.clone()), id.or(item.id), None);
                    changed = true;
                }
                Marks { tags: item.tags.clone(), memo: item.memo.clone() }
            })
            .collect();
        if changed {
            let _ = self.save();
        }
        out
    }

    /// Items with this tag that still exist.
    pub fn tagged(&mut self, name: &str, now_ms: i64) -> Vec<PathBuf> {
        self.prune(now_ms);
        let has = |i: &&Item| i.recycled.is_none() && i.tags.iter().any(|t| same(t, name));
        self.data.items.iter().filter(has).map(|i| i.path.0.clone()).collect()
    }

    /// Forgets items that are gone. One whose path now holds another file is
    /// kept, since a saved copy may have replaced it. So is one on a drive or
    /// share that can't be reached, or that can't be read just now. One that
    /// is not at its path is looked for by its ID first: moved, its path is
    /// updated, and recycled or not to be found that way, it waits as items
    /// that the app recycled do, until it is back at its path or listed.
    fn prune(&mut self, now_ms: i64) {
        let before = self.data.items.len();
        let mut changed = false;
        let (mut reachable, mut volumes) = (HashMap::new(), Volumes::default());
        self.data.items.retain_mut(|item| match item.recycled {
            Some(_) if fs::symlink_metadata(paths::io(&item.path.0)).is_ok() => {
                item.recycled = None;
                changed = true;
                true
            }
            Some(at) => now_ms - at < RECYCLED_MS,
            None if !is_gone(&item.path.0, &mut reachable) => true,
            None => {
                match item.id.map_or(Found::Gone, |id| locate(id, &item.path.0, &mut volumes)) {
                    Found::At(path) if !in_recycle_bin(&path) => item.path = PathKey(path),
                    Found::At(_) | Found::Unknown => item.recycled = Some(now_ms),
                    Found::Gone => return false,
                }
                changed = true;
                true
            }
        });
        if changed || self.data.items.len() != before {
            let _ = self.save();
        }
    }

    /// Follows what the app did to files, from the changes it recorded.
    pub fn follow<'a>(&mut self, chains: impl IntoIterator<Item = &'a Chain>) {
        if self.data.items.is_empty() {
            return;
        }
        let mut changed = false;
        for chain in chains {
            let steps: Vec<Step> = chain
                .iter()
                .filter_map(|change| match change {
                    Change::Added { path, .. } => Some(Step::Added(path)),
                    Change::Recycled { original, .. } => Some(Step::Recycled(original)),
                    Change::Moved { from, to, .. } => Some(Step::Moved(from, to)),
                    Change::MadeDir(_) | Change::RemovedDir(_) => None,
                })
                .collect();
            changed |= self.apply(&steps, now_ms());
        }
        if changed {
            let _ = self.save();
        }
    }

    fn apply(&mut self, steps: &[Step], now: i64) -> bool {
        let mut changed = false;
        let added: Vec<&Path> = steps.iter().filter_map(|s| if let Step::Added(p) = s { Some(*p) } else { None }).collect();
        let recycled: Vec<&Path> =
            steps.iter().filter_map(|s| if let Step::Recycled(p) = s { Some(*p) } else { None }).collect();
        if let ([to], [from]) = (&added[..], &recycled[..]) {
            // Copied to another volume and the original recycled, or a file
            // replaced by its edited copy: a new ID either way.
            changed |= self.rebase(from, to, true);
        } else {
            for from in recycled {
                for item in self.data.items.iter_mut().filter(|i| paths::is_within(&i.path.0, from)) {
                    item.recycled = Some(now);
                    changed = true;
                }
            }
            for to in added {
                let back = |i: &&mut Item| i.recycled.is_some() && paths::is_within(&i.path.0, to);
                for item in self.data.items.iter_mut().filter(back) {
                    item.recycled = None;
                    changed = true;
                }
            }
        }
        for step in steps {
            if let Step::Moved(from, to) = step {
                changed |= self.rebase(from, to, false);
            }
        }
        changed
    }

    fn rebase(&mut self, from: &Path, to: &Path, new_ids: bool) -> bool {
        let mut changed = false;
        for item in self.data.items.iter_mut().filter(|i| paths::is_within(&i.path.0, from)) {
            item.path = PathKey(paths::rebase(&item.path.0, from, to));
            item.recycled = None;
            if new_ids {
                item.id = file_id(&item.path.0);
            }
            changed = true;
        }
        changed
    }
}

/// Linux gives a deleted file's inode number to the next new file, so there
/// an item that waits, its file not found, is only followed under its name.
fn may_follow(item: &Item, path: &Path) -> bool {
    !cfg!(target_os = "linux") || item.recycled.is_none() || item.path.0.file_name() == path.file_name()
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

/// Only for volumes that can open files by ID, whose IDs last. FAT makes them
/// up from where an entry is in its folder.
#[cfg(windows)]
pub(crate) fn file_id(path: &Path) -> Option<FileId> {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, GetVolumeInformationByHandleW, BY_HANDLE_FILE_INFORMATION,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    };
    const FILE_SUPPORTS_OPEN_BY_FILE_ID: u32 = 0x0100_0000;
    let file = fs::OpenOptions::new()
        .access_mode(0)
        .custom_flags((FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT).0)
        .open(paths::io(path))
        .ok()?;
    let handle = HANDLE(file.as_raw_handle());
    let mut flags = 0u32;
    unsafe { GetVolumeInformationByHandleW(handle, None, None, None, Some(&mut flags), None) }.ok()?;
    if flags & FILE_SUPPORTS_OPEN_BY_FILE_ID == 0 {
        return None;
    }
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    unsafe { GetFileInformationByHandle(handle, &mut info) }.ok()?;
    let file = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
    Some(FileId { volume: info.dwVolumeSerialNumber.into(), file })
}

#[cfg(unix)]
pub(crate) fn file_id(path: &Path) -> Option<FileId> {
    use std::os::unix::fs::MetadataExt;
    let meta = fs::symlink_metadata(path).ok()?;
    Some(FileId { volume: meta.dev(), file: meta.ino() })
}

#[cfg(not(any(windows, unix)))]
pub(crate) fn file_id(_: &Path) -> Option<FileId> {
    None
}

/// Only when its drive or share is there and says it is not.
fn is_gone(path: &Path, reachable: &mut HashMap<PathBuf, bool>) -> bool {
    match fs::symlink_metadata(paths::io(path)) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let Some(root) = path.ancestors().last() else { return false };
            *reachable.entry(root.to_path_buf()).or_insert_with(|| fs::metadata(paths::io(root)).is_ok())
        }
        _ => false,
    }
}

/// What an item's ID tells of where it went.
#[cfg_attr(not(windows), allow(dead_code))]
enum Found {
    At(PathBuf),
    Gone,
    /// It can't be told, such as where IDs can't be looked up.
    Unknown,
}

/// Where Windows keeps what was recycled from each drive.
fn in_recycle_bin(path: &Path) -> bool {
    path.components().any(|c| paths::same_name(c.as_os_str(), OsStr::new("$Recycle.Bin")))
}

/// The drives and shares looked at while pruning, by their root.
#[cfg(windows)]
type Volumes = HashMap<PathBuf, Option<Volume>>;
#[cfg(not(windows))]
type Volumes = ();

/// A drive or share that files are opened on by ID, and where Windows says
/// its root is, which differs for mapped and substituted drives.
#[cfg(windows)]
struct Volume {
    root: fs::File,
    serial: u64,
    real: PathBuf,
}

/// Opens the item by its ID on the drive or share of its old path, without
/// reading it or keeping others from using it, and asks for its path now.
#[cfg(windows)]
fn locate(id: FileId, path: &Path, volumes: &mut Volumes) -> Found {
    use std::os::windows::io::{AsRawHandle, FromRawHandle};
    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_INVALID_PARAMETER, ERROR_PATH_NOT_FOUND, HANDLE};
    use windows::Win32::Storage::FileSystem::{
        FileIdType, OpenFileById, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_DESCRIPTOR,
        FILE_ID_DESCRIPTOR_0, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };
    let Some(root) = path.ancestors().last() else { return Found::Unknown };
    let opened = volumes.entry(root.to_path_buf()).or_insert_with(|| volume(root));
    // Not to be opened, or another volume has its drive letter now.
    let Some(volume) = opened.as_ref().filter(|v| v.serial == id.volume) else { return Found::Unknown };
    let by = FILE_ID_DESCRIPTOR {
        dwSize: size_of::<FILE_ID_DESCRIPTOR>() as u32,
        Type: FileIdType,
        Anonymous: FILE_ID_DESCRIPTOR_0 { FileId: id.file as i64 },
    };
    let share = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
    let flags = FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT;
    match unsafe { OpenFileById(HANDLE(volume.root.as_raw_handle()), &by, 0, share, None, flags) } {
        Ok(handle) => {
            let file = unsafe { fs::File::from_raw_handle(handle.0) };
            final_path(&file).map_or(Found::Unknown, |now| Found::At(paths::rebase(&now, &volume.real, root)))
        }
        Err(e) if [ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_INVALID_PARAMETER].iter().any(|c| e.code() == c.to_hresult()) => {
            Found::Gone
        }
        Err(_) => Found::Unknown,
    }
}

#[cfg(not(windows))]
fn locate(_: FileId, _: &Path, _: &mut Volumes) -> Found {
    Found::Unknown
}

#[cfg(windows)]
fn volume(root: &Path) -> Option<Volume> {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{GetVolumeInformationByHandleW, FILE_FLAG_BACKUP_SEMANTICS};
    let file = fs::OpenOptions::new()
        .access_mode(0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0)
        .open(paths::io(root))
        .ok()?;
    let mut serial = 0u32;
    unsafe { GetVolumeInformationByHandleW(HANDLE(file.as_raw_handle()), None, Some(&mut serial), None, None, None) }.ok()?;
    let real = final_path(&file)?;
    Some(Volume { root: file, serial: serial.into(), real })
}

/// Without the `\\?\` that Windows puts in front.
#[cfg(windows)]
fn final_path(file: &fs::File) -> Option<PathBuf> {
    use std::os::windows::{ffi::OsStringExt, io::AsRawHandle};
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{GetFinalPathNameByHandleW, VOLUME_NAME_DOS};
    let mut path = vec![0u16; 32768];
    let len = unsafe { GetFinalPathNameByHandleW(HANDLE(file.as_raw_handle()), &mut path, VOLUME_NAME_DOS) } as usize;
    if !(1..path.len()).contains(&len) {
        return None;
    }
    let units = |text: &str| text.encode_utf16().collect::<Vec<u16>>();
    let path = &path[..len];
    let path = match path.strip_prefix(units(r"\\?\UNC\").as_slice()) {
        Some(share) => [units(r"\\").as_slice(), share].concat(),
        None => path.strip_prefix(units(r"\\?\").as_slice()).unwrap_or(path).to_vec(),
    };
    Some(PathBuf::from(std::ffi::OsString::from_wide(&path)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::{self, Mode, OnConflict};
    use crate::progress::Progress;

    fn key(p: &Path) -> PathKey {
        PathKey(p.to_path_buf())
    }

    fn store(dir: &Path) -> TagStore {
        TagStore::load(&dir.join("data").join("tags.json"))
    }

    #[test]
    fn tags_are_assigned_removed_and_kept() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("보고서.txt");
        fs::write(&file, "x").unwrap();
        let mut tags = store(dir.path());
        tags.assign(&[key(&file), key(dir.path())], "업무", true).unwrap();
        tags.assign(&[key(&file)], "급함", true).unwrap();
        tags.define("업무", Some(Color::Blue)).unwrap();
        assert_eq!(tags.of(std::slice::from_ref(&file)), [vec!["업무".to_owned(), "급함".to_owned()]]);

        let mut tags = store(dir.path());
        let listed = tags.list(now_ms());
        assert_eq!(listed[0], TagCount { tag: Tag { name: "업무".into(), color: Color::Blue }, count: 2 });
        assert_eq!(listed[1].tag.color, Color::Orange);
        tags.assign(&[key(&file)], "업무", false).unwrap();
        assert_eq!(tags.tagged("업무", now_ms()), [dir.path().to_path_buf()]);
        tags.delete("급함").unwrap();
        assert_eq!(tags.of(&[file]), [Vec::<String>::new()]);
        assert!(tags.define(" ", None).is_err());
        assert_eq!(tags.define("say \"hi\"", None).unwrap_err().code, Code::InvalidName);
    }

    #[test]
    fn memos_are_kept_found_and_follow_items() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("세금.pdf");
        fs::write(&file, "x").unwrap();
        let mut tags = store(dir.path());
        tags.assign(&[key(&file)], "업무", true).unwrap();
        tags.set_memo(&key(&file), "  2024 세무 자료\r\n5월 이후 삭제 ").unwrap();
        tags.set_memo(&key(dir.path()), "보관").unwrap();
        let marks = store(dir.path()).marks(std::slice::from_ref(&file));
        assert_eq!(marks[0].memo.as_deref(), Some("2024 세무 자료\n5월 이후 삭제"));
        assert_eq!(marks[0].tags, ["업무"]);
        assert_eq!(tags.with_memo("세무", now_ms()), std::slice::from_ref(&file));
        assert_eq!(tags.with_memo("", now_ms()).len(), 2);

        // Without its tag the memo stays, and without its memo the tag does.
        tags.assign(&[key(&file)], "업무", false).unwrap();
        assert_eq!(tags.with_memo("5월", now_ms()).len(), 1);
        let report = ops::rename(&file, "세무.pdf").unwrap();
        tags.follow(&report.chains);
        assert_eq!(tags.with_memo("5월", now_ms()), [dir.path().join("세무.pdf")]);
        tags.set_memo(&key(&dir.path().join("세무.pdf")), " ").unwrap();
        assert!(tags.with_memo("5월", now_ms()).is_empty());
        assert_eq!(store(dir.path()).data.items.len(), 1);

        assert_eq!(tags.set_memo(&key(&dir.path().join("없음")), "x").unwrap_err().code, Code::NotFound);
        assert!(tags.set_memo(&key(dir.path()), &"가".repeat(MAX_MEMO + 1)).is_err());
    }

    #[test]
    fn tags_are_renamed_and_merged() {
        let dir = tempfile::tempdir().unwrap();
        let [a, b, c] = ["a", "b", "c"].map(|n| dir.path().join(n));
        for f in [&a, &b, &c] {
            fs::write(f, "x").unwrap();
        }
        let mut tags = store(dir.path());
        tags.assign(&[key(&a), key(&b)], "업무", true).unwrap();
        tags.assign(&[key(&a)], "급함", true).unwrap();
        tags.assign(&[key(&b), key(&c)], "Work", true).unwrap();
        tags.define("Work", Some(Color::Purple)).unwrap();

        let renamed = tags.rename("업무", "회사").unwrap();
        assert_eq!(renamed.name, "회사");
        assert_eq!(tags.of(std::slice::from_ref(&a)), [vec!["회사".to_owned(), "급함".to_owned()]]);
        assert_eq!(tags.rename("회사", "회사 ").unwrap().name, "회사");
        assert_eq!(tags.rename("회사", "\"").unwrap_err().code, Code::InvalidName);
        assert_eq!(tags.rename("없음", "x").unwrap_err().code, Code::NotFound);

        // Into another tag, whose name and color it takes. B had both.
        let merged = tags.rename("회사", "work").unwrap();
        assert_eq!(merged, Tag { name: "Work".into(), color: Color::Purple });
        let mut tags = store(dir.path());
        let names: Vec<_> = tags.list(now_ms()).into_iter().map(|t| (t.tag.name, t.count)).collect();
        assert_eq!(names, [("급함".to_owned(), 1), ("Work".to_owned(), 3)]);
        assert_eq!(tags.of(&[a, b]), [vec!["Work".to_owned(), "급함".to_owned()], vec!["Work".to_owned()]]);

        // Only the case changes.
        assert_eq!(tags.rename("work", "WORK").unwrap().name, "WORK");
        assert_eq!(tags.tagged("work", now_ms()).len(), 3);
    }

    #[test]
    fn tags_follow_renames_and_moves() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("a");
        fs::create_dir(&folder).unwrap();
        let file = folder.join("x.txt");
        fs::write(&file, "x").unwrap();
        let mut tags = store(dir.path());
        tags.assign(&[key(&file)], "t", true).unwrap();

        // Renamed by the app, then the folder moved by the app.
        let report = ops::rename(&file, "y.txt").unwrap();
        tags.follow(&report.chains);
        let renamed = folder.join("y.txt");
        assert_eq!(tags.tagged("t", now_ms()), std::slice::from_ref(&renamed));
        let dest = dir.path().join("b");
        fs::create_dir(&dest).unwrap();
        let plan = ops::plan_paste(&[key(&folder)], &dest, Mode::Move).unwrap();
        let report = ops::run_paste(plan, OnConflict::Skip, &Progress::default());
        tags.follow(&report.chains);
        let moved = dest.join("a").join("y.txt");
        assert_eq!(tags.tagged("t", now_ms()), std::slice::from_ref(&moved));

        // Renamed by another program, and the app started again: kept until
        // its folder is listed, if not found by its ID before.
        let elsewhere = dest.join("z.txt");
        fs::rename(&moved, &elsewhere).unwrap();
        if file_id(&elsewhere).is_some() {
            let mut tags = store(dir.path());
            tags.list(now_ms());
            if cfg!(target_os = "linux") {
                // Under another name it could be a new file that got the inode.
                assert_eq!(tags.of(std::slice::from_ref(&elsewhere)), [Vec::<String>::new()]);
                return;
            }
            assert_eq!(tags.of(std::slice::from_ref(&elsewhere)), [vec!["t".to_owned()]]);
            assert_eq!(store(dir.path()).tagged("t", now_ms()), [elsewhere]);
        }
    }

    /// The temporary folder as the system names it, as IDs lead to it.
    fn real(dir: &Path) -> PathBuf {
        let real = fs::canonicalize(dir).unwrap();
        real.to_str().and_then(|p| p.strip_prefix(r"\\?\")).map_or(real.clone(), PathBuf::from)
    }

    #[test]
    fn items_moved_by_other_programs_keep_their_tags_and_memos() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = real(tmp.path());
        let (file, folder) = (dir.join("report.docx"), dir.join("a"));
        fs::write(&file, "x").unwrap();
        fs::create_dir(&folder).unwrap();
        if file_id(&file).is_none() {
            return;
        }
        let mut tags = store(&dir);
        tags.assign(&[key(&file), key(&folder)], "t", true).unwrap();
        tags.set_memo(&key(&file), "검토").unwrap();

        // Renamed into the folder, which is renamed too, by another program,
        // and the app started again.
        fs::rename(&file, folder.join("report v2.docx")).unwrap();
        let renamed = dir.join("b");
        fs::rename(&folder, &renamed).unwrap();
        let moved = renamed.join("report v2.docx");
        let mut tags = store(&dir);
        let count = tags.list(now_ms())[0].count;
        if cfg!(windows) {
            assert_eq!(count, 2);
            let paths: Vec<PathBuf> = store(&dir).data.items.into_iter().map(|i| i.path.0).collect();
            assert_eq!(paths, [moved.clone(), renamed.clone()]);
        } else {
            // Where IDs can't be looked up, they wait for their folders to be listed.
            assert_eq!(count, 0);
            tags.marks(&[renamed.clone(), moved.clone()]);
        }
        if cfg!(target_os = "linux") {
            // Renamed, they are not taken for new files that got their inodes.
            assert_eq!(store(&dir).marks(std::slice::from_ref(&moved)), [Marks::default()]);
            let elsewhere = renamed.join("report.docx");
            fs::rename(&moved, &elsewhere).unwrap();
            let marks = store(&dir).marks(std::slice::from_ref(&elsewhere));
            assert_eq!(marks, [Marks { tags: vec!["t".into()], memo: Some("검토".into()) }]);
            return;
        }
        let marks = store(&dir).marks(std::slice::from_ref(&moved));
        assert_eq!(marks, [Marks { tags: vec!["t".into()], memo: Some("검토".into()) }]);
        assert_eq!(store(&dir).tagged("t", now_ms()), [moved, renamed]);
    }

    #[test]
    fn items_recycled_by_other_programs_wait_and_come_back() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = real(tmp.path());
        let (file, bin) = (dir.join("x.txt"), dir.join("$Recycle.Bin").join("S-1-5-21"));
        fs::write(&file, "x").unwrap();
        fs::create_dir_all(&bin).unwrap();
        if file_id(&file).is_none() {
            return;
        }
        let mut tags = store(&dir);
        tags.assign(&[key(&file)], "t", true).unwrap();
        fs::rename(&file, bin.join("$R1A2B3C.txt")).unwrap();
        assert_eq!(tags.list(now_ms())[0].count, 0);
        let item = store(&dir).data.items.remove(0);
        assert_eq!((item.path.0, item.recycled.is_some()), (file.clone(), true));

        // Restored by Explorer.
        fs::rename(bin.join("$R1A2B3C.txt"), &file).unwrap();
        assert_eq!(store(&dir).tagged("t", now_ms()), [file]);
    }

    #[test]
    fn copies_and_replaced_files_keep_tags_through_their_path() {
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("x"), dir.path().join("y"));
        fs::write(&from, "x").unwrap();
        let mut tags = store(dir.path());
        tags.assign(&[key(&from)], "t", true).unwrap();
        // As a move to another volume is recorded: copied, then recycled.
        fs::copy(&from, &to).unwrap();
        fs::remove_file(&from).unwrap();
        assert!(tags.apply(&[Step::Added(&to), Step::Recycled(&from)], now_ms()));
        assert_eq!(tags.of(std::slice::from_ref(&to)), [vec!["t".to_owned()]]);
        assert_eq!(tags.data.items[0].id, file_id(&to));
    }

    #[test]
    fn items_on_a_missing_drive_are_kept() {
        let mut reachable = HashMap::new();
        #[cfg(windows)]
        let free = ('D'..='Z').map(|c| PathBuf::from(format!(r"{c}:\"))).find(|root| fs::metadata(root).is_err());
        #[cfg(windows)]
        if let Some(root) = free {
            assert!(!is_gone(&root.join("folder").join("file.txt"), &mut reachable));
            assert_eq!(reachable.get(&root), Some(&false));
        }
        let dir = tempfile::tempdir().unwrap();
        assert!(is_gone(&dir.path().join("gone"), &mut reachable));
        assert!(!is_gone(dir.path(), &mut reachable));
    }

    #[test]
    fn items_that_are_gone_are_pruned_and_recycled_ones_wait() {
        let dir = tempfile::tempdir().unwrap();
        let (gone, recycled) = (dir.path().join("gone"), dir.path().join("recycled"));
        fs::write(&gone, "x").unwrap();
        fs::write(&recycled, "x").unwrap();
        let mut tags = store(dir.path());
        tags.assign(&[key(&gone), key(&recycled)], "t", true).unwrap();
        fs::remove_file(&gone).unwrap();
        fs::remove_file(&recycled).unwrap();
        tags.apply(&[Step::Recycled(&recycled)], now_ms());
        tags.save().unwrap();
        assert_eq!(tags.list(now_ms())[0].count, 0);
        // The one gone for good is forgotten where its ID can be looked up,
        // and waits elsewhere.
        assert_eq!(store(dir.path()).data.items.len(), if cfg!(windows) { 1 } else { 2 });

        // Restored by undo, it has its tags again.
        fs::write(&recycled, "x").unwrap();
        tags.apply(&[Step::Added(&recycled)], now_ms());
        assert_eq!(tags.tagged("t", now_ms()), std::slice::from_ref(&recycled));

        fs::remove_file(&recycled).unwrap();
        tags.apply(&[Step::Recycled(&recycled)], now_ms());
        tags.list(now_ms() + RECYCLED_MS);
        assert!(store(dir.path()).data.items.is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn tags_that_cannot_be_read_are_not_written_over() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("x.txt");
        fs::write(&file, "x").unwrap();
        store(dir.path()).assign(&[key(&file)], "t", true).unwrap();
        let saved = dir.path().join("data").join("tags.json");
        let before = fs::read(&saved).unwrap();
        let held = fs::OpenOptions::new().read(true).share_mode(0).open(&saved).unwrap();
        let mut tags = store(dir.path());
        assert!(tags.list(now_ms()).is_empty());
        assert_eq!(tags.assign(&[key(&file)], "u", true).unwrap_err().code, Code::Unread);
        drop(held);
        assert_eq!(fs::read(&saved).unwrap(), before);

        // Once it can be read, it is, before anything changes.
        assert_eq!(tags.list(now_ms())[0].count, 1);
        tags.assign(&[key(&file)], "u", true).unwrap();
        assert_eq!(store(dir.path()).of(&[file]), [vec!["t".to_owned(), "u".to_owned()]]);
    }
}
