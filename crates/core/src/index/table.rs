//! The items of one indexed folder tree, packed tightly enough for millions.
//!
//! Each column is one array indexed by item id, and every name is kept once,
//! as written, in one shared buffer; its lowercase form is worked out when
//! asked for. Sizes take four bytes, with the rare larger ones kept aside,
//! and times four; a folder's size holds what tells it apart instead. A
//! parent always has a lower id than what is inside it, and is kept once for
//! each run of items added to it one after another.
//! Removed items stay as tombstones until the table is compacted.

use crate::scan::Kind;
use crate::trend::Folder;
use crate::search::lower;
use std::borrow::Cow;
use std::ops::Range;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Seek, Write};
use std::path::{Path, PathBuf};

pub(super) const NO_TIME: i64 = i64::MIN;
pub(super) const ROOT: u32 = 0;
const KIND: u8 = 3;
const DEAD: u8 = 4;
/// A folder whose contents are not indexed, such as a cloud placeholder.
const SHALLOW: u8 = 8;
/// A name that is its own lowercase.
const LOWER: u8 = 16;

const MAGIC: &[u8; 4] = b"FAIX";
/// Version 1 had no file ids, which then read as unknown.
const VERSION: u8 = 2;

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
    /// For folders whose contents are indexed: `id_digest` of the file id,
    /// which no folder made in the same clock tick or copied with its times
    /// shares. 0 when unknown.
    pub id: u32,
}

/// What is inside a folder as first read: one run of ids.
#[derive(Clone, Copy)]
struct Run {
    first: u32,
    count: u32,
}

/// Times to the second from 1970, which is as much as anyone reads of them.
/// Those that do not fit are kept exactly on the side, as are times within
/// the first second, since 0 stands for none.
#[derive(Default)]
struct Times {
    secs: Vec<u32>,
    odd: HashMap<u32, i64>,
}

const ODD: u32 = u32::MAX;

impl Times {
    fn push(&mut self, ms: i64) {
        self.secs.push(0);
        self.set(self.secs.len() as u32 - 1, ms);
    }

    fn set(&mut self, id: u32, ms: i64) {
        match secs(ms) {
            Some(s) => {
                self.secs[id as usize] = s;
                self.odd.remove(&id);
            }
            None => {
                self.secs[id as usize] = ODD;
                self.odd.insert(id, ms);
            }
        }
    }

    fn get(&self, id: u32) -> i64 {
        match self.secs[id as usize] {
            0 => NO_TIME,
            ODD => self.odd.get(&id).copied().unwrap_or(NO_TIME),
            s => i64::from(s) * 1000,
        }
    }

    /// Whether the time is kept in seconds, and not on the side.
    fn in_secs(&self, id: u32) -> bool {
        !matches!(self.secs[id as usize], 0 | ODD)
    }

    fn reserve(&mut self, n: usize) {
        self.secs.reserve_exact(n);
    }

    fn shrink(&mut self) {
        self.secs.shrink_to_fit();
        self.odd.shrink_to_fit();
    }
}

fn secs(ms: i64) -> Option<u32> {
    if ms == NO_TIME {
        return Some(0);
    }
    let s = ms.div_euclid(1000);
    (1..i64::from(ODD)).contains(&s).then_some(s as u32)
}

/// The time as the table keeps it, which is `exact` for when folders were made.
pub(super) fn kept_time(ms: i64, exact: bool) -> i64 {
    match secs(ms) {
        Some(0) => NO_TIME,
        Some(_) if exact => ms,
        Some(s) => i64::from(s) * 1000,
        None => ms,
    }
}

/// The bits of a folder's size that hold the milliseconds of when it was
/// made; those above hold its file id's digest.
const MS_BITS: u32 = 10;
const MS: u32 = (1 << MS_BITS) - 1;

/// A digest of a file id that fits beside a folder's milliseconds; 0 only
/// for none.
pub(super) fn id_digest(id: u64) -> u32 {
    if id == 0 { 0 } else { ((id.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> (32 + MS_BITS)) as u32).max(1) }
}

/// Sizes from this one up are kept in `big`.
const BIG: u32 = u32::MAX;
pub(super) struct Parents<'a> {
    table: &'a Table,
    run: usize,
}

impl Parents<'_> {
    /// The parent of `id`, which is no lower than the last one asked about.
    pub fn of(&mut self, id: u32) -> u32 {
        let firsts = &self.table.firsts;
        while self.run + 1 < firsts.len() && firsts[self.run + 1] <= id {
            self.run += 1;
        }
        self.table.owners[self.run]
    }
}

/// Comes before the two bytes of a name's length when one does not do.
const LONG_NAME: u8 = u8::MAX;
/// Stands for attributes kept with their item.
const RARE: u8 = u8::MAX;

pub(super) struct Table {
    pub root: PathBuf,
    /// Names, each kept once however many items share it.
    text: Vec<u8>,
    /// Where each item's name is in `text`, which keeps its length first.
    name_at: Vec<u32>,
    /// The first id of each run of items with the same parent, in order,
    /// and that parent.
    firsts: Vec<u32>,
    owners: Vec<u32>,
    size: Vec<u32>,
    big: HashMap<u32, u64>,
    modified: Times,
    created: Times,
    /// Which of `looks` each item's attributes are. Few sets of them are
    /// ever seen; items with one past the first `RARE` are kept in `rare`.
    attributes: Vec<u8>,
    looks: Vec<u32>,
    look_of: HashMap<u32, u8>,
    rare: HashMap<u32, u32>,
    flags: Vec<u8>,
    kids: HashMap<u32, Run>,
    /// Items added to a folder after its run.
    more: HashMap<u32, Vec<u32>>,
    dead: usize,
    /// Read in full, so it now grows by little at a time rather than doubling.
    steady: bool,
    /// Where each name read so far is, by its hash, until the table is read
    /// in full. A name such as `index.js` comes back thousands of times.
    same: HashMap<u64, u32>,
}

impl Table {
    pub fn new(root: PathBuf) -> Self {
        let mut t = Self {
            root,
            text: Vec::new(),
            name_at: Vec::new(),
            firsts: Vec::new(),
            owners: Vec::new(),
            size: Vec::new(),
            big: HashMap::new(),
            modified: Times::default(),
            created: Times::default(),
            attributes: Vec::new(),
            looks: Vec::new(),
            look_of: HashMap::new(),
            rare: HashMap::new(),
            same: HashMap::new(),
            flags: Vec::new(),
            kids: HashMap::new(),
            more: HashMap::new(),
            dead: 0,
            steady: false,
        };
        let root = Found {
            name: String::new(),
            kind: Kind::Dir,
            size: 0,
            modified: NO_TIME,
            created: NO_TIME,
            attributes: 0,
            descend: true,
            id: 0,
        };
        t.push(ROOT, &root);
        t
    }

    /// Makes room for about as many items, and as much text, as `other` holds.
    pub fn reserve_like(&mut self, other: &Table) {
        self.reserve(other.len() + other.len() / 16, other.text.len() + other.text.len() / 16);
    }

    fn reserve(&mut self, n: usize, text: usize) {
        self.text.reserve_exact(text);
        self.name_at.reserve_exact(n);
        // Runs are about a tenth as many as items.
        self.firsts.reserve_exact(n / 8);
        self.owners.reserve_exact(n / 8);
        self.size.reserve_exact(n);
        self.modified.reserve(n);
        self.created.reserve(n);
        self.attributes.reserve_exact(n);
        self.flags.reserve_exact(n);
    }

    pub fn len(&self) -> usize {
        self.name_at.len()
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
        if self.steady && (self.name_at.len() == self.name_at.capacity() || self.firsts.len() == self.firsts.capacity()) {
            let n = (self.len() / 64).max(1024);
            self.reserve(n, n * (self.text.len() / self.len().max(1) + 1));
            self.firsts.reserve_exact(n);
            self.owners.reserve_exact(n);
        }
        let id = self.len() as u32;
        self.set_name(id, &found.name);
        if self.owners.last() != Some(&parent) {
            self.firsts.push(id);
            self.owners.push(parent);
        }
        self.size.push(0);
        self.modified.push(found.modified);
        self.created.push(found.created);
        self.set_size(id, found);
        self.attributes.push(0);
        self.set_attributes(id, found.attributes);
        let shallow = found.kind == Kind::Dir && !found.descend;
        let low = if is_lower(&found.name) { LOWER } else { 0 };
        self.flags.push(kind_code(found.kind) | if shallow { SHALLOW } else { 0 } | low);
        if id != ROOT {
            if let Some(more) = self.more.get_mut(&parent) {
                more.push(id);
            } else {
                match self.kids.entry(parent).or_insert(Run { first: id, count: 0 }) {
                    run if run.first + run.count == id => run.count += 1,
                    _ => self.more.entry(parent).or_default().push(id),
                }
            }
        }
        id
    }

    /// Appends the name to the buffer; a new item's columns come after.
    fn set_name(&mut self, id: u32, name: &str) {
        if self.steady && self.text.capacity() - self.text.len() < name.len() + 3 {
            self.text.reserve_exact((self.text.len() / 64).max(name.len() + (1 << 16)));
        }
        let at = self.place_name(name);
        if id as usize == self.name_at.len() {
            self.name_at.push(at);
        } else {
            self.name_at[id as usize] = at;
        }
    }

    /// Where the name is in the buffer, added unless it is there already.
    fn place_name(&mut self, name: &str) -> u32 {
        let at = self.text.len() as u32;
        if !self.steady {
            let key = fx(name.as_bytes());
            if let Some(&was) = self.same.get(&key) {
                if self.stored(was) == name.as_bytes() {
                    return was;
                }
            }
            self.same.insert(key, at);
        }
        // Few names are longer than a byte can say.
        match u8::try_from(name.len()) {
            Ok(n) if n < LONG_NAME => self.text.push(n),
            _ => {
                self.text.push(LONG_NAME);
                self.text.extend_from_slice(&(name.len() as u16).to_le_bytes());
            }
        }
        self.text.extend_from_slice(name.as_bytes());
        at
    }

    /// The name whose length is at `at`.
    fn stored(&self, at: u32) -> &[u8] {
        let at = at as usize;
        let (from, len) = match self.text[at] {
            LONG_NAME => (at + 3, usize::from(u16::from_le_bytes([self.text[at + 1], self.text[at + 2]]))),
            n => (at + 1, usize::from(n)),
        };
        &self.text[from..from + len]
    }

    fn set_attributes(&mut self, id: u32, attributes: u32) {
        let look = match self.look_of.get(&attributes) {
            Some(&look) => look,
            None if self.looks.len() < usize::from(RARE) => {
                let look = self.looks.len() as u8;
                self.looks.push(attributes);
                self.look_of.insert(attributes, look);
                look
            }
            None => RARE,
        };
        self.attributes[id as usize] = look;
        if look == RARE {
            self.rare.insert(id, attributes);
        } else {
            self.rare.remove(&id);
        }
    }

    /// A folder has no size of its own, so its place holds the milliseconds
    /// of when it was made, which tell apart folders made in the same second,
    /// and its file id's digest, which tells apart those made at once.
    fn set_size(&mut self, id: u32, found: &Found) {
        if found.kind == Kind::Dir {
            let ms = if self.created.in_secs(id) { found.created.rem_euclid(1000) as u32 } else { 0 };
            self.size[id as usize] = ms | kept_id(found) << MS_BITS;
            self.big.remove(&id);
            return;
        }
        let size = if found.kind == Kind::File { found.size } else { 0 };
        if size >= u64::from(BIG) {
            self.size[id as usize] = BIG;
            self.big.insert(id, size);
        } else {
            self.size[id as usize] = size as u32;
            self.big.remove(&id);
        }
    }

    /// Memory held, roughly.
    #[cfg(test)]
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn bytes(&self) -> usize {
        fn map<K, V>(m: &HashMap<K, V>) -> usize {
            m.capacity() * (size_of::<(K, V)>() + 1)
        }
        let columns = (self.name_at.capacity() + self.firsts.capacity() + self.owners.capacity() + self.size.capacity()) * 4
            + (self.modified.secs.capacity() + self.created.secs.capacity()) * 4
            + self.attributes.capacity()
            + self.flags.capacity();
        let kids =
            map(&self.kids) + map(&self.more) + self.more.values().map(|m| m.capacity() * 4).sum::<usize>();
        let times = map(&self.modified.odd) + map(&self.created.odd);
        self.text.capacity() + columns + kids + map(&self.big) + map(&self.rare) + times
    }

    /// Gives back what was reserved for growth, once fully read. Items that
    /// come later then each add a sixty-fourth at most.
    pub fn shrink(&mut self) {
        self.steady = true;
        self.same = HashMap::new();
        self.text.shrink_to_fit();
        self.name_at.shrink_to_fit();
        self.firsts.shrink_to_fit();
        self.owners.shrink_to_fit();
        self.size.shrink_to_fit();
        self.big.shrink_to_fit();
        self.modified.shrink();
        self.created.shrink();
        self.attributes.shrink_to_fit();
        self.rare.shrink_to_fit();
        self.flags.shrink_to_fit();
        self.kids.shrink_to_fit();
        self.more.shrink_to_fit();
    }

    pub fn name(&self, id: u32) -> &str {
        text(self.stored(self.name_at[id as usize]))
    }

    /// `search::lower` of the name.
    pub fn lower(&self, id: u32) -> Cow<'_, str> {
        let name = self.name(id);
        if self.is_lower(id) { Cow::Borrowed(name) } else { Cow::Owned(lower(name)) }
    }

    /// Whether the name is its own lowercase.
    pub fn is_lower(&self, id: u32) -> bool {
        self.flags[id as usize] & LOWER != 0
    }

    pub fn parent(&self, id: u32) -> u32 {
        self.owners[self.firsts.partition_point(|&f| f <= id) - 1]
    }

    /// Each run of ids with the same parent among `ids`, in order, with
    /// that parent.
    pub fn runs(&self, ids: Range<usize>) -> impl Iterator<Item = (Range<usize>, u32)> + '_ {
        let from = self.firsts.partition_point(|&f| f as usize <= ids.start).saturating_sub(1);
        (from..self.firsts.len())
            .map(move |i| {
                let to = self.firsts.get(i + 1).map_or(self.len(), |&f| f as usize);
                ((self.firsts[i] as usize).max(ids.start)..to.min(ids.end), self.owners[i])
            })
            .take_while(move |(run, _)| run.start < ids.end)
    }

    /// Parents of ids asked for in rising order, from `id` on, found
    /// without a search each.
    pub fn parents_from(&self, id: u32) -> Parents<'_> {
        Parents { table: self, run: self.firsts.partition_point(|&f| f <= id).saturating_sub(1) }
    }

    pub fn kind(&self, id: u32) -> Kind {
        kind_from(self.flags[id as usize] & KIND).unwrap_or(Kind::File)
    }

    pub fn size(&self, id: u32) -> u64 {
        if self.kind(id) == Kind::Dir {
            return 0;
        }
        match self.size[id as usize] {
            BIG => self.big.get(&id).copied().unwrap_or(u64::from(BIG)),
            n => u64::from(n),
        }
    }

    pub fn modified(&self, id: u32) -> i64 {
        self.modified.get(id)
    }

    pub fn created(&self, id: u32) -> i64 {
        let t = self.created.get(id);
        if self.kind(id) == Kind::Dir && self.created.in_secs(id) { t + i64::from(self.size[id as usize] & MS) } else { t }
    }

    /// `Found::id` of a folder.
    pub fn file_id(&self, id: u32) -> u32 {
        if self.is_whole_dir(id) { self.size[id as usize] >> MS_BITS } else { 0 }
    }

    pub fn attributes(&self, id: u32) -> u32 {
        match self.attributes[id as usize] {
            RARE => self.rare.get(&id).copied().unwrap_or(0),
            look => self.looks[usize::from(look)],
        }
    }

    pub fn is_dead(&self, id: u32) -> bool {
        self.flags[id as usize] & DEAD != 0
    }

    /// A folder whose contents are in the table.
    pub fn is_whole_dir(&self, id: u32) -> bool {
        self.kind(id) == Kind::Dir && self.flags[id as usize] & SHALLOW == 0
    }

    pub fn children(&self, id: u32) -> impl Iterator<Item = u32> + '_ {
        let run = self.kids.get(&id).map_or(0..0, |k| k.first..k.first + k.count);
        let more = self.more.get(&id).map_or(&[][..], |m| &m[..]);
        run.chain(more.iter().copied()).filter(|c| !self.is_dead(*c))
    }

    /// How many items the folder has held, removed ones too.
    pub fn held(&self, id: u32) -> usize {
        self.kids.get(&id).map_or(0, |k| k.count as usize) + self.more.get(&id).map_or(0, Vec::len)
    }

    /// The item inside `id` whose name is `lower` in lowercase.
    pub fn child(&self, id: u32, lower: &str) -> Option<u32> {
        self.children(id).find(|c| folds_to(self.name(*c), lower))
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
        let mut parents = self.parents_from(1);
        for id in 1..n as u32 {
            let i = id as usize;
            if self.is_dead(id) {
                continue;
            }
            let p = parents.of(id) as usize;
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
            && self.modified(id) == kept_time(found.modified, false)
            && self.created(id) == kept_time(found.created, self.kind(id) == Kind::Dir)
            && self.attributes(id) == found.attributes
            && self.file_id(id) == kept_id(found)
    }

    /// Takes in what was read again for an item that is still there.
    pub fn update(&mut self, id: u32, found: &Found) {
        let i = id as usize;
        if self.name(id) != found.name {
            self.set_name(id, &found.name);
            self.flags[i] = self.flags[i] & !LOWER | if is_lower(&found.name) { LOWER } else { 0 };
        }
        self.modified.set(id, found.modified);
        self.created.set(id, found.created);
        self.set_size(id, found);
        self.set_attributes(id, found.attributes);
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
            self.more.remove(&at);
            self.big.remove(&at);
            self.rare.remove(&at);
            self.modified.odd.remove(&at);
            self.created.odd.remove(&at);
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
        t.reserve_like(self);
        for &old in &order[1..] {
            let found = self.found(old);
            new_id[old as usize] = t.push(new_id[self.parent(old) as usize], &found);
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
            id: self.file_id(id),
        }
    }

    /// A deflated copy with a versioned header, without tombstones.
    #[cfg(test)]
    pub fn encode(&self) -> std::io::Result<Vec<u8>> {
        Ok(self.encode_to(std::io::Cursor::new(Vec::new()))?.into_inner())
    }

    /// Writes the copy as it goes, so that it never needs to be in memory whole.
    pub fn encode_to<W: Write + Seek>(&self, w: W) -> std::io::Result<W> {
        const CHUNK: usize = 1 << 16;
        let order = self.order();
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .large_file(self.text.len() + order.len() * 40 > u32::MAX as usize / 2);
        let failed = |e: zip::result::ZipError| std::io::Error::other(e.to_string());
        let mut zip = zip::ZipWriter::new(w);
        zip.start_file("index", options).map_err(failed)?;
        let mut out = Vec::with_capacity(CHUNK + 1024);
        out.extend_from_slice(MAGIC);
        out.push(VERSION);
        put_text(&mut out, &self.root.to_string_lossy());
        put(&mut out, order.len() as u64 - 1);
        let mut new_id = vec![0u32; self.len()];
        for (n, &old) in order.iter().enumerate().skip(1) {
            new_id[old as usize] = n as u32;
            let i = old as usize;
            put(&mut out, u64::from(n as u32 - new_id[self.parent(old) as usize]));
            put_text(&mut out, self.name(old));
            out.push(self.flags[i] & !(DEAD | LOWER));
            put(&mut out, u64::from(self.attributes(i as u32)));
            match self.kind(old) {
                Kind::File => put(&mut out, self.size(old)),
                Kind::Dir => put(&mut out, u64::from(self.file_id(old))),
                Kind::Link => {}
            }
            put_i64(&mut out, self.modified(old));
            put_i64(&mut out, self.created(old));
            if out.len() >= CHUNK {
                zip.write_all(&out)?;
                out.clear();
            }
        }
        zip.write_all(&out)?;
        zip.finish().map_err(failed)
    }

    /// Reads what `encode`, or an earlier version, wrote; `None` for anything
    /// damaged.
    #[cfg(test)]
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        Self::decode_from(std::io::Cursor::new(bytes))
    }

    /// Reads a copy as it goes, never holding more of it than a buffer.
    pub fn decode_from<R: Read + Seek>(from: R) -> Option<Self> {
        let mut zip = zip::ZipArchive::new(from).ok()?;
        let part = zip.by_name("index").ok()?;
        let size = part.size();
        let mut r = Reader { from: BufReader::with_capacity(1 << 16, part), text: Vec::new() };
        if r.take(4)? != MAGIC {
            return None;
        }
        let version = r.take(1)?[0];
        if !(1..=VERSION).contains(&version) {
            return None;
        }
        let mut t = Table::new(PathBuf::from(r.text()?));
        let count = r.u64()?;
        // Every item takes several bytes, so a count beyond that is damage.
        if count > size {
            return None;
        }
        let count = u32::try_from(count).ok()?;
        // Names make up most of what was written, but many repeat.
        t.reserve(count as usize + 1, size as usize / 3);
        for n in 1..=count {
            let parent = n.checked_sub(u32::try_from(r.u64()?).ok()?)?;
            let name = r.text()?.to_owned();
            let flags = r.take(1)?[0];
            let kind = kind_from(flags & KIND)?;
            if name.is_empty() || flags & DEAD != 0 || t.kind(parent) != Kind::Dir {
                return None;
            }
            let attributes = u32::try_from(r.u64()?).ok()?;
            let size = if kind == Kind::File { r.u64()? } else { 0 };
            let id = match kind {
                Kind::Dir if version > 1 => u32::try_from(r.u64()?).ok().filter(|id| id >> (32 - MS_BITS) == 0)?,
                _ => 0,
            };
            let (modified, created) = (r.i64()?, r.i64()?);
            let descend = flags & SHALLOW == 0;
            t.push(parent, &Found { name, kind, size, modified, created, attributes, descend, id });
        }
        t.shrink();
        r.at_end().then_some(t)
    }
}

/// The file id as the table keeps it.
fn kept_id(found: &Found) -> u32 {
    if found.kind == Kind::Dir && found.descend { found.id } else { 0 }
}

/// A quick hash, good enough to find repeated names.
fn fx(bytes: &[u8]) -> u64 {
    let mut h = bytes.len() as u64;
    for chunk in bytes.chunks(8) {
        let mut word = [0u8; 8];
        word[..chunk.len()].copy_from_slice(chunk);
        h = (h.rotate_left(5) ^ u64::from_le_bytes(word)).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
    }
    h
}

/// Whether `search::lower` leaves the name as it is.
fn is_lower(name: &str) -> bool {
    if name.is_ascii() { !name.bytes().any(|b| b.is_ascii_uppercase()) } else { lower(name) == name }
}

/// Whether `search::lower(name)` is `low`, which is itself lowercase.
fn folds_to(name: &str, low: &str) -> bool {
    if name.is_ascii() { name.eq_ignore_ascii_case(low) } else { lower(name) == low }
}

/// `search::lower(name)` of a name that is not its own lowercase, in `buf`.
pub(super) fn lower_in<'a>(name: &str, buf: &'a mut String) -> &'a str {
    buf.clear();
    if name.is_ascii() {
        buf.push_str(name);
        buf.make_ascii_lowercase();
    } else {
        buf.extend(name.chars().flat_map(char::to_lowercase));
    }
    buf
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

struct Reader<R> {
    from: R,
    text: Vec<u8>,
}

impl<R: BufRead> Reader<R> {
    fn byte(&mut self) -> Option<u8> {
        let b = *self.from.fill_buf().ok()?.first()?;
        self.from.consume(1);
        Some(b)
    }

    fn take(&mut self, n: usize) -> Option<&[u8]> {
        self.text.resize(n, 0);
        self.from.read_exact(&mut self.text).ok()?;
        Some(&self.text)
    }

    fn u64(&mut self) -> Option<u64> {
        let mut v = 0u64;
        for shift in (0..64).step_by(7) {
            let b = self.byte()?;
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

    fn text(&mut self) -> Option<&str> {
        // A longer one is damage, which must not be read into memory.
        let len = usize::try_from(self.u64()?).ok().filter(|&n| n <= 1 << 16)?;
        std::str::from_utf8(self.take(len)?).ok()
    }

    fn at_end(&mut self) -> bool {
        self.from.fill_buf().is_ok_and(|b| b.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(name: &str, kind: Kind) -> Found {
        Found { name: name.into(), kind, size: 7, modified: 1, created: -2, attributes: 0x20, descend: true, id: 0 }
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
        assert_eq!((t.name(f), &*t.lower(f), &*t.lower(b)), ("Ünï.TXT", "ünï.txt", "b"));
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
        assert!(!t.is_lower(f));
        t.update(f, &Found { size: 9, ..item("ünï.txt", Kind::File) });
        assert_eq!((t.name(f), &*t.lower(f), t.size(f)), ("ünï.txt", "ünï.txt", 9));
        assert!(t.is_lower(f));
        t.update(f, &item("ÜNÏ.txt", Kind::File));
        assert_eq!((&*t.lower(f), t.is_lower(f)), ("ünï.txt", false));
        let mut buf = String::new();
        assert_eq!((lower_in("ÜNÏ.txt", &mut buf), t.child(1, "ünï.txt")), ("ünï.txt", Some(f)));
        assert_eq!(lower_in("Read.ME", &mut buf), "read.me");
    }

    #[test]
    fn parents_are_kept_for_items_added_in_any_order() {
        let mut t = Table::new(PathBuf::from("/r"));
        let (a, b) = (t.push(ROOT, &item("a", Kind::Dir)), t.push(ROOT, &item("b", Kind::Dir)));
        let kids: Vec<(u32, u32)> = (0..6).map(|i| {
            let up = if i % 3 == 0 { a } else { b };
            (t.push(up, &item(&format!("k{i}"), Kind::File)), up)
        }).collect();
        let late = t.push(ROOT, &item("late", Kind::File));
        let mut parents = t.parents_from(a);
        for &(id, up) in &kids {
            assert_eq!((t.parent(id), parents.of(id)), (up, up));
        }
        assert_eq!((t.parent(a), t.parent(late), t.parents_from(late).of(late)), (ROOT, ROOT, ROOT));
        let back = Table::decode(&t.encode().unwrap()).unwrap();
        assert_eq!(back.path(back.locate(Path::new("/r/b/k4")).unwrap()), Path::new("/r/b/k4"));
        assert!(back.firsts.len() < back.len());
    }

    #[test]
    fn a_name_shared_by_many_items_is_kept_once() {
        let mut t = Table::new(PathBuf::from("/r"));
        let (a, b) = (t.push(ROOT, &item("a", Kind::Dir)), t.push(ROOT, &item("b", Kind::Dir)));
        let (x, y) = (t.push(a, &item("index.js", Kind::File)), t.push(b, &item("index.js", Kind::File)));
        // Each name is kept after its length, the root's empty one too.
        assert_eq!(t.text.len(), "abindex.js".len() + 4);
        t.update(y, &item("main.js", Kind::File));
        assert_eq!((t.name(x), t.name(y)), ("index.js", "main.js"));
        let back = Table::decode(&t.encode().unwrap()).unwrap();
        assert_eq!(back.text.len(), "abindex.jsmain.js".len() + 5);
        let long = "n".repeat(300);
        let z = t.push(a, &item(&long, Kind::File));
        assert_eq!((t.name(z), t.name(x)), (long.as_str(), "index.js"));
        let back = Table::decode(&t.encode().unwrap()).unwrap();
        assert_eq!(back.name(back.locate(&Path::new("/r/a").join(&long)).unwrap()), long);
        assert_eq!(back.path(back.locate(Path::new("/r/b/main.js")).unwrap()), Path::new("/r/b/main.js"));
        assert!(back.same.is_empty());
    }

    #[test]
    fn large_sizes_and_far_times_are_kept() {
        let (mut t, [a, f, ..]) = sample();
        let huge = 5u64 << 40;
        let g = t.push(a, &Found { size: huge, modified: NO_TIME, created: -11_644_473_600_000, ..item("g", Kind::File) });
        t.update(f, &Found { size: u64::from(u32::MAX), modified: 1_700_000_000_123, ..item("Ünï.TXT", Kind::File) });
        assert_eq!((t.size(g), t.modified(g), t.created(g)), (huge, NO_TIME, -11_644_473_600_000));
        // Times are kept to the second.
        assert_eq!((t.size(f), t.modified(f)), (u64::from(u32::MAX), 1_700_000_000_000));
        assert!(t.holds(f, &Found { size: u64::from(u32::MAX), modified: 1_700_000_000_999, ..item("Ünï.TXT", Kind::File) }));
        let found = Found { size: huge, modified: NO_TIME, created: -11_644_473_600_000, ..item("g", Kind::File) };
        assert!(t.holds(g, &found));
        // Far times are kept as they are.
        t.update(g, &Found { modified: i64::MAX, created: i64::MIN + 1, ..found });
        assert_eq!((t.modified(g), t.created(g)), (i64::MAX, i64::MIN + 1));
        t.update(f, &Found { size: 3, ..item("Ünï.TXT", Kind::File) });
        assert_eq!(t.size(f), 3);
        let back = Table::decode(&t.encode().unwrap()).unwrap();
        let copied = back.locate(Path::new("/r/A/g")).unwrap();
        assert_eq!((back.size(copied), back.modified(copied)), (huge, i64::MAX));
        t.remove(g);
        assert!(t.big.is_empty() && !t.modified.odd.contains_key(&g) && !t.created.odd.contains_key(&g));
        let pinned = t.push(ROOT, &Found { attributes: 0x8_0020, ..item("pinned", Kind::File) });
        let back = Table::decode(&t.encode().unwrap()).unwrap();
        assert_eq!(back.attributes(back.locate(Path::new("/r/pinned")).unwrap()), 0x8_0020);
        t.update(pinned, &Found { attributes: 0x20, ..item("pinned", Kind::File) });
        assert!(t.attributes(pinned) == 0x20 && t.rare.is_empty());
        // Past the sets kept by number, each is kept with its item.
        let many: Vec<u32> = (0..300).map(|i| t.push(ROOT, &Found { attributes: 0x1000 + i, ..item(&format!("m{i}"), Kind::File) })).collect();
        assert!(!t.rare.is_empty());
        let back = Table::decode(&t.encode().unwrap()).unwrap();
        for (i, id) in many.into_iter().enumerate() {
            assert_eq!(t.attributes(id), 0x1000 + i as u32);
            assert_eq!(back.attributes(back.locate(&Path::new("/r").join(format!("m{i}"))).unwrap()), 0x1000 + i as u32);
        }
    }

    #[test]
    fn folders_keep_their_file_id_beside_when_they_were_made() {
        let made = 1_700_000_000_123;
        let dir = Found { created: made, id: id_digest(42), ..item("d", Kind::Dir) };
        let mut t = Table::new(PathBuf::from("/r"));
        let d = t.push(ROOT, &dir);
        assert_eq!((t.created(d), t.file_id(d), t.size(d)), (made, id_digest(42), 0));
        assert!(id_digest(42) != id_digest(43) && t.holds(d, &dir));
        assert!(!t.holds(d, &Found { id: id_digest(43), ..dir.clone() }));
        // Only folders whose contents are indexed keep one.
        let cloud = t.push(ROOT, &Found { name: "c".into(), descend: false, ..dir.clone() });
        let file = t.push(ROOT, &Found { id: 5, ..item("f", Kind::File) });
        assert_eq!((t.file_id(cloud), t.file_id(file)), (0, 0));
        for back in [t.compacted(), Table::decode(&t.encode().unwrap()).unwrap()] {
            let b = back.locate(Path::new("/r/d")).unwrap();
            assert_eq!((back.created(b), back.file_id(b)), (made, id_digest(42)));
        }
        assert!(id_digest(0) == 0 && id_digest(1) != 0 && id_digest(u64::MAX) >> (32 - MS_BITS) == 0);
    }

    #[test]
    fn copies_from_before_file_ids_are_read_without_them() {
        let mut out = MAGIC.to_vec();
        out.push(1);
        put_text(&mut out, "/r");
        put(&mut out, 2);
        // A folder, then a file inside it.
        for (name, kind) in [("d", Kind::Dir), ("f", Kind::File)] {
            put(&mut out, 1);
            put_text(&mut out, name);
            out.push(kind_code(kind));
            put(&mut out, 0x20);
            if kind == Kind::File {
                put(&mut out, 7);
            }
            put_i64(&mut out, 1_000);
            put_i64(&mut out, 2_000);
        }
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        zip.start_file("index", zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(&out).unwrap();
        let back = Table::decode(&zip.finish().unwrap().into_inner()).unwrap();
        let (d, f) = (back.locate(Path::new("/r/d")).unwrap(), back.locate(Path::new("/r/d/f")).unwrap());
        assert_eq!((back.file_id(d), back.created(d), back.size(f)), (0, 2_000, 7));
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
