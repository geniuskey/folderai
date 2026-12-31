//! Two folders compared item by item, and a sync that makes them alike.
//! Either side may also be a ZIP, 7z or RAR archive, read like a folder
//! without being extracted; nothing is ever synced into or out of one.
//!
//! The comparison first reads names, sizes and times, which is all it shows
//! until `read_contents` has read the files that need it: only the content
//! mode reads files, and only local ones. A sync is always a plan that
//! the user has seen: each step is checked against what the comparison found
//! before it runs, nothing is overwritten (what a copy replaces and what a
//! mirror removes go to the Recycle Bin), and contents that are only in the
//! cloud are never read.

use crate::agent;
use crate::archive::formats::{self, Format, Raw, Sink};
use crate::archive::entries::safe_parts;
use crate::dupes::{self, hash, par_map};
use crate::history::Change;
use crate::listing::Shown;
use crate::ops::{self, Below, Report, Stamp};
use crate::progress::Progress;
use crate::scan::{kind_of, modified_ms, Kind};
use crate::{lock, paths, platform, text_edit, Code, Error, PathKey, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError, RwLock, RwLockReadGuard};
use std::time::{Duration, Instant};

/// FAT and exFAT keep times to two seconds.
const TOLERANCE_MS: i64 = 2_000;
/// What daylight saving time does to the times that FAT keeps in local time.
const HOUR_MS: i64 = 3_600_000;
/// Read from each file at a time: large enough that a disk is not sent back and forth between the two.
const BUFFER: usize = 1 << 20;
/// How often what the contents turned out to be is shown while they are read.
const SETTLE: Duration = Duration::from_millis(250);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum By {
    Time,
    /// Files of the same size are also read.
    #[default]
    Content,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Options {
    pub by: By,
    /// Times a whole hour apart count as the same.
    pub ignore_hour: bool,
    /// Text files that read the same but for their line endings, encoding or
    /// byte order mark count as the same. Only with `By::Content`, and never in an archive.
    pub text: bool,
    /// The names to compare, as `Names` reads them: the rest is not even listed.
    pub names: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Side {
    Left,
    Right,
}

impl Side {
    const BOTH: [Side; 2] = [Side::Left, Side::Right];

    fn i(self) -> usize {
        self as usize
    }

    fn other(self) -> Self {
        if self == Side::Left { Side::Right } else { Side::Left }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum State {
    LeftOnly,
    RightOnly,
    LeftNewer,
    RightNewer,
    Same,
    /// The same time but not the same size or contents, or a file and a folder.
    Differs,
    /// A folder on both sides with differences further down.
    Inside,
    /// Links, and folders that could not or must not be read.
    Skipped,
    /// Files whose contents are still to be read, and folders that differ in nothing else so far.
    Pending,
}

/// How an item compares, from the side that shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Mark {
    /// Not on the other side.
    Here,
    Newer,
    Older,
    Same,
    Differs,
    Inside,
    Skipped,
    Pending,
}

#[derive(Clone, Debug)]
struct Item {
    name: OsString,
    stamp: Stamp,
    /// All files below a folder that is only on one side.
    size: u64,
    /// Reading it would make a sync provider fetch it.
    online: bool,
}

/// What reading both files of a pair found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Verdict {
    /// The same bytes.
    Same,
    /// The same text in other bytes, where `Options::text` asks for it.
    SameText,
    Differs,
    /// One of them could not be read: it must not appear verified or be synced.
    Unread,
}

struct Pair {
    /// The folded name both sides share, or `exact_key` of a name that only pairs with itself.
    key: String,
    items: [Option<Item>; 2],
    state: State,
    /// The folder of a pair of folders.
    sub: Option<usize>,
    /// Kept so that comparing the same two files again need not read them.
    verdict: Option<Verdict>,
}

struct Folder {
    paths: [PathBuf; 2],
    /// Below the roots, as the left side names it.
    rel: PathBuf,
    /// The keys of the pairs that lead to it, joined with `/`.
    key: String,
    /// In the order of their keys.
    pairs: Vec<Pair>,
    /// The pair in its parent folder.
    parent: Option<(usize, usize)>,
    /// `Live::revision` when a state in it last changed.
    revision: u64,
}

/// Counts of items that are not folders on both sides.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    pub left_only: usize,
    pub right_only: usize,
    pub left_newer: usize,
    pub right_newer: usize,
    pub differs: usize,
    pub same: usize,
    pub skipped: usize,
    /// Files still to be read.
    pub pending: usize,
}

/// An archive's entries as folders of items, by their folded path below it joined with `/`.
struct Packed {
    root: PathBuf,
    format: Format,
    raws: Vec<Raw>,
    folders: HashMap<String, Vec<Item>>,
    /// The raw entry of each file, by the same paths.
    files: HashMap<String, usize>,
}

impl Packed {
    fn open(root: &Path) -> Result<Self> {
        let (format, raws) = formats::entries(root)?;
        let mut packed = Packed { root: root.to_path_buf(), format, raws: vec![], folders: HashMap::new(), files: HashMap::new() };
        packed.folders.insert(String::new(), vec![]);
        for (i, raw) in raws.iter().enumerate() {
            let Some(parts) = safe_parts(&raw.name) else { continue };
            if raw.link {
                continue;
            }
            let modified = raw.modified.unwrap_or(i64::MIN);
            let folded: Vec<String> = parts.iter().map(|part| fold(part)).collect();
            for n in 1..=parts.len() {
                let name = parts[n - 1];
                let implied = n < parts.len();
                let key = folded[..n].join("/");
                let item = if implied || raw.dir {
                    packed.folders.entry(key).or_default();
                    // A folder only implied by a path has no time of its own.
                    let modified = if implied { i64::MIN } else { modified };
                    Item { name: name.into(), stamp: Stamp { kind: Kind::Dir, size: 0, modified, below: None }, size: 0, online: false }
                } else {
                    packed.files.insert(key, i);
                    // What cannot be read here is never taken to be the same.
                    let online = raw.encrypted || raw.method || raw.bomb;
                    Item { name: name.into(), stamp: Stamp { kind: Kind::File, size: raw.size, modified, below: None }, size: raw.size, online }
                };
                let items = packed.folders.entry(folded[..n - 1].join("/")).or_default();
                match items.iter().position(|x| key_of(&x.name) == folded[n - 1]) {
                    // A folder named by its own entry keeps that entry's time.
                    Some(_) if implied => {}
                    Some(at) => items[at] = item,
                    None => items.push(item),
                }
            }
        }
        packed.raws = raws;
        Ok(packed)
    }

    fn key(&self, dir: &Path) -> Option<String> {
        let below = dir.strip_prefix(&self.root).ok()?;
        Some(below.components().map(|c| key_of(c.as_os_str())).collect::<Vec<_>>().join("/"))
    }

    fn items(&self, dir: &Path) -> Result<Vec<Item>> {
        let key = self.key(dir).ok_or_else(|| Error::new(Code::NotFound, dir.display().to_string()))?;
        self.folders.get(&key).cloned().ok_or_else(|| Error::new(Code::NotFound, dir.display().to_string()))
    }

    /// Bytes of the files below a folder that `names` let through, and whether any cannot be read.
    fn measure(&self, dir: &Path, rel: &Path, names: Option<&Names>) -> (u64, bool) {
        let prefix = self.key(dir).map(|k| k + "/").unwrap_or_default();
        let passes = |below: &str| {
            names.is_none_or(|names| {
                let parts: Vec<&str> = below.split('/').collect();
                let mut within = rel.to_path_buf();
                parts.iter().enumerate().all(|(i, part)| {
                    let passed = names.pass_in(&within, part, i + 1 < parts.len());
                    within.push(part);
                    passed
                })
            })
        };
        self.files.iter().filter(|(path, _)| path.strip_prefix(&prefix).is_some_and(passes)).fold((0, false), |(size, online), (_, &i)| {
            let raw = &self.raws[i];
            (size + raw.size, online || raw.encrypted || raw.method || raw.bomb)
        })
    }

    /// Hashes of the files at `paths`, reading the archive once; those that cannot be read are left out.
    fn hashes(&self, paths: &[&PathBuf], progress: &Progress) -> Result<HashMap<PathBuf, [u8; 32]>> {
        let mut wanted: Vec<(usize, PathBuf)> =
            paths.iter().filter_map(|p| Some((*self.files.get(&self.key(p)?)?, (*p).clone()))).collect();
        wanted.sort_by_key(|(i, _)| *i);
        wanted.dedup_by_key(|(i, _)| *i);
        let indexes: Vec<usize> = wanted.iter().map(|(i, _)| *i).collect();
        let mut sink = Hashing { progress, current: None, done: HashMap::new() };
        formats::read(&self.root, self.format, &self.raws, &indexes, &mut sink)?;
        progress.check()?;
        Ok(wanted.into_iter().filter_map(|(i, path)| Some((path, sink.done.remove(&i)?))).collect())
    }
}

struct Hashing<'a> {
    progress: &'a Progress,
    current: Option<Sha256>,
    done: HashMap<usize, [u8; 32]>,
}

impl Sink for Hashing<'_> {
    fn begin(&mut self, _: usize, _: &Raw) -> Result<()> {
        self.current = Some(Sha256::new());
        Ok(())
    }
    fn data(&mut self, bytes: &[u8]) -> Result<()> {
        self.progress.copied(bytes.len() as u64);
        if let Some(h) = &mut self.current {
            h.update(bytes);
        }
        Ok(())
    }
    fn end(&mut self, index: usize, failure: Option<Error>) {
        if let (Some(h), None) = (self.current.take(), failure) {
            self.done.insert(index, h.finalize().into());
        }
    }
    fn stopped(&self) -> bool {
        self.progress.is_cancelled()
    }
}

pub struct Comparison {
    roots: [PathBuf; 2],
    /// The sides that are archives.
    packed: [Option<Packed>; 2],
    options: Options,
    names: Option<Names>,
    /// What changes while the contents are read.
    live: RwLock<Live>,
}

struct Live {
    /// Each after its parent.
    folders: Vec<Folder>,
    summary: Summary,
    /// Counts each time states changed.
    revision: u64,
}

/// Where a comparison is, for those who show it while its contents are read.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub summary: Summary,
    pub revision: u64,
    /// The folders, as `rows` numbers them, with a state that changed after the revision asked about.
    pub changed: Vec<usize>,
}

/// One side of a row of the two folders lined up.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryItem {
    pub name: String,
    pub folder: bool,
    /// All files below, for a folder only on this side; nothing for other folders.
    pub size: Option<u64>,
    pub modified: Option<i64>,
    pub online: bool,
}

/// An item and the one of the same name on the other side, as a two-pane compare lines them up.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    /// What tells it from the other rows of its folder.
    pub key: String,
    pub items: [Option<EntryItem>; 2],
    pub state: State,
    /// The pair's folder, to list next, for folders on both sides.
    pub sub: Option<usize>,
    /// Where it is, to ask for a sync of only some items.
    pub at: [usize; 2],
}

/// A folder of the comparison on both sides, with its items lined up.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Rows {
    pub paths: [PathKey; 2],
    pub entries: Vec<Entry>,
}

/// What the comparison says about the items of one folder.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct View {
    pub side: Side,
    /// By the key of each pair: see `Pair::key`.
    pub items: HashMap<String, Mark>,
    /// The same folder on the other side.
    pub other: PathKey,
    /// Items only on the other side.
    pub missing: usize,
}

impl View {
    /// How the item of this name compares.
    pub fn mark(&self, name: &OsStr) -> Option<Mark> {
        self.items.get(&exact_key(name)).or_else(|| self.items.get(&key_of(name))).copied()
    }
}

/// A page of the same pairs counted in the summary. Keep the exact native
/// paths on both sides, even where their spelling differs.
#[derive(Serialize)]
pub struct Results {
    total: usize,
    rows: Vec<ResultRow>,
}

#[derive(Serialize)]
struct ResultRow {
    /// The keys of the rows that lead to it and its own, joined with `/`.
    key: String,
    state: State,
    /// Where it is, to ask for a sync of only some items.
    at: [usize; 2],
    sides: [Option<ResultItem>; 2],
}

#[derive(Serialize)]
struct ResultItem {
    path: PathKey,
    relative: String,
    kind: Kind,
    size: u64,
    modified: Option<i64>,
    online: bool,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Filter {
    state: Option<State>,
    differences: bool,
    query: String,
    offset: usize,
    /// Only items on one side.
    orphans: bool,
}

/// Nearest differing byte at or beyond start in the chosen direction.
/// Only read local regular files and keep memory bounded regardless of size.
pub fn byte_difference(left: &Path, right: &Path, start: u64, reverse: bool, progress: &Progress) -> Result<Option<u64>> {
    use std::io::{Seek, SeekFrom};
    let open = |path: &Path| -> Result<_> {
        if !fs::symlink_metadata(paths::io(path))?.is_file() {
            return Err(Code::LinkUnsupported.into());
        }
        Ok(platform::open_present(path)?)
    };
    let (mut a, mut b) = (open(left)?, open(right)?);
    let (la, lb) = (a.metadata()?.len(), b.metadata()?.len());
    progress.check()?;
    let common = la.min(lb);
    let total = la.max(lb);
    if total == 0 || (!reverse && start >= total) {
        return Ok(None);
    }
    let start = start.min(total - 1);
    if start >= common {
        return Ok(Some(start));
    }
    let (mut x, mut y) = (vec![0; 128 * 1024], vec![0; 128 * 1024]);
    let (mut low, mut high) = if reverse { (0, start + 1) } else { (start, common) };
    while low < high {
        progress.check()?;
        let n = (high - low).min(x.len() as u64);
        let offset = if reverse { high - n } else { low };
        if reverse || offset == start {
            a.seek(SeekFrom::Start(offset))?;
            b.seek(SeekFrom::Start(offset))?;
        }
        let len = n as usize;
        a.read_exact(&mut x[..len])?;
        b.read_exact(&mut y[..len])?;
        if x[..len] != y[..len] {
            let mut pairs = x[..len].iter().zip(&y[..len]);
            let at = if reverse { pairs.rposition(|(l, r)| l != r) } else { pairs.position(|(l, r)| l != r) };
            return Ok(at.map(|i| offset + i as u64));
        }
        if reverse {
            high -= n;
        } else {
            low += n;
        }
    }
    Ok((!reverse && la != lb).then_some(common))
}

/// As many equal bytes as show that two files run alongside again.
const ANCHOR: usize = 16;
/// How far from a difference every way of running alongside again is tried,
/// and how far only bytes put in, taken out or replaced one for one.
const NEAR: usize = 64;
const FAR: usize = 64 << 10;
/// Files up to this size are laid side by side wherever their bytes run alongside; larger ones byte for byte at the same place.
const ALIGNED: u64 = 64 << 20;
const RUNS: usize = 100_000;

/// A stretch of two files beside each other: `len` bytes of each from `at`,
/// the same in both or not. Where they differ either side may be shorter, or
/// have nothing.
#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Run {
    pub at: [u64; 2],
    pub len: [u64; 2],
    pub same: bool,
}

/// Two files beside each other from start to end. `differing` counts the
/// places where a byte differs or only one file has one. Past very many runs
/// the rest is one that differs, whatever is in it.
#[derive(Serialize, Debug)]
pub struct Alignment {
    pub runs: Vec<Run>,
    pub sizes: [u64; 2],
    pub differing: u64,
}

fn push(runs: &mut Vec<Run>, at: [u64; 2], len: [u64; 2], same: bool) {
    if len == [0, 0] {
        return;
    }
    match runs.last_mut() {
        Some(last) if last.same == same => last.len = [last.len[0] + len[0], last.len[1] + len[1]],
        _ => runs.push(Run { at, len, same }),
    }
}

/// How many bytes to pass over on each side of a difference until the two run
/// alongside again: the nearest way there is, or a stretch of both if none is
/// near enough.
fn resync(l: &[u8], r: &[u8]) -> (usize, usize) {
    let anchored = |a: usize, b: usize| {
        if a > l.len() || b > r.len() {
            return false;
        }
        let n = ANCHOR.min(l.len() - a).min(r.len() - b);
        n > 0 && (n == ANCHOR || l.len() - a == r.len() - b) && l[a..a + n] == r[b..b + n]
    };
    for d in 1..=FAR.min(l.len().max(r.len())) {
        if d <= NEAR {
            for k in 0..=d {
                if anchored(d, k) {
                    return (d, k);
                }
                if anchored(k, d) {
                    return (k, d);
                }
            }
        } else if let Some(found) = [(d, 0), (0, d), (d, d)].into_iter().find(|&(a, b)| anchored(a, b)) {
            return found;
        }
    }
    (FAR.min(l.len()), FAR.min(r.len()))
}

fn aligned(l: &[u8], r: &[u8], progress: &Progress) -> Result<(Vec<Run>, u64)> {
    let (mut i, mut j, mut differing) = (0, 0, 0);
    let mut runs = Vec::new();
    loop {
        let n = l[i..].iter().zip(&r[j..]).take_while(|(a, b)| a == b).count();
        push(&mut runs, [i as u64, j as u64], [n as u64; 2], true);
        (i, j) = (i + n, j + n);
        let (a, b) = if i == l.len() || j == r.len() || runs.len() >= RUNS {
            (l.len() - i, r.len() - j)
        } else {
            resync(&l[i..], &r[j..])
        };
        if (a, b) == (0, 0) {
            return Ok((runs, differing));
        }
        progress.check()?;
        let both = a.min(b);
        differing += (a.max(b) - both + l[i..i + both].iter().zip(&r[j..j + both]).filter(|(x, y)| x != y).count()) as u64;
        push(&mut runs, [i as u64, j as u64], [a as u64, b as u64], false);
        (i, j) = (i + a, j + b);
    }
}

/// Two files byte for byte at the same place, read as they go: a stretch that
/// differs ends where [`ANCHOR`] bytes are the same again.
fn in_place(a: &mut impl Read, b: &mut impl Read, sizes: [u64; 2], progress: &Progress) -> Result<(Vec<Run>, u64)> {
    let common = sizes[0].min(sizes[1]);
    let (mut x, mut y) = (vec![0; BUFFER], vec![0; BUFFER]);
    let (mut runs, mut differing) = (Vec::new(), sizes[0].abs_diff(sizes[1]));
    // Where the stretch being read began, whether it is the same, and how many equal bytes end one that differs.
    let (mut from, mut same, mut equal) = (0u64, true, 0u64);
    let mut at = 0u64;
    progress.expect(common * 2);
    while at < common {
        progress.check()?;
        let n = (common - at).min(BUFFER as u64) as usize;
        a.read_exact(&mut x[..n])?;
        b.read_exact(&mut y[..n])?;
        if !(same && x[..n] == y[..n]) && runs.len() < RUNS {
            for (k, (p, q)) in x[..n].iter().zip(&y[..n]).enumerate() {
                let here = at + k as u64;
                if p != q {
                    differing += 1;
                    if same {
                        push(&mut runs, [from; 2], [here - from; 2], true);
                        (from, same) = (here, false);
                    }
                    equal = 0;
                } else if !same {
                    equal += 1;
                    if equal == ANCHOR as u64 {
                        let end = here + 1 - equal;
                        push(&mut runs, [from; 2], [end - from; 2], false);
                        (from, same) = (end, true);
                    }
                }
            }
        } else if runs.len() >= RUNS {
            differing += x[..n].iter().zip(&y[..n]).filter(|(p, q)| p != q).count() as u64;
            if same {
                push(&mut runs, [from; 2], [at - from; 2], true);
                (from, same) = (at, false);
            }
        }
        progress.copied(2 * n as u64);
        at += n as u64;
    }
    let ends_same = same && sizes[0] == sizes[1];
    if !ends_same && same {
        push(&mut runs, [from; 2], [common - from; 2], true);
        from = common;
    }
    push(&mut runs, [from; 2], [sizes[0] - from, sizes[1] - from], ends_same);
    Ok((runs, differing))
}

/// Lays two local files side by side for a byte view: where bytes were put
/// in or taken out, what follows is beside what it was, as far as that shows
/// within [`FAR`] bytes.
pub fn byte_alignment(left: &Path, right: &Path, progress: &Progress) -> Result<Alignment> {
    let open = |path: &Path| -> Result<_> {
        if !fs::symlink_metadata(paths::io(path))?.is_file() {
            return Err(Code::LinkUnsupported.into());
        }
        Ok(platform::open_present(path)?)
    };
    let (mut a, mut b) = (open(left)?, open(right)?);
    let sizes = [a.metadata()?.len(), b.metadata()?.len()];
    if sizes[0].max(sizes[1]) <= ALIGNED {
        let (mut l, mut r) = (Vec::new(), Vec::new());
        a.read_to_end(&mut l)?;
        b.read_to_end(&mut r)?;
        let (runs, differing) = aligned(&l, &r, progress)?;
        return Ok(Alignment { runs, sizes: [l.len() as u64, r.len() as u64], differing });
    }
    let (runs, differing) = in_place(&mut a, &mut b, sizes, progress)?;
    Ok(Alignment { runs, sizes, differing })
}

/// Whether two local files of `size` bytes hold the same, reading no further
/// than the first difference. `seen` counts the bytes read.
fn same_bytes(paths: &[PathBuf; 2], size: u64, progress: &Progress, seen: &mut u64) -> std::io::Result<bool> {
    let mut files = [dupes::open(&paths[0], size)?, dupes::open(&paths[1], size)?];
    let len = size.min(BUFFER as u64) as usize;
    let mut bufs = [vec![0u8; len], vec![0u8; len]];
    let mut left = size;
    while left > 0 {
        if progress.is_cancelled() {
            return Err(std::io::ErrorKind::Interrupted.into());
        }
        let n = left.min(len as u64) as usize;
        for (file, buf) in files.iter_mut().zip(&mut bufs) {
            file.read_exact(&mut buf[..n])?;
        }
        *seen += 2 * n as u64;
        progress.copied(2 * n as u64);
        if bufs[0][..n] != bufs[1][..n] {
            return Ok(false);
        }
        left -= n as u64;
    }
    Ok(true)
}

/// Whether both files are text that reads the same, whatever their line
/// endings, encoding and byte order mark. A file that is not text is the same as none.
fn same_text(paths: &[PathBuf; 2]) -> Result<bool> {
    // A lone carriage return ends a line as well.
    fn lines(text: &str) -> impl Iterator<Item = u8> + '_ {
        let bytes = text.as_bytes();
        bytes.iter().enumerate().filter_map(move |(i, &b)| match b {
            b'\r' if bytes.get(i + 1) == Some(&b'\n') => None,
            b'\r' => Some(b'\n'),
            b => Some(b),
        })
    }
    let Some(left) = text_edit::text_of(&paths[0])? else { return Ok(false) };
    let Some(right) = text_edit::text_of(&paths[1])? else { return Ok(false) };
    Ok(lines(&left).eq(lines(&right)))
}

/// By size and time alone. Times within the tolerance, or a whole hour apart
/// when asked, are the same.
fn by_time(left: &Stamp, right: &Stamp, ignore_hour: bool) -> State {
    let apart = left.modified.abs_diff(right.modified);
    let same_time = apart <= TOLERANCE_MS.unsigned_abs()
        || (ignore_hour && apart.abs_diff(HOUR_MS.unsigned_abs()) <= TOLERANCE_MS.unsigned_abs());
    match (same_time, left.size == right.size) {
        (true, true) => State::Same,
        (true, false) => State::Differs,
        _ if left.modified > right.modified => State::LeftNewer,
        _ => State::RightNewer,
    }
}

/// A name as both sides are paired by it: without regard to case, or to how
/// accents and Hangul are composed, which macOS and Windows do differently.
fn fold(name: &str) -> String {
    if name.is_ascii() {
        return name.to_ascii_lowercase();
    }
    icu_normalizer::ComposingNormalizerBorrowed::new_nfc().normalize(name).to_lowercase()
}

fn key_of(name: &OsStr) -> String {
    fold(&name.to_string_lossy())
}

/// The key of a name that pairs only with the very same name: where one
/// folder holds several that fold alike, as a file system that tells case apart allows.
fn exact_key(name: &OsStr) -> String {
    format!("\0{}", name.to_string_lossy())
}

fn read_items(dir: &Path, shown: Shown) -> Result<Vec<Item>> {
    let mut items = Vec::new();
    for entry in fs::read_dir(paths::io(dir))? {
        let entry = entry?;
        let name = entry.file_name();
        if ops::is_own_temp(&name) {
            continue;
        }
        // It went away meanwhile.
        let Ok(meta) = entry.metadata() else { continue };
        if !shown.includes(&name, &meta) {
            continue;
        }
        let kind = kind_of(meta.file_type());
        let stamp = Stamp { kind, size: if kind == Kind::File { meta.len() } else { 0 }, modified: modified_ms(&meta), below: None };
        let online = match kind {
            Kind::File => !platform::is_present(&meta),
            Kind::Dir => platform::needs_recall(&meta),
            Kind::Link => false,
        };
        items.push(Item { name, stamp, size: stamp.size, online });
    }
    Ok(items)
}

fn passes(names: Option<&Names>, within: &Path, item: &Item) -> bool {
    names.is_none_or(|names| names.pass_in(within, &item.name.to_string_lossy(), item.stamp.kind == Kind::Dir))
}

/// Bytes below a folder that `names` let through, and whether any of it is only in the cloud.
fn measure(dir: &Path, rel: &Path, shown: Shown, names: Option<&Names>, progress: &Progress) -> Result<(u64, bool)> {
    let (mut size, mut online) = (0, false);
    for item in read_items(dir, shown)?.into_iter().filter(|item| passes(names, rel, item)) {
        progress.check()?;
        online |= item.online;
        match item.stamp.kind {
            Kind::File => size += item.size,
            Kind::Dir if !item.online => {
                let (s, o) = measure(&dir.join(&item.name), &rel.join(&item.name), shown, names, progress)?;
                size += s;
                online |= o;
            }
            _ => {}
        }
    }
    Ok((size, online))
}

/// The archive that `path` is, or that it names a folder in, which a comparison reads like a folder.
pub fn archive_of(path: &Path) -> Option<&Path> {
    path.ancestors()
        .take_while(|p| p.parent().is_some())
        .find(|p| Format::of(p).is_some() && fs::metadata(paths::io(p)).is_ok_and(|m| m.is_file()))
}

pub fn validate_roots(left: &Path, right: &Path) -> Result<()> {
    if archive_of(left).is_some() || archive_of(right).is_some() {
        for root in [left, right] {
            match archive_of(root) {
                Some(archive) if archive != root => {
                    if Packed::open(archive)?.items(root).is_err() {
                        return Err(Error::new(Code::NotADirectory, root.display().to_string()));
                    }
                }
                Some(_) => {}
                None if fs::metadata(paths::io(root))?.is_dir() => {}
                None => return Err(Error::new(Code::NotADirectory, root.display().to_string())),
            }
        }
        return Ok(());
    }
    let mut real = Vec::new();
    for root in [left, right] {
        if !fs::metadata(paths::io(root))?.is_dir() {
            return Err(Error::new(Code::NotADirectory, root.display().to_string()));
        }
        real.push(fs::canonicalize(paths::io(root))?);
    }
    // A sync between them would reach into itself.
    if paths::is_within(&real[0], &real[1]) || paths::is_within(&real[1], &real[0]) {
        return Err(Error::new(Code::IntoItself, right.display().to_string()));
    }
    Ok(())
}

/// The items of one folder on both sides by what pairs them. Names that fold
/// alike on one side pair only with the very same name on the other.
fn pair_up(items: [Vec<Item>; 2]) -> BTreeMap<String, [Option<Item>; 2]> {
    let keys = items.each_ref().map(|side| side.iter().map(|item| key_of(&item.name)).collect::<Vec<_>>());
    let mut clash = HashSet::new();
    for side in &keys {
        let mut seen = HashSet::with_capacity(side.len());
        clash.extend(side.iter().filter(|key| !seen.insert(*key)).cloned());
    }
    let mut paired: BTreeMap<String, [Option<Item>; 2]> = BTreeMap::new();
    for (side, (items, keys)) in items.into_iter().zip(keys).enumerate() {
        for (item, key) in items.into_iter().zip(keys) {
            let key = if clash.contains(&key) { exact_key(&item.name) } else { key };
            paired.entry(key).or_default()[side] = Some(item);
        }
    }
    paired
}

/// Reads the names, sizes and times of both sides, a few folders at a time.
/// Files whose contents are to be read are left `Pending` for `read_contents`,
/// but for those that `before`, an earlier comparison of the same folders,
/// read as they still are.
pub fn compare(
    left: &Path, right: &Path, options: Options, shown: Shown, before: Option<&Comparison>, progress: &Progress,
) -> Result<Comparison> {
    validate_roots(left, right)?;
    let roots = [left.to_path_buf(), right.to_path_buf()];
    let [a, b] = [left, right].map(|root| archive_of(root).map(Packed::open));
    let packed = [a.transpose()?, b.transpose()?];
    let parsed = Names::parse(&options.names);
    let names = parsed.as_ref();
    let text = options.text && packed.iter().all(Option::is_none);
    let before = before.filter(|b| b.roots == roots && b.options.by == By::Content && options.by == By::Content);
    let earlier = before.map(|b| (b.read(), b.options.text == options.text));
    let list = |side: Side, dir: &Path, rel: &Path| -> Result<Vec<Item>> {
        let mut items = match &packed[side.i()] {
            Some(packed) => packed.items(dir)?,
            None => read_items(dir, shown)?,
        };
        items.retain(|item| passes(names, rel, item));
        Ok(items)
    };
    let mut folders = vec![Folder { paths: roots.clone(), rel: PathBuf::new(), key: String::new(), pairs: vec![], parent: None, revision: 0 }];
    // The folder of the earlier comparison that each one was.
    let mut was: Vec<Option<usize>> = vec![earlier.as_ref().map(|_| 0)];
    let mut level = vec![0];
    while !level.is_empty() {
        progress.check()?;
        let listed = par_map(&level, progress, |&f: &usize| -> Result<[Vec<Item>; 2]> {
            let (dirs, rel) = (&folders[f].paths, &folders[f].rel);
            progress.working_on(&dirs[0]);
            Ok([list(Side::Left, &dirs[0], rel)?, list(Side::Right, &dirs[1], rel)?])
        });
        let mut next = vec![];
        // Folders only on one side, to measure: the folder, the pair and the side.
        let mut alone = vec![];
        for (&f, listed) in level.iter().zip(listed) {
            let items = match listed.ok_or(Code::Cancelled)? {
                Ok(items) => items,
                Err(e) if f == 0 => return Err(e),
                // A folder that went away or could not be read is not compared.
                Err(_) => {
                    if let Some((parent, pair)) = folders[f].parent {
                        folders[parent].pairs[pair].state = State::Skipped;
                    }
                    continue;
                }
            };
            let old = was[f].zip(earlier.as_ref()).map(|(e, (live, texts))| (&live.folders[e].pairs, *texts));
            let mut pairs = Vec::new();
            for (key, items) in pair_up(items) {
                let prior = old.and_then(|(pairs, texts)| Some((&pairs[pairs.binary_search_by(|p| p.key.cmp(&key)).ok()?], texts)));
                let mut verdict = None;
                let state = match &items {
                    [Some(a), Some(b)] => match (a.stamp.kind, b.stamp.kind) {
                        (Kind::Link, _) | (_, Kind::Link) => State::Skipped,
                        (Kind::Dir, Kind::Dir) if a.online || b.online => State::Skipped,
                        (Kind::Dir, Kind::Dir) => {
                            next.push((f, pairs.len(), prior.and_then(|(pair, _)| pair.sub)));
                            State::Same
                        }
                        (Kind::File, Kind::File) => {
                            let timed = by_time(&a.stamp, &b.stamp, options.ignore_hour);
                            let read = options.by == By::Content
                                && (a.size == b.size || (text && a.size.max(b.size) <= text_edit::LIMIT as u64));
                            if !read {
                                timed
                            } else if a.size == 0 && b.size == 0 {
                                State::Same
                            } else if a.online || b.online {
                                if a.size == b.size { State::Skipped } else { timed }
                            } else {
                                verdict = prior.and_then(|(pair, texts)| {
                                    let [Some(x), Some(y)] = &pair.items else { return None };
                                    let kept = pair.verdict.filter(|v| *v == Verdict::Same || (texts && *v != Verdict::Unread))?;
                                    (x.stamp == a.stamp && y.stamp == b.stamp).then_some(kept)
                                });
                                verdict.map_or(State::Pending, |verdict| state_of(verdict, timed))
                            }
                        }
                        _ => State::Differs,
                    },
                    [Some(a), None] | [None, Some(a)] => {
                        let side = if items[0].is_some() { Side::Left } else { Side::Right };
                        if a.stamp.kind == Kind::Dir && !a.online {
                            alone.push((f, pairs.len(), side));
                        }
                        match (a.stamp.kind, side) {
                            (Kind::Link, _) => State::Skipped,
                            (_, Side::Left) => State::LeftOnly,
                            (_, Side::Right) => State::RightOnly,
                        }
                    }
                    [None, None] => unreachable!("each pair has an item"),
                };
                progress.item_done();
                pairs.push(Pair { key, items, state, sub: None, verdict });
            }
            folders[f].pairs = pairs;
        }
        // What cannot be read is reported by the copy, if it comes to that.
        let measured = par_map(&alone, progress, |&(f, p, side): &(usize, usize, Side)| {
            let item = folders[f].pairs[p].items[side.i()].as_ref()?;
            let dir = folders[f].paths[side.i()].join(&item.name);
            let rel = folders[f].rel.join(&item.name);
            match &packed[side.i()] {
                Some(packed) => Some(packed.measure(&dir, &rel, names)),
                None => measure(&dir, &rel, shown, names, progress).ok(),
            }
        });
        progress.check()?;
        for (&(f, p, side), measured) in alone.iter().zip(measured) {
            if let (Some(item), Some((size, online))) = (&mut folders[f].pairs[p].items[side.i()], measured.flatten()) {
                (item.size, item.online) = (size, online);
            }
        }
        level.clear();
        for (f, p, old) in next {
            let (folder, pair) = (&folders[f], &folders[f].pairs[p]);
            let named = |side: usize| pair.items[side].as_ref().map(|i| i.name.clone()).unwrap_or_default();
            let sub = Folder {
                paths: [folder.paths[0].join(named(0)), folder.paths[1].join(named(1))],
                rel: folder.rel.join(named(0)),
                key: if folder.key.is_empty() { pair.key.clone() } else { format!("{}/{}", folder.key, pair.key) },
                pairs: vec![],
                parent: Some((f, p)),
                revision: 0,
            };
            folders[f].pairs[p].sub = Some(folders.len());
            level.push(folders.len());
            folders.push(sub);
            was.push(old);
        }
    }
    drop(earlier);
    let mut live = Live { folders, summary: Summary::default(), revision: 0 };
    settle(&mut live);
    Ok(Comparison { roots, packed, options, names: parsed, live: RwLock::new(live) })
}

/// How a pair of files compares once both were read: by their times where they are not the same.
fn state_of(verdict: Verdict, timed: State) -> State {
    match verdict {
        Verdict::Same | Verdict::SameText => State::Same,
        Verdict::Differs if timed == State::Same => State::Differs,
        Verdict::Differs => timed,
        Verdict::Unread => State::Skipped,
    }
}

/// Marks folders by what is below them, from the deepest up, and counts.
fn settle(live: &mut Live) {
    live.revision += 1;
    for f in (1..live.folders.len()).rev() {
        let pairs = &live.folders[f].pairs;
        let state = if pairs.iter().any(|p| !matches!(p.state, State::Same | State::Pending)) {
            State::Inside
        } else if pairs.iter().any(|p| p.state == State::Pending) {
            State::Pending
        } else {
            State::Same
        };
        let Some((parent, pair)) = live.folders[f].parent else { continue };
        let now = &mut live.folders[parent].pairs[pair].state;
        if *now != State::Skipped && *now != state {
            *now = state;
            live.folders[parent].revision = live.revision;
        }
    }
    let mut s = Summary::default();
    for pair in live.folders.iter().flat_map(|f| &f.pairs) {
        match pair.state {
            State::LeftOnly => s.left_only += 1,
            State::RightOnly => s.right_only += 1,
            State::LeftNewer => s.left_newer += 1,
            State::RightNewer => s.right_newer += 1,
            State::Differs => s.differs += 1,
            State::Same if pair.sub.is_none() => s.same += 1,
            State::Pending if pair.sub.is_none() => s.pending += 1,
            State::Skipped => s.skipped += 1,
            State::Same | State::Pending | State::Inside => {}
        }
    }
    live.summary = s;
}

/// A pair of files to read.
struct Unread {
    at: [usize; 2],
    paths: [PathBuf; 2],
    sizes: [u64; 2],
}

impl Comparison {
    fn read(&self) -> RwLockReadGuard<'_, Live> {
        self.live.read().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn summary(&self) -> Summary {
        self.read().summary.clone()
    }

    pub fn status(&self, since: u64) -> Status {
        let live = self.read();
        let changed = live.folders.iter().enumerate().filter(|(_, f)| f.revision > since).map(|(i, _)| i).collect();
        Status { summary: live.summary.clone(), revision: live.revision, changed }
    }

    /// The names it compares, which a sync of it keeps to.
    pub fn names(&self) -> Option<&Names> {
        self.names.as_ref()
    }

    /// Reads the files left `Pending`, a few at a time, and settles what they
    /// turn out to be every moment, so that it shows meanwhile. Stopped, the
    /// rest stays `Pending`, which no sync touches.
    pub fn read_contents(&self, progress: &Progress) -> Result<()> {
        let todo: Vec<Unread> = {
            let live = self.read();
            let pairs = live.folders.iter().enumerate().flat_map(|(f, folder)| folder.pairs.iter().enumerate().map(move |(p, pair)| (f, folder, p, pair)));
            pairs.filter(|(.., pair)| pair.state == State::Pending && pair.sub.is_none()).filter_map(|(f, folder, p, pair)| {
                let [Some(a), Some(b)] = &pair.items else { return None };
                Some(Unread { at: [f, p], paths: [folder.paths[0].join(&a.name), folder.paths[1].join(&b.name)], sizes: [a.size, b.size] })
            }).collect()
        };
        progress.start(todo.len());
        progress.expect(todo.iter().map(|x| x.sizes[0] + x.sizes[1]).sum());
        let mut hashes = [None, None];
        for (side, packed) in self.packed.iter().enumerate() {
            if let Some(packed) = packed {
                progress.working_on(&packed.root);
                let paths: Vec<&PathBuf> = todo.iter().map(|x| &x.paths[side]).collect();
                hashes[side] = Some(packed.hashes(&paths, progress)?);
            }
        }
        let found = Mutex::new((Vec::new(), Instant::now()));
        par_map(&todo, progress, |unread: &Unread| {
            progress.working_on(&unread.paths[0]);
            let verdict = self.verdict(unread, &hashes, progress);
            progress.item_done();
            // What a stop interrupted was not read: it is not unreadable.
            if progress.is_cancelled() {
                return;
            }
            let mut found = lock(&found);
            found.0.push((unread.at, verdict));
            if found.1.elapsed() >= SETTLE {
                self.apply(std::mem::take(&mut found.0));
                found.1 = Instant::now();
            }
        });
        self.apply(found.into_inner().unwrap_or_else(PoisonError::into_inner).0);
        progress.check()
    }

    fn verdict(&self, unread: &Unread, hashes: &[Option<HashMap<PathBuf, [u8; 32]>>; 2], progress: &Progress) -> Verdict {
        let Unread { paths, sizes, .. } = unread;
        // An archive is read once from its start, so its files are known by their hashes.
        if hashes.iter().any(Option::is_some) {
            let digest = |side: usize| match &hashes[side] {
                Some(read) => read.get(&paths[side]).copied(),
                None => hash(&paths[side], sizes[side], progress).ok(),
            };
            return match (digest(0), digest(1)) {
                (Some(a), Some(b)) if a == b => Verdict::Same,
                (Some(_), Some(_)) => Verdict::Differs,
                _ => Verdict::Unread,
            };
        }
        let mut seen = 0;
        let same = if sizes[0] == sizes[1] { same_bytes(paths, sizes[0], progress, &mut seen) } else { Ok(false) };
        // As far as the progress goes, the pair is read once it is known.
        progress.copied((sizes[0] + sizes[1]).saturating_sub(seen));
        match same {
            Ok(true) => Verdict::Same,
            Ok(false) if self.options.text && sizes[0].max(sizes[1]) <= text_edit::LIMIT as u64 => match same_text(paths) {
                Ok(true) => Verdict::SameText,
                Ok(false) => Verdict::Differs,
                Err(_) => Verdict::Unread,
            },
            Ok(false) => Verdict::Differs,
            Err(_) => Verdict::Unread,
        }
    }

    fn apply(&self, found: Vec<([usize; 2], Verdict)>) {
        if found.is_empty() {
            return;
        }
        let mut live = self.live.write().unwrap_or_else(PoisonError::into_inner);
        let revision = live.revision + 1;
        for ([f, p], verdict) in found {
            let folder = &mut live.folders[f];
            let pair = &mut folder.pairs[p];
            let [Some(a), Some(b)] = &pair.items else { continue };
            pair.state = state_of(verdict, by_time(&a.stamp, &b.stamp, self.options.ignore_hour));
            pair.verdict = Some(verdict);
            folder.revision = revision;
        }
        settle(&mut live);
    }

    /// The folder of either side that `path` is, if both sides have it.
    fn locate(&self, live: &Live, path: &Path) -> Option<(Side, usize)> {
        Side::BOTH.into_iter().find_map(|side| {
            let root = &self.roots[side.i()];
            if !paths::is_within(path, root) {
                return None;
            }
            let mut f = 0;
            for part in path.components().skip(root.components().count()) {
                let pairs = &live.folders[f].pairs;
                let find = |key: String| pairs.binary_search_by(|p| p.key.cmp(&key)).ok();
                let at = find(exact_key(part.as_os_str())).or_else(|| find(key_of(part.as_os_str())))?;
                f = pairs[at].sub?;
            }
            Some((side, f))
        })
    }

    pub fn view(&self, path: &Path) -> Option<View> {
        let live = self.read();
        let (side, f) = self.locate(&live, path)?;
        let folder = &live.folders[f];
        let mut view = View { side, items: HashMap::new(), other: PathKey(folder.paths[side.other().i()].clone()), missing: 0 };
        for pair in &folder.pairs {
            if pair.items[side.i()].is_none() {
                view.missing += 1;
                continue;
            }
            let mark = match (pair.state, side) {
                (State::LeftOnly | State::RightOnly, _) => Mark::Here,
                (State::LeftNewer, Side::Left) | (State::RightNewer, Side::Right) => Mark::Newer,
                (State::LeftNewer | State::RightNewer, _) => Mark::Older,
                (State::Same, _) => Mark::Same,
                (State::Differs, _) => Mark::Differs,
                (State::Inside, _) => Mark::Inside,
                (State::Skipped, _) => Mark::Skipped,
                (State::Pending, _) => Mark::Pending,
            };
            view.items.insert(pair.key.clone(), mark);
        }
        Some(view)
    }

    /// The archive each side is in, which is only read.
    pub fn archives(&self) -> [Option<PathKey>; 2] {
        self.packed.each_ref().map(|p| p.as_ref().map(|p| PathKey(p.root.clone())))
    }

    /// The items of folder `f` of the comparison lined up, 0 for the roots.
    pub fn rows(&self, f: usize) -> Option<Rows> {
        let live = self.read();
        let folder = live.folders.get(f)?;
        let entries = folder.pairs.iter().enumerate().map(|(p, pair)| Entry {
            key: pair.key.clone(),
            items: pair.items.clone().map(|i| i.map(|i| {
                let folder = i.stamp.kind == Kind::Dir;
                EntryItem {
                    name: i.name.to_string_lossy().into_owned(),
                    folder,
                    size: (!folder || pair.items.iter().flatten().count() == 1).then_some(i.size),
                    modified: (i.stamp.modified != i64::MIN).then_some(i.stamp.modified),
                    online: i.online,
                }
            })),
            state: pair.state,
            sub: pair.sub,
            at: [f, p],
        });
        Some(Rows { paths: folder.paths.clone().map(PathKey), entries: entries.collect() })
    }

    pub fn results(&self, filter: Filter) -> Results {
        let live = self.read();
        let query = filter.query.to_lowercase().replace(std::path::MAIN_SEPARATOR, "/");
        let mut page = Results { total: 0, rows: vec![] };
        for (f, folder) in live.folders.iter().enumerate() {
            let prefix = if query.is_empty() || folder.rel.as_os_str().is_empty() {
                String::new()
            } else {
                folder.rel.to_string_lossy().to_lowercase().replace(std::path::MAIN_SEPARATOR, "/") + "/"
            };
            for (p, pair) in folder.pairs.iter().enumerate() {
                if (pair.sub.is_some() && pair.state != State::Skipped)
                    || filter.state.is_some_and(|state| state != pair.state)
                    || (filter.differences && pair.state == State::Same)
                    || (filter.orphans && !matches!(pair.state, State::LeftOnly | State::RightOnly))
                    || (!query.is_empty() && !format!("{prefix}{}", pair.key.trim_start_matches('\0')).contains(&query))
                {
                    continue;
                }
                page.total += 1;
                if page.total <= filter.offset || page.rows.len() >= 200 {
                    continue;
                }
                let sides = [0, 1].map(|i| {
                    let item = pair.items[i].as_ref()?;
                    let path = folder.paths[i].join(&item.name);
                    Some(ResultItem {
                        relative: path.strip_prefix(&self.roots[i]).ok()?.to_string_lossy().into_owned(),
                        path: PathKey(path),
                        kind: item.stamp.kind,
                        size: item.size,
                        modified: (item.stamp.modified != i64::MIN).then_some(item.stamp.modified),
                        online: item.online,
                    })
                });
                let key = if folder.key.is_empty() { pair.key.clone() } else { format!("{}/{}", folder.key, pair.key) };
                page.rows.push(ResultRow { key, state: pair.state, at: [f, p], sides });
            }
        }
        page
    }

    pub fn plan(&self, direction: Direction, mirror: bool) -> SyncPlan {
        self.plan_for(direction, mirror, None, None)
    }

    /// A plan for the items at `only`, given as [folder, pair], and all below them, or for all.
    /// With `names`, only for what they let through, also inside folders that are only on one side.
    pub fn plan_for(&self, direction: Direction, mirror: bool, only: Option<&[[usize; 2]]>, names: Option<&Names>) -> SyncPlan {
        let only: Option<HashSet<[usize; 2]>> = only.map(|only| only.iter().copied().collect());
        let passes = |folder: &Folder, pair: &Pair| {
            names.is_none_or(|names| {
                let mut items = pair.items.iter().flatten();
                let name = items.clone().next().map(|i| i.name.to_string_lossy()).unwrap_or_default();
                names.pass_in(&folder.rel, &name, items.any(|i| i.stamp.kind == Kind::Dir))
            })
        };
        // Folders come after their parents, so each knows whether one above it was picked or left out.
        let live = self.read();
        let folders = &live.folders;
        let mut picked_above = vec![only.is_none(); folders.len()];
        let mut shown = vec![true; folders.len()];
        for (f, folder) in folders.iter().enumerate() {
            if let Some((parent, pair)) = folder.parent {
                picked_above[f] = picked_above[parent] || only.as_ref().is_some_and(|only| only.contains(&[parent, pair]));
                shown[f] = shown[parent] && passes(&folders[parent], &folders[parent].pairs[pair]);
            }
        }
        let mirror = mirror && direction != Direction::Both;
        let mut plan = SyncPlan { direction, mirror, steps: vec![], online: 0, left_out: vec![] };
        for (f, folder) in folders.iter().enumerate() {
            for (p, pair) in folder.pairs.iter().enumerate() {
                if !shown[f] || !passes(folder, pair) || (!picked_above[f] && !only.as_ref().is_some_and(|only| only.contains(&[f, p]))) {
                    continue;
                }
                use {Action::*, Direction::*, Side::*, State::*};
                let (action, mut to, conflict) = match (pair.state, direction) {
                    (Same | Inside | Skipped | Pending, _) => continue,
                    (LeftOnly, ToRight | Both) => (Copy, vec![Right], false),
                    (RightOnly, ToLeft | Both) => (Copy, vec![Left], false),
                    (LeftOnly, ToLeft) if mirror => (Remove, vec![Left], false),
                    (RightOnly, ToRight) if mirror => (Remove, vec![Right], false),
                    (LeftOnly | RightOnly, _) => continue,
                    (LeftNewer, ToRight | Both) => (Replace, vec![Right], false),
                    (RightNewer, ToLeft | Both) => (Replace, vec![Left], false),
                    // The target is newer: only if the user says so.
                    (LeftNewer, ToLeft) | (Differs, ToLeft) => (Replace, vec![Left], true),
                    (RightNewer, ToRight) | (Differs, ToRight) => (Replace, vec![Right], true),
                    (Differs, Both) => (Replace, vec![Right, Left], true),
                };
                if action != Remove {
                    to.retain(|t| pair.items[t.other().i()].as_ref().is_some_and(|i| !i.online));
                    if to.is_empty() {
                        plan.online += 1;
                        continue;
                    }
                }
                let name = pair.items.iter().flatten().next().map(|i| i.name.clone()).unwrap_or_default();
                let named = |side: Side| pair.items[side.i()].as_ref().map_or(&name, |i| &i.name);
                let source = pair.items.iter().flatten().find(|i| i.stamp.kind == Kind::Dir);
                let paths = Side::BOTH.map(|side| folder.paths[side.i()].join(named(side)));
                let path = folder.rel.join(named(Left));
                let shown_path = |rel: &Path| {
                    if rel.as_os_str().is_empty() { path.to_string_lossy().into_owned() } else { path.join(rel).to_string_lossy().into_owned() }
                };
                let mut sizes = pair.items.clone().map(|i| i.map(|i| i.size));
                let (mut parts, mut whole) = (None, None);
                if let (Some(names), Some(_)) = (names, source) {
                    // The side of the folder: what is copied, or what goes to the Recycle Bin.
                    let side = match action {
                        Copy => to[0].other(),
                        Remove => to[0],
                        Replace if pair.items[0].as_ref().is_some_and(|i| i.stamp.kind == Kind::Dir) => Left,
                        Replace => Right,
                    };
                    let (mut found, mut unread) = (vec![], vec![]);
                    let within = folder.rel.join(paths[side.i()].file_name().unwrap_or_default());
                    let taken = take(&paths[side.i()], &within, Path::new(""), names, &mut found, &mut unread);
                    if taken.whole {
                        whole = Some((side, taken.below));
                    } else {
                        if action == Replace && to.contains(&side) {
                            // A file does not take the place of a folder that holds what the names leave out.
                            to.retain(|t| *t != side);
                            plan.left_out.push(shown_path(Path::new("")));
                        }
                        if to.is_empty() {
                            continue;
                        }
                        plan.left_out.extend(unread.iter().map(|rel| shown_path(rel)));
                        if action == Replace {
                            sizes[side.i()] = Some(taken.size);
                            parts = Some(found.into_iter().map(|part| (part.rel, part.stamp)).collect());
                        } else {
                            // Only what the names let through, item by item, into folders made as needed.
                            let base = (action == Copy).then(|| folder.paths[to[0].i()].clone());
                            for part in found {
                                let (mut sizes, mut stamps) = ([None, None], [None, None]);
                                sizes[side.i()] = Some(part.size);
                                stamps[side.i()] = Some(part.stamp);
                                plan.steps.push(Step {
                                    path: shown_path(&part.rel),
                                    folder: part.folder,
                                    action,
                                    to: to.clone(),
                                    sizes,
                                    conflict,
                                    partial: false,
                                    paths: paths.clone().map(|p| p.join(&part.rel)),
                                    stamps,
                                    base: base.clone(),
                                    parts: None,
                                });
                            }
                            continue;
                        }
                    }
                }
                let mut stamps = pair.items.clone().map(|i| i.map(|i| i.stamp));
                // With names, a folder taken whole is held to just what they let through, so
                // that nothing they leave out comes in meanwhile.
                if let Some((side, below)) = whole {
                    stamps[side.i()] = stamps[side.i()].map(|s| Stamp { below: Some(below), ..s });
                }
                // A folder that goes to the Recycle Bin is held to all it has now.
                for side in &to {
                    if stamps[side.i()].is_some_and(|s| s.kind == Kind::Dir && s.below.is_none()) {
                        stamps[side.i()] = ops::stamp_all(&paths[side.i()]).ok().filter(|s| s.kind == Kind::Dir);
                    }
                }
                plan.steps.push(Step {
                    path: shown_path(Path::new("")),
                    folder: source.is_some(),
                    action,
                    to,
                    sizes,
                    conflict,
                    partial: parts.is_some(),
                    paths,
                    stamps,
                    base: None,
                    parts,
                });
            }
        }
        plan.left_out.sort_by_cached_key(|p| p.to_lowercase());
        plan.left_out.dedup();
        plan.steps.sort_by_cached_key(|s| s.path.to_lowercase());
        plan
    }
}

/// Names a comparison reads and a sync takes: patterns such as `*.ts` split by
/// `;`, commas or spaces take only those files, and those that start with `-`
/// leave out files and folders, with all that is in them, or only folders
/// where they end with a slash, as `-build/`. Each pattern is a whole name
/// with `*` and `?`, in any case. One with a slash in it, as `src/*.ts` or
/// `-docs\old`, is a path from the folders compared instead, in which `*`
/// also goes through folders.
#[derive(Debug)]
pub struct Names {
    out: Vec<Pattern>,
    only: Vec<Pattern>,
}

#[derive(Debug)]
struct Pattern {
    glob: Vec<char>,
    /// It is of the path from the folders compared, and not of the name alone.
    path: bool,
    /// It leaves out only folders.
    folders: bool,
}

impl Names {
    /// None when there is nothing to filter by.
    pub fn parse(text: &str) -> Option<Self> {
        let pattern = |p: &str, folders: bool| {
            let path = p.contains(['/', '\\']);
            let p = p.replace('\\', "/");
            let glob = p.trim_start_matches("./").trim_start_matches('/').to_lowercase().chars().collect();
            Pattern { glob, path, folders }
        };
        let (mut out, mut only) = (vec![], vec![]);
        let parts = text.split(|c: char| matches!(c, ';' | ',' | '\u{feff}') || c.is_whitespace());
        for part in parts.filter(|p| !matches!(*p, "" | "*" | "*.*")) {
            let name = part.trim_end_matches(['/', '\\']);
            match name.strip_prefix('-') {
                Some("") => {}
                Some(rest) => out.push(pattern(rest, name.len() < part.len())),
                // Folders are all walked for the files to take: there is none to take alone.
                None if name.len() < part.len() => {}
                None => only.push(pattern(name, false)),
            }
        }
        (!out.is_empty() || !only.is_empty()).then_some(Self { out, only })
    }

    /// Whether an item right in the folders compared passes.
    pub fn pass(&self, name: &str, folder: bool) -> bool {
        self.pass_in(Path::new(""), name, folder)
    }

    /// Whether the item of this name passes, in the folder at `within` from the folders compared.
    pub fn pass_in(&self, within: &Path, name: &str, folder: bool) -> bool {
        let name: Vec<char> = name.to_lowercase().chars().collect();
        let path: Vec<char> = match self.out.iter().chain(&self.only).any(|p| p.path) {
            true => {
                let mut parts: Vec<String> = within.iter().map(|part| part.to_string_lossy().to_lowercase()).collect();
                parts.push(name.iter().collect());
                parts.join("/").chars().collect()
            }
            false => Vec::new(),
        };
        let matches = |p: &Pattern| glob_matches(&p.glob, if p.path { &path } else { &name });
        !self.out.iter().any(|p| (folder || !p.folders) && matches(p)) && (folder || self.only.is_empty() || self.only.iter().any(matches))
    }
}

fn glob_matches(glob: &[char], name: &[char]) -> bool {
    let (mut g, mut n, mut star) = (0, 0, None);
    while n < name.len() {
        match glob.get(g) {
            Some('*') => {
                star = Some((g, n));
                g += 1;
            }
            Some(&c) if c == '?' || c == name[n] => {
                g += 1;
                n += 1;
            }
            _ => match star {
                Some((s, at)) => {
                    star = Some((s, at + 1));
                    (g, n) = (s + 1, at + 1);
                }
                None => return false,
            },
        }
    }
    glob[g..].iter().all(|&c| c == '*')
}

/// An item below a folder only on one side that a sync takes by itself.
struct Part {
    rel: PathBuf,
    folder: bool,
    /// Of all files below a folder.
    size: u64,
    stamp: Stamp,
}

/// What `take` found below a folder.
struct Taken {
    /// The names left out nothing.
    whole: bool,
    /// Of the files taken.
    size: u64,
    /// All that the folder holds, read in the same pass as what was judged.
    below: Below,
}

/// Adds the items below `dir` that `names` let through to `parts`, a folder as
/// a whole where they leave out nothing below it, and the folders that could not
/// be read to `unread`. A folder taken whole is held to just what was judged.
/// `within` is where the folder first asked for is, from the folders compared,
/// and `rel` where `dir` is below it.
fn take(dir: &Path, within: &Path, rel: &Path, names: &Names, parts: &mut Vec<Part>, unread: &mut Vec<PathBuf>) -> Taken {
    let mut taken = Taken { whole: true, size: 0, below: Below::default() };
    // What cannot be read could hold what the names leave out, so it is left alone.
    let Ok(entries) = fs::read_dir(paths::io(dir)) else {
        unread.push(rel.to_path_buf());
        return Taken { whole: false, ..taken };
    };
    for entry in entries {
        let Ok(entry) = entry else {
            unread.push(rel.to_path_buf());
            taken.whole = false;
            continue;
        };
        // It went away meanwhile.
        let Ok(meta) = entry.metadata() else { continue };
        let name = entry.file_name();
        taken.below.add(&name, &meta);
        if ops::is_own_temp(&name) {
            continue;
        }
        let kind = kind_of(meta.file_type());
        let mut stamp = Stamp { kind, size: if kind == Kind::File { meta.len() } else { 0 }, modified: modified_ms(&meta), below: None };
        let folder = kind == Kind::Dir;
        if !names.pass_in(&within.join(rel), &name.to_string_lossy(), folder) {
            taken.whole = false;
            continue;
        }
        let rel = rel.join(&name);
        if !folder {
            taken.size += stamp.size;
            parts.push(Part { rel, folder, size: stamp.size, stamp });
            continue;
        }
        let at = parts.len();
        let inside = take(&dir.join(&name), within, &rel, names, parts, unread);
        taken.size += inside.size;
        taken.below.absorb(&name, inside.below);
        if inside.whole {
            parts.truncate(at);
            stamp.below = Some(inside.below);
            parts.push(Part { rel, folder, size: inside.size, stamp });
        } else {
            taken.whole = false;
        }
    }
    taken
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Direction {
    ToRight,
    ToLeft,
    /// The newer one wins.
    Both,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Action {
    Copy,
    /// The item it replaces goes to the Recycle Bin.
    Replace,
    /// Only on the target side, in a mirror. It goes to the Recycle Bin.
    Remove,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Step {
    /// Below the compared folders.
    pub path: String,
    pub folder: bool,
    pub action: Action,
    /// The side it changes; both for a conflict that the user settles.
    pub to: Vec<Side>,
    /// Bytes on each side, of all files below a folder that is only on one.
    pub sizes: [Option<u64>; 2],
    /// Both changed, or the target is newer, so it is only done if picked.
    pub conflict: bool,
    /// A folder that replaces a file with only what the name filter lets through.
    pub partial: bool,
    #[serde(skip)]
    paths: [PathBuf; 2],
    #[serde(skip)]
    stamps: [Option<Stamp>; 2],
    /// For an item from inside a folder only on one side: the folder on the target
    /// side that holds that, below which the copy makes the folders it needs.
    #[serde(skip)]
    base: Option<PathBuf>,
    /// Of a partial folder, the items below it to copy, each as it was seen.
    #[serde(skip)]
    parts: Option<Vec<(PathBuf, Stamp)>>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncPlan {
    pub direction: Direction,
    pub mirror: bool,
    pub steps: Vec<Step>,
    /// Items left out because they are only in the cloud.
    pub online: usize,
    /// Below the compared folders, what the name filter could not be held to and
    /// is left alone: folders that could not be read, and folders a file would
    /// replace while they hold what the filter leaves out.
    pub left_out: Vec<String>,
}

/// A step the user kept, and the side it changes.
#[derive(Clone, Copy, Debug, Deserialize)]
pub struct Pick {
    pub step: usize,
    pub to: Side,
}

/// Runs the picked steps of a plan the user has seen. Each is done once, and
/// only to a side the plan offers for it.
pub fn run(plan: &SyncPlan, picks: &[Pick], progress: &Progress) -> Report {
    let mut seen = HashSet::new();
    let chosen: Vec<(&Step, Side)> = picks
        .iter()
        .filter(|p| seen.insert(p.step))
        .filter_map(|p| plan.steps.get(p.step).filter(|s| s.to.contains(&p.to)).map(|s| (s, p.to)))
        .collect();
    let mut report = Report::default();
    progress.start(chosen.len());
    let copied = chosen.iter().filter(|(s, _)| s.action != Action::Remove);
    progress.expect(copied.map(|(s, to)| s.sizes[to.other().i()].unwrap_or(0)).sum());
    for (step, to) in chosen {
        if progress.is_cancelled() {
            report.cancelled = true;
            break;
        }
        let (source, target) = (&step.paths[to.other().i()], &step.paths[to.i()]);
        let before = report.failures.len();
        progress.working_on(target);
        let done = match (step.action, step.stamps[to.other().i()], step.stamps[to.i()]) {
            (Action::Remove, _, Some(seen)) => remove(target, seen, &mut report),
            (Action::Copy, Some(seen), None) => {
                let made = report.chains.len();
                let parent = target.parent().zip(step.base.as_deref());
                let copied = parent
                    .map_or(Ok(()), |(parent, base)| agent::make_dir(parent, base, &mut report))
                    .and_then(|()| ops::copy_new(source, target.clone(), seen, &mut report, progress));
                if copied.is_err() {
                    agent::unmake(&mut report, made);
                }
                copied
            }
            (Action::Replace, Some(source_seen), Some(target_seen)) => match &step.parts {
                Some(parts) => ops::copy_parts_over(source, parts, target, (source_seen, target_seen), &mut report, progress),
                None => ops::copy_over(source, target, (source_seen, target_seen), &mut report, progress),
            },
            _ => Err(Code::Expired.into()),
        };
        match done {
            Ok(Some(path)) => {
                report.touch(&path);
                report.done += usize::from(report.failures.len() == before);
            }
            Ok(None) => report.skipped += 1,
            Err(e) if e.code == Code::Cancelled => {
                report.cancelled = true;
                break;
            }
            Err(e) => report.fail(target, e),
        }
        progress.item_done();
    }
    report
}

fn remove(path: &Path, seen: Stamp, report: &mut Report) -> Result<Option<PathBuf>> {
    if !ops::stamp_all(path)?.is_still(&seen) {
        return Err(Error::new(Code::Changed, path.display().to_string()));
    }
    let item = platform::recycle(path)?;
    report.chains.push(vec![Change::Recycled { original: path.to_path_buf(), item }]);
    Ok(Some(path.to_path_buf()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    const T0: u64 = 1_700_000_000;

    fn write(path: &Path, text: &str, secs: u64) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
        let file = fs::File::options().write(true).open(path).unwrap();
        file.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(secs)).unwrap();
    }

    fn compared(left: &Path, right: &Path, options: Options) -> Comparison {
        let c = compare(left, right, options, Shown::ALL, None, &Progress::default()).unwrap();
        c.read_contents(&Progress::default()).unwrap();
        c
    }

    fn marks(c: &Comparison, dir: &Path) -> Vec<(String, Mark)> {
        let mut items: Vec<_> = c.view(dir).unwrap().items.into_iter().collect();
        items.sort_by(|a, b| a.0.cmp(&b.0));
        items
    }

    fn stamp(modified: i64, size: u64) -> Stamp {
        Stamp { kind: Kind::File, size, modified, below: None }
    }

    fn two() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let (l, r) = (tmp.path().join("left"), tmp.path().join("right"));
        fs::create_dir_all(&l).unwrap();
        fs::create_dir_all(&r).unwrap();
        (tmp, l, r)
    }

    #[test]
    fn results_align_real_paths_and_filter_across_folders() {
        let (_tmp, l, r) = two();
        write(&l.join("Sub/One.txt"), "1", T0);
        write(&r.join("sub/ONE.txt"), "22", T0);
        write(&l.join("alone"), "x", T0);
        write(&l.join("equal"), "a", T0);
        write(&r.join("equal"), "a", T0);
        let c = compared(&l, &r, Options::default());
        let all = c.results(Filter::default());
        assert_eq!(all.total, 3);
        assert!(all.rows[0].sides[1].is_none());
        let page = c.results(Filter { differences: true, offset: 1, ..Filter::default() });
        assert_eq!((page.total, page.rows.len()), (2, 1));
        let found = c.results(Filter { query: "SUB/on".into(), state: Some(State::Differs), ..Filter::default() });
        assert_eq!(found.total, 1);
        let [Some(a), Some(b)] = &found.rows[0].sides else { panic!() };
        assert_eq!(a.path.0, l.join("Sub/One.txt"));
        assert_eq!(b.path.0, r.join("sub/ONE.txt"));
        assert_eq!((a.size, b.size), (1, 2));
    }

    #[test]
    fn bytes_compare_across_buffers_and_at_eof() {
        let (_tmp, l, r) = two();
        let (a, b) = (l.join("a"), r.join("b"));
        let progress = Progress::default();
        let mut data = vec![0; 140_000];
        fs::write(&a, &data).unwrap();
        fs::write(&b, &data).unwrap();
        assert_eq!(byte_difference(&a, &b, 0, false, &progress).unwrap(), None);
        data.push(1);
        fs::write(&b, &data).unwrap();
        assert_eq!(byte_difference(&a, &b, 0, false, &progress).unwrap(), Some(140_000));
        data[135_123] = 9;
        fs::write(&b, &data).unwrap();
        assert_eq!(byte_difference(&a, &b, 0, false, &progress).unwrap(), Some(135_123));
        assert_eq!(byte_difference(&a, &b, 135_124, false, &progress).unwrap(), Some(140_000));
        assert_eq!(byte_difference(&a, &b, 140_001, false, &progress).unwrap(), None);
        assert_eq!(byte_difference(&a, &b, 139_999, true, &progress).unwrap(), Some(135_123));
        assert_eq!(byte_difference(&a, &b, 135_122, true, &progress).unwrap(), None);
        data[0] = 2;
        fs::write(&b, &data).unwrap();
        assert_eq!(byte_difference(&a, &b, 135_122, true, &progress).unwrap(), Some(0));
        assert_eq!(byte_difference(&a, &b, 0, true, &progress).unwrap(), Some(0));
        progress.cancel();
        assert_eq!(byte_difference(&a, &b, 0, false, &progress).unwrap_err().code, Code::Cancelled);
    }

    #[test]
    fn bytes_put_in_or_taken_out_leave_what_follows_beside_what_it_was() {
        let run = |at: [u64; 2], len: [u64; 2], same| Run { at, len, same };
        let progress = Progress::default();
        let base: Vec<u8> = (0..4000u32).map(|i| (i * 7 + i / 251) as u8).collect();
        let lay = |l: &[u8], r: &[u8]| aligned(l, r, &progress).unwrap();
        assert_eq!(lay(&base, &base), (vec![run([0, 0], [4000, 4000], true)], 0));
        assert_eq!(lay(&[], &[]), (vec![], 0));
        assert_eq!(lay(&base[..10], &[]), (vec![run([0, 0], [10, 0], false)], 10));

        // Three bytes put in, one replaced, and a stretch taken out further than every way is tried.
        let mut other = base.clone();
        other.splice(100..100, [1, 2, 3]);
        other[503] ^= 0xff;
        other.drain(1003..1203);
        other.extend([9, 9]);
        let (runs, differing) = lay(&base, &other);
        assert_eq!(
            runs,
            vec![
                run([0, 0], [100, 100], true),
                run([100, 100], [0, 3], false),
                run([100, 103], [400, 400], true),
                run([500, 503], [1, 1], false),
                run([501, 504], [499, 499], true),
                run([1000, 1003], [200, 0], false),
                run([1200, 1003], [2800, 2800], true),
                run([4000, 3803], [0, 2], false),
            ]
        );
        assert_eq!(differing, 3 + 1 + 200 + 2);

        // Nothing alike: one stretch that differs, counted byte for byte.
        let (runs, differing) = lay(&[1; 100], &[2; 90]);
        assert_eq!((runs, differing), (vec![run([0, 0], [100, 90], false)], 100));

        // Files too large to line up: byte for byte, a stretch that differs ending where enough is the same again.
        let place = |l: &[u8], r: &[u8]| in_place(&mut &l[..], &mut &r[..], [l.len() as u64, r.len() as u64], &progress).unwrap();
        let mut near = base.clone();
        for i in [10, 12, 30, 3999] {
            near[i] ^= 1;
        }
        assert_eq!(
            place(&base, &near),
            (
                vec![
                    run([0, 0], [10, 10], true),
                    run([10, 10], [3, 3], false),
                    run([13, 13], [17, 17], true),
                    run([30, 30], [1, 1], false),
                    run([31, 31], [3968, 3968], true),
                    run([3999, 3999], [1, 1], false),
                ],
                4
            )
        );
        assert_eq!(place(&base, &base), (vec![run([0, 0], [4000, 4000], true)], 0));
        assert_eq!(place(&base[..100], &base[..90]), (vec![run([0, 0], [90, 90], true), run([90, 90], [10, 0], false)], 10));
        near.truncate(3999);
        assert_eq!(place(&base, &near).0.last(), Some(&run([3999, 3999], [1, 0], false)));

        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        fs::write(&a, &base).unwrap();
        fs::write(&b, &other).unwrap();
        let laid = byte_alignment(&a, &b, &progress).unwrap();
        assert_eq!((laid.sizes, laid.differing, laid.runs.len()), ([4000, 3805], 206, 8));
        progress.cancel();
        assert_eq!(byte_alignment(&a, &b, &progress).unwrap_err().code, Code::Cancelled);
    }

    #[test]
    fn times_allow_for_fat_and_optionally_for_daylight_saving() {
        let at = 1_000_000_000;
        assert_eq!(by_time(&stamp(at, 5), &stamp(at + 2_000, 5), false), State::Same);
        assert_eq!(by_time(&stamp(at, 5), &stamp(at + 2_001, 5), false), State::RightNewer);
        assert_eq!(by_time(&stamp(at + 5_000, 5), &stamp(at, 6), false), State::LeftNewer);
        assert_eq!(by_time(&stamp(at, 5), &stamp(at + 1_000, 6), false), State::Differs);
        assert_eq!(by_time(&stamp(at, 5), &stamp(at + HOUR_MS, 5), false), State::RightNewer);
        assert_eq!(by_time(&stamp(at, 5), &stamp(at + HOUR_MS + 1_500, 5), true), State::Same);
        assert_eq!(by_time(&stamp(at + HOUR_MS, 5), &stamp(at, 5), true), State::Same);
        assert_eq!(by_time(&stamp(at, 5), &stamp(at + 2 * HOUR_MS, 5), true), State::RightNewer);
    }

    #[test]
    fn marks_each_side_and_folders_with_differences_inside() {
        let (_tmp, l, r) = two();
        write(&l.join("same.txt"), "a", T0);
        write(&r.join("SAME.txt"), "a", T0 + 1);
        write(&l.join("new.txt"), "new", T0 + 100);
        write(&r.join("new.txt"), "old", T0);
        write(&l.join("clash.txt"), "aa", T0);
        write(&r.join("clash.txt"), "b", T0);
        write(&l.join("only/inside.txt"), "12345", T0);
        write(&r.join("theirs.txt"), "x", T0);
        write(&l.join("sub/deep.txt"), "1", T0);
        write(&r.join("sub/deep.txt"), "1", T0 + 60);
        write(&l.join("calm/a.txt"), "1", T0);
        write(&r.join("calm/a.txt"), "1", T0);
        let c = compared(&l, &r, Options { by: By::Time, ..Options::default() });
        use Mark::*;
        let left = [("calm", Same), ("clash.txt", Differs), ("new.txt", Newer), ("only", Here), ("same.txt", Same), ("sub", Inside)];
        assert_eq!(marks(&c, &l), left.map(|(n, m)| (n.to_owned(), m)));
        let right = [("calm", Same), ("clash.txt", Differs), ("new.txt", Older), ("same.txt", Same), ("sub", Inside), ("theirs.txt", Here)];
        assert_eq!(marks(&c, &r), right.map(|(n, m)| (n.to_owned(), m)));
        assert_eq!(c.view(&l).unwrap().missing, 1);
        let sub = c.view(&r.join("SUB")).unwrap();
        assert_eq!((sub.side, sub.other), (Side::Right, PathKey(l.join("sub"))));
        assert_eq!(sub.items["deep.txt"], Newer);
        // Only folders on both sides have a view.
        assert!(c.view(&l.join("only")).is_none());
        assert!(c.view(l.parent().unwrap()).is_none());
        let s = c.summary();
        assert_eq!((s.left_only, s.right_only, s.left_newer, s.right_newer, s.differs, s.same), (1, 1, 1, 1, 1, 2));
    }

    #[test]
    fn default_comparison_reads_files_of_the_same_size() {
        let (_tmp, l, r) = two();
        write(&l.join("empty"), "", T0 + 500);
        write(&r.join("empty"), "", T0);
        write(&l.join("touched.txt"), "same", T0 + 500);
        write(&r.join("touched.txt"), "same", T0);
        write(&l.join("edited.txt"), "abcd", T0);
        write(&r.join("edited.txt"), "abce", T0);
        write(&l.join("grew.txt"), "abcd", T0 + 500);
        write(&r.join("grew.txt"), "abc", T0);
        let c = compared(&l, &r, Options::default());
        let found = marks(&c, &l);
        assert_eq!(found, [("edited.txt", Mark::Differs), ("empty", Mark::Same), ("grew.txt", Mark::Newer), ("touched.txt", Mark::Same)].map(|(n, m)| (n.to_owned(), m)));
        let by_time = compared(&l, &r, Options { by: By::Time, ..Options::default() });
        assert_eq!(by_time.view(&l).unwrap().items["touched.txt"], Mark::Newer);
        assert_eq!(by_time.view(&l).unwrap().items["edited.txt"], Mark::Same);
    }

    #[test]
    fn folders_inside_each_other_are_not_compared() {
        let (_tmp, l, _) = two();
        fs::create_dir(l.join("inner")).unwrap();
        let e = compare(&l, &l.join("inner"), Options::default(), Shown::ALL, None, &Progress::default()).err().unwrap();
        assert_eq!(e.code, Code::IntoItself);
        assert!(compare(&l, &l, Options::default(), Shown::ALL, None, &Progress::default()).is_err());
    }

    #[test]
    fn rows_line_up_both_sides_and_a_plan_can_take_only_some() {
        let (_tmp, l, r) = two();
        write(&l.join("new.txt"), "new", T0 + 100);
        write(&r.join("new.txt"), "old", T0);
        write(&l.join("only/inside.txt"), "12345", T0);
        write(&r.join("theirs.txt"), "x", T0);
        write(&l.join("sub/deep.txt"), "12", T0 + 60);
        write(&r.join("sub/deep.txt"), "1", T0);
        let c = compared(&l, &r, Options::default());
        let rows = c.rows(0).unwrap();
        assert_eq!(rows.paths, [PathKey(l.clone()), PathKey(r.clone())]);
        let line = |e: &Entry| (e.items.clone().map(|i| i.map(|i| i.name)), e.state);
        let names = |a: Option<&str>, b: Option<&str>| [a.map(str::to_owned), b.map(str::to_owned)];
        assert_eq!(rows.entries.iter().map(line).collect::<Vec<_>>(), [
            (names(Some("new.txt"), Some("new.txt")), State::LeftNewer),
            (names(Some("only"), None), State::LeftOnly),
            (names(Some("sub"), Some("sub")), State::Inside),
            (names(None, Some("theirs.txt")), State::RightOnly),
        ]);
        let only = &rows.entries[1].items[0].as_ref().unwrap();
        assert_eq!((only.folder, only.size), (true, Some(5)));
        assert_eq!(rows.entries[2].items[0].as_ref().unwrap().size, None);
        assert!(rows.entries[0].items[0].as_ref().unwrap().modified.is_some());
        let sub = c.rows(rows.entries[2].sub.unwrap()).unwrap();
        assert_eq!(sub.entries[0].state, State::LeftNewer);
        assert!(c.rows(99).is_none());

        let picked = c.plan_for(Direction::ToRight, false, Some(&[rows.entries[2].at, rows.entries[1].at]), None);
        assert_eq!(steps(&picked).iter().map(|s| s.0.as_str()).collect::<Vec<_>>(), ["only", "sub/deep.txt"]);
        assert_eq!(steps(&c.plan_for(Direction::ToRight, false, Some(&[]), None)), []);
    }

    fn zip_of(path: &Path, files: &[(&str, &str)]) {
        use std::io::Write;
        use zip::write::SimpleFileOptions;
        let mut zip = zip::ZipWriter::new(fs::File::create(path).unwrap());
        let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        for (name, text) in files {
            match name.strip_suffix('/') {
                Some(dir) => zip.add_directory(dir, options).unwrap(),
                None => {
                    zip.start_file(*name, options).unwrap();
                    zip.write_all(text.as_bytes()).unwrap();
                }
            }
        }
        zip.finish().unwrap();
    }

    #[test]
    fn an_archive_compares_like_a_folder_by_contents() {
        let (_tmp, l, r) = two();
        let zip = l.parent().unwrap().join("pack.zip");
        zip_of(&zip, &[("same.txt", "1"), ("changed.txt", "aa"), ("docs/", ""), ("docs/only.md", "x"), ("deep/a/b.txt", "b")]);
        write(&r.join("same.txt"), "1", T0);
        write(&r.join("changed.txt"), "ab", T0);
        write(&r.join("deep/a/b.txt"), "b", T0);
        write(&r.join("mine.txt"), "m", T0);
        let c = compared(&zip, &r, Options::default());
        assert_eq!(c.archives(), [Some(PathKey(zip.clone())), None]);
        let rows = c.rows(0).unwrap();
        let states: Vec<_> = rows.entries.iter().map(|e| (e.items.clone().map(|i| i.map(|i| i.name)), e.state)).collect();
        let name = |s: &str| Some(s.to_owned());
        assert_eq!(states, [
            ([name("changed.txt"), name("changed.txt")], State::RightNewer),
            ([name("deep"), name("deep")], State::Same),
            ([name("docs"), None], State::LeftOnly),
            ([None, name("mine.txt")], State::RightOnly),
            ([name("same.txt"), name("same.txt")], State::Same),
        ]);
        assert_eq!(rows.entries[2].items[0].as_ref().unwrap().size, Some(1));
        let deep = c.rows(rows.entries[1].sub.unwrap()).unwrap();
        assert_eq!(deep.paths[0].0, zip.join("deep"));
        assert_eq!(c.summary().same, 2);

        let other = l.parent().unwrap().join("other.zip");
        zip_of(&other, &[("same.txt", "1"), ("changed.txt", "ac")]);
        let both = compared(&zip, &other, Options::default());
        assert!(both.archives().iter().all(Option::is_some));
        assert_eq!((both.summary().same, both.summary().differs, both.summary().left_only), (1, 1, 2));
        assert!(validate_roots(&zip, &l.join("missing")).is_err());

        // A folder inside an archive compares like any other.
        write(&r.join("sub/only.md"), "x", T0);
        let inner = compared(&zip.join("docs"), &r.join("sub"), Options::default());
        assert_eq!(inner.summary().same, 1);
        assert_eq!(inner.rows(0).unwrap().paths[0].0, zip.join("docs"));
        assert!(validate_roots(&zip.join("docs"), &r).is_ok());
        assert!(validate_roots(&zip.join("nothing"), &r).is_err());
    }

    fn steps(plan: &SyncPlan) -> Vec<(String, Action, Vec<Side>, bool)> {
        plan.steps.iter().map(|s| (s.path.replace('\\', "/"), s.action, s.to.clone(), s.conflict)).collect()
    }

    fn sample() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let (tmp, l, r) = two();
        write(&l.join("mine.txt"), "m", T0);
        write(&r.join("theirs.txt"), "t", T0);
        write(&l.join("a/newer.txt"), "new", T0 + 100);
        write(&r.join("a/newer.txt"), "old", T0);
        write(&l.join("older.txt"), "old", T0);
        write(&r.join("older.txt"), "new", T0 + 100);
        write(&l.join("clash.txt"), "aa", T0);
        write(&r.join("clash.txt"), "b", T0);
        (tmp, l, r)
    }

    #[test]
    fn plans_follow_the_direction_and_leave_conflicts_to_the_user() {
        use {Action::*, Side::*};
        let (_tmp, l, r) = sample();
        let c = compared(&l, &r, Options::default());
        let s = |p: &str, a, to: &[Side], conflict| (p.to_owned(), a, to.to_vec(), conflict);
        assert_eq!(steps(&c.plan(Direction::ToRight, false)), [
            s("a/newer.txt", Replace, &[Right], false),
            s("clash.txt", Replace, &[Right], true),
            s("mine.txt", Copy, &[Right], false),
            s("older.txt", Replace, &[Right], true),
        ]);
        assert_eq!(steps(&c.plan(Direction::ToRight, true)).last().unwrap(), &s("theirs.txt", Remove, &[Right], false));
        assert_eq!(steps(&c.plan(Direction::Both, true)), [
            s("a/newer.txt", Replace, &[Right], false),
            s("clash.txt", Replace, &[Right, Left], true),
            s("mine.txt", Copy, &[Right], false),
            s("older.txt", Replace, &[Left], false),
            s("theirs.txt", Copy, &[Left], false),
        ]);
        let plan = c.plan(Direction::ToLeft, false);
        let mine = plan.steps.iter().find(|s| s.path == "theirs.txt").unwrap();
        assert_eq!(mine.sizes, [None, Some(1)]);
    }

    #[test]
    fn a_sync_copies_what_was_picked_and_changes_nothing_that_moved_on() {
        let (_tmp, l, r) = sample();
        let c = compared(&l, &r, Options::default());
        let plan = c.plan(Direction::Both, false);
        let at = |p: &str| plan.steps.iter().position(|s| s.path.replace('\\', "/") == p).unwrap();
        // The other side changed after the comparison.
        write(&l.join("theirs.txt"), "late", T0);
        let picks = [
            Pick { step: at("mine.txt"), to: Side::Right },
            Pick { step: at("mine.txt"), to: Side::Right },
            Pick { step: at("theirs.txt"), to: Side::Left },
            // Not offered: the plan copies it to the right.
            Pick { step: at("a/newer.txt"), to: Side::Left },
        ];
        let report = run(&plan, &picks, &Progress::default());
        assert_eq!((report.done, report.failures.len()), (1, 1));
        assert_eq!(report.failures[0].error.code, Code::AlreadyExists);
        assert_eq!(fs::read_to_string(r.join("mine.txt")).unwrap(), "m");
        assert_eq!(fs::read_to_string(l.join("theirs.txt")).unwrap(), "late");
        assert_eq!(fs::read_to_string(l.join("a/newer.txt")).unwrap(), "new");
        assert_eq!(report.chains.len(), 1);
    }

    #[test]
    fn a_mirrored_folder_that_got_new_files_is_kept() {
        let (_tmp, l, r) = two();
        write(&r.join("old/deep/x.txt"), "x", T0);
        let plan = compared(&l, &r, Options::default()).plan(Direction::ToRight, true);
        assert_eq!(steps(&plan), [("old".into(), Action::Remove, vec![Side::Right], false)]);
        write(&r.join("old/deep/new.txt"), "new", T0);
        let report = run(&plan, &[Pick { step: 0, to: Side::Right }], &Progress::default());
        assert_eq!(report.failures[0].error.code, Code::Changed);
        assert!(r.join("old/deep/new.txt").exists() && r.join("old/deep/x.txt").exists());
    }

    // Replacing recycles the target, which tests leave to Windows.
    #[cfg(windows)]
    #[test]
    fn a_folder_replaces_a_file_of_its_name_both_ways_unless_it_changed_inside() {
        let (_tmp, l, r) = two();
        write(&l.join("x/a.txt"), "a", T0);
        write(&r.join("x"), "file", T0);
        let plan = compared(&l, &r, Options::default()).plan(Direction::Both, false);
        assert_eq!(steps(&plan), [("x".into(), Action::Replace, vec![Side::Right, Side::Left], true)]);
        let report = run(&plan, &[Pick { step: 0, to: Side::Right }], &Progress::default());
        assert_eq!((report.done, report.failures.len()), (1, 0), "{report:?}");
        assert_eq!(fs::read_to_string(r.join("x/a.txt")).unwrap(), "a");

        fs::remove_dir_all(r.join("x")).unwrap();
        write(&r.join("x"), "file", T0);
        let plan = compared(&l, &r, Options::default()).plan(Direction::Both, false);
        write(&l.join("x/new.txt"), "new", T0);
        let report = run(&plan, &[Pick { step: 0, to: Side::Right }], &Progress::default());
        assert_eq!(report.failures[0].error.code, Code::Changed);
        assert_eq!(fs::read_to_string(r.join("x")).unwrap(), "file");
    }

    #[cfg(windows)]
    #[test]
    fn replaced_and_mirrored_items_go_to_the_recycle_bin_and_come_back_on_undo() {
        use crate::history::{reverse, History, Kind as Done};
        let (_tmp, l, r) = sample();
        let c = compared(&l, &r, Options::default());
        let plan = c.plan(Direction::ToRight, true);
        let at = |end: &str| plan.steps.iter().position(|s| s.path.ends_with(end)).unwrap();
        let picks = [Pick { step: at("newer.txt"), to: Side::Right }, Pick { step: at("theirs.txt"), to: Side::Right }];
        let mut report = run(&plan, &picks, &Progress::default());
        assert_eq!((report.done, report.failures.len()), (2, 0));
        assert_eq!(fs::read_to_string(r.join("a/newer.txt")).unwrap(), "new");
        assert!(!r.join("theirs.txt").exists());
        let mut history = History::default();
        history.record(1, Done::Sync, &mut report);
        let preview = history.preview(false).unwrap();
        let (undone, _) = reverse(history.take(preview.id, false).unwrap(), &Progress::default());
        assert_eq!(undone.failures.len(), 0);
        assert_eq!(fs::read_to_string(r.join("a/newer.txt")).unwrap(), "old");
        assert_eq!(fs::read_to_string(r.join("theirs.txt")).unwrap(), "t");
    }

    #[test]
    fn names_filter_as_the_results_tab_does() {
        assert!(Names::parse("").is_none());
        assert!(Names::parse(" *.* ; * , -").is_none());
        let names = Names::parse("*.ts; *.MD -node_modules, -*.test.ts").unwrap();
        // The same as the results tab, which lowercases both sides alike.
        assert!(Names::parse("-*Σ").unwrap().pass("ΟΔΟΣ", false));
        assert!(!Names::parse("-*ς").unwrap().pass("ΟΔΟΣ", false));
        assert!(Names::parse("µ.txt").unwrap().pass("µ.TXT", false) && !Names::parse("µ.txt").unwrap().pass("μ.txt", false));
        assert!(Names::parse("?.txt").unwrap().pass("😀.txt", false) && !Names::parse("??.txt").unwrap().pass("😀.txt", false));
        assert!(Names::parse("a.txt\u{feff}b.txt\u{85}c.txt").unwrap().pass("c.txt", false));
        assert!(!Names::parse("a.txt\u{feff}b.txt\u{85}c.txt").unwrap().pass("a.txt\u{feff}b.txt", false));
        assert!(Names::parse("a?b").unwrap().pass("a\nb", false));
        let files = ["a.ts", "README.md", "a.test.ts", "b.js"].map(|n| names.pass(n, false));
        assert_eq!(files, [true, true, false, false]);
        assert!(names.pass("src", true) && !names.pass("Node_Modules", true));
        assert!(Names::parse("file?.txt").unwrap().pass("file1.txt", false));
        assert!(!Names::parse("file?.txt").unwrap().pass("file10.txt", false));
        assert!(Names::parse("a+b.txt").unwrap().pass("A+B.TXT", false));
        assert!(Names::parse("*a*b").unwrap().pass("xaab", false));
        assert!(!Names::parse("*a*b").unwrap().pass("xaabc", false));
        assert!(!Names::parse("-*").unwrap().pass("x", true));
        // A pattern with a slash is of the path from the folders compared, in either slash and any case.
        let paths = Names::parse(r"src/*.ts -docs\old -*/tmp/ -./out").unwrap();
        let at = |within: &str, name: &str, folder: bool| paths.pass_in(Path::new(within), name, folder);
        assert!(at("src", "a.ts", false) && at("SRC/deep", "b.TS", false) && !at("", "a.ts", false) && !at("lib", "a.ts", false));
        assert!(at("", "src", true) && at("", "docs", true) && !at("docs", "Old", true) && !at("docs", "old", false) && at("more/docs", "old", true));
        assert!(!at("a", "tmp", true) && at("src/a", "tmp.ts", false) && at("", "tmp", true) && !at("", "out", true) && at("src", "out", true));
    }

    fn named(c: &Comparison, direction: Direction, mirror: bool, names: &str) -> SyncPlan {
        c.plan_for(direction, mirror, None, Names::parse(names).as_ref())
    }

    #[test]
    fn without_names_or_with_names_that_hide_nothing_a_folder_is_one_step() {
        let (_tmp, l, r) = sample();
        write(&l.join("app/src/a.ts"), "a", T0);
        write(&r.join("gone/x.txt"), "x", T0);
        let c = compared(&l, &r, Options::default());
        for (direction, mirror) in [(Direction::ToRight, true), (Direction::Both, false), (Direction::ToLeft, true)] {
            let plan = c.plan(direction, mirror);
            let sizes = |p: &SyncPlan| p.steps.iter().map(|s| s.sizes).collect::<Vec<_>>();
            for unfiltered in [c.plan_for(direction, mirror, None, None), named(&c, direction, mirror, "*.* ;")] {
                assert_eq!((steps(&unfiltered), sizes(&unfiltered)), (steps(&plan), sizes(&plan)));
            }
        }
        let plan = named(&c, Direction::ToRight, true, "-node_modules");
        assert_eq!(steps(&plan).iter().map(|s| s.0.as_str()).collect::<Vec<_>>(), ["a/newer.txt", "app", "clash.txt", "gone", "mine.txt", "older.txt", "theirs.txt"]);
    }

    #[test]
    fn a_folder_on_one_side_is_copied_without_what_the_names_leave_out() {
        let (_tmp, l, r) = two();
        write(&l.join("app/readme.md"), "read", T0);
        write(&l.join("app/src/a.ts"), "aa", T0);
        write(&l.join("app/node_modules/x/y.js"), "y", T0);
        write(&l.join("app/src/deep/node_modules/z.js"), "z", T0);
        write(&l.join("app/src/deep/b.ts"), "bbb", T0);
        write(&l.join("node_modules/top.js"), "t", T0);
        let c = compared(&l, &r, Options::default());
        assert_eq!(steps(&c.plan(Direction::ToRight, false)).len(), 2);
        let plan = named(&c, Direction::ToRight, false, "-node_modules");
        let s = |p: &str| (p.to_owned(), Action::Copy, vec![Side::Right], false);
        assert_eq!(steps(&plan), [s("app/readme.md"), s("app/src/a.ts"), s("app/src/deep/b.ts")]);
        assert_eq!(plan.steps.iter().map(|s| s.sizes).collect::<Vec<_>>(), [[Some(4), None], [Some(2), None], [Some(3), None]]);
        let all: Vec<Pick> = (0..plan.steps.len()).map(|step| Pick { step, to: Side::Right }).collect();
        let report = run(&plan, &all, &Progress::default());
        assert_eq!((report.done, report.failures.len()), (3, 0), "{report:?}");
        assert_eq!(fs::read_to_string(r.join("app/src/deep/b.ts")).unwrap(), "bbb");
        assert!(r.join("app/readme.md").exists() && r.join("app/src/a.ts").exists());
        assert!(!r.join("app/node_modules").exists() && !r.join("app/src/deep/node_modules").exists() && !r.join("node_modules").exists());

        // A folder taken whole is held to what it had, so nothing left out comes along.
        fs::remove_dir_all(r.join("app")).unwrap();
        fs::remove_dir_all(l.join("app/node_modules")).unwrap();
        fs::remove_dir_all(l.join("app/src/deep/node_modules")).unwrap();
        write(&l.join("app/src/x.txt"), "x", T0);
        let c = compared(&l, &r, Options::default());
        let plan = named(&c, Direction::ToRight, false, "-node_modules");
        assert_eq!(steps(&plan), [s("app")]);
        write(&l.join("app/src/node_modules/late.js"), "late", T0);
        let report = run(&plan, &[Pick { step: 0, to: Side::Right }], &Progress::default());
        assert_eq!(report.failures[0].error.code, Code::Changed);
        assert!(!r.join("app").exists());
    }

    #[test]
    fn only_patterns_take_matching_files_and_walk_every_folder() {
        let (_tmp, l, r) = two();
        write(&l.join("docs/a.txt"), "a", T0);
        write(&l.join("docs/b.png"), "png", T0);
        write(&l.join("docs/deep/c.txt"), "cc", T0);
        write(&l.join("docs/pics/d.png"), "d", T0);
        write(&l.join("top.png"), "p", T0);
        let c = compared(&l, &r, Options::default());
        let plan = named(&c, Direction::ToRight, false, "*.txt");
        let s = |p: &str| (p.to_owned(), Action::Copy, vec![Side::Right], false);
        assert_eq!(steps(&plan), [s("docs/a.txt"), s("docs/deep")]);
        assert!(plan.steps[1].folder);
        assert_eq!(plan.steps[1].sizes, [Some(2), None]);
        // Held to what was judged, read in the same pass, which is what a later look finds.
        assert!(ops::stamp_all(&l.join("docs/deep")).unwrap().is_still(&plan.steps[1].stamps[0].unwrap()));
        let report = run(&plan, &[Pick { step: 1, to: Side::Right }, Pick { step: 0, to: Side::Right }], &Progress::default());
        assert_eq!((report.done, report.failures.len()), (2, 0), "{report:?}");
        assert_eq!(fs::read_to_string(r.join("docs/deep/c.txt")).unwrap(), "cc");
        assert!(r.join("docs/a.txt").exists() && !r.join("docs/b.png").exists() && !r.join("docs/pics").exists());
    }

    #[cfg(windows)]
    #[test]
    fn a_mirror_keeps_what_the_names_leave_out_and_the_folders_it_is_in() {
        use crate::history::{reverse, History, Kind as Done};
        let (_tmp, l, r) = two();
        write(&r.join("old/a.txt"), "a", T0);
        write(&r.join("old/node_modules/m.js"), "m", T0);
        write(&r.join("old/sub/b.txt"), "bb", T0);
        write(&r.join("old/keep/node_modules/k.js"), "k", T0);
        write(&r.join("old/moved/c.txt"), "c", T0);
        let c = compared(&l, &r, Options::default());
        let plan = named(&c, Direction::ToRight, true, "-node_modules");
        let s = |p: &str| (p.to_owned(), Action::Remove, vec![Side::Right], false);
        assert_eq!(steps(&plan), [s("old/a.txt"), s("old/moved"), s("old/sub")]);
        assert_eq!(plan.steps[2].sizes, [None, Some(2)]);
        write(&r.join("old/moved/new.txt"), "new", T0);
        let all: Vec<Pick> = (0..plan.steps.len()).map(|step| Pick { step, to: Side::Right }).collect();
        let mut report = run(&plan, &all, &Progress::default());
        assert_eq!((report.done, report.failures.len()), (2, 1), "{report:?}");
        assert_eq!(report.failures[0].error.code, Code::Changed);
        assert!(!r.join("old/a.txt").exists() && !r.join("old/sub").exists());
        assert!(r.join("old/node_modules/m.js").exists() && r.join("old/keep/node_modules/k.js").exists());
        assert!(r.join("old/moved/c.txt").exists());
        let mut history = History::default();
        history.record(1, Done::Sync, &mut report);
        let preview = history.preview(false).unwrap();
        let (undone, _) = reverse(history.take(preview.id, false).unwrap(), &Progress::default());
        assert_eq!(undone.failures.len(), 0);
        assert_eq!(fs::read_to_string(r.join("old/sub/b.txt")).unwrap(), "bb");
        assert_eq!(fs::read_to_string(r.join("old/a.txt")).unwrap(), "a");
    }

    #[test]
    fn a_file_does_not_replace_a_folder_holding_what_the_names_leave_out() {
        let (_tmp, l, r) = two();
        write(&l.join("y"), "file", T0);
        write(&r.join("y/b.txt"), "b", T0);
        write(&r.join("y/node_modules/m.js"), "m", T0);
        write(&l.join("z"), "file", T0);
        write(&r.join("z/c.txt"), "c", T0);
        let c = compared(&l, &r, Options::default());
        let plan = named(&c, Direction::ToRight, false, "-node_modules");
        assert_eq!(steps(&plan), [("z".into(), Action::Replace, vec![Side::Right], true)]);
        assert_eq!(plan.left_out, ["y"]);
        let both = named(&c, Direction::Both, false, "-node_modules");
        assert_eq!(steps(&both), [
            ("y".into(), Action::Replace, vec![Side::Left], true),
            ("z".into(), Action::Replace, vec![Side::Right, Side::Left], true),
        ]);
        assert!(both.steps[0].partial && !both.steps[1].partial);
        assert_eq!(both.steps[0].sizes, [Some(4), Some(1)]);
        assert_eq!(both.left_out, ["y"]);
        assert!(c.plan(Direction::Both, false).left_out.is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn a_folder_replaces_a_file_with_only_what_the_names_let_through_and_undo_brings_the_file_back() {
        use crate::history::{reverse, History, Kind as Done};
        let (_tmp, l, r) = two();
        write(&l.join("x/a.txt"), "a", T0);
        write(&l.join("x/node_modules/m.js"), "m", T0);
        write(&l.join("x/src/node_modules/n.js"), "n", T0);
        write(&l.join("x/src/s.txt"), "s", T0);
        write(&r.join("x"), "file", T0);
        let plan = named(&compared(&l, &r, Options::default()), Direction::ToRight, false, "-node_modules");
        assert_eq!(steps(&plan), [("x".into(), Action::Replace, vec![Side::Right], true)]);
        assert!(plan.steps[0].partial);
        let mut report = run(&plan, &[Pick { step: 0, to: Side::Right }], &Progress::default());
        assert_eq!((report.done, report.failures.len()), (1, 0), "{report:?}");
        assert_eq!(fs::read_to_string(r.join("x/src/s.txt")).unwrap(), "s");
        assert!(r.join("x/a.txt").exists() && !r.join("x/node_modules").exists() && !r.join("x/src/node_modules").exists());
        let mut history = History::default();
        history.record(1, Done::Sync, &mut report);
        let preview = history.preview(false).unwrap();
        let (undone, _) = reverse(history.take(preview.id, false).unwrap(), &Progress::default());
        assert_eq!(undone.failures.len(), 0);
        assert_eq!(fs::read_to_string(r.join("x")).unwrap(), "file");

        // A part that changed meanwhile stops it.
        let plan = named(&compared(&l, &r, Options::default()), Direction::ToRight, false, "-node_modules");
        write(&l.join("x/src/s.txt"), "changed", T0);
        let report = run(&plan, &[Pick { step: 0, to: Side::Right }], &Progress::default());
        assert_eq!(report.failures[0].error.code, Code::Changed);
        assert_eq!(fs::read_to_string(r.join("x")).unwrap(), "file");
    }

    #[cfg(windows)]
    #[test]
    fn undoing_a_filtered_copy_takes_away_the_copies_and_the_folders_it_made_and_redo_brings_them_back() {
        use crate::history::{reverse, History, Kind as Done};
        let (_tmp, l, r) = two();
        write(&l.join("app/src/deep/a.ts"), "a", T0);
        write(&l.join("app/src/b.ts"), "b", T0);
        write(&l.join("app/src/deep/node_modules/m.js"), "m", T0);
        write(&r.join("app2/kept.txt"), "k", T0);
        let plan = named(&compared(&l, &r, Options::default()), Direction::ToRight, false, "-node_modules");
        assert_eq!(steps(&plan).iter().map(|s| s.0.as_str()).collect::<Vec<_>>(), ["app/src/b.ts", "app/src/deep/a.ts"]);
        let all: Vec<Pick> = (0..plan.steps.len()).map(|step| Pick { step, to: Side::Right }).collect();
        let mut report = run(&plan, &all, &Progress::default());
        assert_eq!((report.done, report.failures.len()), (2, 0), "{report:?}");
        let mut history = History::default();
        history.record(1, Done::Sync, &mut report);
        let mut ids = 1..;
        for redo in [false, true] {
            let preview = history.preview(redo).unwrap();
            let (done, outcome) = reverse(history.take(preview.id, redo).unwrap(), &Progress::default());
            assert_eq!(done.failures.len(), 0, "{done:?}");
            history.put(redo, outcome, || ids.next().unwrap() + 10);
            if redo {
                assert_eq!(fs::read_to_string(r.join("app/src/deep/a.ts")).unwrap(), "a");
                assert_eq!(fs::read_to_string(r.join("app/src/b.ts")).unwrap(), "b");
            } else {
                assert!(!r.join("app").exists());
                assert!(r.join("app2/kept.txt").exists());
            }
        }
        assert!(!r.join("app/src/deep/node_modules").exists());
    }

    fn states(c: &Comparison, folder: usize) -> Vec<(String, State)> {
        c.rows(folder).unwrap().entries.into_iter().map(|e| (e.key, e.state)).collect()
    }

    #[test]
    fn contents_wait_to_be_read_and_show_as_they_are_found() {
        let (_tmp, l, r) = two();
        write(&l.join("sub/same.txt"), "same", T0 + 500);
        write(&r.join("sub/same.txt"), "same", T0);
        write(&l.join("sub/edited.txt"), "abcd", T0);
        write(&r.join("sub/edited.txt"), "abce", T0);
        write(&l.join("calm/a.txt"), "1", T0);
        write(&r.join("calm/a.txt"), "1", T0);
        write(&l.join("grew.txt"), "abcd", T0 + 500);
        write(&r.join("grew.txt"), "abc", T0);
        let c = compare(&l, &r, Options::default(), Shown::ALL, None, &Progress::default()).unwrap();
        // Sizes and times are known at once; what is to be read is not taken for the same or for different.
        assert_eq!(states(&c, 0), [("calm", State::Pending), ("grew.txt", State::LeftNewer), ("sub", State::Pending)].map(|(k, s)| (k.to_owned(), s)));
        assert_eq!((c.summary().pending, c.summary().left_newer, c.summary().same), (3, 1, 0));
        assert_eq!(c.view(&l).unwrap().items["sub"], Mark::Pending);
        assert_eq!(steps(&c.plan(Direction::Both, false)).len(), 1);
        let before = c.status(0).revision;
        c.read_contents(&Progress::default()).unwrap();
        assert_eq!(states(&c, 0), [("calm", State::Same), ("grew.txt", State::LeftNewer), ("sub", State::Inside)].map(|(k, s)| (k.to_owned(), s)));
        let status = c.status(before);
        assert_eq!((status.summary.pending, status.summary.same, status.summary.differs), (0, 2, 1));
        // Every folder with a state that changed, and no other.
        assert_eq!(status.changed.len(), 3);
        assert!(c.status(status.revision).changed.is_empty());
        // Stopped before it began, everything stays to be read.
        let stopped = compare(&l, &r, Options::default(), Shown::ALL, None, &Progress::default()).unwrap();
        let progress = Progress::default();
        progress.cancel();
        assert_eq!(stopped.read_contents(&progress).unwrap_err().code, Code::Cancelled);
        assert_eq!(stopped.summary().pending, 3);
    }

    #[test]
    fn comparing_again_reads_only_files_that_changed() {
        let (_tmp, l, r) = two();
        write(&l.join("sub/kept.txt"), "same", T0 + 500);
        write(&r.join("sub/kept.txt"), "same", T0);
        write(&l.join("sub/edited.txt"), "abcd", T0);
        write(&r.join("sub/edited.txt"), "abce", T0);
        write(&l.join("touched.txt"), "same", T0);
        write(&r.join("touched.txt"), "same", T0);
        let first = compared(&l, &r, Options::default());
        // Rewritten with the size and time it had, it is not read again: the earlier answer stands.
        write(&r.join("sub/kept.txt"), "diff", T0);
        write(&r.join("touched.txt"), "sane", T0 + 9);
        let again = compare(&l, &r, Options::default(), Shown::ALL, Some(&first), &Progress::default()).unwrap();
        assert_eq!(again.summary().pending, 1);
        assert_eq!(states(&again, 0), [("sub", State::Inside), ("touched.txt", State::Pending)].map(|(k, s)| (k.to_owned(), s)));
        let sub = again.rows(0).unwrap().entries[0].sub.unwrap();
        assert_eq!(states(&again, sub), [("edited.txt", State::Differs), ("kept.txt", State::Same)].map(|(k, s)| (k.to_owned(), s)));
        again.read_contents(&Progress::default()).unwrap();
        assert_eq!(states(&again, 0)[1].1, State::RightNewer);
        // By time nothing was read, so there is nothing to take over; and other folders are other files.
        let timed = compared(&l, &r, Options { by: By::Time, ..Options::default() });
        assert_eq!(compare(&l, &r, Options::default(), Shown::ALL, Some(&timed), &Progress::default()).unwrap().summary().pending, 3);
        let other = compare(&r, &l, Options::default(), Shown::ALL, Some(&again), &Progress::default()).unwrap();
        assert_eq!(other.summary().pending, 3);
    }

    #[test]
    fn files_are_read_only_as_far_as_their_first_difference() {
        let (_tmp, l, r) = two();
        let mut data = vec![7u8; BUFFER + 10];
        fs::write(l.join("big"), &data).unwrap();
        fs::write(r.join("big"), &data).unwrap();
        fs::write(l.join("early"), &data).unwrap();
        fs::write(l.join("late"), &data).unwrap();
        *data.last_mut().unwrap() = 8;
        fs::write(r.join("late"), &data).unwrap();
        data[0] = 9;
        fs::write(r.join("early"), &data).unwrap();
        let c = compare(&l, &r, Options::default(), Shown::ALL, None, &Progress::default()).unwrap();
        c.read_contents(&Progress::default()).unwrap();
        let found: Vec<bool> = states(&c, 0).iter().map(|(_, state)| *state == State::Same).collect();
        assert_eq!(found, [true, false, false]);
        let mut seen = 0;
        let paths = [l.join("early"), r.join("early")];
        assert!(!same_bytes(&paths, data.len() as u64, &Progress::default(), &mut seen).unwrap());
        assert_eq!(seen, 2 * BUFFER as u64);
        // A file that is no longer what was listed is not taken for different.
        assert!(same_bytes(&paths, 5, &Progress::default(), &mut seen).is_err());
    }

    #[test]
    fn names_pair_whatever_their_case_and_composition() {
        let (_tmp, l, r) = two();
        // As macOS writes Hangul and accents, and as Windows does.
        write(&l.join("\u{1100}\u{1161}.txt"), "a", T0);
        write(&r.join("\u{ac00}.TXT"), "a", T0);
        write(&l.join("Cafe\u{301}/menu"), "m", T0);
        write(&r.join("caf\u{e9}/menu"), "m", T0);
        let c = compared(&l, &r, Options::default());
        assert_eq!(states(&c, 0), [("caf\u{e9}", State::Same), ("\u{ac00}.txt", State::Same)].map(|(k, s)| (k.to_owned(), s)));
        assert_eq!(c.view(&r.join("CAF\u{c9}")).unwrap().other, PathKey(l.join("Cafe\u{301}")));
        // Several names that fold alike in one folder each pair only with the very same name.
        let item = |name: &str| Item { name: name.into(), stamp: stamp(0, 1), size: 1, online: false };
        let paired = pair_up([vec![item("a.txt"), item("A.txt"), item("b")], vec![item("A.txt"), item("B")]]);
        let sides: Vec<(&str, [bool; 2])> = paired.iter().map(|(key, items)| (key.as_str(), items.each_ref().map(Option::is_some))).collect();
        assert_eq!(sides, [("\0A.txt", [true, true]), ("\0a.txt", [true, false]), ("b", [true, true])]);
    }

    #[test]
    fn names_left_out_are_not_read_or_counted() {
        let (_tmp, l, r) = two();
        write(&l.join("src/a.ts"), "a", T0);
        write(&r.join("src/a.ts"), "a", T0);
        write(&l.join("src/notes.md"), "left", T0);
        write(&l.join("node_modules/pkg/index.js"), "x", T0);
        write(&r.join("node_modules/pkg/index.js"), "yy", T0);
        write(&l.join("new/b.ts"), "12", T0);
        write(&l.join("new/skip.log"), "12345", T0);
        write(&l.join("new/build/out.ts"), "123", T0);
        write(&l.join("build"), "a file", T0);
        let options = Options { names: "*.ts build -node_modules -build/".into(), ..Options::default() };
        let c = compared(&l, &r, options);
        assert_eq!(states(&c, 0), [("build", State::LeftOnly), ("new", State::LeftOnly), ("src", State::Same)].map(|(k, s)| (k.to_owned(), s)));
        let s = c.summary();
        assert_eq!((s.same, s.left_only, s.differs), (1, 2, 0));
        // A folder only on one side counts what the names let through below it.
        assert_eq!(c.rows(0).unwrap().entries[1].items[0].as_ref().unwrap().size, Some(2));
        assert!(c.view(&l.join("node_modules")).is_none());
        // A sync of it keeps to the same names.
        let plan = c.plan_for(Direction::ToRight, false, None, c.names());
        assert_eq!(steps(&plan).iter().map(|s| s.0.as_str()).collect::<Vec<_>>(), ["build", "new/b.ts"]);
    }

    #[test]
    fn names_with_a_slash_are_paths_from_the_folders_compared() {
        let (_tmp, l, r) = two();
        write(&l.join("src/a.ts"), "a", T0);
        write(&r.join("src/a.ts"), "b", T0);
        write(&l.join("src/gen/out.ts"), "1", T0);
        write(&r.join("src/gen/out.ts"), "22", T0);
        write(&l.join("lib/gen/keep.ts"), "1", T0);
        write(&l.join("new/gen/x.ts"), "12", T0);
        write(&l.join("new/src/gen/y.ts"), "123", T0);
        let options = Options { names: r"-src\gen -new/gen/".into(), ..Options::default() };
        let c = compared(&l, &r, options);
        assert_eq!(states(&c, 0), [("lib", State::LeftOnly), ("new", State::LeftOnly), ("src", State::Inside)].map(|(k, s)| (k.to_owned(), s)));
        assert!(c.view(&l.join("src/gen")).is_none());
        let s = c.summary();
        assert_eq!((s.differs, s.left_only), (1, 2));
        // Only the folder at that path is left out, also inside a folder that is only on one side.
        assert_eq!(c.rows(0).unwrap().entries[1].items[0].as_ref().unwrap().size, Some(3));
        let plan = c.plan_for(Direction::ToRight, false, None, c.names());
        assert_eq!(steps(&plan).iter().map(|s| s.0.as_str()).collect::<Vec<_>>(), ["lib", "new/src", "src/a.ts"]);

        let only = compared(&l, &r, Options { names: "src/*.ts".into(), ..Options::default() });
        // Both files under `src` are compared; the folders only on the left are still there, with nothing in them that counts.
        let s = only.summary();
        assert_eq!((s.differs, s.left_only), (2, 2));
        assert_eq!(only.rows(0).unwrap().entries[0].items[0].as_ref().unwrap().size, Some(0));
    }

    #[test]
    fn text_that_reads_the_same_is_the_same_when_asked() {
        let (_tmp, l, r) = two();
        let utf16: Vec<u8> = [0xff, 0xfe].into_iter().chain("가나\r\n다".encode_utf16().flat_map(u16::to_le_bytes)).collect();
        fs::write(l.join("endings.txt"), "one\r\ntwo\r\n").unwrap();
        fs::write(r.join("endings.txt"), "one\ntwo\n").unwrap();
        fs::write(l.join("mark.txt"), "\u{feff}text").unwrap();
        fs::write(r.join("mark.txt"), "text").unwrap();
        fs::write(l.join("wide.txt"), utf16).unwrap();
        fs::write(r.join("wide.txt"), "가나\n다").unwrap();
        fs::write(l.join("words.txt"), "one\r\ntwo").unwrap();
        fs::write(r.join("words.txt"), "one\ntwo!").unwrap();
        fs::write(l.join("bin"), [0u8, 1, 2, 13, 10]).unwrap();
        fs::write(r.join("bin"), [0u8, 1, 2, 10]).unwrap();
        let texts = compared(&l, &r, Options { text: true, ..Options::default() });
        let same: Vec<bool> = states(&texts, 0).iter().map(|(_, state)| *state == State::Same).collect();
        assert_eq!(same, [false, true, true, true, false]);
        let bytes = compared(&l, &r, Options::default());
        assert_eq!(bytes.summary().same, 0);
        // What was found by text is not taken over for bytes, nor the other way round.
        let again = compare(&l, &r, Options::default(), Shown::ALL, Some(&texts), &Progress::default()).unwrap();
        assert_eq!(again.summary().pending, 1);
        let again = compare(&l, &r, Options { text: true, ..Options::default() }, Shown::ALL, Some(&bytes), &Progress::default()).unwrap();
        assert_eq!(again.summary().pending, 5);
    }
}
