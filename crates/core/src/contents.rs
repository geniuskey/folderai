//! The text in files, for searches and rules that look into them: text files
//! as they are, and PDF, Office, Hangul and OpenDocument files without markup.
//!
//! Documents come from anywhere, such as the downloads that a rule sorts, and
//! a broken or hostile one can use up the stack, the memory or the time of
//! whoever reads it. So the app has them read by helpers: this same program,
//! started with a flag, which can crash or be ended without harm. Where none
//! are set up, as in tests, documents are read in place.

use crate::scan::modified_ms;
use crate::{lock, ocr, paths, platform, semantic, text, PathKey};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// What the app is started with to read documents for another one.
pub const FLAG: &str = "--text-host";
/// Larger text files are not read, nor is more of a document's text.
pub(crate) const MAX_TEXT: u64 = 8 << 20;
pub(crate) const CHUNK: u64 = 256 << 10;
/// Larger documents are not read.
const MAX_DOCUMENT: u64 = 64 << 20;
/// How long a helper may take for one document. It stops earlier by itself
/// between the pages of a PDF, and gives what it has.
const LATEST: Duration = Duration::from_secs(20);
/// As `LATEST`, when it reads the words in pictures.
const LATEST_SEEN: Duration = Duration::from_secs(120);
/// How long a helper may still go on once nobody needs its answer. Starting
/// another one would take longer than most documents.
const GRACE: Duration = Duration::from_millis(300);
/// A helper without work ends after this long.
const IDLE: Duration = Duration::from_secs(60);
const HELPERS: usize = 4;
/// Room for documents nested into one another, as drawings in a PDF are.
const STACK: usize = 16 << 20;
/// Bytes of documents' texts kept for the next search or run of a rule.
const KEPT: usize = 32 << 20;
/// What keeping a document takes besides its text.
const ENTRY: usize = 256;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Contents {
    pub text: String,
    /// Nothing was left out, so what is not in `text` is not in the file.
    pub whole: bool,
}

/// The largest file of this kind that is read.
pub(crate) fn limit(path: &Path) -> u64 {
    if semantic::is_document(path) { MAX_DOCUMENT } else { MAX_TEXT }
}

/// The text of a file. `None` if it has none, as a picture or a scan, if it
/// cannot be read, or once `stopped`. Whether the file is on this computer is
/// up to the caller.
pub(crate) fn of(path: &Path, stopped: &dyn Fn() -> bool) -> Option<Contents> {
    if semantic::is_document(path) { document(path, stopped) } else { plain(path, stopped)? }
}

/// As `of`, for keeping it elsewhere: `Some(None)` if the file has no text,
/// and `None` if that is not known, as when another program holds it.
pub(crate) fn fresh(path: &Path, stopped: &dyn Fn() -> bool) -> Option<Option<Contents>> {
    if semantic::is_document(path) { read_document(path, stopped) } else { plain(path, stopped) }
}

/// The largest file of this kind whose text may be kept from `seen`.
pub(crate) fn seen_limit(path: &Path) -> u64 {
    if ocr::takes(path) { MAX_DOCUMENT } else { limit(path) }
}

/// The words that can be seen in a scan or a photo, as `fresh` gives them.
/// This takes long, so searches do not wait for it.
pub(crate) fn seen(path: &Path, language: &str, stopped: &dyn Fn() -> bool) -> Option<Option<Contents>> {
    drop(platform::open_present(path).ok()?);
    let read = match READERS.get() {
        Some(readers) => readers.ask(path, 0, Some(language), stopped)?,
        None => ocr::read(path, language),
    };
    Some(read.map(tidy))
}

fn plain(path: &Path, stopped: &dyn Fn() -> bool) -> Option<Option<Contents>> {
    let mut file = platform::open_present(path).ok()?.take(MAX_TEXT);
    let mut bytes = Vec::new();
    loop {
        let start = bytes.len();
        if stopped() {
            return None;
        }
        if file.by_ref().take(CHUNK).read_to_end(&mut bytes).ok()? == 0 {
            return Some(text::decode(&bytes, false).map(|text| Contents { text, whole: true }));
        }
        if !text::is_utf16(&bytes) && bytes[start..].contains(&0) {
            return Some(None);
        }
    }
}

fn document(path: &Path, stopped: &dyn Fn() -> bool) -> Option<Contents> {
    let meta = fs::symlink_metadata(paths::io(path)).ok()?;
    if !meta.is_file() || meta.len() > MAX_DOCUMENT || !platform::is_present(&meta) || stopped() {
        return None;
    }
    let stamp = Stamp::new(path, &meta);
    if let Some(known) = lock(&KNOWN).get(path, stamp) {
        return known;
    }
    let read = read_document(path, stopped)?;
    if !stamp.matches(path) {
        return None;
    }
    lock(&KNOWN).put(path, stamp, read.clone());
    read
}

fn read_document(path: &Path, stopped: &dyn Fn() -> bool) -> Option<Option<Contents>> {
    // One that another program holds open may be free the next time.
    drop(platform::open_present(path).ok()?);
    let read = extract(path, MAX_TEXT as usize, stopped)?;
    Some(read.map(tidy).filter(|c| c.text.contains(char::is_alphanumeric)))
}

/// Where a line ends in a document is up to its layout, so a phrase may go on
/// in the next one.
fn tidy(contents: Contents) -> Contents {
    Contents { text: contents.text.split_whitespace().collect::<Vec<_>>().join(" "), ..contents }
}

/// The text of a document as it comes, about `limit` bytes of it. `Some(None)`
/// if it has none that can be read, and `None` if that is not known.
pub(crate) fn extract(path: &Path, limit: usize, stopped: &dyn Fn() -> bool) -> Option<Option<Contents>> {
    match READERS.get() {
        Some(readers) => readers.ask(path, limit, None, stopped),
        None => Some(semantic::extract(path, limit)),
    }
}

/// Shared by the in-memory cache, full text and semantic search. A different
/// file can take the same path with the same length and modification time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Stamp {
    pub len: u64,
    pub modified: i64,
    pub revision: [u8; 24],
}

impl Stamp {
    pub fn new(path: &Path, meta: &fs::Metadata) -> Self {
        let mut revision = [0; 24];
        for (part, value) in revision.chunks_exact_mut(8).zip(platform::file_revision(path, meta)) {
            part.copy_from_slice(&value.to_le_bytes());
        }
        Self { len: meta.len(), modified: modified_ms(meta), revision }
    }

    pub fn matches(&self, path: &Path) -> bool {
        let Ok(meta) = fs::symlink_metadata(paths::io(path)) else { return false };
        meta.is_file() && platform::is_present(&meta) && self.len == meta.len()
            && self.modified == modified_ms(&meta) && self.revision == Self::new(path, &meta).revision
    }
}

struct Doc {
    stamp: Stamp,
    /// Counts up with each use of any.
    used: u64,
    contents: Option<Contents>,
}

/// Texts of documents read lately. Those not used for the longest go first.
struct Known {
    docs: Option<HashMap<PathBuf, Doc>>,
    bytes: usize,
    uses: u64,
}

static KNOWN: Mutex<Known> = Mutex::new(Known { docs: None, bytes: 0, uses: 0 });

impl Known {
    fn size(contents: &Option<Contents>) -> usize {
        ENTRY + contents.as_ref().map_or(0, |c| c.text.len())
    }

    fn get(&mut self, path: &Path, stamp: Stamp) -> Option<Option<Contents>> {
        self.uses += 1;
        let doc = self.docs.as_mut()?.get_mut(path).filter(|d| d.stamp == stamp)?;
        doc.used = self.uses;
        Some(doc.contents.clone())
    }

    fn put(&mut self, path: &Path, stamp: Stamp, contents: Option<Contents>) {
        let size = Self::size(&contents);
        // One long text must not push out all the others.
        if size > KEPT / 8 {
            return;
        }
        self.uses += 1;
        let docs = self.docs.get_or_insert_default();
        self.bytes += size;
        if let Some(old) = docs.insert(path.to_path_buf(), Doc { stamp, used: self.uses, contents }) {
            self.bytes -= Self::size(&old.contents);
        }
        if self.bytes <= KEPT {
            return;
        }
        // Makes room for more than this one, as finding the oldest takes a while.
        let mut ages: Vec<(u64, PathBuf)> = docs.iter().map(|(path, doc)| (doc.used, path.clone())).collect();
        ages.sort_unstable();
        for (_, path) in ages {
            if self.bytes <= KEPT / 4 * 3 {
                break;
            }
            if let Some(old) = docs.remove(&path) {
                self.bytes -= Self::size(&old.contents);
            }
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Request {
    path: PathKey,
    limit: usize,
    /// Reads the words that can be seen, in this language.
    #[serde(default)]
    seen: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Reply {
    contents: Option<Contents>,
}

/// From now on, documents are read by `program`, which has to call `serve`
/// when it is started with `args`.
pub fn use_helpers(program: PathBuf, args: &[&str]) {
    let _ = READERS.set(Readers::new(program, args));
}

/// The helper's side: answers a request per line, until the app ends or has
/// no more for a while.
pub fn serve() {
    platform::contain();
    let (sender, requests) = channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lines() {
            let Ok(line) = line else { return };
            if sender.send(line).is_err() {
                return;
            }
        }
    });
    let work = move || {
        while let Ok(line) = requests.recv_timeout(IDLE) {
            let Ok(Request { path, limit, seen }) = serde_json::from_str(&line) else { return };
            // Reading pictures keeps the processor busy, and nobody waits for it.
            platform::give_way(seen.is_some());
            let contents = match seen {
                Some(language) => ocr::read(&path.0, &language),
                None => semantic::extract(&path.0, limit),
            };
            let reply = Reply { contents };
            let Ok(reply) = serde_json::to_string(&reply) else { return };
            // A library may have printed something, so this starts a new line.
            let mut out = std::io::stdout().lock();
            if writeln!(out, "\n{reply}").and_then(|()| out.flush()).is_err() {
                return;
            }
        }
    };
    if let Ok(worker) = std::thread::Builder::new().stack_size(STACK).spawn(work) {
        let _ = worker.join();
    }
}

static READERS: OnceLock<Readers> = OnceLock::new();

struct Readers {
    program: PathBuf,
    args: Vec<String>,
    helpers: [Mutex<Option<Helper>>; HELPERS],
    next: AtomicUsize,
}

impl Readers {
    fn new(program: PathBuf, args: &[&str]) -> Self {
        let args = args.iter().map(|a| (*a).to_owned()).collect();
        Self { program, args, helpers: Default::default(), next: AtomicUsize::new(0) }
    }

    /// As `extract`. A document that ends its helper counts as unreadable.
    fn ask(&self, path: &Path, limit: usize, seen: Option<&str>, stopped: &dyn Fn() -> bool) -> Option<Option<Contents>> {
        let latest = if seen.is_some() { LATEST_SEEN } else { LATEST };
        let request = Request { path: PathKey(path.to_path_buf()), limit, seen: seen.map(str::to_owned) };
        let request = serde_json::to_string(&request).ok()?;
        let free = self.helpers.iter().find_map(|h| h.try_lock().ok());
        let mut slot = free.unwrap_or_else(|| lock(&self.helpers[self.next.fetch_add(1, Ordering::Relaxed) % HELPERS]));
        loop {
            if stopped() {
                return None;
            }
            // Taken out, so that it is ended unless it is put back.
            let used = slot.take();
            let fresh = used.is_none();
            let mut helper = match used {
                Some(helper) => helper,
                None => Helper::start(&self.program, &self.args).ok()?,
            };
            match helper.ask(&request, latest, stopped) {
                Ok(reply) => {
                    *slot = Some(helper);
                    return Some(reply.contents);
                }
                // It had nothing to do for a while, and ended.
                Err(Failure::Ended) if !fresh => {}
                Err(Failure::Ended | Failure::Late) => return Some(None),
                Err(Failure::Stopped) => return None,
            }
        }
    }
}

enum Failure {
    Ended,
    Late,
    Stopped,
}

struct Helper {
    process: Child,
    input: ChildStdin,
    replies: Receiver<Reply>,
}

impl Helper {
    fn start(program: &Path, args: &[String]) -> std::io::Result<Self> {
        let mut process =
            Command::new(program).args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
        let (Some(input), Some(output)) = (process.stdin.take(), process.stdout.take()) else {
            return Err(std::io::ErrorKind::BrokenPipe.into());
        };
        let (sender, replies) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(output).split(b'\n') {
                let Ok(line) = line else { return };
                let Ok(reply) = serde_json::from_slice(&line) else { continue };
                if sender.send(reply).is_err() {
                    return;
                }
            }
        });
        Ok(Self { process, input, replies })
    }

    fn ask(&mut self, request: &str, latest: Duration, stopped: &dyn Fn() -> bool) -> Result<Reply, Failure> {
        writeln!(self.input, "{request}").map_err(|_| Failure::Ended)?;
        let latest = Instant::now() + latest;
        let mut unneeded = None;
        loop {
            match self.replies.recv_timeout(Duration::from_millis(50)) {
                Ok(reply) => return Ok(reply),
                Err(RecvTimeoutError::Disconnected) => return Err(Failure::Ended),
                Err(RecvTimeoutError::Timeout) => {}
            }
            let now = Instant::now();
            if now >= latest {
                return Err(Failure::Late);
            }
            if stopped() && now >= *unneeded.get_or_insert(now + GRACE) {
                return Err(Failure::Stopped);
            }
        }
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::semantic::tests::{office, pdf_of, pdf_that_draws_itself};

    const GO_ON: &dyn Fn() -> bool = &|| false;

    #[test]
    fn cached_document_replaced_with_the_same_length_and_time_is_read_again() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("case.pdf");
        fs::write(&path, pdf_of(&["first"])).unwrap();
        let meta = fs::metadata(&path).unwrap();
        assert_eq!(of(&path, GO_ON).unwrap().text, "first");
        fs::rename(&path, dir.path().join("old.pdf")).unwrap();
        fs::write(&path, pdf_of(&["other"])).unwrap();
        fs::File::options().write(true).open(&path).unwrap().set_modified(meta.modified().unwrap()).unwrap();
        assert_eq!(fs::metadata(&path).unwrap().len(), meta.len());
        assert_eq!(of(&path, GO_ON).unwrap().text, "other");
    }

    /// Not a test: what `helpers` starts this program for.
    #[test]
    #[ignore = "the helper of other tests"]
    fn helper_side() {
        serve();
    }

    fn helpers() -> Readers {
        let args = ["--exact", "contents::tests::helper_side", "--ignored", "--nocapture"];
        Readers::new(std::env::current_exe().unwrap(), &args)
    }

    #[test]
    fn documents_give_their_words_across_lines() {
        let tmp = tempfile::tempdir().unwrap();
        let at = |name: &str| tmp.path().join(name);
        office(&at("a.docx"), &[("word/document.xml", "<w:p><w:t>세금</w:t></w:p><w:p><w:t>계산서 합계</w:t></w:p>")]);
        fs::write(at("b.PDF"), pdf_of(&["Tax return", "total 1,250"])).unwrap();
        fs::write(at("scan.pdf"), pdf_of(&["", ""])).unwrap();
        fs::write(at("broken.pdf"), "%PDF-1.4 nothing").unwrap();
        fs::write(at("c.txt"), "세금\n계산서").unwrap();
        fs::write(at("d.hwp"), crate::hwp::tests::hwp_of(&["임대차", "계약서"])).unwrap();
        let text = |name: &str| of(&at(name), GO_ON).map(|c| (c.text, c.whole));
        assert_eq!(text("a.docx"), Some(("세금 계산서 합계".into(), true)));
        assert_eq!(text("b.PDF"), Some(("Tax return total 1,250".into(), true)));
        assert_eq!(text("scan.pdf"), None);
        assert_eq!(text("broken.pdf"), None);
        assert_eq!(text("c.txt"), Some(("세금\n계산서".into(), true)));
        assert_eq!(text("d.hwp"), Some(("임대차 계약서".into(), true)));
        assert_eq!(text("gone.pdf"), None);
        assert_eq!(of(&at("a.docx"), &|| true), None);

        // A changed file is read again.
        office(&at("a.docx"), &[("word/document.xml", "<w:p><w:t>다른 내용입니다</w:t></w:p>")]);
        assert_eq!(text("a.docx"), Some(("다른 내용입니다".into(), true)));
        assert!(limit(&at("b.PDF")) > limit(&at("c.txt")));
    }

    #[test]
    fn a_document_that_ends_its_helper_harms_nobody() {
        let tmp = tempfile::tempdir().unwrap();
        let (good, bad) = (tmp.path().join("좋은 문서.pdf"), tmp.path().join("bad.pdf"));
        fs::write(&good, pdf_of(&["Tax return"])).unwrap();
        fs::write(&bad, pdf_that_draws_itself()).unwrap();
        let readers = helpers();
        let words = |path: &Path| readers.ask(path, 1000, None, GO_ON).map(|c| c.map(|c| c.text.trim().to_owned()));
        assert_eq!(words(&good), Some(Some("Tax return".into())));
        // In a helper that is running, and in one that starts for it.
        assert_eq!(words(&bad), Some(None));
        assert_eq!(words(&bad), Some(None));
        assert_eq!(words(&good), Some(Some("Tax return".into())));
        assert_eq!(readers.ask(&good, 1000, None, &|| true), None);

        // One that ended for lack of work is replaced.
        lock(&readers.helpers[0]).as_mut().unwrap().process.kill().unwrap();
        assert_eq!(words(&good), Some(Some("Tax return".into())));
        let nobody = Readers::new(tmp.path().join("nothing"), &[]);
        assert_eq!(nobody.ask(&good, 1000, None, GO_ON), None);

        // Asked for the words in a picture, the same helper looks at it.
        let ask = |path: &Path| readers.ask(path, 0, Some("en-US"), GO_ON);
        assert_eq!(ask(&good.with_extension("png")), Some(None));
        assert_eq!(words(&good), Some(Some("Tax return".into())));
    }

    #[test]
    fn what_was_not_used_for_the_longest_goes_first() {
        let mut known = Known { docs: None, bytes: 0, uses: 0 };
        let text = |n: usize| Some(Contents { text: "x".repeat(n), whole: true });
        let each = KEPT / 10;
        let stamp = Stamp { len: 1, modified: 1, ..Stamp::default() };
        for i in 0..9 {
            known.put(Path::new(&i.to_string()), stamp, text(each));
        }
        assert!(known.get(Path::new("0"), stamp).is_some());
        assert!(known.get(Path::new("0"), Stamp { modified: 2, ..stamp }).is_none());
        known.put(Path::new("9"), stamp, text(each));
        assert!(known.bytes <= KEPT);
        assert!(known.get(Path::new("0"), stamp).is_some() && known.get(Path::new("9"), stamp).is_some());
        assert!(known.get(Path::new("1"), stamp).is_none());
        known.put(Path::new("long"), stamp, text(KEPT / 4));
        assert!(known.get(Path::new("long"), stamp).is_none());
        let sum: usize = known.docs.as_ref().unwrap().values().map(|d| Known::size(&d.contents)).sum();
        assert_eq!(known.bytes, sum);
    }
}
