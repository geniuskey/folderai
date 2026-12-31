//! The text of the files in some folders, kept on this computer, so that a
//! search for what is in them need not read them again.
//!
//! Off until the user turns it on, only for the folders they pick, and
//! deleted once it is turned off. Files that are only in the cloud, and what
//! the index leaves out, are not kept.
//!
//! What is kept never decides alone what a search finds: the search still
//! goes through the folders, and takes the text from here only for a file
//! whose size, time and file identity still match. It reads all others itself.
//!
//! If the user wants it, the words that can be seen in scans and photos are
//! kept too. Reading those takes long, so it is only done here, after all
//! other files, and never while searching.
//!
//! `grams` has the pairs of letters in each text, which work for any language
//! and for words as short as Korean ones. They tell which texts cannot have a
//! word, and the others are looked through.

use crate::index::Exclude;
use crate::listing::Shown;
use crate::progress::{Progress, Status};
use crate::scan::modified_ms;
use crate::scan_live::now_ms;
use crate::search::lower;
use crate::settings::Settings;
use crate::contents::{Contents, Stamp};
use crate::{contents, lock, ocr, paths, platform, semantic, Code, Error, PathKey, Result};
use rusqlite::{params, Connection, ErrorCode, OpenFlags, OptionalExtension};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::fs::{self, Metadata};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Files of another version are made anew.
const VERSION: i64 = 4;
const TABLES: &str = "
    CREATE TABLE docs(id INTEGER PRIMARY KEY AUTOINCREMENT, path TEXT NOT NULL UNIQUE, len INTEGER NOT NULL,
        modified INTEGER NOT NULL, revision BLOB NOT NULL, bytes INTEGER NOT NULL, seen TEXT);
    CREATE TABLE texts(id INTEGER PRIMARY KEY, text TEXT NOT NULL);
    CREATE VIRTUAL TABLE grams USING fts5(pairs, content='', contentless_delete=1, detail=none, tokenize='ascii');
    CREATE TABLE facts(name TEXT PRIMARY KEY, value INTEGER NOT NULL);";
/// Files looked at, most of which have no text in many folders.
const MAX_FILES: usize = 200_000;
/// Bytes of text kept in all.
const MAX_BYTES: u64 = 1 << 30;
/// What was read is written after this many bytes or this long.
const BATCH: usize = 4 << 20;
const WRITE_EVERY: Duration = Duration::from_secs(5);
/// A search updates what is kept if it is older than this.
const FRESH: i64 = 10 * 60 * 1000;
/// Pairs asked for per word. More hardly leave out any more texts.
const MAX_GRAMS: usize = 16;

/// The folders whose files' text is kept: those the user picked, or else
/// Documents, the Desktop and Downloads.
pub fn folders(settings: &Settings) -> Vec<PathBuf> {
    if !settings.full_text_folders.is_empty() {
        return settings.full_text_folders.iter().map(|PathKey(p)| p.clone()).collect();
    }
    let known = platform::known_folders();
    let known = |name: &&str| known.iter().find(|(n, _)| n == name).map(|(_, p)| p.clone());
    ["documents", "desktop", "downloads"].iter().filter_map(known).collect()
}

/// What an update goes by.
pub struct Job {
    pub folders: Vec<PathBuf>,
    pub exclude: Exclude,
    pub shown: Shown,
    /// Also keeps the words that can be seen in scans and photos.
    pub seen: bool,
}

impl Job {
    /// Whether the text of a file at `path` may be kept.
    fn covers(&self, path: &Path) -> bool {
        path.parent().is_some_and(|dir| {
            self.folders.iter().any(|root| paths::is_within(dir, root)) && !self.exclude.leaves_out(dir)
        })
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FullTextStatus {
    /// Files whose text is kept, and what all that takes on the disk.
    pub files: u64,
    pub size: u64,
    /// When the folders were last gone through to the end.
    pub updated: Option<i64>,
    /// Not everything fits, and the rest is read when searched.
    pub full: bool,
    pub folders: Vec<PathKey>,
    /// Whether an update is running, and how far it is.
    pub running: bool,
    pub done: usize,
    pub total: usize,
    pub current: String,
    /// Why the last update stopped early.
    pub error: Option<Error>,
}

type Look = fn(&Path, &str, &dyn Fn() -> bool) -> Option<Option<Contents>>;

/// How words in pictures are read, which tests replace.
struct Eyes {
    language: fn() -> Option<String>,
    read: Look,
}

const EYES: Eyes = Eyes { language: || ocr::reading().language, read: contents::seen };

pub struct FullText {
    file: PathBuf,
    max_bytes: u64,
    eyes: Eyes,
    /// `None` while it is turned off.
    job: Mutex<Option<Arc<Job>>>,
    /// For searches. Updates write with a connection of their own.
    reader: Mutex<Option<Connection>>,
    /// Counts the times the file was deleted. Changes only with `reader` locked.
    removed: AtomicU64,
    /// The file is damaged and has to be made anew.
    broken: AtomicBool,
    running: Mutex<Option<Arc<Progress>>>,
    /// One update at a time; a new one waits for the one it cancelled.
    turn: Mutex<()>,
    /// Why the last update stopped early, and when.
    error: Mutex<Option<(Error, i64)>>,
}

/// What an update knows of a file that is kept.
struct Doc {
    id: i64,
    stamp: Stamp,
    bytes: u64,
    seen: Option<String>,
}

impl Doc {
    /// Whether to look for words in it, if it is a picture.
    fn unseen(&self, language: &Option<String>) -> bool {
        language.is_some() && if self.seen.is_some() { self.seen != *language } else { self.bytes == 0 }
    }
}

struct File {
    path: PathBuf,
    key: String,
    stamp: Stamp,
}

struct Read {
    key: String,
    stamp: Stamp,
    text: String,
    /// The language in which its words were looked for in a picture, if they were.
    seen: Option<String>,
}

impl FullText {
    /// Kept in `file`. Nothing is read or written until `set`.
    pub fn new(file: PathBuf) -> Arc<Self> {
        Self::with(file, MAX_BYTES, EYES)
    }

    fn with(file: PathBuf, max_bytes: u64, eyes: Eyes) -> Arc<Self> {
        Arc::new(Self {
            file,
            max_bytes,
            eyes,
            job: Mutex::default(),
            reader: Mutex::default(),
            removed: AtomicU64::new(0),
            broken: AtomicBool::new(false),
            running: Mutex::default(),
            turn: Mutex::default(),
            error: Mutex::default(),
        })
    }

    /// Turns it on with these folders, which the next update goes through, or
    /// off, which deletes everything kept.
    pub fn set(&self, job: Option<Job>) -> Result<()> {
        let off = job.is_none();
        *lock(&self.job) = job.map(Arc::new);
        if !off {
            return Ok(());
        }
        self.cancel();
        // An update that starts from here on finds that it is off.
        let _turn = lock(&self.turn);
        *lock(&self.error) = None;
        self.remove()
    }

    fn remove(&self) -> Result<()> {
        let mut reader = lock(&self.reader);
        *reader = None;
        self.removed.fetch_add(1, Ordering::SeqCst);
        for file in self.files() {
            match fs::remove_file(&file) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                _ => {}
            }
        }
        Ok(())
    }

    /// The database, and what SQLite keeps beside it.
    fn files(&self) -> [PathBuf; 3] {
        ["", "-wal", "-shm"].map(|end| {
            let mut name = self.file.clone().into_os_string();
            name.push(end);
            name.into()
        })
    }

    fn failed(&self, e: &rusqlite::Error) -> Error {
        let code = match e.sqlite_error_code() {
            Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase) => {
                self.broken.store(true, Ordering::SeqCst);
                Code::Io
            }
            Some(ErrorCode::DiskFull) => Code::DiskFull,
            _ => Code::Io,
        };
        Error::new(code, e.to_string())
    }

    /// Asks what is kept. `None` if nothing is, or it cannot be read.
    fn ask<T>(&self, f: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Option<T> {
        self.ask_in(&mut lock(&self.reader), f)
    }

    fn ask_in<T>(&self, reader: &mut Option<Connection>, f: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Option<T> {
        if reader.is_none() {
            if !self.file.exists() {
                return None;
            }
            let open = || {
                let db = Connection::open_with_flags(&self.file, OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
                db.busy_timeout(Duration::from_secs(1))?;
                Ok((version(&db)? == VERSION).then_some(db))
            };
            *reader = open().map_err(|e| self.failed(&e)).ok()?;
        }
        f(reader.as_ref()?).map_err(|e| self.failed(&e)).ok()
    }

    pub fn status(&self, settings: &Settings) -> FullTextStatus {
        let kept = self.ask(|db| {
            let files: i64 = db.query_row("SELECT count(*) FROM docs WHERE bytes > 0", [], |r| r.get(0))?;
            Ok((files, fact(db, "updated")?, fact(db, "full")?))
        });
        let (files, updated, full) = kept.unwrap_or_default();
        let progress = lock(&self.running).as_ref().map(|p| p.status());
        let Status { done, items, current, .. } = progress.clone().unwrap_or_default();
        FullTextStatus {
            files: files as u64,
            size: self.files().iter().filter_map(|f| fs::metadata(f).ok()).map(|m| m.len()).sum(),
            updated,
            full: full == Some(1),
            folders: folders(settings).into_iter().map(PathKey).collect(),
            running: progress.is_some(),
            done,
            total: items,
            current,
            error: lock(&self.error).as_ref().map(|(e, _)| e.clone()),
        }
    }

    /// Goes through the folders in the background, reading files that are new
    /// or changed. Cancels an update that is running. Does nothing while off.
    pub fn update(self: &Arc<Self>) {
        if lock(&self.job).is_none() {
            return;
        }
        let progress = Arc::new(Progress::default());
        if let Some(old) = lock(&self.running).replace(Arc::clone(&progress)) {
            old.cancel();
        }
        let me = Arc::clone(self);
        std::thread::spawn(move || {
            platform::no_disk_prompts();
            let result = me.run(&progress);
            let mut running = lock(&me.running);
            if running.as_ref().is_some_and(|p| Arc::ptr_eq(p, &progress)) {
                *running = None;
                *lock(&me.error) = result.err().filter(|e| e.code != Code::Cancelled).map(|e| (e, now_ms()));
            }
        });
    }

    /// Updates in the background if the last update, or the last that
    /// failed, was a while ago.
    pub fn refresh(self: &Arc<Self>, now_ms: i64) {
        if lock(&self.job).is_none() {
            return;
        }
        let old = |t: i64| now_ms - t > FRESH || t > now_ms;
        if lock(&self.running).is_some() || lock(&self.error).as_ref().is_some_and(|(_, t)| !old(*t)) {
            return;
        }
        if self.ask(|db| fact(db, "updated")).flatten().is_none_or(old) {
            self.update();
        }
    }

    /// Stops an update. What it already read is kept.
    pub fn cancel(&self) {
        if let Some(progress) = lock(&self.running).as_ref() {
            progress.cancel();
        }
    }

    fn run(&self, progress: &Progress) -> Result<()> {
        let _turn = lock(&self.turn);
        let Some(job) = lock(&self.job).clone() else { return Ok(()) };
        progress.check()?;
        if self.broken.swap(false, Ordering::SeqCst) {
            self.remove()?;
        }
        let mut db = match self.open() {
            Ok(Some(db)) => db,
            Err(e) if !self.broken.swap(false, Ordering::SeqCst) => return Err(e),
            _ => {
                self.remove()?;
                self.open()?.ok_or(Code::Io)?
            }
        };
        self.build(&mut db, &job, progress)
    }

    /// For writing. `None` if another version made the file.
    fn open(&self) -> Result<Option<Connection>> {
        if let Some(dir) = self.file.parent() {
            fs::create_dir_all(dir)?;
        }
        let open = || {
            let mut db = Connection::open(&self.file)?;
            db.busy_timeout(Duration::from_secs(5))?;
            // What is no longer kept is also overwritten in the file.
            db.execute_batch("PRAGMA auto_vacuum=INCREMENTAL; PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA secure_delete=ON;")?;
            if version(&db)? == 0 {
                let new = db.transaction()?;
                new.execute_batch(TABLES)?;
                new.pragma_update(None, "user_version", VERSION)?;
                new.commit()?;
            }
            Ok((version(&db)? == VERSION).then_some(db))
        };
        open().map_err(|e| self.failed(&e))
    }

    fn build(&self, db: &mut Connection, job: &Job, progress: &Progress) -> Result<()> {
        let sql = |e: rusqlite::Error| self.failed(&e);
        // First, so that what is no longer wanted is gone even if this is stopped.
        let mut kept = known(db).map_err(sql)?;
        let wanted = |path: &str, doc: &Doc| job.covers(Path::new(path)) && (job.seen || doc.seen.is_none());
        let unwanted: Vec<i64> = kept.iter().filter(|(path, doc)| !wanted(path, doc)).map(|(_, doc)| doc.id).collect();
        forget(db, &unwanted).map_err(sql)?;
        kept.retain(|path, doc| wanted(path, doc));

        let (mut files, mut unread) = (Vec::new(), Vec::new());
        let takes = |path: &Path, meta: &Metadata| match meta.is_dir() {
            true => !platform::needs_recall(meta),
            false => {
                let limit = if job.seen { contents::seen_limit(path) } else { contents::limit(path) };
                meta.len() <= limit && platform::is_present(meta)
            }
        };
        for root in semantic::roots(&job.folders) {
            // Elsewhere, no disk is known to be local.
            if cfg!(windows) && !platform::is_on_local_disk(root) {
                unread.push(root.to_path_buf());
                continue;
            }
            semantic::walk(root, &job.exclude, job.shown, &takes, MAX_FILES, &mut files, &mut unread, progress)?;
        }
        let whole = files.len() < MAX_FILES;
        // The words in pictures, which are read last, if this computer can.
        let language = if job.seen { (self.eyes.language)() } else { None };
        let mut found = HashSet::new();
        let (mut todo, mut pictures, mut stale) = (Vec::new(), Vec::new(), Vec::new());
        for (path, stamp) in files {
            let Some(key) = key(&path) else { continue };
            if !found.insert(key.clone()) {
                continue;
            }
            let file = File { path, key, stamp };
            match kept.get(&file.key) {
                None => todo.push(file),
                Some(doc) if doc.stamp != stamp => {
                    // Free the old text before charging for the new one. Even
                    // if reading fails or there is no room, it is obsolete.
                    stale.push(doc.id);
                    todo.push(file);
                }
                Some(doc) if doc.unseen(&language) && ocr::takes(&file.path) => pictures.push(file),
                Some(_) => {}
            }
        }
        // What is in a folder that could not be read may still be there.
        let gone = |path: &str| whole && !found.contains(path) && !unread.iter().any(|dir| paths::is_within(Path::new(path), dir));
        stale.extend(kept.iter().filter(|(path, _)| gone(path)).map(|(_, doc)| doc.id));
        forget(db, &stale).map_err(sql)?;

        let total: i64 = db.query_row("SELECT coalesce(sum(bytes), 0) FROM docs", [], |r| r.get(0)).map_err(sql)?;
        let (mut total, mut full) = (total as u64, !whole);
        let (mut pending, mut bytes, mut written) = (Vec::new(), 0, Instant::now());
        let mut count = todo.len() + pictures.len();
        progress.start(count);
        let stopped = || progress.is_cancelled();
        'all: for looks in [false, true] {
            let mut files = std::mem::take(if looks { &mut pictures } else { &mut todo });
            // What was changed last is most likely looked for.
            files.sort_by_key(|file| std::cmp::Reverse(file.stamp.modified));
            for file in files {
                if stopped() {
                    break 'all;
                }
                progress.working_on(&file.path);
                let seen = language.clone().filter(|_| looks);
                let read = match &seen {
                    Some(language) => (self.eyes.read)(&file.path, language, &stopped),
                    None => contents::fresh(&file.path, &stopped),
                };
                if let Some(read) = read.filter(|_| file.stamp.matches(&file.path)) {
                    let text = read.map(|c| c.text).unwrap_or_default();
                    // A new OCR language replaces the previous reading.
                    let previous = kept.get(&file.key)
                        .filter(|doc| looks && doc.stamp == file.stamp)
                        .map_or(0, |doc| doc.bytes);
                    let next = total - previous + text.len() as u64;
                    if next > self.max_bytes {
                        full = true;
                        break 'all;
                    }
                    total = next;
                    bytes += text.len();
                    let File { path, key, stamp } = file;
                    if !looks && language.is_some() && text.is_empty() && ocr::takes(&path) {
                        pictures.push(File { path, key: key.clone(), stamp });
                        count += 1;
                        progress.start(count);
                    }
                    pending.push(Read { key, stamp, text, seen });
                }
                progress.item_done();
                if bytes >= BATCH || written.elapsed() > WRITE_EVERY {
                    keep(db, &std::mem::take(&mut pending)).map_err(sql)?;
                    (bytes, written) = (0, Instant::now());
                }
            }
        }
        keep(db, &pending).map_err(sql)?;
        let end = |db: &Connection| {
            if !progress.is_cancelled() {
                let mut set = db.prepare("INSERT OR REPLACE INTO facts VALUES(?1, ?2)")?;
                set.execute(params!["updated", now_ms()])?;
                set.execute(params!["full", full])?;
            }
            // Gives back the room of what was forgotten, also in the log.
            db.execute_batch("PRAGMA incremental_vacuum; PRAGMA wal_checkpoint(TRUNCATE);")
        };
        end(db).map_err(sql)?;
        progress.check()
    }

    /// For one search that looks for `words`, in lowercase, in texts. `None` if nothing is kept.
    pub(crate) fn lookup(self: &Arc<Self>, words: &[&str]) -> Option<Lookup> {
        lock(&self.job).as_ref()?;
        let mut reader = lock(&self.reader);
        let (last, holding) = self.ask_in(&mut reader, |db| {
            let last = db.query_row("SELECT coalesce(max(id), 0) FROM docs", [], |r| r.get(0))?;
            let mut holding = HashSet::new();
            let mut find = db.prepare("SELECT rowid FROM grams WHERE grams MATCH ?1")?;
            for word in words {
                let mut grams: Vec<u64> = grams(word).into_iter().collect();
                if grams.is_empty() {
                    return Ok((last, None));
                }
                // Pairs first, which tell more than letters.
                grams.sort_unstable_by(|a, b| b.cmp(a));
                grams.truncate(MAX_GRAMS);
                let terms: Vec<String> = grams.into_iter().map(|g| format!("\"{}\"", letters(g))).collect();
                for id in find.query_map([terms.join(" AND ")], |r| r.get(0))? {
                    holding.insert(id?);
                }
            }
            Ok((last, Some(holding)))
        })?;
        Some(Lookup { texts: Arc::clone(self), removed: self.removed.load(Ordering::SeqCst), last, holding })
    }
}

/// What is kept, for one search.
pub(crate) struct Lookup {
    texts: Arc<FullText>,
    /// `FullText::removed` when this was made: the numbers below mean nothing after that.
    removed: u64,
    /// Files kept later have higher numbers, and `holding` does not know them.
    last: i64,
    /// The only files that may hold any of the words, unless that is not known.
    holding: Option<HashSet<i64>>,
}

impl Lookup {
    /// The text of a file as `contents::of` gives it, but empty if it has none
    /// of the words. `None` if the file has to be read, as it is not kept or
    /// has changed since.
    pub(crate) fn text(&self, path: &Path, meta: &Metadata) -> Option<Option<String>> {
        if !platform::is_present(meta) {
            return None;
        }
        let key = key(path)?;
        let mut reader = lock(&self.texts.reader);
        if self.texts.removed.load(Ordering::SeqCst) != self.removed {
            return None;
        }
        let (revision, text) = self.texts.ask_in(&mut reader, |db| {
            let mut doc = db.prepare_cached("SELECT id, bytes, seen IS NOT NULL, revision FROM docs WHERE path = ?1 AND len = ?2 AND modified = ?3")?;
            let stamp = params![key, meta.len() as i64, modified_ms(meta)];
            let row = doc.query_row(stamp, |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, bool>(2)?, r.get::<_, [u8; 24]>(3)?))
            }).optional()?;
            let Some((id, bytes, seen, revision)) = row else {
                return Ok(None);
            };
            // Apply changes to running searches before the next update removes old rows.
            if !lock(&self.texts.job).as_ref().is_some_and(|job| (!seen || job.seen) && job.covers(path)) {
                return Ok(None);
            }
            if bytes == 0 {
                return Ok(Some((revision, None)));
            }
            if id <= self.last && self.holding.as_ref().is_some_and(|ids| !ids.contains(&id)) {
                return Ok(Some((revision, Some(String::new()))));
            }
            let text = db.prepare_cached("SELECT text FROM texts WHERE id = ?1")?.query_row([id], |r| r.get(0)).optional()?;
            Ok(text.map(|s| (revision, Some(s))))
        })??;
        // File system access must not hold up other readers or clearing the index.
        drop(reader);
        (revision == Stamp::new(path, meta).revision && self.texts.removed.load(Ordering::SeqCst) == self.removed).then_some(text)
    }
}

/// Paths are the same as Windows compares them. `None` for the rare name that
/// is not Unicode, whose file is not kept.
fn key(path: &Path) -> Option<String> {
    path.to_str().map(|p| if cfg!(windows) { lower(p) } else { p.to_owned() })
}

fn version(db: &Connection) -> rusqlite::Result<i64> {
    db.pragma_query_value(None, "user_version", |r| r.get(0))
}

fn fact(db: &Connection, name: &str) -> rusqlite::Result<Option<i64>> {
    db.query_row("SELECT value FROM facts WHERE name = ?1", [name], |r| r.get(0)).optional()
}

fn known(db: &Connection) -> rusqlite::Result<HashMap<String, Doc>> {
    let mut all = db.prepare("SELECT path, id, len, modified, bytes, seen, revision FROM docs")?;
    let doc = |r: &rusqlite::Row<'_>| {
        let (len, bytes) = (r.get::<_, i64>(2)? as u64, r.get::<_, i64>(4)? as u64);
        let stamp = Stamp { len, modified: r.get(3)?, revision: r.get(6)? };
        Ok((r.get(0)?, Doc { id: r.get(1)?, stamp, bytes, seen: r.get(5)? }))
    };
    let all = all.query_map([], doc)?;
    all.collect()
}

fn forget(db: &mut Connection, ids: &[i64]) -> rusqlite::Result<()> {
    let change = db.transaction()?;
    for id in ids {
        forget_one(&change, *id)?;
    }
    change.commit()
}

fn forget_one(db: &Connection, id: i64) -> rusqlite::Result<()> {
    db.prepare_cached("DELETE FROM docs WHERE id = ?1")?.execute([id])?;
    db.prepare_cached("DELETE FROM texts WHERE id = ?1")?.execute([id])?;
    db.prepare_cached("DELETE FROM grams WHERE rowid = ?1")?.execute([id])?;
    Ok(())
}

/// A file that was kept before gets a new number, so that a running search
/// does not take it for the old one.
fn keep(db: &mut Connection, files: &[Read]) -> rusqlite::Result<()> {
    let change = db.transaction()?;
    for Read { key, stamp, text, seen } in files {
        let old = change.prepare_cached("SELECT id FROM docs WHERE path = ?1")?.query_row([key], |r| r.get(0)).optional()?;
        if let Some(old) = old {
            forget_one(&change, old)?;
        }
        change
            .prepare_cached("INSERT INTO docs(path, len, modified, bytes, seen, revision) VALUES(?1, ?2, ?3, ?4, ?5, ?6)")?
            .execute(params![key, stamp.len as i64, stamp.modified, text.len() as i64, seen, stamp.revision])?;
        if text.is_empty() {
            continue;
        }
        let id = change.last_insert_rowid();
        change.prepare_cached("INSERT INTO texts VALUES(?1, ?2)")?.execute(params![id, text])?;
        let mut all = String::new();
        for gram in grams(&lower(text)) {
            all.push_str(&letters(gram));
            all.push(' ');
        }
        change.prepare_cached("INSERT INTO grams(rowid, pairs) VALUES(?1, ?2)")?.execute(params![id, all])?;
    }
    change.commit()
}

/// The letters and digits in a lowercase text, and the pairs of them that stand
/// together, as numbers: the first one's code above the second's.
fn grams(text: &str) -> HashSet<u64> {
    let mut found = HashSet::new();
    let mut before = None;
    for c in text.chars() {
        let this = c.is_alphanumeric().then_some(u64::from(u32::from(c)));
        if let Some(this) = this {
            found.insert(this);
            found.extend(before.map(|b: u64| b << 32 | this));
        }
        before = this;
    }
    found
}

fn letters(gram: u64) -> String {
    [(gram >> 32) as u32, gram as u32].into_iter().filter(|c| *c != 0).filter_map(char::from_u32).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::query::{Item, Query};
    use crate::scan::Kind;
    use crate::semantic::tests::{office, pdf_of};

    struct Setup {
        _dir: tempfile::TempDir,
        root: PathBuf,
        texts: Arc<FullText>,
    }

    fn setup(max_bytes: u64) -> Setup {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("docs");
        fs::create_dir(&root).unwrap();
        let texts = FullText::with(dir.path().join("data").join("texts.db"), max_bytes, EYES);
        Setup { root, texts, _dir: dir }
    }

    fn job(folders: &[&Path]) -> Option<Job> {
        let folders = folders.iter().map(|p| p.to_path_buf()).collect();
        Some(Job { folders, exclude: Exclude::new(vec![], &["node_modules".into()]), shown: Shown::ALL, seen: false })
    }

    fn run(texts: &FullText) {
        texts.run(&Progress::default()).unwrap();
    }

    /// The names of the files in `dir` that match by what is kept, and of those that would have to be read.
    fn find(texts: &Arc<FullText>, dir: &Path, query: &str) -> (Vec<String>, Vec<String>) {
        let query = Query::parse(query);
        let lookup = texts.lookup(&query.text_words(false));
        let (mut found, mut unknown) = (Vec::new(), Vec::new());
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let (path, meta) = (entry.path(), entry.metadata().unwrap());
            let name = paths::display_name(&path);
            if meta.is_dir() {
                continue;
            }
            let Some(text) = lookup.as_ref().and_then(|l| l.text(&path, &meta)) else {
                unknown.push(name);
                continue;
            };
            let full = || path.clone();
            let item = Item {
                name: &name, lower: &lower(&name), kind: Kind::File, size: Some(meta.len()), modified_ms: None,
                created_ms: None, attributes: 0, path: &full,
            };
            if query.matches(&item, false, || text) {
                found.push(name);
            }
        }
        found.sort();
        unknown.sort();
        (found, unknown)
    }

    fn found(texts: &Arc<FullText>, dir: &Path, query: &str) -> Vec<String> {
        let (found, unknown) = find(texts, dir, query);
        assert!(unknown.is_empty(), "{query}: {unknown:?}");
        found
    }

    #[test]
    fn finds_what_reading_the_files_finds() {
        let Setup { root, texts, _dir } = setup(MAX_BYTES);
        fs::write(root.join("a.txt"), "임대차 계약서\nRent 2026, 돈 100원").unwrap();
        fs::write(root.join("b.txt"), "대차 임대, contract ΣΑΣ").unwrap();
        fs::write(root.join("c.bin"), [1, 0, 2, 0, 0, 3]).unwrap();
        fs::write(root.join("d.txt"), "--- * ---").unwrap();
        office(&root.join("e.docx"), &[("word/document.xml", "<w:p><w:t>임대차</w:t></w:p><w:p><w:t>계약</w:t></w:p>")]);
        fs::write(root.join("f.pdf"), pdf_of(&["Rental agreement"])).unwrap();
        fs::write(root.join("g.txt"), "").unwrap();
        texts.set(job(&[&root])).unwrap();
        run(&texts);
        for query in [
            "content:임대차", "content:대차", "content:돈", "content:계약", "content:\"임대차 계약\"", "content:rent", "content:RENT", "content:r",
            "content:zzz", "!content:임대차", "content:임대차|content:contract", "content:임대 !content:돈", "content:---", "content:\"* -\"",
            "content:σας", "content:2026", "content:\"t 2\"", "content:agreement",
        ] {
            let parsed = Query::parse(query);
            let mut read: Vec<String> = Vec::new();
            for entry in fs::read_dir(&root).unwrap() {
                let path = entry.unwrap().path();
                let name = paths::display_name(&path);
                let full = || path.clone();
                let item = Item {
                    name: &name, lower: &lower(&name), kind: Kind::File, size: None, modified_ms: None, created_ms: None,
                    attributes: 0, path: &full,
                };
                if parsed.matches(&item, false, || contents::of(&path, &|| false).map(|c| c.text)) {
                    read.push(name);
                }
            }
            read.sort();
            assert_eq!(found(&texts, &root, query), read, "{query}");
        }
        assert_eq!(found(&texts, &root, "content:\"임대차 계약\""), ["a.txt", "e.docx"]);
        assert_eq!(found(&texts, &root, "content:agreement"), ["f.pdf"]);
        let settings = Settings { full_text_folders: vec![PathKey(root.clone())], ..Settings::default() };
        let status = texts.status(&settings);
        assert_eq!((status.files, status.full, status.running), (5, false, false));
        assert!(status.updated.is_some() && status.size > 0);
    }

    #[test]
    fn indexed_file_replaced_with_the_same_length_and_time_does_not_keep_its_words() {
        let Setup { root, texts, _dir } = setup(MAX_BYTES);
        let path = root.join("document.txt");
        fs::write(&path, "first").unwrap();
        let time = fs::metadata(&path).unwrap().modified().unwrap();
        texts.set(job(&[&root])).unwrap();
        run(&texts);
        let running = texts.lookup(&["first"]).unwrap();
        fs::rename(&path, _dir.path().join("old.txt")).unwrap();
        fs::write(&path, "other").unwrap();
        fs::File::options().write(true).open(&path).unwrap().set_modified(time).unwrap();
        assert_eq!(running.text(&path, &fs::metadata(&path).unwrap()), None);
        run(&texts);
        assert!(found(&texts, &root, "content:first").is_empty());
        assert_eq!(found(&texts, &root, "content:other"), ["document.txt"]);
    }

    #[test]
    fn a_text_without_the_words_is_not_even_looked_at() {
        let Setup { root, texts, _dir } = setup(MAX_BYTES);
        fs::write(root.join("a.txt"), "임대차 계약서").unwrap();
        fs::write(root.join("b.txt"), "회의록").unwrap();
        texts.set(job(&[&root])).unwrap();
        run(&texts);
        let text = |name: &str, words: &[&str]| {
            let path = root.join(name);
            texts.lookup(words).unwrap().text(&path, &fs::metadata(&path).unwrap()).unwrap().unwrap()
        };
        assert_eq!(text("a.txt", &["계약"]), "임대차 계약서");
        assert_eq!(text("b.txt", &["계약"]), "");
        assert_eq!(text("b.txt", &["계약", "의록"]), "회의록");
        // Without a letter to go by, all are looked through.
        assert_eq!(text("b.txt", &["-"]), "회의록");
    }

    #[test]
    fn changed_new_and_deleted_files_are_never_taken_for_old_ones() {
        let Setup { root, texts, _dir } = setup(MAX_BYTES);
        fs::write(root.join("a.txt"), "사과").unwrap();
        fs::write(root.join("b.txt"), "바나나").unwrap();
        texts.set(job(&[&root])).unwrap();
        run(&texts);
        fs::write(root.join("a.txt"), "포도 한 송이").unwrap();
        fs::write(root.join("c.txt"), "사과").unwrap();
        let before = texts.lookup(&["포도"]).unwrap();
        assert_eq!(find(&texts, &root, "content:사과"), (vec![], vec!["a.txt".into(), "c.txt".into()]));
        run(&texts);
        assert_eq!(found(&texts, &root, "content:사과"), ["c.txt"]);
        assert_eq!(found(&texts, &root, "content:포도"), ["a.txt"]);
        // A search that began before the update knows that it does not know the new text.
        let path = root.join("a.txt");
        assert_eq!(before.text(&path, &fs::metadata(&path).unwrap()), Some(Some("포도 한 송이".into())));
        fs::remove_file(root.join("b.txt")).unwrap();
        run(&texts);
        let count = |table: &str| texts.ask(|db| db.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get::<_, i64>(0))).unwrap();
        assert_eq!((count("docs"), count("texts")), (2, 2));
        assert!(texts.lookup(&["바나나"]).unwrap().holding.unwrap().is_empty());
    }

    #[test]
    fn folders_taken_off_the_list_are_forgotten() {
        let Setup { root, texts, _dir } = setup(MAX_BYTES);
        let (one, two) = (root.join("one"), root.join("two"));
        for dir in [&one, &two, &two.join("node_modules")] {
            fs::create_dir(dir).unwrap();
            fs::write(dir.join("a.txt"), "secretword here").unwrap();
        }
        texts.set(job(&[&one, &two, &two])).unwrap();
        run(&texts);
        assert_eq!(texts.lookup(&["secretword"]).unwrap().holding.unwrap().len(), 2);
        texts.set(job(&[&one])).unwrap();
        run(&texts);
        assert_eq!(find(&texts, &two, "content:secretword").1, ["a.txt"]);
        assert_eq!(found(&texts, &one, "content:secretword"), ["a.txt"]);
        // Nothing of it is left in the file either.
        fs::remove_file(one.join("a.txt")).unwrap();
        run(&texts);
        for file in texts.files() {
            let bytes = fs::read(file).unwrap_or_default();
            assert!(!bytes.windows(10).any(|w| w == b"secretword"));
        }
        // A folder that is not there now may be on a drive that comes back.
        texts.set(job(&[&two])).unwrap();
        run(&texts);
        fs::rename(&two, root.join("away")).unwrap();
        run(&texts);
        fs::rename(root.join("away"), &two).unwrap();
        assert_eq!(found(&texts, &two, "content:secretword"), ["a.txt"]);
    }

    #[test]
    fn turning_it_off_deletes_the_file() {
        let Setup { root, texts, _dir } = setup(MAX_BYTES);
        fs::write(root.join("a.txt"), "사과").unwrap();
        texts.set(job(&[&root])).unwrap();
        run(&texts);
        let running = texts.lookup(&["사과"]).unwrap();
        assert!(texts.file.exists());
        texts.set(None).unwrap();
        assert!(texts.files().iter().all(|f| !f.exists()));
        // Neither a search that is still running nor a late update brings it back.
        let path = root.join("a.txt");
        assert_eq!(running.text(&path, &fs::metadata(&path).unwrap()), None);
        run(&texts);
        texts.refresh(now_ms());
        assert!(texts.lookup(&["사과"]).is_none() && !texts.file.exists());
        // On again, the old search still does not mix up the numbers.
        texts.set(job(&[&root])).unwrap();
        run(&texts);
        assert_eq!(running.text(&path, &fs::metadata(&path).unwrap()), None);
        assert_eq!(found(&texts, &root, "content:사과"), ["a.txt"]);
    }

    #[test]
    fn words_in_pictures_are_read_last_and_only_while_wanted() {
        use std::sync::atomic::AtomicUsize;
        static LANGUAGE: Mutex<Option<&str>> = Mutex::new(Some("en-US"));
        static LOOKS: AtomicUsize = AtomicUsize::new(0);
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("docs");
        fs::create_dir(&root).unwrap();
        let read = |path: &Path, language: &str, _: &dyn Fn() -> bool| {
            LOOKS.fetch_add(1, Ordering::SeqCst);
            let text = match (path.file_stem()?.to_str()?, language) {
                ("scan" | "photo", "ko") => "임대차 계약서",
                ("scan" | "photo", _) => "Rental agreement",
                _ => return Some(None),
            };
            Some(Some(Contents { text: text.into(), whole: true }))
        };
        let eyes = Eyes { language: || lock(&LANGUAGE).map(str::to_owned), read };
        let texts = FullText::with(dir.path().join("texts.db"), MAX_BYTES, eyes);
        fs::write(root.join("a.txt"), "Rental car").unwrap();
        fs::write(root.join("typed.pdf"), pdf_of(&["Rental agreement"])).unwrap();
        fs::write(root.join("scan.pdf"), pdf_of(&[""])).unwrap();
        fs::write(root.join("cat.png"), [0; 100]).unwrap();
        // Larger than the text files that are read.
        fs::File::create(root.join("photo.jpg")).unwrap().set_len(contents::MAX_TEXT + 1).unwrap();
        let wants = |seen: bool| texts.set(job(&[&root]).map(|job| Job { seen, ..job })).unwrap();
        let looks = || LOOKS.swap(0, Ordering::SeqCst);
        let big = ["photo.jpg".to_owned()];

        wants(false);
        run(&texts);
        assert_eq!(find(&texts, &root, "content:rental"), (vec!["a.txt".into(), "typed.pdf".into()], big.to_vec()));
        assert_eq!(looks(), 0);
        // Once it is wanted, those without words of their own are looked at, once.
        wants(true);
        run(&texts);
        assert_eq!(looks(), 3);
        assert_eq!(found(&texts, &root, "content:rental"), ["a.txt", "photo.jpg", "scan.pdf", "typed.pdf"]);
        run(&texts);
        assert_eq!(looks(), 0);
        // A changed one is looked at again.
        fs::write(root.join("cat.png"), [0; 200]).unwrap();
        run(&texts);
        assert_eq!(looks(), 1);
        // Again in a language added later, but what was read stays while none is there.
        *lock(&LANGUAGE) = None;
        run(&texts);
        assert_eq!((looks(), found(&texts, &root, "content:agreement").len()), (0, 3));
        *lock(&LANGUAGE) = Some("ko");
        run(&texts);
        assert_eq!(looks(), 3);
        assert_eq!(found(&texts, &root, "content:계약"), ["photo.jpg", "scan.pdf"]);
        // No longer wanted, it is forgotten, and the rest stays.
        wants(false);
        run(&texts);
        assert_eq!(find(&texts, &root, "content:rental|content:계약"), (vec!["a.txt".into(), "typed.pdf".into()], big.to_vec()));
        assert_eq!(looks(), 0);
    }

    #[test]
    fn replacing_an_indexed_file_only_charges_for_the_new_text() {
        let Setup { root, texts, _dir } = setup(12);
        let file = root.join("a.txt");
        fs::write(&file, "before").unwrap();
        fs::write(root.join("b.txt"), "other!").unwrap();
        texts.set(job(&[&root])).unwrap();
        run(&texts);
        fs::write(&file, "after").unwrap();
        run(&texts);
        assert_eq!(found(&texts, &root, "content:after"), ["a.txt"]);
        assert!(!texts.status(&Settings::default()).full);
        fs::write(&file, "too long to keep").unwrap();
        run(&texts);
        assert!(texts.status(&Settings::default()).full);
        assert_eq!(texts.status(&Settings::default()).files, 1);
        assert!(texts.lookup(&["after"]).unwrap().holding.unwrap().is_empty());
    }

    #[test]
    fn exclusions_apply_above_the_chosen_folder_and_to_running_searches() {
        let Setup { root, texts, _dir } = setup(MAX_BYTES);
        let folder = root.join("nested");
        fs::create_dir(&folder).unwrap();
        let path = folder.join("a.txt");
        fs::write(&path, "private").unwrap();
        texts.set(job(&[&folder])).unwrap();
        run(&texts);
        let old = texts.lookup(&["private"]).unwrap();
        let excluded = |exclude| job(&[&folder]).map(|j| Job { exclude, ..j });
        texts.set(excluded(Exclude::new(vec![root.clone()], &[]))).unwrap();
        assert_eq!(old.text(&path, &fs::metadata(&path).unwrap()), None);
        assert_eq!(find(&texts, &folder, "content:private").1, ["a.txt"]);
        run(&texts);
        assert_eq!(texts.status(&Settings::default()).files, 0);
        texts.set(excluded(Exclude::new(vec![], &["docs".into()]))).unwrap();
        run(&texts);
        assert_eq!(texts.status(&Settings::default()).files, 0);
    }

    #[test]
    fn what_does_not_fit_is_left_to_be_read() {
        let Setup { root, texts, _dir } = setup(20);
        fs::write(root.join("a.txt"), "0123456789").unwrap();
        fs::write(root.join("b.txt"), "0123456789 and more").unwrap();
        texts.set(job(&[&root])).unwrap();
        run(&texts);
        assert_eq!(find(&texts, &root, "content:0123").1.len(), 1);
        assert!(texts.status(&Settings::default()).full);
    }

    #[test]
    fn a_damaged_or_foreign_file_is_made_anew() {
        let Setup { root, texts, _dir } = setup(MAX_BYTES);
        fs::write(root.join("a.txt"), "사과").unwrap();
        texts.set(job(&[&root])).unwrap();
        fs::create_dir_all(texts.file.parent().unwrap()).unwrap();
        fs::write(&texts.file, "not a database, but long enough to be looked at as one".repeat(100)).unwrap();
        assert!(texts.lookup(&["사과"]).is_none());
        run(&texts);
        assert_eq!(found(&texts, &root, "content:사과"), ["a.txt"]);
        let newer = Connection::open(&texts.file).unwrap();
        newer.pragma_update(None, "user_version", VERSION + 1).unwrap();
        drop(newer);
        *lock(&texts.reader) = None;
        assert!(texts.lookup(&["사과"]).is_none());
        run(&texts);
        assert_eq!(found(&texts, &root, "content:사과"), ["a.txt"]);
    }

    #[test]
    fn a_stopped_update_keeps_what_it_read_and_goes_on_later() {
        let Setup { root, texts, _dir } = setup(MAX_BYTES);
        fs::write(root.join("a.txt"), "사과").unwrap();
        texts.set(job(&[&root])).unwrap();
        let stopped = Progress::default();
        stopped.cancel();
        assert_eq!(texts.run(&stopped).unwrap_err().code, Code::Cancelled);
        assert!(texts.status(&Settings::default()).updated.is_none());
        texts.refresh(now_ms());
        let started = Instant::now();
        while lock(&texts.running).is_some() {
            assert!(started.elapsed() < Duration::from_secs(30));
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(found(&texts, &root, "content:사과"), ["a.txt"]);
    }
}
