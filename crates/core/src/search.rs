//! Background search by name, and optionally by text, below some folders.

use crate::fulltext::{FullText, Lookup};
use crate::index::{Entry, Index};
use crate::listing::{Hit, Listing, Shown, SortBy};
use crate::query::{unix_ms, Item, Query, Set};
use crate::scan::{kind_of, Kind};
use crate::settings::Settings;
use crate::{contents, lock, ops, paths, platform, PathKey};
use serde::Serialize;
use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs::Metadata;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

const MAX_HITS: usize = 20_000;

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

/// Which items may be found.
pub type Allow = Arc<dyn Fn(&Path) -> bool + Send + Sync>;

/// What may answer in place of the disk.
#[derive(Clone, Copy, Default)]
pub struct Kept<'a> {
    pub index: Option<&'a Arc<Index>>,
    pub texts: Option<&'a Arc<FullText>>,
}

/// Stops when dropped.
pub struct Search {
    id: u64,
    job: Arc<Job>,
    notes: HashMap<PathBuf, String>,
}

struct Job {
    query: Query,
    options: Options,
    /// Nothing else is found, looked into or counted.
    allow: Option<Allow>,
    /// Texts of files that need not be read.
    texts: Option<Lookup>,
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
    /// Starts searching in the background and returns immediately. Names
    /// are looked up in `index` when it covers every root and no file text
    /// has to be read; otherwise the folders are read.
    pub fn start(id: u64, roots: &[PathKey], text: &str, options: Options, index: Option<&Arc<Index>>) -> std::io::Result<Self> {
        Self::start_with_sets(id, roots, text, options, index, |_| Vec::new())
    }

    /// As `start`, with `items` giving the items in a set, for `tag:` and
    /// `recent:` terms. When every match must be in some set, only its items
    /// are checked, in its order, and the search is finished at once.
    pub fn start_with_sets(
        id: u64,
        roots: &[PathKey],
        text: &str,
        options: Options,
        index: Option<&Arc<Index>>,
        items: impl FnMut(&Set) -> Vec<PathBuf>,
    ) -> std::io::Result<Self> {
        Self::start_within(id, roots, text, options, Kept { index, texts: None }, None, items)
    }

    /// As `start_with_sets`, but only finds what `allow` takes, and takes the
    /// text of files from `kept` where it is still the same.
    pub fn start_within(
        id: u64,
        roots: &[PathKey],
        text: &str,
        options: Options,
        kept: Kept<'_>,
        allow: Option<Allow>,
        mut items: impl FnMut(&Set) -> Vec<PathBuf>,
    ) -> std::io::Result<Self> {
        let query = Query::parse(text);
        let sets: HashMap<Set, Vec<PathBuf>> = query.sets().into_iter().map(|set| {
            let items = items(&set);
            (set, items)
        }).collect();
        let query = query.with_sets(&sets);
        let words = query.text_words(options.contents);
        let texts = kept.texts.filter(|_| !words.is_empty()).and_then(|texts| texts.lookup(&words));
        if let Some(items) = query.required_set().and_then(|set| sets.get(set)) {
            let items = items.clone();
            return Ok(Self::of_set(id, roots, query, options, allow, texts, items));
        }
        let search = Self::create(id, roots, query, options, allow, texts);
        if let Some(index) = kept.index {
            let mut state = lock(&search.job.state);
            if roots.len() > 1 {
                state.queue.retain(|folder| !index.skips(&folder.path));
            }
            if !search.job.query.reads_text(options.contents) {
                let mut covered = Vec::new();
                state.queue.retain(|folder| {
                    if index.covers(std::slice::from_ref(&folder.path)) {
                        covered.push(folder.path.clone());
                        false
                    } else {
                        true
                    }
                });
                if !covered.is_empty() {
                    state.active += 1;
                    let (job, index) = (Arc::clone(&search.job), Arc::clone(index));
                    std::thread::Builder::new().name(format!("search-index-{id}")).spawn(move || job.look_up(&index, &covered))?;
                }
            }
        }
        if !lock(&search.job.state).queue.is_empty() {
            let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(2, 8);
            for _ in 0..threads {
                let job = Arc::clone(&search.job);
                std::thread::Builder::new().name(format!("search-{id}")).spawn(move || job.work())?;
            }
        }
        Ok(search)
    }

    fn create(id: u64, roots: &[PathKey], query: Query, options: Options, allow: Option<Allow>, texts: Option<Lookup>) -> Self {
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
        let job = Job { query, options, allow, texts, stopped: AtomicBool::new(false), state, wake: Condvar::new() };
        Self { id, job: Arc::new(job), notes: HashMap::new() }
    }

    /// Finished from the start: those of `items` below the roots that match,
    /// numbered in their order. Items that cannot be read are left out.
    fn of_set(id: u64, roots: &[PathKey], query: Query, options: Options, allow: Option<Allow>, texts: Option<Lookup>, items: Vec<PathBuf>) -> Self {
        let state = Mutex::new(State::default());
        let job = Job { query, options, allow, texts, stopped: AtomicBool::new(false), state, wake: Condvar::new() };
        let inside = |path: &Path, PathKey(root): &PathKey| match options.subfolders {
            true => paths::is_within(path, root),
            false => path.parent().is_some_and(|p| paths::is_within(p, root) && paths::is_within(root, p)),
        };
        let reads = job.query.reads_text(options.contents);
        let mut hits = Vec::new();
        for (order, path) in (1..).zip(items) {
            if !roots.iter().any(|root| inside(&path, root)) || !job.allows(&path) {
                continue;
            }
            let Ok(meta) = std::fs::symlink_metadata(paths::io(&path)) else { continue };
            let name = path.file_name().unwrap_or(path.as_os_str()).to_owned();
            let local = reads && platform::is_on_local_disk(&path);
            if let Some(kind) = job.check(&path, &name, Some(&meta), None, local) {
                hits.push(Hit { path, kind, order });
            }
        }
        let mut state = lock(&job.state);
        state.truncated = hits.len() > MAX_HITS;
        hits.truncate(MAX_HITS);
        state.hits = hits;
        drop(state);
        Self { id, job: Arc::new(job), notes: HashMap::new() }
    }

    /// Lists a line of text with the items at these paths, such as what a
    /// file found by meaning is about.
    pub fn with_notes(mut self, notes: HashMap<PathBuf, String>) -> Self {
        self.notes = notes;
        self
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
        Listing::of_hits(hits, self.job.options.shown, sort, desc, self.notes.clone())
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

    fn allows(&self, path: &Path) -> bool {
        self.allow.as_ref().is_none_or(|allow| allow(path))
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

    fn look_up(&self, index: &Index, roots: &[PathBuf]) {
        let visit = |entry: &Entry<'_>| {
            if !entry.shown(self.options.shown) || ops::is_own_temp(entry.name().as_ref()) {
                return false;
            }
            let path = || entry.path();
            let item = Item {
                name: entry.name(),
                lower: entry.lower(),
                kind: entry.kind(),
                size: entry.size(),
                modified_ms: entry.modified_ms(),
                created_ms: entry.created_ms(),
                attributes: entry.attributes(),
                path: &path,
            };
            self.query.matches(&item, false, || None) && (self.allow.is_none() || self.allows(&entry.path()))
        };
        let (mut hits, truncated) = index.find(roots, self.options.subfolders, &self.stopped, MAX_HITS, visit);
        let mut state = lock(&self.state);
        state.active -= 1;
        if self.stopped() {
            return;
        }
        for (from, to) in &state.renames {
            for hit in &mut hits {
                hit.path = paths::rebase(&hit.path, from, to);
            }
        }
        let room = MAX_HITS - state.hits.len();
        state.truncated |= truncated || hits.len() > room;
        hits.truncate(room);
        state.hits.append(&mut hits);
        if state.truncated {
            self.stop(&mut state);
        }
        self.wake.notify_all();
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
        let reads = self.query.reads_text(self.options.contents);
        let local = folder.local.unwrap_or_else(|| reads && platform::is_on_local_disk(&folder.path));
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
            if !self.allows(&path) {
                continue;
            }
            let kind = match &meta {
                Some(m) => kind_of(m.file_type()),
                None => entry.file_type().map_or(Kind::File, kind_of),
            };
            if self.check(&path, &name, meta.as_ref(), Some(kind), local).is_some() {
                hits.push(Hit { path: path.clone(), kind, order: 0 });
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

    /// The item's kind if it is shown and matches. `local` means its text
    /// may be read.
    fn check(&self, path: &Path, name: &OsStr, meta: Option<&Metadata>, kind: Option<Kind>, local: bool) -> Option<Kind> {
        if ops::is_own_temp(name) || meta.is_some_and(|m| !self.options.shown.includes(name, m)) {
            return None;
        }
        let kind = kind.or(meta.map(|m| kind_of(m.file_type())))?;
        let readable = kind == Kind::File
            && local
            && self.query.reads_text(self.options.contents)
            && meta.is_some_and(|m| {
                // A picture too large to be read here may still be kept.
                let limit = if self.texts.is_some() { contents::seen_limit(path) } else { contents::limit(path) };
                m.len() <= limit && platform::is_present(m)
            });
        let shown = name.to_string_lossy();
        let full = || path.to_path_buf();
        let item = Item {
            name: &shown,
            lower: &lower(&shown),
            kind,
            size: meta.filter(|_| kind == Kind::File).map(Metadata::len),
            modified_ms: meta.and_then(|m| m.modified().ok()).map(unix_ms),
            created_ms: meta.and_then(|m| m.created().ok()).map(unix_ms),
            attributes: meta.map_or(0, attributes),
            path: &full,
        };
        let text = || self.read_text(path, meta.filter(|_| readable)?);
        self.query.matches(&item, self.options.contents, text).then_some(kind)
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

    fn read_text(&self, path: &Path, meta: &Metadata) -> Option<String> {
        if let Some(text) = self.texts.as_ref().and_then(|texts| texts.text(path, meta)) {
            return text;
        }
        if meta.len() > contents::limit(path) {
            return None;
        }
        contents::of(path, &|| self.stopped()).map(|c| c.text)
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

#[cfg(windows)]
pub(crate) fn attributes(meta: &Metadata) -> u32 {
    std::os::windows::fs::MetadataExt::file_attributes(meta)
}

#[cfg(not(windows))]
pub(crate) fn attributes(_: &Metadata) -> u32 {
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contents::CHUNK;
    #[cfg(windows)]
    use crate::contents::MAX_TEXT;
    #[cfg(windows)]
    use crate::semantic::tests::{office, pdf_of};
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
        let s = Search::start(1, &[key(root)], text, options, None).unwrap();
        finish(&s);
        rows(&s).into_iter().map(|r| r.name).collect()
    }

    fn matches(query: &str, name: &str) -> bool {
        let query = Query::parse(query);
        !query.is_empty() && query.matches_name(name)
    }

    #[test]
    fn tags_are_terms_like_any_other() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir(root.join("sub")).unwrap();
        for name in ["보고서.pdf", "메모.txt", "sub/계약.pdf", "sub/사진.jpg", "그냥.pdf"] {
            fs::write(root.join(name), "x").unwrap();
        }
        let tagged = |set: &Set| -> Vec<PathBuf> {
            let Set::Tag(name) = set else { return Vec::new() };
            let names: &[&str] = match name.as_str() {
                "업무" => &["보고서.pdf", "메모.txt", "sub/계약.pdf", "gone.pdf"],
                "급함" => &["메모.txt", "sub/사진.jpg"],
                "내 태그" => &["sub/계약.pdf"],
                _ => &[],
            };
            names.iter().map(|n| root.join(n)).collect()
        };
        let search = |text: &str, options: Options| {
            let s = Search::start_with_sets(1, &[key(root)], text, options, None, tagged).unwrap();
            finish(&s);
            let mut names: Vec<_> = rows(&s).into_iter().map(|r| r.name).collect();
            names.sort();
            names
        };
        assert_eq!(search("tag:업무", ALL), ["계약.pdf", "메모.txt", "보고서.pdf"]);
        assert_eq!(search("TAG:업무 tag:급함", ALL), ["메모.txt"]);
        assert_eq!(search("tag:업무 ext:pdf", ALL), ["계약.pdf", "보고서.pdf"]);
        assert_eq!(search("tag:업무 !tag:급함", ALL), ["계약.pdf", "보고서.pdf"]);
        assert_eq!(search("tag:업무|tag:급함", ALL), ["계약.pdf", "메모.txt", "보고서.pdf", "사진.jpg"]);
        assert_eq!(search("*.pdf !tag:업무", ALL), ["그냥.pdf"]);
        assert_eq!(search("tag:\"내 태그\"", ALL), ["계약.pdf"]);
        assert_eq!(search("tag:없음", ALL), Vec::<String>::new());
        assert_eq!(search("tag:업무", Options { subfolders: false, ..ALL }), ["메모.txt", "보고서.pdf"]);

        // Without tags, as when nothing gives them.
        let s = Search::start(1, &[key(root)], "tag:업무", ALL, None).unwrap();
        assert_eq!(finish(&s).found, 0);
        let tag = |name: &str| Set::Tag(name.into());
        assert_eq!(Query::parse("tag:a <tag:b|x> !tag:A recent:").sets(), [tag("a"), tag("b"), Set::Recent]);
        assert_eq!(Query::parse("x tag:a").required_set(), Some(&tag("a")));
        assert_eq!(Query::parse("tag:a|x").required_set(), None);
        assert_eq!(Query::parse("!tag:a").required_set(), None);
        assert!(Query::parse("tag:").sets().is_empty());
        assert!(Query::parse("recent:x").sets().is_empty());
        let about = Set::About("계약서 초안".into());
        assert_eq!(Query::parse("about:\"계약서 초안\" ext:pdf").required_set(), Some(&about));
        assert!(Query::parse("about:").sets().is_empty());
        assert_eq!(Query::parse("git:changed *.rs").required_set(), Some(&Set::Changed));
        assert!(Query::parse("git:x").sets().is_empty());
        let memo = |text: &str| Set::Memo(text.into());
        assert_eq!(Query::parse("memo:\"세무 자료\" 메모: MEMO:Tax").sets(), [memo("세무 자료"), memo(""), memo("tax")]);
    }

    #[test]
    fn recent_items_keep_the_order_they_were_opened_in() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir(root.join("폴더")).unwrap();
        for name in ["a.txt", "b.pdf", "폴더/c.txt"] {
            fs::write(root.join(name), "x").unwrap();
        }
        let recent = |set: &Set| match set {
            Set::Recent => ["b.pdf", "폴더", "gone.txt", "폴더/c.txt", "a.txt"].map(|n| root.join(n)).to_vec(),
            _ => vec![root.join("a.txt")],
        };
        let names = |text: &str, by: SortBy, desc: bool| -> Vec<String> {
            let s = Search::start_with_sets(1, &[key(root)], text, ALL, None, recent).unwrap();
            finish(&s);
            s.listing(by, desc).page(0, 50, None).into_iter().map(|r| r.name).collect()
        };
        assert_eq!(names("recent:", SortBy::Recent, false), ["b.pdf", "폴더", "c.txt", "a.txt"]);
        assert_eq!(names("recent:", SortBy::Recent, true), ["a.txt", "c.txt", "폴더", "b.pdf"]);
        assert_eq!(names("recent: *.txt", SortBy::Recent, false), ["c.txt", "a.txt"]);
        assert_eq!(names("recent:", SortBy::Name, false), ["폴더", "a.txt", "b.pdf", "c.txt"]);
        // Found otherwise, they have no order of their own.
        assert_eq!(names("tag:x|*.pdf", SortBy::Recent, false), ["a.txt", "b.pdf"]);
    }

    #[test]
    fn files_found_by_meaning_keep_their_order_and_notes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for name in ["a.txt", "b.pdf", "c.pdf"] {
            fs::write(root.join(name), "x").unwrap();
        }
        let about = |set: &Set| match set {
            Set::About(text) if text == "계약 초안" => ["c.pdf", "a.txt", "b.pdf"].map(|n| root.join(n)).to_vec(),
            _ => vec![],
        };
        let notes = HashMap::from([(root.join("c.pdf"), "계약 조건".to_owned())]);
        let s = Search::start_with_sets(1, &[key(root)], "about:\"계약 초안\" ext:pdf", ALL, None, about).unwrap().with_notes(notes);
        finish(&s);
        let rows = s.listing(SortBy::Recent, false).page(0, 50, None);
        let found: Vec<_> = rows.iter().map(|r| (r.name.as_str(), r.note.as_deref())).collect();
        assert_eq!(found, [("c.pdf", Some("계약 조건")), ("b.pdf", None)]);
    }

    /// Only files on a local disk are looked into, which is known only on Windows.
    #[cfg(windows)]
    #[test]
    fn text_that_is_kept_is_not_read_again() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("docs");
        fs::create_dir(&root).unwrap();
        let texts = FullText::new(dir.path().join("texts.db"));
        let job = |folders| crate::fulltext::Job { folders, exclude: crate::index::Exclude::new(vec![], &[]), shown: Shown::ALL, seen: false };
        for name in ["same.txt", "changed.txt", "replaced.txt"] {
            fs::write(root.join(name), "사과 나무").unwrap();
        }
        texts.set(Some(job(vec![root.clone()]))).unwrap();
        texts.update();
        let started = Instant::now();
        while texts.status(&Settings::default()).running {
            assert!(started.elapsed() < Duration::from_secs(30));
            std::thread::sleep(Duration::from_millis(5));
        }
        // Only the index can supply the unchanged file while reads are denied.
        let same = root.join("same.txt");
        let held = fs::File::options().read(true).share_mode(0).open(&same).unwrap();
        assert!(fs::read(&same).is_err());
        // The replacement has the old size and timestamp, but a different identity.
        for (name, later) in [("replaced.txt", 0), ("changed.txt", 10)] {
            let time = fs::metadata(root.join(name)).unwrap().modified().unwrap();
            if later == 0 {
                fs::rename(root.join(name), dir.path().join("previous.txt")).unwrap();
            }
            fs::write(root.join(name), "포도 나무").unwrap();
            fs::File::options().write(true).open(root.join(name)).unwrap().set_modified(time + Duration::from_secs(later)).unwrap();
        }
        fs::write(root.join("new.txt"), "사과").unwrap();
        let search = |text: &str, contents: bool| {
            let options = Options { contents, ..ALL };
            let kept = Kept { index: None, texts: Some(&texts) };
            let s = Search::start_within(1, &[key(&root)], text, options, kept, None, |_| vec![]).unwrap();
            finish(&s);
            rows(&s).into_iter().map(|r| r.name).collect::<Vec<_>>()
        };
        assert_eq!(search("content:사과", false), ["new.txt", "same.txt"]);
        assert_eq!(search("content:포도", false), ["changed.txt", "replaced.txt"]);
        assert_eq!(search("!content:사과", false), ["changed.txt", "replaced.txt"]);
        assert_eq!(search("사과", true), ["new.txt", "same.txt"]);
        texts.set(None).unwrap();
        assert_eq!(search("content:사과", false), ["new.txt"]);
        drop(held);
        assert_eq!(search("content:사과", false), ["new.txt", "same.txt"]);
        assert_eq!(search("content:포도", false), ["changed.txt", "replaced.txt"]);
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
        let s = Search::start(7, &[key(root)], "보고서", ALL, None).unwrap();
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
    fn what_is_not_allowed_is_neither_found_nor_counted() {
        let tmp = tempfile::tempdir().unwrap();
        let (open, own) = (tmp.path().join("open"), tmp.path().join("own"));
        for dir in [&open, &own.join("deep")] {
            fs::create_dir_all(dir).unwrap();
            fs::write(dir.join("settings.json"), "key").unwrap();
        }
        let search = |text: &str| {
            let left_out = own.clone();
            let allow: Allow = Arc::new(move |path| !paths::is_within(path, &left_out));
            let items = |_: &Set| vec![open.join("settings.json"), own.join("deep").join("settings.json")];
            let s = Search::start_within(1, &[key(tmp.path())], text, ALL, Kept::default(), Some(allow), items).unwrap();
            let found = finish(&s).found;
            assert_eq!(rows(&s).len(), found);
            found
        };
        assert_eq!(search("settings"), 1);
        assert_eq!(search("deep|own"), 0);
        assert_eq!(search("recent:"), 1);
        assert_eq!(found(tmp.path(), "settings", ALL).len(), 2);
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
            let s = Search::start(1, &roots, "x", options, None).unwrap();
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
        let s = Search::start(1, &[key(&tmp.path().join("gone")), key(&dir)], "x", ALL, None).unwrap();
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
        let s = Search::start(1, &[key(tmp.path())], "hit", ALL, None).unwrap();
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
        let s = Search::create(1, &[key(&old)], Query::parse("x"), ALL, None, None);
        s.rebase(&old, &new);
        let (folder, seen) = s.job.next().unwrap();
        assert_eq!((&folder.path, seen), (&new, 1));

        let newer = tmp.path().join("newer");
        s.rebase(&new, &newer);
        let hit = Hit { path: new.join("x"), kind: Kind::File, order: 0 };
        let sub = Folder { path: new.join("sub"), local: Some(true) };
        s.job.add(&mut vec![hit], &mut vec![sub], seen);
        let state = lock(&s.job.state);
        assert_eq!((&state.hits[0].path, &state.queue[0].path), (&newer.join("x"), &newer.join("sub")));
    }

    #[test]
    fn the_number_of_hits_is_limited() {
        let s = Search::create(1, &[key(&std::env::temp_dir())], Query::parse("x"), ALL, None, None);
        let hits = |n: usize| vec![Hit { path: "x".into(), kind: Kind::File, order: 0 }; n];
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
        let s = Search::start(1, &[key(tmp.path())], "x", ALL, None).unwrap();
        s.cancel();
        let sum = s.summary();
        assert!(!sum.running);
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(s.summary().found, sum.found);
        let job = Arc::downgrade(&s.job);
        drop(s);
        assert!(ended(job));

        // This one's threads would otherwise wait for more folders.
        let s = Search::create(1, &[key(tmp.path())], Query::parse("x"), ALL, None, None);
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
        let s = Search::create(1, &[], Query::parse(""), ALL, None, None);
        let read = |bytes: &[u8]| {
            fs::write(&file, bytes).unwrap();
            s.job.read_text(&file, &fs::metadata(&file).unwrap()).map(|t| t.len())
        };
        assert_eq!(read(b""), Some(0));
        assert_eq!(read(b"a\0b"), None);
        assert_eq!(read(b"\x01\x02\x03\x04\x05ab"), None);
        if platform::is_korean_system() != Some(false) {
            fs::write(&file, b"\xc7\xd1\xb1\xdb \xb9\xae\xbc\xad").unwrap();
            assert_eq!(s.job.read_text(&file, &fs::metadata(&file).unwrap()).as_deref(), Some("한글 문서"));
        }
        let mut long = vec![b'a'; CHUNK as usize * 2];
        assert_eq!(read(&long), Some(long.len()));
        long.push(0);
        assert_eq!(read(&long), None);
        s.cancel();
        assert_eq!(s.job.read_text(&file, &fs::metadata(&file).unwrap()), None);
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

        office(&root.join("계약.docx"), &[("word/document.xml", "<w:p><w:t>임대차</w:t></w:p><w:p><w:t>계약 Lease</w:t></w:p>")]);
        fs::write(root.join("scan_0012.pdf"), pdf_of(&["Tax invoice", "Lease"])).unwrap();
        assert_eq!(found(root, "content:lease", ALL), ["scan_0012.pdf", "계약.docx"]);
        assert_eq!(found(root, "content:\"임대차 계약\"", ALL), ["계약.docx"]);
        assert_eq!(found(root, "tax lease", contents), ["scan_0012.pdf"]);
    }
}
