//! Background search by name, and optionally by text, below some folders.

use crate::listing::{Hit, Listing, Shown, SortBy};
use crate::nlsearch::{self, Conditions};
use crate::scan::{kind_of, Kind};
use crate::settings::Settings;
use crate::{lock, ops, paths, platform, text, PathKey};
use serde::Serialize;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

const MAX_HITS: usize = 20_000;
const MAX_TEXT: u64 = 8 << 20;
const CHUNK: u64 = 256 << 10;

#[derive(Clone, Copy, Debug)]
pub struct Options {
    pub shown: Shown,
    pub subfolders: bool,
    pub contents: bool,
}

impl From<&Settings> for Options {
    fn from(s: &Settings) -> Self {
        Self { shown: s.shown(), subfolders: s.search_subfolders, contents: s.search_contents }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchSummary {
    pub search: u64,
    pub running: bool,
    pub found: usize,
    /// There were more hits than are kept.
    pub truncated: bool,
    /// Folders that could not be read.
    pub denied: u64,
}

/// Stops when dropped.
pub struct Search {
    id: u64,
    job: Arc<Job>,
}

struct Job {
    query: Query,
    options: Options,
    stopped: AtomicBool,
    state: Mutex<State>,
    wake: Condvar,
}

#[derive(Default)]
struct State {
    queue: Vec<Folder>,
    active: usize,
    hits: Vec<Hit>,
    truncated: bool,
    denied: u64,
    renames: Vec<(PathBuf, PathBuf)>,
}

struct Folder {
    path: PathBuf,
    /// Not known yet for a root. No links are followed, so it is the same for
    /// everything below.
    local: Option<bool>,
}

impl Search {
    /// Starts searching in the background and returns immediately.
    pub fn start(id: u64, roots: &[PathKey], text: &str, options: Options) -> std::io::Result<Self> {
        let search = Self::create(id, roots, text, options);
        if !lock(&search.job.state).queue.is_empty() {
            let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(2, 8);
            for _ in 0..threads {
                let job = Arc::clone(&search.job);
                std::thread::Builder::new().name(format!("search-{id}")).spawn(move || job.work())?;
            }
        }
        Ok(search)
    }

    fn create(id: u64, roots: &[PathKey], text: &str, options: Options) -> Self {
        let query = Query::with_filters(text);
        let mut queue = Vec::new();
        if !query.is_empty() {
            let covers = |a: &Path, b: &Path| paths::is_within(b, a) && (options.subfolders || paths::is_within(a, b));
            for (i, PathKey(root)) in roots.iter().enumerate() {
                let repeats = |(j, PathKey(other)): (usize, &PathKey)| covers(other, root) && (j < i || !covers(root, other));
                if !roots.iter().enumerate().any(repeats) {
                    queue.push(Folder { path: root.clone(), local: None });
                }
            }
            queue.reverse();
        }
        let state = Mutex::new(State { queue, ..State::default() });
        let job = Job { query, options, stopped: AtomicBool::new(false), state, wake: Condvar::new() };
        Self { id, job: Arc::new(job) }
    }

    /// Finished from the start, with items found some other way, such as by
    /// their tags. Those that cannot be read are left out.
    pub fn of_items(id: u64, items: Vec<PathBuf>, options: Options) -> Self {
        let hits = items
            .into_iter()
            .filter_map(|path| Some(Hit { kind: kind_of(std::fs::symlink_metadata(paths::io(&path)).ok()?.file_type()), path }))
            .collect();
        let state = Mutex::new(State { hits, ..State::default() });
        let job = Job { query: Query::parse(""), options, stopped: AtomicBool::new(false), state, wake: Condvar::new() };
        Self { id, job: Arc::new(job) }
    }

    /// Keeps what has been found so far.
    pub fn cancel(&self) {
        self.job.stop(&mut lock(&self.job.state));
    }

    pub fn summary(&self) -> SearchSummary {
        let state = lock(&self.job.state);
        SearchSummary {
            search: self.id,
            running: !self.job.stopped() && (state.active > 0 || !state.queue.is_empty()),
            found: state.hits.len(),
            truncated: state.truncated,
            denied: state.denied,
        }
    }

    /// Follows an item, and what is inside it, after it was renamed.
    pub fn rebase(&self, from: &Path, to: &Path) {
        let mut state = lock(&self.job.state);
        let state = &mut *state;
        let queued = state.queue.iter_mut().map(|f| &mut f.path);
        for path in state.hits.iter_mut().map(|h| &mut h.path).chain(queued) {
            *path = paths::rebase(path, from, to);
        }
        state.renames.push((from.into(), to.into()));
    }

    /// Lists the current hits. Reads the disk, so the hits are copied first.
    pub fn listing(&self, sort: SortBy, desc: bool) -> Listing {
        let hits = lock(&self.job.state).hits.clone();
        Listing::of_hits(hits, self.job.options.shown, sort, desc)
    }
}

impl Drop for Search {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl Job {
    fn stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }

    fn stop(&self, state: &mut State) {
        self.stopped.store(true, Ordering::SeqCst);
        state.queue = Vec::new();
        self.wake.notify_all();
    }

    fn work(&self) {
        platform::no_disk_prompts();
        while let Some((folder, renames)) = self.next() {
            self.read_folder(&folder, renames);
            lock(&self.state).active -= 1;
            self.wake.notify_all();
        }
    }

    /// A folder to read, and how many renames its path already includes.
    fn next(&self) -> Option<(Folder, usize)> {
        let mut state = lock(&self.state);
        loop {
            if self.stopped() || (state.queue.is_empty() && state.active == 0) {
                return None;
            }
            if let Some(folder) = state.queue.pop() {
                state.active += 1;
                return Some((folder, state.renames.len()));
            }
            state = self.wake.wait(state).unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn read_folder(&self, folder: &Folder, renames: usize) {
        let entries = match std::fs::read_dir(paths::io(&folder.path)) {
            Ok(entries) => entries,
            Err(e) => {
                let vanished = e.kind() == ErrorKind::NotFound && folder.local.is_some();
                let no_disk = cfg!(windows) && e.raw_os_error() == Some(21);
                lock(&self.state).denied += u64::from(!vanished && !no_disk);
                return;
            }
        };
        let contents = self.options.contents || !self.query.filter.filter.content.is_empty();
        let local = folder.local.unwrap_or_else(|| contents && platform::is_on_local_disk(&folder.path));
        let (mut hits, mut folders) = (Vec::new(), Vec::new());
        let mut added = Instant::now();
        for entry in entries {
            if self.stopped() {
                return;
            }
            let Ok(entry) = entry else {
                // An enumeration that fails once keeps failing.
                lock(&self.state).denied += 1;
                break;
            };
            let name = entry.file_name();
            let meta = entry.metadata().ok();
            if ops::is_own_temp(&name) || meta.as_ref().is_some_and(|m| !self.options.shown.includes(&name, m)) {
                continue;
            }
            let path = folder.path.join(&name);
            let kind = match &meta {
                Some(m) => kind_of(m.file_type()),
                None => entry.file_type().map_or(Kind::File, kind_of),
            };
            let readable = kind == Kind::File
                && contents
                && local
                && meta.as_ref().is_some_and(|m| m.len() <= MAX_TEXT && platform::is_present(m));
            let lowered = lower(&name.to_string_lossy());
            let missing = self.query.missing_in(&lowered).filter(|_| self.query.filter.admits(&lowered, kind, meta.as_ref()));
            if missing.is_some_and(|words| self.found(&path, words, readable)) {
                hits.push(Hit { path: path.clone(), kind });
            }
            let enter = kind == Kind::Dir && meta.as_ref().is_some_and(|m| !platform::needs_recall(m));
            if enter && self.options.subfolders {
                folders.push(Folder { path, local: Some(local) });
            }
            // Large or slow folders show their hits early.
            if added.elapsed() > Duration::from_millis(100) {
                self.add(&mut hits, &mut folders, renames);
                added = Instant::now();
            }
        }
        self.add(&mut hits, &mut folders, renames);
    }

    /// The paths still lack any renames after the first `renames`.
    fn add(&self, hits: &mut Vec<Hit>, folders: &mut Vec<Folder>, renames: usize) {
        if hits.is_empty() && folders.is_empty() {
            return;
        }
        let mut state = lock(&self.state);
        if self.stopped() {
            return;
        }
        for (from, to) in &state.renames[renames..] {
            let found = hits.iter_mut().map(|h| &mut h.path);
            for path in found.chain(folders.iter_mut().map(|f| &mut f.path)) {
                *path = paths::rebase(path, from, to);
            }
        }
        let room = MAX_HITS - state.hits.len();
        state.truncated = hits.len() > room;
        hits.truncate(room);
        state.hits.append(hits);
        state.queue.append(folders);
        if state.truncated {
            self.stop(&mut state);
        }
        self.wake.notify_all();
    }

    /// Words that are not in the name may be in the text, if contents are
    /// searched. `content:` terms always have to be in the text.
    fn found<'a>(&'a self, path: &Path, mut words: Vec<&'a str>, readable: bool) -> bool {
        if !words.is_empty() && !self.options.contents {
            return false;
        }
        words.extend(self.query.filter.filter.content.iter().map(String::as_str));
        words.is_empty() || (readable && self.file_contains(path, &words))
    }

    fn file_contains(&self, path: &Path, words: &[&str]) -> bool {
        self.read_text(path).is_some_and(|text| {
            let text = lower(&text);
            words.iter().all(|w| text.contains(w))
        })
    }

    fn read_text(&self, path: &Path) -> Option<String> {
        let mut file = platform::open_present(path).ok()?.take(MAX_TEXT);
        let mut bytes = Vec::new();
        loop {
            let start = bytes.len();
            if self.stopped() {
                return None;
            }
            if file.by_ref().take(CHUNK).read_to_end(&mut bytes).ok()? == 0 {
                return text::decode(&bytes, false);
            }
            if !text::is_utf16(&bytes) && bytes[start..].contains(&0) {
                return None;
            }
        }
    }
}

/// `str::to_lowercase` depends on what is around a letter, which would keep
/// part of a Greek word from matching.
pub(crate) fn lower(s: &str) -> String {
    if s.is_ascii() {
        return s.to_ascii_lowercase();
    }
    s.chars().flat_map(char::to_lowercase).collect()
}

/// All of it has to match.
pub(crate) struct Query {
    /// Match the whole name, and have `*` or `?`.
    wildcards: Vec<String>,
    words: Vec<String>,
    filter: Conditions,
}

impl Query {
    /// Also reads `ext:`, `size:` and the other terms in `nlsearch`.
    fn with_filters(text: &str) -> Self {
        let (filter, rest) = nlsearch::split(text);
        Self { filter, ..Self::parse(&rest) }
    }

    #[cfg(test)]
    pub(crate) fn words(&self) -> &[String] {
        &self.words
    }

    pub(crate) fn parse(text: &str) -> Self {
        let text = lower(text);
        let quoted = |(i, part): (usize, &str)| {
            if i % 2 == 1 { vec![part.to_owned()] } else { part.split_whitespace().map(String::from).collect() }
        };
        let terms = text.split('"').enumerate().flat_map(quoted).filter(|t| !t.trim().is_empty());
        let (wildcards, words) = terms.partition(|t: &String| t.contains(['*', '?']));
        Self { wildcards, words, filter: Conditions::default() }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.wildcards.is_empty() && self.words.is_empty() && self.filter.is_empty()
    }

    pub(crate) fn matches(&self, name: &str) -> bool {
        self.missing_in(&lower(name)).is_some_and(|words| words.is_empty())
    }

    /// The words that are not in this name, unless it is ruled out anyway.
    fn missing_in(&self, name: &str) -> Option<Vec<&str>> {
        let words = self.words.iter().map(String::as_str);
        self.wildcards.iter().all(|w| fits(w, name)).then(|| words.filter(|w| !name.contains(w)).collect())
    }
}

/// Only the last `*` is ever tried again, so this takes at most as many steps
/// as the product of both lengths.
fn fits(wildcard: &str, name: &str) -> bool {
    let (mut pattern, mut rest) = (wildcard.chars(), name.chars());
    let mut star = None;
    loop {
        let mut next = rest.clone();
        match (pattern.next(), next.next()) {
            (Some('*'), _) => star = Some((pattern.clone(), rest.clone())),
            (Some(p), Some(c)) if p == '?' || p == c => rest = next,
            (None, None) => return true,
            _ => {
                let Some((after, from)) = &mut star else { return false };
                if from.next().is_none() {
                    return false;
                }
                (pattern, rest) = (after.clone(), from.clone());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::listing::Row;
    use std::fs;

    const ALL: Options = Options { shown: Shown::ALL, subfolders: true, contents: false };

    fn key(p: &Path) -> PathKey {
        PathKey(p.into())
    }

    fn finish(s: &Search) -> SearchSummary {
        let started = Instant::now();
        while s.summary().running {
            assert!(started.elapsed() < Duration::from_secs(30));
            std::thread::sleep(Duration::from_millis(5));
        }
        s.summary()
    }

    fn rows(s: &Search) -> Vec<Row> {
        s.listing(SortBy::Name, false).page(0, 500, None)
    }

    fn found(root: &Path, text: &str, options: Options) -> Vec<String> {
        let s = Search::start(1, &[key(root)], text, options).unwrap();
        finish(&s);
        rows(&s).into_iter().map(|r| r.name).collect()
    }

    fn matches(query: &str, name: &str) -> bool {
        let query = Query::parse(query);
        !query.is_empty() && query.matches(name)
    }

    #[test]
    fn every_term_must_match_the_name() {
        for (query, name) in [
            ("REPORT 2024", "2024 Report.txt"),
            ("보고서", "최종 보고서 📁.hwp"),
            ("\"my file\" txt", "My File.TXT"),
            ("a\"b c\"d", "dab c"),
            ("\"open end", "the open end"),
            ("ÄÖ", "xäöx"),
            ("ΟΔΟΣ", "οδοσα"),
            ("*.TXT", "한글.txt"),
            ("a?c", "A한C"),
            ("*", "anything"),
            ("\"my f*\"", "my file"),
            ("file *.md", "FILE.md"),
        ] {
            assert!(matches(query, name), "{query} {name}");
        }
        for (query, name) in [
            ("", "a"),
            ("  \"\" \" ", "a b"),
            ("my file", "my.txt"),
            ("\"my file\"", "my other file"),
            ("*.txt", "a.txt.bak"),
            ("?", "ab"),
            ("??", "a"),
            ("a*b*c", "acb"),
            ("file *.md", "other.md"),
        ] {
            assert!(!matches(query, name), "{query} {name}");
        }
    }

    #[test]
    fn wildcards_take_little_time() {
        let started = Instant::now();
        assert!(!matches(&format!("{}b", "a*".repeat(100)), &"a".repeat(255)));
        assert!(!matches(&format!("{}b", "*?".repeat(100)), &"a".repeat(255)));
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn hits_are_listed_with_their_location() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        for sub in ["b2", "b10"] {
            fs::create_dir_all(root.join(sub).join("보고서 폴더")).unwrap();
            fs::write(root.join(sub).join("보고서.txt"), sub).unwrap();
            fs::write(root.join(sub).join("other"), "보고서").unwrap();
        }
        let s = Search::start(7, &[key(root)], "보고서", ALL).unwrap();
        let sum = finish(&s);
        assert_eq!((sum.search, sum.found, sum.truncated, sum.denied), (7, 4, false, 0));

        let l = s.listing(SortBy::Location, true);
        let rows = l.page(0, 10, None);
        let at: Vec<_> = rows.iter().map(|r| (r.name.as_str(), r.location.clone().unwrap())).collect();
        let dir = |sub| root.join(sub).to_string_lossy().into_owned();
        let want = [("보고서 폴더", "b10"), ("보고서 폴더", "b2"), ("보고서.txt", "b10"), ("보고서.txt", "b2")];
        assert_eq!(at, want.map(|(name, sub)| (name, dir(sub))));

        let file = root.join("b2").join("보고서.txt");
        assert_eq!(rows[3].path.0, file);
        assert_eq!(l.paths(&[3, 0]), [key(&file), key(&root.join("b10").join("보고서 폴더"))]);
        assert_eq!(l.find(&[key(&file), key(&root.join("b2"))]), [3]);
        let inside = root.join("b2").join("보고서 폴더").join("x");
        assert_eq!(l.find(&[key(&inside)]), Vec::<usize>::new());
        assert_eq!(l.type_ahead("보고서.", 0), Some(2));
        assert_eq!(serde_json::to_value(&sum).unwrap()["running"], false);
    }

    #[test]
    fn only_shown_items_in_the_chosen_folders_are_found() {
        let tmp = tempfile::tempdir().unwrap();
        let (a, b) = (tmp.path().join("a"), tmp.path().join("b"));
        fs::create_dir_all(a.join("sub")).unwrap();
        fs::create_dir(&b).unwrap();
        for file in [a.join("x1"), a.join("sub").join("x2"), b.join("x3")] {
            fs::write(file, "").unwrap();
        }
        fs::write(b.join(format!(".folderai-{}-x.partial", std::process::id())), "").unwrap();
        assert_eq!(found(tmp.path(), "x", ALL), ["x1", "x2", "x3"]);
        assert_eq!(found(tmp.path(), " ", ALL), Vec::<String>::new());

        let names = |roots: &[&PathBuf], options| {
            let roots: Vec<_> = roots.iter().map(|r| key(r)).collect();
            let s = Search::start(1, &roots, "x", options).unwrap();
            let found = finish(&s).found;
            assert_eq!(found, rows(&s).len());
            rows(&s).into_iter().map(|r| r.name).collect::<Vec<_>>()
        };
        let sub = a.join("sub");
        assert_eq!(names(&[&sub, &a, &b, &a], ALL), ["x1", "x2", "x3"]);
        let direct = Options { subfolders: false, ..ALL };
        assert_eq!(names(&[&a, &b, &b], direct), ["x1", "x3"]);
        assert_eq!(names(&[&a, &sub], direct), ["x1", "x2"]);
    }

    #[test]
    fn missing_roots_are_counted() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("dir");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("x"), "").unwrap();
        let s = Search::start(1, &[key(&tmp.path().join("gone")), key(&dir)], "x", ALL).unwrap();
        let sum = finish(&s);
        assert_eq!((sum.found, sum.denied), (1, 1));
    }

    #[test]
    fn a_new_listing_shows_the_hits_as_they_are_now() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("hit dir");
        fs::create_dir(&dir).unwrap();
        for name in ["hit 1", "hit 2"] {
            fs::write(dir.join(name), "x").unwrap();
        }
        let s = Search::start(1, &[key(tmp.path())], "hit", ALL).unwrap();
        assert_eq!(finish(&s).found, 3);
        fs::remove_file(dir.join("hit 1")).unwrap();
        fs::write(dir.join("hit 2"), "longer").unwrap();
        let l = s.listing(SortBy::Size, true);
        assert_eq!(l.len(), 2);
        assert_eq!(l.page(1, 1, None)[0].size, crate::listing::SizeCell::Known { bytes: 6 });

        // The file takes the place of the deleted one.
        fs::rename(dir.join("hit 2"), dir.join("hit 1")).unwrap();
        s.rebase(&dir.join("hit 2"), &dir.join("hit 1"));
        let moved = tmp.path().join("새 이름");
        fs::rename(&dir, &moved).unwrap();
        s.rebase(&dir, &moved);
        let paths: Vec<_> = rows(&s).into_iter().map(|r| r.path.0).collect();
        assert_eq!(paths, [moved.clone(), moved.join("hit 1")]);
    }

    #[test]
    fn renames_reach_what_is_being_read() {
        let tmp = tempfile::tempdir().unwrap();
        let (old, new) = (tmp.path().join("old"), tmp.path().join("new"));
        fs::create_dir_all(new.join("sub")).unwrap();
        let s = Search::create(1, &[key(&old)], "x", ALL);
        s.rebase(&old, &new);
        let (folder, seen) = s.job.next().unwrap();
        assert_eq!((&folder.path, seen), (&new, 1));

        let newer = tmp.path().join("newer");
        s.rebase(&new, &newer);
        let hit = Hit { path: new.join("x"), kind: Kind::File };
        let sub = Folder { path: new.join("sub"), local: Some(true) };
        s.job.add(&mut vec![hit], &mut vec![sub], seen);
        let state = lock(&s.job.state);
        assert_eq!((&state.hits[0].path, &state.queue[0].path), (&newer.join("x"), &newer.join("sub")));
    }

    #[test]
    fn the_number_of_hits_is_limited() {
        let s = Search::create(1, &[key(&std::env::temp_dir())], "x", ALL);
        let hits = |n: usize| vec![Hit { path: "x".into(), kind: Kind::File }; n];
        s.job.add(&mut hits(MAX_HITS), &mut vec![], 0);
        assert!(s.summary().running && !s.summary().truncated);
        s.job.add(&mut hits(1), &mut vec![], 0);
        let sum = s.summary();
        assert_eq!((sum.running, sum.truncated, sum.found), (false, true, MAX_HITS));
    }

    #[test]
    fn cancelled_and_dropped_searches_stop() {
        let tmp = tempfile::tempdir().unwrap();
        for i in 0..300 {
            fs::create_dir(tmp.path().join(format!("x{i}"))).unwrap();
        }
        let ended = |job: std::sync::Weak<Job>| {
            let started = Instant::now();
            while job.strong_count() > 0 && started.elapsed() < Duration::from_secs(5) {
                std::thread::sleep(Duration::from_millis(1));
            }
            job.strong_count() == 0
        };
        let s = Search::start(1, &[key(tmp.path())], "x", ALL).unwrap();
        s.cancel();
        let sum = s.summary();
        assert!(!sum.running);
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(s.summary().found, sum.found);
        let job = Arc::downgrade(&s.job);
        drop(s);
        assert!(ended(job));

        // This one's threads would otherwise wait for more folders.
        let s = Search::create(1, &[key(tmp.path())], "x", ALL);
        assert!(s.job.next().is_some());
        let job = Arc::clone(&s.job);
        let waiting = std::thread::spawn(move || job.next().is_none());
        std::thread::sleep(Duration::from_millis(20));
        drop(s);
        assert!(waiting.join().unwrap());
    }

    #[test]
    fn text_is_decoded_and_binary_files_are_skipped() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("x");
        let s = Search::create(1, &[], "", ALL);
        let read = |bytes: &[u8]| {
            fs::write(&file, bytes).unwrap();
            s.job.read_text(&file).map(|t| t.len())
        };
        assert_eq!(read(b""), Some(0));
        assert_eq!(read(b"a\0b"), None);
        assert_eq!(read(b"\x01\x02\x03\x04\x05ab"), None);
        if platform::is_korean_system() != Some(false) {
            fs::write(&file, b"\xc7\xd1\xb1\xdb \xb9\xae\xbc\xad").unwrap();
            assert_eq!(s.job.read_text(&file).as_deref(), Some("한글 문서"));
        }
        let mut long = vec![b'a'; CHUNK as usize * 2];
        assert_eq!(read(&long), Some(long.len()));
        long.push(0);
        assert_eq!(read(&long), None);
        s.cancel();
        assert_eq!(s.job.read_text(&file), None);
    }

    // Elsewhere, no disk is known to be local.
    #[cfg(windows)]
    #[test]
    fn text_can_complete_a_match() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let utf16: Vec<u8> = "\u{feff}예산 Plan".encode_utf16().flat_map(u16::to_le_bytes).collect();
        fs::write(root.join("a.txt"), &utf16).unwrap();
        fs::write(root.join("예산.md"), "the PLAN").unwrap();
        fs::write(root.join("only.txt"), "예산").unwrap();
        fs::write(root.join("binary"), "예산 plan\0").unwrap();
        let big = fs::File::create(root.join("big")).unwrap();
        big.set_len(MAX_TEXT + 1).unwrap();
        std::io::Write::write_all(&mut &big, "예산 plan".as_bytes()).unwrap();
        fs::create_dir(root.join("예산")).unwrap();

        let contents = Options { contents: true, ..ALL };
        assert_eq!(found(root, "예산 plan", contents), ["a.txt", "예산.md"]);
        assert_eq!(found(root, "예산 plan", ALL), Vec::<String>::new());
        assert_eq!(found(root, "예산 plan *.txt", contents), ["a.txt"]);
        assert_eq!(found(root, "*lan", contents), Vec::<String>::new());
        assert!(!platform::is_on_local_disk(Path::new(r"\\127.0.0.1\c$\x")));
    }
}
