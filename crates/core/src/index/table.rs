//! The items of one indexed folder tree, packed tightly enough for millions.
//!
//! Each column is one array indexed by item id, and every name is kept twice
//! in one shared buffer: as written and in lowercase, which is stored only
//! when it differs. A parent always has a lower id than what is inside it.
//! Removed items stay as tombstones until the table is compacted.

use crate::scan::Kind;
use crate::trend::Folder;
use crate::search::lower;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

pub(super) const NO_TIME: i64 = i64::MIN;
pub(super) const ROOT: u32 = 0;
const KIND: u8 = 3;
const DEAD: u8 = 4;
/// A folder whose contents are not indexed, such as a cloud placeholder.
const SHALLOW: u8 = 8;

const MAGIC: &[u8; 4] = b"FAIX";
const VERSION: u8 = 1;

/// An item as read from the disk.
#[derive(Clone, Debug)]
pub(super) struct Found {
    pub name: String,
    pub kind: Kind,
    pub size: u64,
    pub modified: i64,
    pub created: i64,
    pub attributes: u32,
    /// For folders: whether what is inside is indexed too.
    pub descend: bool,
}

/// What is inside a folder: one run of ids as first read, then any added later.
#[derive(Default)]
struct Kids {
    first: u32,
    count: u32,
    more: Vec<u32>,
}

pub(super) struct Table {
    pub root: PathBuf,
    text: Vec<u8>,
    name_at: Vec<u32>,
    name_len: Vec<u16>,
    /// Zero when the lowercase name is the name itself.
    lower_len: Vec<u16>,
    parent: Vec<u32>,
    size: Vec<u64>,
    modified: Vec<i64>,
    created: Vec<i64>,
    attributes: Vec<u32>,
    flags: Vec<u8>,
    kids: HashMap<u32, Kids>,
    dead: usize,
}

impl Table {
    pub fn new(root: PathBuf) -> Self {
        let mut t = Self {
            root,
            text: Vec::new(),
            name_at: Vec::new(),
            name_len: Vec::new(),
            lower_len: Vec::new(),
            parent: Vec::new(),
            size: Vec::new(),
            modified: Vec::new(),
            created: Vec::new(),
            attributes: Vec::new(),
            flags: Vec::new(),
            kids: HashMap::new(),
            dead: 0,
        };
        let root = Found {
            name: String::new(),
            kind: Kind::Dir,
            size: 0,
            modified: NO_TIME,
            created: NO_TIME,
            attributes: 0,
            descend: true,
        };
        t.append(ROOT, &root, "");
        t
    }

    pub fn len(&self) -> usize {
        self.parent.len()
    }

    /// Items other than the root that are still there.
    pub fn live(&self) -> usize {
        self.len() - 1 - self.dead
    }

    pub fn dead(&self) -> usize {
        self.dead
    }

    /// Adds an item inside `parent` and returns its id.
    pub fn push(&mut self, parent: u32, found: &Found) -> u32 {
        self.append(parent, found, &lower(&found.name))
    }

    /// `push` with the lowercase name worked out already.
    pub fn append(&mut self, parent: u32, found: &Found, low: &str) -> u32 {
        let id = self.parent.len() as u32;
        let name = found.name.as_str();
        self.name_at.push(self.text.len() as u32);
        self.name_len.push(name.len() as u16);
        self.text.extend_from_slice(name.as_bytes());
        if low == name {
            self.lower_len.push(0);
        } else {
            self.lower_len.push(low.len() as u16);
            self.text.extend_from_slice(low.as_bytes());
        }
        self.parent.push(parent);
        self.size.push(if found.kind == Kind::File { found.size } else { 0 });
        self.modified.push(found.modified);
        self.created.push(found.created);
        self.attributes.push(found.attributes);
        let shallow = found.kind == Kind::Dir && !found.descend;
        self.flags.push(kind_code(found.kind) | if shallow { SHALLOW } else { 0 });
        if id != ROOT {
            let kids = self.kids.entry(parent).or_default();
            if kids.count == 0 && kids.more.is_empty() {
                kids.first = id;
            }
            if kids.more.is_empty() && kids.first + kids.count == id {
                kids.count += 1;
            } else {
                kids.more.push(id);
            }
        }
        id
    }

    /// Memory held, roughly.
    #[cfg(test)]
    pub fn bytes(&self) -> usize {
        let columns = self.name_at.capacity() * 4
            + (self.name_len.capacity() + self.lower_len.capacity()) * 2
            + self.parent.capacity() * 4
            + (self.size.capacity() + self.modified.capacity() + self.created.capacity()) * 8
            + self.attributes.capacity() * 4
            + self.flags.capacity();
        let kids = self.kids.capacity() * (size_of::<(u32, Kids)>() + 1)
            + self.kids.values().map(|k| k.more.capacity() * 4).sum::<usize>();
        self.text.capacity() + columns + kids
    }

    /// Gives back what was reserved for growth, once fully read.
    pub fn shrink(&mut self) {
        self.text.shrink_to_fit();
        self.name_at.shrink_to_fit();
        self.name_len.shrink_to_fit();
        self.lower_len.shrink_to_fit();
        self.parent.shrink_to_fit();
        self.size.shrink_to_fit();
        self.modified.shrink_to_fit();
        self.created.shrink_to_fit();
        self.attributes.shrink_to_fit();
        self.flags.shrink_to_fit();
        self.kids.shrink_to_fit();
    }

    pub fn name(&self, id: u32) -> &str {
        let at = self.name_at[id as usize] as usize;
        text(&self.text[at..at + self.name_len[id as usize] as usize])
    }

    pub fn lower(&self, id: u32) -> &str {
        let i = id as usize;
        match self.lower_len[i] {
            0 => self.name(id),
            n => {
                let at = self.name_at[i] as usize + self.name_len[i] as usize;
                text(&self.text[at..at + n as usize])
            }
        }
    }

    pub fn parent(&self, id: u32) -> u32 {
        self.parent[id as usize]
    }

    pub fn kind(&self, id: u32) -> Kind {
        kind_from(self.flags[id as usize] & KIND).unwrap_or(Kind::File)
    }

    pub fn size(&self, id: u32) -> u64 {
        self.size[id as usize]
    }

    pub fn modified(&self, id: u32) -> i64 {
        self.modified[id as usize]
    }

    pub fn created(&self, id: u32) -> i64 {
        self.created[id as usize]
    }

    pub fn attributes(&self, id: u32) -> u32 {
        self.attributes[id as usize]
    }

    pub fn is_dead(&self, id: u32) -> bool {
        self.flags[id as usize] & DEAD != 0
    }

    /// A folder whose contents are in the table.
    pub fn is_whole_dir(&self, id: u32) -> bool {
        self.kind(id) == Kind::Dir && self.flags[id as usize] & SHALLOW == 0
    }

    pub fn children(&self, id: u32) -> impl Iterator<Item = u32> + '_ {
        let kids = self.kids.get(&id);
        let run = kids.map_or(0..0, |k| k.first..k.first + k.count);
        let more = kids.map_or(&[][..], |k| &k.more[..]);
        run.chain(more.iter().copied()).filter(|c| !self.is_dead(*c))
    }

    /// How many items the folder has held, removed ones too.
    pub fn held(&self, id: u32) -> usize {
        self.kids.get(&id).map_or(0, |k| k.count as usize + k.more.len())
    }

    pub fn child(&self, id: u32, lower: &str) -> Option<u32> {
        self.children(id).find(|c| self.lower(*c) == lower)
    }

    /// The item at `path`, if the table has it.
    pub fn locate(&self, path: &Path) -> Option<u32> {
        if !crate::paths::is_within(path, &self.root) {
            return None;
        }
        path.components()
            .skip(self.root.components().count())
            .try_fold(ROOT, |at, part| self.child(at, &lower(part.as_os_str().to_str()?)))
    }

    pub fn path(&self, mut id: u32) -> PathBuf {
        let mut names = Vec::new();
        while id != ROOT {
            names.push(self.name(id));
            id = self.parent(id);
        }
        let mut path = self.root.clone();
        path.extend(names.iter().rev());
        path
    }

    /// The folders at most `depth` below the root with the sizes of all the
    /// files inside them, the root first and each folder before its
    /// contents. Parents always have lower ids, so one pass down and one
    /// pass back up are enough.
    pub fn totals(&self, depth: u8) -> Vec<Folder> {
        let n = self.len();
        let mut level = vec![0u8; n];
        // The nearest folder at or above each item that is counted.
        let mut owner = vec![0u32; n];
        let mut out = vec![Folder { parent: 0, name: String::new(), size: 0, files: 0, partial: false, ended: false }];
        for id in 1..n as u32 {
            let i = id as usize;
            if self.is_dead(id) {
                continue;
            }
            let p = self.parent(id) as usize;
            level[i] = level[p].saturating_add(1);
            owner[i] = owner[p];
            match self.kind(id) {
                // Its parent is then counted too.
                Kind::Dir if level[i] <= depth => {
                    owner[i] = out.len() as u32;
                    let partial = !self.is_whole_dir(id);
                    out.push(Folder { parent: owner[p], name: self.name(id).to_owned(), size: 0, files: 0, partial, ended: false });
                }
                Kind::Dir if !self.is_whole_dir(id) => out[owner[i] as usize].partial = true,
                Kind::File => {
                    let f = &mut out[owner[i] as usize];
                    f.size += self.size(id);
                    f.files += 1;
                }
                _ => {}
            }
        }
        for at in (1..out.len()).rev() {
            let (size, files, partial, parent) = (out[at].size, out[at].files, out[at].partial, out[at].parent as usize);
            let p = &mut out[parent];
            p.size += size;
            p.files += files;
            p.partial |= partial;
        }
        out
    }

    /// Whether the table already knows the item just as it was read.
    pub fn holds(&self, id: u32, found: &Found) -> bool {
        let size = if found.kind == Kind::File { found.size } else { 0 };
        self.name(id) == found.name
            && self.size(id) == size
            && self.modified(id) == found.modified
            && self.created(id) == found.created
            && self.attributes(id) == found.attributes
    }

    /// Takes in what was read again for an item that is still there.
    pub fn update(&mut self, id: u32, found: &Found) {
        let i = id as usize;
        if self.name(id) != found.name {
            let low = lower(&found.name);
            self.name_at[i] = self.text.len() as u32;
            self.name_len[i] = found.name.len() as u16;
            self.text.extend_from_slice(found.name.as_bytes());
            self.lower_len[i] = if low == found.name { 0 } else { low.len() as u16 };
            if low != found.name {
                self.text.extend_from_slice(low.as_bytes());
            }
        }
        self.size[i] = if found.kind == Kind::File { found.size } else { 0 };
        self.modified[i] = found.modified;
        self.created[i] = found.created;
        self.attributes[i] = found.attributes;
    }

    /// Removes an item and everything inside it.
    pub fn remove(&mut self, id: u32) {
        let mut stack = vec![id];
        while let Some(at) = stack.pop() {
            if self.is_dead(at) {
                continue;
            }
            stack.extend(self.children(at));
            self.flags[at as usize] |= DEAD;
            self.kids.remove(&at);
            self.dead += 1;
        }
    }

    /// Live ids, each folder's contents together and after the folder.
    fn order(&self) -> Vec<u32> {
        let mut out = Vec::with_capacity(self.live() + 1);
        out.push(ROOT);
        let mut at = 0;
        while at < out.len() {
            let id = out[at];
            out.extend(self.children(id));
            at += 1;
        }
        out
    }

    /// The same items without tombstones, each folder's contents in one run.
    pub fn compacted(&self) -> Self {
        let order = self.order();
        let mut new_id = vec![0u32; self.len()];
        let mut t = Table::new(self.root.clone());
        for &old in &order[1..] {
            let found = self.found(old);
            new_id[old as usize] = t.append(new_id[self.parent(old) as usize], &found, self.lower(old));
        }
        t.shrink();
        t
    }

    fn found(&self, id: u32) -> Found {
        Found {
            name: self.name(id).to_owned(),
            kind: self.kind(id),
            size: self.size(id),
            modified: self.modified(id),
            created: self.created(id),
            attributes: self.attributes(id),
            descend: self.flags[id as usize] & SHALLOW == 0,
        }
    }

    /// A deflated copy with a versioned header, without tombstones.
    pub fn encode(&self) -> std::io::Result<Vec<u8>> {
        let order = self.order();
        let mut out = Vec::with_capacity(order.len() * 32);
        out.extend_from_slice(MAGIC);
        out.push(VERSION);
        put_text(&mut out, &self.root.to_string_lossy());
        put(&mut out, order.len() as u64 - 1);
        let mut new_id = vec![0u32; self.len()];
        for (n, &old) in order.iter().enumerate().skip(1) {
            new_id[old as usize] = n as u32;
            let i = old as usize;
            put(&mut out, u64::from(n as u32 - new_id[self.parent[i] as usize]));
            put_text(&mut out, self.name(old));
            out.push(self.flags[i] & !DEAD);
            put(&mut out, u64::from(self.attributes[i]));
            if self.kind(old) == Kind::File {
                put(&mut out, self.size[i]);
            }
            put_i64(&mut out, self.modified[i]);
            put_i64(&mut out, self.created[i]);
        }
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .large_file(out.len() > u32::MAX as usize / 2);
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let failed = |e: zip::result::ZipError| std::io::Error::other(e.to_string());
        zip.start_file("index", options).map_err(failed)?;
        zip.write_all(&out)?;
        Ok(zip.finish().map_err(failed)?.into_inner())
    }

    /// Reads what `encode` wrote; `None` for anything damaged or older.
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).ok()?;
        let mut part = zip.by_name("index").ok()?;
        let mut raw = Vec::with_capacity(part.size().min(1 << 30) as usize);
        part.read_to_end(&mut raw).ok()?;
        let mut r = Reader(&raw);
        if r.take(4)? != MAGIC || r.take(1)?[0] != VERSION {
            return None;
        }
        let mut t = Table::new(PathBuf::from(r.text()?));
        let count = r.u64()? as usize;
        // Every item takes several bytes, so a count beyond that is damage.
        if count > raw.len() {
            return None;
        }
        for n in 1..=count as u32 {
            let parent = n.checked_sub(u32::try_from(r.u64()?).ok()?)?;
            let name = r.text()?.to_owned();
            let flags = r.take(1)?[0];
            let kind = kind_from(flags & KIND)?;
            if name.is_empty() || flags & DEAD != 0 || t.kind(parent) != Kind::Dir {
                return None;
            }
            let attributes = u32::try_from(r.u64()?).ok()?;
            let size = if kind == Kind::File { r.u64()? } else { 0 };
            let (modified, created) = (r.i64()?, r.i64()?);
            let descend = flags & SHALLOW == 0;
            t.push(parent, &Found { name, kind, size, modified, created, attributes, descend });
        }
        t.shrink();
        r.0.is_empty().then_some(t)
    }
}

/// Names only ever enter the buffer as `&str`, or are checked on loading.
fn text(bytes: &[u8]) -> &str {
    std::str::from_utf8(bytes).unwrap_or_default()
}

fn kind_code(k: Kind) -> u8 {
    match k {
        Kind::Dir => 0,
        Kind::File => 1,
        Kind::Link => 2,
    }
}

fn kind_from(c: u8) -> Option<Kind> {
    [Kind::Dir, Kind::File, Kind::Link].get(c as usize).copied()
}

fn put(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push(v as u8 | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

fn put_i64(out: &mut Vec<u8>, v: i64) {
    put(out, ((v << 1) ^ (v >> 63)) as u64);
}

fn put_text(out: &mut Vec<u8>, s: &str) {
    put(out, s.len() as u64);
    out.extend_from_slice(s.as_bytes());
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (head, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(head)
    }

    fn u64(&mut self) -> Option<u64> {
        let mut v = 0u64;
        for shift in (0..64).step_by(7) {
            let b = self.take(1)?[0];
            v |= u64::from(b & 0x7f) << shift;
            if b < 0x80 {
                return Some(v);
            }
        }
        None
    }

    fn i64(&mut self) -> Option<i64> {
        let v = self.u64()?;
        Some((v >> 1) as i64 ^ -((v & 1) as i64))
    }

    fn text(&mut self) -> Option<&'a str> {
        let len = usize::try_from(self.u64()?).ok()?;
        std::str::from_utf8(self.take(len)?).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(name: &str, kind: Kind) -> Found {
        Found { name: name.into(), kind, size: 7, modified: 1, created: -2, attributes: 0x20, descend: true }
    }

    fn sample() -> (Table, [u32; 4]) {
        let mut t = Table::new(PathBuf::from("/r"));
        let a = t.push(ROOT, &item("A", Kind::Dir));
        let f = t.push(a, &item("Ünï.TXT", Kind::File));
        let b = t.push(a, &item("b", Kind::Dir));
        let g = t.push(b, &item("g", Kind::File));
        (t, [a, f, b, g])
    }

    #[test]
    fn names_paths_and_lookups() {
        let (t, [a, f, b, g]) = sample();
        assert_eq!((t.name(f), t.lower(f), t.lower(b)), ("Ünï.TXT", "ünï.txt", "b"));
        assert_eq!(t.path(g), Path::new("/r/A/b/g"));
        assert_eq!(t.locate(Path::new("/r/a/ÜNÏ.txt")), Some(f));
        assert_eq!(t.locate(Path::new("/r")), Some(ROOT));
        assert_eq!(t.locate(Path::new("/r/A/x")), None);
        assert_eq!(t.children(a).collect::<Vec<_>>(), vec![f, b]);
        assert_eq!((t.size(a), t.size(f)), (0, 7));
    }

    #[test]
    fn removed_items_and_what_is_inside_them_go() {
        let (mut t, [a, f, b, g]) = sample();
        t.remove(b);
        assert!(t.is_dead(b) && t.is_dead(g) && !t.is_dead(f));
        assert_eq!((t.live(), t.dead()), (2, 2));
        let h = t.push(a, &item("h", Kind::File));
        assert_eq!(t.children(a).collect::<Vec<_>>(), vec![f, h]);
        let c = t.compacted();
        assert_eq!((c.len(), c.dead()), (4, 0));
        assert_eq!(c.path(c.locate(Path::new("/r/A/h")).unwrap()), Path::new("/r/A/h"));
    }

    #[test]
    fn totals_add_up_below_the_counted_folders() {
        let (mut t, [a, _, b, _]) = sample();
        let c = t.push(b, &item("c", Kind::Dir));
        t.push(c, &Found { size: 100, ..item("big", Kind::File) });
        t.push(ROOT, &item("top", Kind::File));
        t.push(ROOT, &Found { descend: false, ..item("Cloud", Kind::Dir) });
        t.push(ROOT, &item("link", Kind::Link));
        let gone = t.push(a, &item("gone", Kind::Dir));
        t.push(gone, &item("lost", Kind::File));
        t.remove(gone);

        let all = t.totals(2);
        fn row(f: &Folder) -> (u32, &str, u64, u64, bool) {
            (f.parent, f.name.as_str(), f.size, f.files, f.partial)
        }
        assert_eq!(
            all.iter().map(row).collect::<Vec<_>>(),
            [(0, "", 121, 4, true), (0, "A", 114, 3, false), (1, "b", 107, 2, false), (0, "Cloud", 0, 0, true)],
        );
        let none = t.totals(0);
        assert_eq!(none.iter().map(row).collect::<Vec<_>>(), [(0, "", 121, 4, true)]);
    }

    #[test]
    fn renamed_case_is_taken_in() {
        let (mut t, [_, f, ..]) = sample();
        t.update(f, &Found { size: 9, ..item("ünï.txt", Kind::File) });
        assert_eq!((t.name(f), t.lower(f), t.size(f)), ("ünï.txt", "ünï.txt", 9));
    }

    #[test]
    fn copies_round_trip_and_damage_is_refused() {
        let (mut t, [_, f, b, _]) = sample();
        t.remove(f);
        let bytes = t.encode().unwrap();
        let back = Table::decode(&bytes).unwrap();
        assert_eq!(back.len(), 4);
        let g = back.locate(Path::new("/r/A/b/g")).unwrap();
        assert_eq!((back.created(g), back.modified(g), back.attributes(g)), (-2, 1, 0x20));
        assert!(back.locate(Path::new("/r/A/Ünï.TXT")).is_none());
        assert!(back.is_whole_dir(back.locate(Path::new("/r/A/b")).unwrap()) && t.is_whole_dir(b));
        for cut in [10, bytes.len() / 2, bytes.len() - 1] {
            assert!(Table::decode(&bytes[..cut]).is_none());
        }
        assert!(Table::decode(b"not an index").is_none());
    }
}
