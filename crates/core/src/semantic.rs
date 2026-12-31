//! Search by meaning: files found by what they are about, such as "tax
//! papers" or "계약서 초안", and not only by the words in their names.
//!
//! The text of documents in the folders the user picks is cut into
//! overlapping pieces, and the user's own model server turns each piece into
//! a vector, its embedding. A search turns its words into a vector the same
//! way, and files rank by their closest piece. Only when the settings allow
//! it, only with the endpoint in the settings, and never for files that are
//! only in the cloud.
//!
//! The vectors are kept on this computer with each file's identity, size and time, so
//! that unchanged files are not read or sent again. A file that was renamed
//! or moved keeps its vectors only after verifying the text of all its pieces.

use crate::index::Exclude;
use crate::listing::{natural, Shown};
use crate::progress::{Progress, Status};
use crate::settings::AiSettings;
use crate::contents::{self, Contents, Stamp};
use crate::{ai, hwp, lock, ops, paths, platform, text, Code, Error, PathKey, Result};
use serde::Serialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Characters in a piece, and how many of them the next piece repeats, so
/// that a sentence cut in two is still whole in one of them.
const CHUNK: usize = 1000;
const OVERLAP: usize = 200;
/// Pieces of one file. Its start tells most of what it is about.
const MAX_CHUNKS: usize = 12;
/// Bytes read of a text file, which is more than `MAX_CHUNKS` pieces in any
/// encoding.
const MAX_TEXT: u64 = 64 << 10;
/// Larger documents are left out.
const MAX_FILE: u64 = 64 << 20;
/// Bytes of XML read from one document.
const MAX_XML: u64 = 16 << 20;
const MAX_FILES: usize = 50_000;
/// Pieces sent to the server at once.
const BATCH: usize = 16;
const SNIPPET: usize = 160;
/// How long the pages of one PDF are read.
const MAX_PAGES_TIME: Duration = Duration::from_secs(10);
const MAX_QUERY: usize = 500;
/// The columns of a sheet, up to `XFD`.
const MAX_COLUMNS: usize = 16_384;
/// Files that a search by meaning finds at most.
pub const MAX_FOUND: usize = 200;
/// Files that score this far below the best one are not shown.
const SPREAD: f32 = 0.2;
const MAX_RESPONSE: u64 = 64 << 20;
const SAVE_EVERY: Duration = Duration::from_secs(60);
/// A search updates what is kept if it is older than this.
const FRESH: i64 = 10 * 60 * 1000;
const OLD_MAGIC: &[u8; 8] = b"FAISEM01";
const DIGEST_MAGIC: &[u8; 8] = b"FAISEM02";
const MAGIC: &[u8; 8] = b"FAISEM03";

const TEXTS: &[&str] = &[
    "txt", "text", "md", "markdown", "rst", "org", "tex", "csv", "tsv", "log", "json", "jsonl", "xml", "yaml", "yml",
    "toml", "ini", "cfg", "conf", "srt", "vtt", "rs", "ts", "tsx", "js", "jsx", "py", "java", "c", "cpp", "h", "hpp",
    "cs", "go", "kt", "swift", "rb", "php", "css", "sh", "ps1", "bat", "sql",
];
const MARKUP: &[&str] = &["html", "htm", "xhtml"];
const DOCUMENTS: &[&str] = &[
    "docx", "docm", "dotx", "pptx", "pptm", "ppsx", "xlsx", "xlsm", "hwpx", "odt", "ods", "odp",
];

/// Whether files of this kind are read.
pub fn reads(ext: &str) -> bool {
    let ext = ext.to_ascii_lowercase();
    matches!(ext.as_str(), "pdf" | "hwp") || [TEXTS, MARKUP, DOCUMENTS].iter().any(|kinds| kinds.contains(&ext.as_str()))
}

/// Whether `extract` reads files of this kind.
pub(crate) fn is_document(path: &Path) -> bool {
    let ext = extension(path);
    matches!(ext.as_str(), "pdf" | "hwp") || DOCUMENTS.contains(&ext.as_str())
}

/// Whether the settings turn search by meaning on.
pub fn enabled(settings: &AiSettings) -> bool {
    settings.enabled && settings.semantic && !settings.embedding_model.trim().is_empty()
}

/// Why search by meaning cannot be used, if it cannot.
pub fn check(settings: &AiSettings) -> Result<()> {
    match (settings.enabled, enabled(settings)) {
        (false, _) => Err(Code::AiDisabled.into()),
        (true, false) => Err(Code::SemanticOff.into()),
        (true, true) => Ok(()),
    }
}

/// The folders whose files are searched by meaning: those the user picked,
/// or else Documents and the Desktop.
pub fn folders(settings: &AiSettings) -> Vec<PathBuf> {
    if !settings.semantic_folders.is_empty() {
        return settings.semantic_folders.iter().map(|PathKey(p)| p.clone()).collect();
    }
    let known = platform::known_folders();
    ["documents", "desktop"].iter().filter_map(|name| known.iter().find(|(n, _)| n == name).map(|(_, p)| p.clone())).collect()
}

/// Visit each tree only once even when a child precedes its parent in the settings.
pub(crate) fn roots(folders: &[PathBuf]) -> Vec<&Path> {
    let mut roots: Vec<&Path> = Vec::new();
    for folder in folders {
        if roots.iter().any(|root| paths::is_within(folder, root)) {
            continue;
        }
        roots.retain(|root| !paths::is_within(root, folder));
        roots.push(folder);
    }
    roots
}

/// The text of a file, without markup, as far as it is used. `None` for
/// kinds that are not read, files only in the cloud, and what is not text.
pub(crate) fn read(path: &Path) -> Option<String> {
    let ext = extension(path);
    if !reads(&ext) {
        return None;
    }
    let meta = fs::symlink_metadata(paths::io(path)).ok()?;
    if !meta.is_file() || meta.len() > MAX_FILE || !platform::is_present(&meta) {
        return None;
    }
    let text = if matches!(ext.as_str(), "pdf" | "hwp") {
        contents::extract(path, CHUNK * MAX_CHUNKS * 4, &|| false)??.text
    } else if DOCUMENTS.contains(&ext.as_str()) {
        document(path, &ext)?
    } else {
        let mut bytes = Vec::new();
        platform::open_present(path).ok()?.take(MAX_TEXT).read_to_end(&mut bytes).ok()?;
        let text = text::decode(&bytes, (bytes.len() as u64) < meta.len())?;
        if MARKUP.contains(&ext.as_str()) { markup(&text) } else { text }
    };
    let text = tidy(&text);
    (text.chars().filter(|c| c.is_alphanumeric()).count() >= 3).then_some(text)
}

/// The parts of an Office, Hangul or OpenDocument file that hold its text.
fn holds_text(ext: &str, name: &str) -> bool {
    let within = |dir: &str| name.starts_with(dir) && name.ends_with(".xml");
    match ext {
        "docx" | "docm" | "dotx" => name == "word/document.xml",
        "pptx" | "pptm" | "ppsx" => within("ppt/slides/slide"),
        "xlsx" | "xlsm" => name == "xl/sharedStrings.xml",
        "hwpx" => within("Contents/section"),
        _ => name == "content.xml",
    }
}

fn document(path: &Path, ext: &str) -> Option<String> {
    let mut zip = zip::ZipArchive::new(platform::open_present(path).ok()?).ok()?;
    let mut names: Vec<String> = zip.file_names().flatten().filter(|n| holds_text(ext, n)).map(|n| n.into_owned()).collect();
    // The second slide before the tenth.
    names.sort_by(|a, b| natural(a, b));
    let (mut text, mut left) = (String::new(), MAX_XML);
    for name in names {
        let Ok(entry) = zip.by_name(&name) else { continue };
        let mut xml = Vec::new();
        entry.take(left).read_to_end(&mut xml).ok()?;
        left -= xml.len() as u64;
        text.push_str(&markup(&String::from_utf8_lossy(&xml)));
        text.push('\n');
        if left == 0 || text.len() > CHUNK * MAX_CHUNKS * 4 {
            break;
        }
    }
    Some(text)
}

/// The text of a PDF or `.hwp`, about `limit` bytes of it, or the whole text of another
/// document. Only for `contents`, which keeps a bad document from doing harm.
pub(crate) fn extract(path: &Path, limit: usize) -> Option<Contents> {
    if extension(path) == "pdf" {
        return pdf(path, limit);
    }
    if extension(path) == "hwp" {
        return std::panic::catch_unwind(|| hwp::read(path, limit)).ok()?;
    }
    let text = std::panic::catch_unwind(|| document_text(path)).ok()?.ok()?;
    Some(Contents { text, whole: true })
}

/// The text of a PDF's first pages, up to about `limit` bytes. A scan has
/// none, and neither has a PDF that needs a password to open.
fn pdf(path: &Path, limit: usize) -> Option<Contents> {
    let mut bytes = Vec::new();
    platform::open_present(path).ok()?.take(MAX_FILE).read_to_end(&mut bytes).ok()?;
    // The decoder panics on some broken files, and one of them must not stop
    // the files after it.
    let doc = std::panic::catch_unwind(|| {
        let mut doc = pdf_extract::Document::load_mem(&bytes).ok()?;
        if doc.is_encrypted() && doc.decrypt("").is_err() {
            return None;
        }
        let pages: Vec<u32> = doc.get_pages().into_keys().collect();
        Some((doc, pages))
    });
    let (doc, pages) = doc.ok()??;
    let started = Instant::now();
    let (mut text, mut whole) = (String::new(), true);
    for page in pages {
        if text.len() > limit || started.elapsed() > MAX_PAGES_TIME {
            whole = false;
            break;
        }
        // A page it cannot read is left out, and what it read of it kept.
        let read = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            pdf_extract::output_doc_page(&doc, &mut pdf_extract::PlainTextOutput::new(&mut text), page).is_ok()
        }));
        whole &= read.unwrap_or(false);
        text.push('\n');
    }
    Some(Contents { text: syllables(&text), whole })
}

/// Some PDFs place each Hangul syllable of a heading apart, so that it reads
/// "바 이 브 코 딩". Runs of three or more lone syllables are joined, which
/// also joins the rare words of one syllable that really stand together.
fn syllables(text: &str) -> String {
    let lone = |word: &str| {
        let mut chars = word.chars();
        matches!((chars.next(), chars.next()), (Some(c), None) if ('\u{AC00}'..='\u{D7A3}').contains(&c))
    };
    let line = |line: &str| {
        let words: Vec<&str> = line.split_whitespace().collect();
        let mut out: Vec<String> = Vec::new();
        let mut at = 0;
        while at < words.len() {
            let run = words[at..].iter().take_while(|w| lone(w)).count();
            let take = if run >= 3 { run } else { 1 };
            out.push(words[at..at + take].concat());
            at += take;
        }
        out.join(" ")
    };
    text.lines().map(line).collect::<Vec<_>>().join("\n")
}

/// The elements of this name in a piece of XML that are not inside one another: what each has for attributes and within.
fn elements<'a>(xml: &'a str, name: &str) -> Vec<(&'a str, &'a str)> {
    let (open, close) = (format!("<{name}"), format!("</{name}>"));
    let mut found = Vec::new();
    let mut rest = xml;
    while let Some(at) = rest.find(&open) {
        let after = &rest[at + open.len()..];
        // `<c` is also how `<col` starts.
        if !after.starts_with([' ', '>', '/']) {
            rest = after;
            continue;
        }
        let Some(end) = after.find('>') else { break };
        let (attributes, within) = (&after[..end], &after[end + 1..]);
        if attributes.ends_with('/') {
            found.push((attributes, ""));
            rest = within;
            continue;
        }
        let Some(stop) = within.find(&close) else { break };
        found.push((attributes, &within[..stop]));
        rest = &within[stop + close.len()..];
    }
    found
}

fn attribute<'a>(attributes: &'a str, name: &str) -> Option<&'a str> {
    let at = attributes.find(&format!(" {name}=\""))? + name.len() + 3;
    attributes[at..].split('"').next()
}

/// One part of a document, as long as all that is read of it stays within `left`.
fn part(zip: &mut zip::ZipArchive<fs::File>, name: &str, left: &mut u64) -> Result<String> {
    let mut xml = Vec::new();
    zip.by_name(name).map_err(|_| Code::Unsupported)?.take(*left + 1).read_to_end(&mut xml)?;
    *left = left.checked_sub(xml.len() as u64).ok_or(Code::TooLarge)?;
    Ok(String::from_utf8_lossy(&xml).into_owned())
}

/// Every sheet of a workbook under its name, a row to a line with a tab
/// between its cells, each in its column: text as it reads, numbers and the
/// results of formulas as they are stored.
fn workbook(zip: &mut zip::ZipArchive<fs::File>, left: &mut u64) -> Result<String> {
    let names: Vec<String> = zip.file_names().flatten().map(|n| n.into_owned()).collect();
    let flat = |text: String| text.trim().replace(['\n', '\t'], " ");
    let strings: Vec<String> = match names.iter().any(|n| n == "xl/sharedStrings.xml") {
        true => elements(&part(zip, "xl/sharedStrings.xml", left)?, "si").into_iter().map(|(_, si)| flat(markup(si))).collect(),
        false => Vec::new(),
    };
    let titles: Vec<String> = match names.iter().any(|n| n == "xl/workbook.xml") {
        true => elements(&part(zip, "xl/workbook.xml", left)?, "sheet").into_iter().filter_map(|(a, _)| attribute(a, "name").map(unescape)).collect(),
        false => Vec::new(),
    };
    let mut sheets: Vec<&String> = names.iter().filter(|n| n.starts_with("xl/worksheets/sheet") && n.ends_with(".xml")).collect();
    sheets.sort_by(|a, b| natural(a, b));
    let mut text = String::new();
    for (i, sheet) in sheets.iter().enumerate() {
        let title = if titles.len() == sheets.len() { titles[i].as_str() } else { sheet.rsplit('/').next().unwrap_or(sheet).trim_end_matches(".xml") };
        text.push_str(&format!("[{title}]\n"));
        let xml = part(zip, sheet, left)?;
        for (_, row) in elements(&xml, "row") {
            let mut column = 0;
            let mut line = String::new();
            for (attributes, cell) in elements(row, "c") {
                // `r` is the cell's place, as `AB12`: the letters count columns from A.
                let at = attribute(attributes, "r").map(|r| r.bytes().take_while(u8::is_ascii_alphabetic).fold(0usize, |n, b| n.saturating_mul(26).saturating_add((b.to_ascii_uppercase() - b'A') as usize + 1)));
                // A place no sheet has is left out, or a small file could ask for endless tabs.
                let at = at.filter(|n| (1..=MAX_COLUMNS).contains(n)).map_or(column, |n| n - 1).max(column);
                line.extend(std::iter::repeat_n('\t', at - column));
                let stored = elements(cell, "v").first().map(|(_, v)| unescape(v));
                let value = match attribute(attributes, "t") {
                    Some("s") => stored.and_then(|v| strings.get(v.trim().parse::<usize>().ok()?).cloned()),
                    Some("inlineStr") => elements(cell, "is").first().map(|(_, is)| markup(is)),
                    _ => stored,
                };
                line.push_str(&flat(value.unwrap_or_default()));
                line.push('\t');
                column = at + 1;
                // A long text or a far column can be named again and again.
                if text.len() + line.len() > crate::text_edit::LIMIT {
                    return Err(Code::TooLarge.into());
                }
            }
            text.push_str(line.trim_end_matches('\t'));
            text.push('\n');
        }
        text.push('\n');
    }
    Ok(text)
}

/// The whole text of an Office, Hangul or OpenDocument file, a paragraph, a
/// slide's line or a sheet's row to a line, for comparing two of them as
/// text. Not how it looks: fonts, pictures and layout are not in it.
pub fn document_text(path: &Path) -> Result<String> {
    let ext = extension(path);
    if !DOCUMENTS.contains(&ext.as_str()) {
        return Err(Code::Unsupported.into());
    }
    let mut zip = zip::ZipArchive::new(platform::open_present(path)?).map_err(|_| Code::Unsupported)?;
    let mut left = MAX_FILE;
    let text = if matches!(ext.as_str(), "xlsx" | "xlsm") {
        workbook(&mut zip, &mut left)?
    } else {
        let mut names: Vec<String> = zip.file_names().flatten().filter(|n| holds_text(&ext, n)).map(|n| n.into_owned()).collect();
        names.sort_by(|a, b| natural(a, b));
        let mut text = String::new();
        for name in names {
            text.push_str(&markup(&part(&mut zip, &name, &mut left)?));
            text.push('\n');
        }
        text
    };
    if text.len() > crate::text_edit::LIMIT {
        return Err(Code::TooLarge.into());
    }
    Ok(text.lines().map(str::trim_end).collect::<Vec<_>>().join("\n").trim_end().to_owned())
}

/// The text between the tags of XML or HTML, with a line break after each
/// paragraph, row or line, and without scripts and styles.
fn markup(xml: &str) -> String {
    let mut out = String::new();
    let mut rest = xml;
    while let Some(open) = rest.find('<') {
        out.push_str(&unescape(&rest[..open]));
        let Some(close) = rest[open..].find('>') else { return out };
        let tag = &rest[open + 1..open + close];
        rest = &rest[open + close + 1..];
        let end = tag.starts_with('/');
        let name = tag.trim_start_matches('/').split(|c: char| c.is_whitespace() || c == '/').next().unwrap_or("");
        let local = name.rsplit(':').next().unwrap_or(name).to_ascii_lowercase();
        match local.as_str() {
            "script" | "style" if !end && !tag.ends_with('/') => {
                let closing = format!("</{name}");
                rest = rest.find(&closing).map_or("", |at| &rest[at..]);
            }
            "br" | "cr" => out.push('\n'),
            "p" | "si" | "tr" | "row" | "div" | "li" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "title" if end => out.push('\n'),
            "tab" | "c" | "tc" | "td" | "th" | "cell" if end || tag.ends_with('/') => out.push(' '),
            _ => {}
        }
    }
    out.push_str(&unescape(rest));
    out
}

fn unescape(text: &str) -> String {
    if !text.contains('&') {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        // Only looks as far as a name can be, or many a lone `&` would take for ever.
        let entity = rest.bytes().skip(1).take(11).position(|b| b == b';').map(|n| &rest[1..n + 1]);
        let char = entity.and_then(|e| match e {
            "lt" => Some('<'),
            "gt" => Some('>'),
            "amp" => Some('&'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some(' '),
            _ => {
                let code = e.strip_prefix("#x").or_else(|| e.strip_prefix("#X"));
                let n = match code {
                    Some(hex) => u32::from_str_radix(hex, 16).ok(),
                    None => e.strip_prefix('#')?.parse().ok(),
                };
                n.and_then(char::from_u32)
            }
        });
        match (char, entity) {
            (Some(c), Some(e)) => {
                out.push(c);
                rest = &rest[e.len() + 2..];
            }
            _ => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// One space between words, and lines without spaces around them.
fn tidy(text: &str) -> String {
    let lines = text.lines().map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "));
    lines.filter(|line| !line.is_empty()).collect::<Vec<_>>().join("\n")
}

/// Overlapping pieces of about `CHUNK` characters, cut between words where
/// one ends near the end of a piece.
fn chunks(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut start = 0;
    while start < chars.len() && out.len() < MAX_CHUNKS {
        let mut end = (start + CHUNK).min(chars.len());
        if end < chars.len() {
            let near = start + CHUNK * 4 / 5;
            if let Some(space) = chars[near..end].iter().rposition(|c| c.is_whitespace()) {
                end = near + space;
            }
        }
        let piece: String = chars[start..end].iter().collect();
        if !piece.trim().is_empty() {
            out.push(piece.trim().to_owned());
        }
        if end == chars.len() {
            break;
        }
        start = end.saturating_sub(OVERLAP).max(start + 1);
    }
    out
}

fn snippet(piece: &str) -> String {
    let words = piece.split_whitespace().collect::<Vec<_>>().join(" ");
    let short = text::head(&words, SNIPPET);
    if short.len() < words.len() { format!("{short}…") } else { words }
}

/// Vectors of the given texts from the model server, each of length 1.
fn embed(settings: &AiSettings, inputs: &[String]) -> Result<Vec<Vec<f32>>> {
    ask(settings, inputs)?
}

/// As `embed`, with the server's refusal of these texts apart from failures
/// that any text would meet.
fn ask(settings: &AiSettings, inputs: &[String]) -> Result<Result<Vec<Vec<f32>>>> {
    check(settings)?;
    let body = json!({ "model": settings.embedding_model.trim(), "input": inputs });
    let (status, reply) = ai::post(settings, "embeddings", &body, Duration::from_secs(300), MAX_RESPONSE)?;
    if status != 200 {
        let message = ai::error_message(&reply).unwrap_or_default();
        let error = Error::new(Code::AiConnection, format!("HTTP {status} {message}"));
        // Too long for the model, for one. Some servers say 500 for it.
        return if matches!(status, 400 | 413 | 422 | 500) { Ok(Err(error)) } else { Err(error) };
    }
    Ok(vectors(&reply, inputs.len()).ok_or_else(|| Code::AiResponse.into()))
}

/// The vector of each text, or `None` for one that the server refuses, which
/// is found by asking for ever fewer at once.
fn embed_each(settings: &AiSettings, inputs: &[String], progress: &Progress) -> Result<Vec<Option<Vec<f32>>>> {
    if inputs.is_empty() {
        return Ok(vec![]);
    }
    progress.check()?;
    let refused = match ask(settings, inputs)? {
        Ok(vectors) => return Ok(vectors.into_iter().map(Some).collect()),
        Err(refused) => refused,
    };
    if inputs.len() == 1 {
        // A server that refuses a plain word too is not refusing the text.
        return match ask(settings, &["text".to_owned()])? {
            Ok(_) => Ok(vec![None]),
            Err(_) => Err(refused),
        };
    }
    let (left, right) = inputs.split_at(inputs.len() / 2);
    let mut out = embed_each(settings, left, progress)?;
    out.extend(embed_each(settings, right, progress)?);
    Ok(out)
}

/// The vectors in a reply, in the order of the inputs, all of one length.
fn vectors(reply: &Value, count: usize) -> Option<Vec<Vec<f32>>> {
    let mut out: Vec<Option<Vec<f32>>> = vec![None; count];
    for (i, item) in reply["data"].as_array()?.iter().enumerate() {
        let at = item["index"].as_u64().map_or(i, |n| n as usize);
        let vector: Vec<f32> = item["embedding"].as_array()?.iter().map(|v| v.as_f64().map(|f| f as f32)).collect::<Option<_>>()?;
        *out.get_mut(at)? = Some(unit(vector)?);
    }
    let out: Vec<Vec<f32>> = out.into_iter().collect::<Option<_>>()?;
    let dims = out.first().map_or(0, Vec::len);
    out.iter().all(|v| v.len() == dims).then_some(out)
}

/// Scaled to length 1, so that the dot product is the cosine similarity.
fn unit(mut vector: Vec<f32>) -> Option<Vec<f32>> {
    let norm = vector.iter().map(|x| x * x).sum::<f32>().sqrt();
    if vector.is_empty() || !norm.is_finite() || norm == 0.0 {
        return None;
    }
    vector.iter_mut().for_each(|x| *x /= norm);
    Some(vector)
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

/// What is kept of one file. A file without text has no pieces, so that it
/// is not read again while it does not change.
#[derive(Clone, Debug, PartialEq)]
struct Doc {
    stamp: Stamp,
    /// Zero for older stores, which may only reuse a file in place.
    digest: [u8; 32],
    snippets: Vec<String>,
    /// One vector after the other, `dims` numbers each.
    vectors: Vec<f32>,
}

fn digest(pieces: &[String]) -> [u8; 32] {
    let mut hash = Sha256::new();
    for piece in pieces {
        hash.update((piece.len() as u64).to_le_bytes());
        hash.update(piece.as_bytes());
    }
    hash.finalize().into()
}

#[derive(Debug, Default, PartialEq)]
struct Store {
    model: String,
    dims: usize,
    updated: Option<i64>,
    docs: HashMap<PathBuf, Doc>,
}

/// A file found by meaning.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Found {
    pub path: PathKey,
    /// Cosine similarity of its closest piece.
    pub score: f32,
    /// The start of that piece.
    pub snippet: String,
}

/// Check files after releasing the store lock. A stale top hit must not
/// determine the cutoff or use up a place on the list.
fn best(candidates: Vec<(Found, Stamp)>, limit: usize, valid: impl Fn(&Path, Stamp) -> bool) -> Vec<Found> {
    let mut hits: Vec<Found> = Vec::new();
    for (hit, stamp) in candidates {
        if hits.len() >= limit || hits.first().is_some_and(|first| hit.score < first.score - SPREAD) {
            break;
        }
        if valid(&hit.path.0, stamp) {
            hits.push(hit);
        }
    }
    hits
}

impl Store {
    fn chunks(&self) -> usize {
        self.docs.values().map(|d| d.snippets.len()).sum()
    }

    /// Files below `within`, closest first, with what matched best.
    fn rank(&self, query: &[f32], within: &[PathBuf]) -> Vec<(Found, Stamp)> {
        if self.dims == 0 || query.len() != self.dims {
            return vec![];
        }
        let inside = |p: &Path| within.is_empty() || within.iter().any(|w| paths::is_within(p, w));
        let mut found: Vec<_> = self
            .docs
            .iter()
            .filter(|(path, _)| inside(path))
            .filter_map(|(path, doc)| {
                let scores = doc.vectors.chunks_exact(self.dims).map(|v| dot(v, query)).enumerate();
                let (best, score) = scores.max_by(|a, b| a.1.total_cmp(&b.1))?;
                Some((Found { path: PathKey(path.clone()), score, snippet: doc.snippets[best].clone() }, doc.stamp))
            })
            .collect();
        found.sort_by(|(a, _), (b, _)| b.score.total_cmp(&a.score).then_with(|| a.path.0.cmp(&b.path.0)));
        found
    }

    fn encode(&self) -> Vec<u8> {
        let mut out = MAGIC.to_vec();
        let text = |out: &mut Vec<u8>, s: &str| {
            out.extend((s.len() as u32).to_le_bytes());
            out.extend(s.as_bytes());
        };
        text(&mut out, &self.model);
        out.extend((self.dims as u32).to_le_bytes());
        out.extend(self.updated.unwrap_or(i64::MIN).to_le_bytes());
        out.extend((self.docs.len() as u32).to_le_bytes());
        for (path, doc) in &self.docs {
            text(&mut out, &PathKey(path.clone()).encode());
            out.extend(doc.stamp.len.to_le_bytes());
            out.extend(doc.stamp.modified.to_le_bytes());
            out.extend(doc.stamp.revision);
            out.extend(doc.digest);
            out.extend((doc.snippets.len() as u32).to_le_bytes());
            for s in &doc.snippets {
                text(&mut out, s);
            }
            doc.vectors.iter().for_each(|x| out.extend(x.to_le_bytes()));
        }
        out
    }

    fn decode(bytes: &[u8]) -> Option<Self> {
        let mut r = Reader(bytes);
        let version = r.take(8)?;
        if version != MAGIC && version != DIGEST_MAGIC && version != OLD_MAGIC {
            return None;
        }
        let model = r.text()?;
        let dims = r.u32()? as usize;
        let updated = Some(r.i64()?).filter(|t| *t != i64::MIN);
        let mut docs = HashMap::new();
        for _ in 0..r.u32()? {
            let PathKey(path) = PathKey::decode(&r.text()?).ok()?;
            let (len, modified) = (r.u64()?, r.i64()?);
            let revision = if version == MAGIC { r.take(24)?.try_into().ok()? } else { [0; 24] };
            let stamp = Stamp { len, modified, revision };
            let digest = if version == OLD_MAGIC { [0; 32] } else { r.take(32)?.try_into().ok()? };
            let count = r.u32()? as usize;
            if count > MAX_CHUNKS || (count > 0 && dims == 0) {
                return None;
            }
            let snippets = (0..count).map(|_| r.text()).collect::<Option<Vec<_>>>()?;
            let vectors = r.take(count.checked_mul(dims)?.checked_mul(4)?)?;
            let vectors = vectors.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect();
            docs.insert(path, Doc { stamp, digest, snippets, vectors });
        }
        r.0.is_empty().then_some(Self { model, dims, updated, docs })
    }
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (head, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(head)
    }

    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }

    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }

    fn i64(&mut self) -> Option<i64> {
        Some(i64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }

    fn text(&mut self) -> Option<String> {
        let n = self.u32()? as usize;
        String::from_utf8(self.take(n)?.to_vec()).ok()
    }
}

/// How far search by meaning has come.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SemanticStatus {
    /// Files with text, and their pieces.
    pub files: usize,
    pub chunks: usize,
    /// When the folders were last gone through to the end.
    pub updated: Option<i64>,
    pub folders: Vec<PathKey>,
    /// While updating: files done of those to read, and the one being read.
    pub running: bool,
    pub done: usize,
    pub total: usize,
    pub current: String,
    /// Why the last update stopped early.
    pub error: Option<Error>,
}

/// What an update goes by.
pub struct Job {
    pub settings: AiSettings,
    pub exclude: Exclude,
    pub shown: Shown,
}

/// The vectors kept on this computer, and the update that may be running.
pub struct Semantic {
    file: PathBuf,
    /// `None` until read from the file.
    store: Mutex<Option<Store>>,
    running: Mutex<Option<Arc<Progress>>>,
    /// One update at a time; a new one waits for the one it cancelled.
    turn: Mutex<()>,
    /// Serialize publishing and clearing without waiting for a model request.
    writing: Mutex<()>,
    /// Why the last update stopped early, and when.
    error: Mutex<Option<(Error, i64)>>,
    /// Counts `clear`, so that an update running then keeps nothing.
    cleared: AtomicU64,
}

impl Semantic {
    /// Kept in `file`, which is read when first needed.
    pub fn new(file: PathBuf) -> Arc<Self> {
        Arc::new(Self {
            file,
            store: Mutex::default(),
            running: Mutex::default(),
            turn: Mutex::default(),
            writing: Mutex::default(),
            error: Mutex::default(),
            cleared: AtomicU64::new(0),
        })
    }

    fn with_store<T>(&self, f: impl FnOnce(&mut Store) -> T) -> T {
        let mut store = lock(&self.store);
        let store = store.get_or_insert_with(|| fs::read(&self.file).ok().and_then(|b| Store::decode(&b)).unwrap_or_default());
        f(store)
    }

    pub fn status(&self, settings: &AiSettings) -> SemanticStatus {
        let (files, chunks, updated) =
            self.with_store(|s| (s.docs.values().filter(|d| !d.snippets.is_empty()).count(), s.chunks(), s.updated));
        let progress = lock(&self.running).as_ref().map(|p| p.status());
        let Status { done, items, current, .. } = progress.clone().unwrap_or_default();
        SemanticStatus {
            files,
            chunks,
            updated,
            folders: folders(settings).into_iter().map(PathKey).collect(),
            running: progress.is_some(),
            done,
            total: items,
            current,
            error: lock(&self.error).as_ref().map(|(e, _)| e.clone()),
        }
    }

    /// Goes through the folders in the background, reading files that are
    /// new or changed. Cancels an update that is running. Does nothing when
    /// search by meaning is off.
    pub fn update(self: &Arc<Self>, job: Job) {
        if !enabled(&job.settings) {
            return self.cancel();
        }
        let progress = Arc::new(Progress::default());
        let mut running = lock(&self.running);
        if let Some(old) = running.replace(Arc::clone(&progress)) {
            old.cancel();
        }
        let cleared = self.cleared.load(Ordering::SeqCst);
        drop(running);
        let me = Arc::clone(self);
        std::thread::spawn(move || {
            let turn = lock(&me.turn);
            platform::no_disk_prompts();
            let result = if progress.is_cancelled() { Ok(()) } else { me.build(&job, &progress, cleared) };
            // What was read before it stopped is kept too.
            if result.is_err() {
                let _ = me.save(cleared);
            }
            drop(turn);
            let mut running = lock(&me.running);
            if running.as_ref().is_some_and(|p| Arc::ptr_eq(p, &progress)) {
                *running = None;
                let failed = result.err().filter(|e| e.code != Code::Cancelled);
                *lock(&me.error) = failed.map(|e| (e, crate::scan_live::now_ms()));
            }
        });
    }

    /// Updates in the background if the last update, or the last that
    /// failed, was a while ago.
    pub fn refresh(self: &Arc<Self>, job: Job, now_ms: i64) {
        let old = |t: i64| now_ms - t > FRESH || t > now_ms;
        let due = self.with_store(|s| s.updated.is_none_or(old) || s.docs.values().any(|d| d.stamp.revision == [0; 24]))
            && lock(&self.error).as_ref().is_none_or(|(_, t)| old(*t));
        if due && lock(&self.running).is_none() {
            self.update(job);
        }
    }

    /// Stops an update. What it already read is kept.
    pub fn cancel(&self) {
        if let Some(progress) = lock(&self.running).as_ref() {
            progress.cancel();
        }
    }

    /// Removes everything kept, in memory and on the disk.
    pub fn clear(&self) -> Result<()> {
        let mut running = lock(&self.running);
        if let Some(progress) = running.take() {
            progress.cancel();
        }
        let _writing = lock(&self.writing);
        let mut store = lock(&self.store);
        self.cleared.fetch_add(1, Ordering::SeqCst);
        *store = Some(Store::default());
        *lock(&self.error) = None;
        let remove = |file: &Path| match fs::remove_file(file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        };
        remove(&self.file).and(remove(&self.file.with_extension("tmp")))
    }

    fn save(&self, cleared: u64) -> Result<()> {
        let _writing = lock(&self.writing);
        if self.cleared.load(Ordering::SeqCst) != cleared {
            return Ok(());
        }
        let bytes = self.with_store(|s| s.encode());
        if let Some(dir) = self.file.parent() {
            fs::create_dir_all(dir)?;
        }
        let tmp = self.file.with_extension("tmp");
        fs::write(&tmp, bytes)?;
        Ok(fs::rename(tmp, &self.file)?)
    }

    fn build(&self, job: &Job, progress: &Progress, cleared: u64) -> Result<()> {
        let model = job.settings.embedding_model.trim().to_owned();
        let (mut files, mut unread) = (Vec::new(), Vec::new());
        let folders = folders(&job.settings);
        for root in roots(&folders) {
            let takes = |path: &Path, meta: &fs::Metadata| {
                if meta.is_dir() { !platform::needs_recall(meta) } else {
                    meta.len() <= MAX_FILE && reads(&extension(path)) && platform::is_present(meta)
                }
            };
            walk(root, &job.exclude, job.shown, &takes, MAX_FILES, &mut files, &mut unread, progress)?;
        }
        let whole = files.len() < MAX_FILES;
        let (todo, mut moved) = self.with_store(|s| -> Result<_> {
            progress.check()?;
            if s.model != model {
                *s = Store { model, ..Store::default() };
            }
            let seen: HashSet<&Path> = files.iter().map(|(p, ..)| p.as_path()).collect();
            // What is in a folder that could not be read may still be there.
            let gone = |p: &Path| {
                !seen.contains(p) && ((whole && !unread.iter().any(|dir| p.starts_with(dir)))
                    || !folders.iter().any(|dir| paths::is_within(p, dir))
                    || p.parent().is_some_and(|dir| job.exclude.leaves_out(dir)))
            };
            let gone: Vec<PathBuf> = s.docs.keys().filter(|p| gone(p)).cloned().collect();
            let mut moved = HashMap::new();
            for path in gone {
                let doc = s.docs.remove(&path).expect("a key of the map");
                if doc.digest != [0; 32] {
                    moved.insert((doc.stamp.len, doc.stamp.modified, extension(&path), doc.digest), doc);
                }
            }
            let mut todo = Vec::new();
            for (path, stamp) in files {
                if s.docs.get(&path).is_none_or(|d| d.stamp != stamp) {
                    // Keep each old entry until its turn. Cancelling an upgrade
                    // must not discard documents we have yet to compare.
                    todo.push((path, stamp));
                }
            }
            Ok((todo, moved))
        })?;
        progress.start(todo.len());
        let mut pending = Vec::new();
        let mut saved = Instant::now();
        for (path, stamp) in todo {
            progress.check()?;
            progress.working_on(&path);
            let pieces = read(&path).map(|text| chunks(&text)).unwrap_or_default();
            if !stamp.matches(&path) {
                progress.item_done();
                continue;
            }
            progress.check()?;
            let previous = self.with_store(|s| s.docs.remove(&path));
            // Matching times and sizes are common for files unpacked together.
            // Verify all text, including what is beyond the displayed snippet.
            let hash = digest(&pieces);
            let previous = previous.filter(|doc| {
                // Old indexes have only the saved excerpts. Check them locally
                // before upgrading, without sending unchanged documents again.
                doc.digest == hash || (doc.digest == [0; 32] && doc.stamp.len == stamp.len && doc.stamp.modified == stamp.modified
                    && doc.snippets.len() == pieces.len() && doc.snippets.iter().zip(&pieces).all(|(s, p)| *s == snippet(p)))
            }).or_else(|| moved.remove(&(stamp.len, stamp.modified, extension(&path), hash)));
            if let Some(mut doc) = previous {
                doc.stamp = stamp;
                doc.digest = hash;
                self.with_store(|s| {
                    if self.cleared.load(Ordering::SeqCst) == cleared {
                        s.docs.insert(path, doc);
                    }
                });
                progress.item_done();
            } else {
                pending.push((path, stamp, pieces));
            }
            if pending.iter().map(|p| p.2.len()).sum::<usize>() >= BATCH {
                self.keep(&job.settings, std::mem::take(&mut pending), cleared, progress)?;
            }
            if saved.elapsed() > SAVE_EVERY {
                self.save(cleared)?;
                saved = Instant::now();
            }
        }
        self.keep(&job.settings, pending, cleared, progress)?;
        self.with_store(|s| {
            if self.cleared.load(Ordering::SeqCst) == cleared {
                s.updated = Some(crate::scan_live::now_ms());
            }
        });
        self.save(cleared)
    }

    /// Asks for the vectors of the pieces of some files and keeps them.
    fn keep(
        &self,
        settings: &AiSettings,
        files: Vec<(PathBuf, Stamp, Vec<String>)>,
        cleared: u64,
        progress: &Progress,
    ) -> Result<()> {
        let inputs: Vec<String> = files
            .iter()
            .flat_map(|(path, _, pieces)| {
                let name = paths::display_name(path);
                pieces.iter().map(move |piece| format!("{name}\n{piece}"))
            })
            .collect();
        let vectors = embed_each(settings, &inputs, progress)?;
        progress.check()?;
        let mut store = lock(&self.store);
        let Some(store) = store.as_mut().filter(|_| self.cleared.load(Ordering::SeqCst) == cleared) else { return Ok(()) };
        let dims = vectors.iter().flatten().next().map_or(store.dims, Vec::len);
        if vectors.iter().flatten().any(|v| v.len() != dims) {
            return Err(Code::AiResponse.into());
        }
        if store.dims != dims && !store.docs.values().all(|d| d.snippets.is_empty()) {
            return Err(Error::new(Code::AiResponse, format!("{} numbers instead of {}", dims, store.dims)));
        }
        store.dims = dims;
        let mut vectors = vectors.into_iter();
        for (path, stamp, pieces) in files {
            // Refused pieces are left out, and not asked for again until the file changes.
            let kept = pieces.iter().zip(vectors.by_ref()).filter_map(|(piece, v)| Some((snippet(piece), v?)));
            let (snippets, vectors): (Vec<String>, Vec<Vec<f32>>) = kept.unzip();
            let vectors = vectors.concat();
            store.docs.insert(path, Doc { stamp, digest: digest(&pieces), snippets, vectors });
            progress.item_done();
        }
        Ok(())
    }

    /// Files below `within` that are about `text`, closest first. Asks the
    /// model server for the vector of `text` alone.
    pub fn find(&self, settings: &AiSettings, text: &str, within: &[PathBuf], limit: usize) -> Result<Vec<Found>> {
        check(settings)?;
        let text: String = text.trim().chars().take(MAX_QUERY).collect();
        let model = settings.embedding_model.trim();
        let selected = folders(settings);
        let scopes = if within.is_empty() {
            selected
        } else {
            selected.iter().flat_map(|folder| within.iter().filter_map(move |dir| {
                if paths::is_within(folder, dir) {
                    Some(folder.clone())
                } else {
                    paths::is_within(dir, folder).then(|| dir.clone())
                }
            })).collect()
        };
        if text.is_empty() || scopes.is_empty() || self.with_store(|s| s.model != model || s.chunks() == 0) {
            return Ok(vec![]);
        }
        let generation = self.cleared.load(Ordering::SeqCst);
        let query = embed(settings, &[text])?.pop().ok_or_else(|| Error::from(Code::AiResponse))?;
        let ranked = self.with_store(|s| if s.model == model { s.rank(&query, &scopes) } else { vec![] });
        let hits = best(ranked, limit, |path, stamp| stamp.matches(path));
        Ok(if generation == self.cleared.load(Ordering::SeqCst) { hits } else { vec![] })
    }
}

fn extension(path: &Path) -> String {
    path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default()
}

/// The files below `root` that `takes` takes, with their sizes and times, until
/// there are `max`. Goes into the folders it takes. Leaves out what the index
/// leaves out, what the settings hide, and links. Folders that could not be
/// read, as on a drive that is not connected, go to `unread`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn walk(
    root: &Path,
    exclude: &Exclude,
    shown: Shown,
    takes: &dyn Fn(&Path, &fs::Metadata) -> bool,
    max: usize,
    files: &mut Vec<(PathBuf, Stamp)>,
    unread: &mut Vec<PathBuf>,
    progress: &Progress,
) -> Result<()> {
    // A selected root may itself be inside an excluded folder or drive.
    if files.len() >= max || exclude.leaves_out(root) {
        return Ok(());
    }
    let mut queue = vec![root.to_path_buf()];
    while let Some(dir) = queue.pop() {
        progress.check()?;
        if exclude.skips(&dir) {
            continue;
        }
        let entries = match fs::read_dir(paths::io(&dir)) {
            Ok(entries) => entries,
            Err(e) => {
                // One deleted since its parent was read is gone.
                if dir == root || e.kind() != std::io::ErrorKind::NotFound {
                    unread.push(dir);
                }
                continue;
            }
        };
        for entry in entries {
            progress.check()?;
            let Ok(entry) = entry else {
                unread.push(dir.clone());
                break;
            };
            let name = entry.file_name();
            let Ok(meta) = entry.metadata() else { continue };
            if ops::is_own_temp(&name) || !shown.includes(&name, &meta) || meta.file_type().is_symlink() {
                continue;
            }
            let path = dir.join(&name);
            if !takes(&path, &meta) {
                continue;
            }
            if meta.is_dir() {
                queue.push(path);
            } else if meta.is_file() {
                let stamp = Stamp::new(&path, &meta);
                files.push((path, stamp));
                if files.len() >= max {
                    return Ok(());
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::Write;
    use std::net::TcpListener;

    #[test]
    fn markup_keeps_text_and_breaks_between_paragraphs() {
        let docx = r#"<w:body><w:p><w:r><w:t>계약서</w:t></w:r><w:r><w:t xml:space="preserve"> 초안</w:t></w:r></w:p><w:p><w:r><w:t>A &amp; B &#xD55C;&#44544;</w:t></w:r><w:br/></w:p></w:body>"#;
        assert_eq!(tidy(&markup(docx)), "계약서 초안\nA & B 한글");
        let html = "<html><head><title>Notes</title><style>p { x: 1 }</style><script>var a = '<p>';</script></head><body><p>Budget&nbsp;meeting</p><p>Q3 &unknown; plan</p></body></html>";
        assert_eq!(tidy(&markup(html)), "Notes\nBudget meeting\nQ3 &unknown; plan");
        assert_eq!(unescape("a &lt;b&gt; & c &#99999999;"), "a <b> & c &#99999999;");
    }

    #[test]
    fn text_is_cut_into_overlapping_pieces_between_words() {
        assert!(chunks("").is_empty());
        assert_eq!(chunks("짧은 글"), ["짧은 글"]);
        let words: Vec<String> = (0..600).map(|i| format!("w{i:03}")).collect();
        let text = words.join(" ");
        let pieces = chunks(&text);
        assert!(pieces.len() > 2 && pieces.len() <= MAX_CHUNKS);
        for pair in pieces.windows(2) {
            assert!(pair[0].chars().count() <= CHUNK);
            // Whole words, and the end of one piece starts the next.
            let last = pair[0].split(' ').next_back().unwrap();
            assert!(last.len() == 4 && pair[1].contains(last));
        }
        let long = "가".repeat(CHUNK * MAX_CHUNKS * 2);
        assert_eq!(chunks(&long).len(), MAX_CHUNKS);
        assert_eq!(snippet(&"a ".repeat(200)).chars().count(), SNIPPET + 1);
    }

    /// An Office, Hangul or OpenDocument file with these parts.
    pub(crate) fn office(path: &Path, parts: &[(&str, &str)]) {
        let mut zip = zip::ZipWriter::new(fs::File::create(path).unwrap());
        for (name, text) in parts {
            zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
    }

    #[test]
    fn documents_give_their_text() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let at = |name: &str| dir.join(name);
        office(&at("a.docx"), &[("word/document.xml", "<w:p><w:t>세금 신고</w:t></w:p>"), ("docProps/core.xml", "<t>no</t>")]);
        office(&at("b.pptx"), &[("ppt/slides/slide10.xml", "<a:p><a:t>ten</a:t></a:p>"), ("ppt/slides/slide2.xml", "<a:p><a:t>two</a:t></a:p>")]);
        office(&at("c.xlsx"), &[("xl/sharedStrings.xml", "<sst><si><t>budget</t></si><si><t>total</t></si></sst>")]);
        office(&at("d.hwpx"), &[("Contents/section0.xml", "<hp:p><hp:t>한글 문서</hp:t></hp:p>")]);
        fs::write(at("d.HWP"), crate::hwp::tests::hwp_of(&["한글 5.0", "문서"])).unwrap();
        fs::write(at("e.md"), "# 회의록\n\n예산   회의").unwrap();
        fs::write(at("g.bin.txt"), b"MZ\x90\0\x03\0\0\0").unwrap();
        fs::write(at("h.pdf"), "%PDF-1.7").unwrap();
        fs::write(at("i.pdf"), pdf_of(&["Tax return 2025", "second page"])).unwrap();
        assert_eq!(read(&at("a.docx")).as_deref(), Some("세금 신고"));
        assert_eq!(read(&at("b.pptx")).as_deref(), Some("two\nten"));
        assert_eq!(read(&at("c.xlsx")).as_deref(), Some("budget\ntotal"));
        assert_eq!(read(&at("d.hwpx")).as_deref(), Some("한글 문서"));
        assert_eq!(read(&at("d.HWP")).as_deref(), Some("한글 5.0\n문서"));
        assert_eq!(read(&at("e.md")).as_deref(), Some("# 회의록\n예산 회의"));
        assert_eq!(read(&at("g.bin.txt")), None);
        assert_eq!(read(&at("h.pdf")), None);
        assert_eq!(read(&at("i.pdf")).as_deref(), Some("Tax return 2025\nsecond page"));
        assert!(reads("DOCX") && reads("md") && reads("PDF") && !reads("exe"));
    }

    /// A PDF with one line of text in Helvetica on each page.
    pub(crate) fn pdf_of(pages: &[&str]) -> Vec<u8> {
        let kids: Vec<String> = (0..pages.len()).map(|i| format!("{} 0 R", 4 + 2 * i)).collect();
        let mut objects = vec![
            "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
            format!("<< /Type /Pages /Kids [{}] /Count {} >>", kids.join(" "), pages.len()),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
        ];
        for (i, text) in pages.iter().enumerate() {
            objects.push(format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents {} 0 R >>",
                5 + 2 * i
            ));
            let stream = format!("BT /F1 24 Tf 72 700 Td ({text}) Tj ET");
            objects.push(format!("<< /Length {} >>\nstream\n{stream}\nendstream", stream.len()));
        }
        pdf_with(&objects)
    }

    /// A PDF whose page draws a form that draws itself, which a reader that
    /// does not expect it follows until its stack is used up.
    pub(crate) fn pdf_that_draws_itself() -> Vec<u8> {
        let drawing = |dict: &str| format!("<< {dict} /Length 6 >>\nstream\n/F Do\n\nendstream");
        pdf_with(&[
            "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /XObject << /F 5 0 R >> >> /Contents 4 0 R >>".to_owned(),
            drawing(""),
            drawing("/Type /XObject /Subtype /Form /BBox [0 0 9 9]"),
        ])
    }

    fn pdf_with(objects: &[String]) -> Vec<u8> {
        let mut out = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::new();
        for (i, object) in objects.iter().enumerate() {
            offsets.push(out.len());
            out.extend(format!("{} 0 obj\n{object}\nendobj\n", i + 1).bytes());
        }
        let xref = out.len();
        out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).bytes());
        for offset in offsets {
            out.extend(format!("{offset:010} 00000 n \n").bytes());
        }
        out.extend(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1).bytes());
        out
    }

    #[test]
    fn lone_hangul_syllables_of_a_heading_are_joined() {
        assert_eq!(syllables("바 이 브 코 딩 이란\n세금 신고 a b c"), "바이브코딩 이란\n세금 신고 a b c");
        assert_eq!(syllables("두 개 파일"), "두 개 파일");
    }

    #[test]
    fn documents_give_all_their_text_to_compare() {
        let tmp = tempfile::tempdir().unwrap();
        let at = |name: &str| tmp.path().join(name);
        office(&at("a.docx"), &[("word/document.xml", "<w:body><w:p><w:r><w:t>첫 문단</w:t></w:r></w:p><w:p><w:r><w:t>a &amp; b</w:t><w:tab/><w:t>c</w:t></w:r></w:p></w:body>")]);
        assert_eq!(document_text(&at("a.docx")).unwrap(), "첫 문단\na & b c");
        office(&at("b.pptx"), &[("ppt/slides/slide10.xml", "<a:p><a:t>ten</a:t></a:p>"), ("ppt/slides/slide2.xml", "<a:p><a:t>two</a:t></a:p>")]);
        assert_eq!(document_text(&at("b.pptx")).unwrap(), "two\n\nten");
        office(
            &at("c.xlsx"),
            &[
                ("xl/workbook.xml", r#"<workbook><sheets><sheet name="예산 &amp; 결산" sheetId="1"/><sheet name="Notes" sheetId="2"/></sheets></workbook>"#),
                ("xl/sharedStrings.xml", "<sst><si><t>name</t></si><si><r><t>to</t></r><r><t>tal</t></r></si></sst>"),
                (
                    "xl/worksheets/sheet1.xml",
                    r#"<worksheet><cols><col min="1"/></cols><sheetData><row r="1"><c r="A1" t="s"><v>0</v></c><c r="C1" t="s"><v>1</v></c></row><row r="2"><c r="B2"><v>12.5</v></c><c r="C2"><f>SUM(B2)</f><v>12.5</v></c><c r="D2" t="inlineStr"><is><t>in &lt;line&gt;</t></is></c><c r="E2"/></row></sheetData></worksheet>"#,
                ),
                ("xl/worksheets/sheet2.xml", r#"<worksheet><sheetData><row r="1"><c r="A1" t="b"><v>1</v></c></row></sheetData></worksheet>"#),
            ],
        );
        assert_eq!(document_text(&at("c.xlsx")).unwrap(), "[예산 & 결산]\nname\t\ttotal\n\t12.5\t12.5\tin <line>\n\n[Notes]\n1");
        fs::write(at("d.docx"), "not a zip").unwrap();
        fs::write(at("e.txt"), "text").unwrap();
        assert_eq!(document_text(&at("d.docx")).unwrap_err().code, Code::Unsupported);
        assert_eq!(document_text(&at("e.txt")).unwrap_err().code, Code::Unsupported);
    }

    #[test]
    fn replies_are_checked_and_put_in_order() {
        let reply = json!({ "data": [{ "index": 1, "embedding": [0.0, 2.0] }, { "index": 0, "embedding": [3.0, 4.0] }] });
        assert_eq!(vectors(&reply, 2), Some(vec![vec![0.6, 0.8], vec![0.0, 1.0]]));
        assert_eq!(vectors(&reply, 3), None);
        assert_eq!(vectors(&json!({ "data": [{ "embedding": [1.0] }, { "embedding": [1.0, 0.0] }] }), 2), None);
        assert_eq!(vectors(&json!({ "data": [{ "embedding": [0.0, 0.0] }] }), 1), None);
        assert_eq!(vectors(&json!({ "error": "no" }), 1), None);
    }

    fn doc(vectors: &[f32], snippets: &[&str]) -> Doc {
        let stamp = Stamp { len: 1, modified: 2, ..Stamp::default() };
        Doc { stamp, digest: [0; 32], snippets: snippets.iter().map(|s| s.to_string()).collect(), vectors: vectors.to_vec() }
    }

    #[test]
    fn files_rank_by_their_closest_piece_and_survive_a_round_trip() {
        let root = std::env::temp_dir().join("semantic-rank");
        let mut store = Store { model: "e".into(), dims: 2, updated: Some(5), docs: HashMap::new() };
        store.docs.insert(root.join("tax.txt"), doc(&[0.0, 1.0, 1.0, 0.0], &["other", "세금 신고"]));
        store.docs.insert(root.join("sub").join("meeting.md"), doc(&[0.6, 0.8], &["meeting"]));
        store.docs.insert(root.join("far.txt"), doc(&[-1.0, 0.0], &["far"]));
        store.docs.insert(root.join("empty.txt"), doc(&[], &[]));
        store.docs.insert(std::env::temp_dir().join("elsewhere.txt"), doc(&[1.0, 0.0], &["out"]));
        let rank = |query: &[f32], within: &[PathBuf], limit| best(store.rank(query, within), limit, |_, _| true);
        let found = rank(&[1.0, 0.0], std::slice::from_ref(&root), 10);
        let names: Vec<_> = found.iter().map(|f| (paths::display_name(&f.path.0), f.snippet.as_str())).collect();
        assert_eq!(names, [("tax.txt".to_owned(), "세금 신고")]);
        let found = rank(&[0.8, 0.6], std::slice::from_ref(&root), 10);
        assert_eq!(found.len(), 2);
        assert!(found[0].score > found[1].score && found[0].path.0.ends_with("meeting.md"));
        assert_eq!(rank(&[1.0, 0.0], &[], 1).len(), 1);
        assert!(rank(&[1.0, 0.0, 0.0], &[], 10).is_empty());

        let back = Store::decode(&store.encode()).unwrap();
        assert_eq!(back, store);
        assert!(Store::decode(&store.encode()[..30]).is_none());
        assert!(Store::decode(b"nope").is_none());
    }

    /// A model server whose vectors count words of a small vocabulary, so
    /// that texts about the same things are close. Answers until dropped.
    fn serve() -> (String, Arc<Mutex<Vec<Value>>>) {
        const WORDS: [&str; 4] = ["tax", "budget", "trip", "contract"];
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://127.0.0.1:{}/v1", listener.local_addr().unwrap().port());
        let asked = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&asked);
        std::thread::spawn(move || {
            for socket in listener.incoming() {
                let mut socket = socket.unwrap();
                let mut data = Vec::new();
                let mut buf = [0; 65536];
                let body = loop {
                    let n = socket.read(&mut buf).unwrap();
                    data.extend_from_slice(&buf[..n]);
                    let text = String::from_utf8_lossy(&data).into_owned();
                    let Some((head, body)) = text.split_once("\r\n\r\n") else { continue };
                    let length = head.lines().find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        k.eq_ignore_ascii_case("content-length").then(|| v.trim().parse::<usize>().unwrap())
                    });
                    if n == 0 || body.len() >= length.unwrap_or(0) {
                        break body.to_owned();
                    }
                };
                let request: Value = serde_json::from_str(&body).unwrap();
                // Refused with whatever is asked for along with it.
                if request["input"].as_array().unwrap().iter().any(|i| i.as_str().unwrap().contains("REFUSED")) {
                    lock(&seen).push(request);
                    socket.write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}").unwrap();
                    continue;
                }
                let data: Vec<Value> = request["input"].as_array().unwrap().iter().enumerate().map(|(i, input)| {
                    let text = input.as_str().unwrap().to_lowercase();
                    let mut v: Vec<f32> = WORDS.iter().map(|w| text.matches(w).count() as f32).collect();
                    v.push(0.1);
                    json!({ "index": i, "embedding": v })
                }).collect();
                lock(&seen).push(request);
                let reply = json!({ "data": data }).to_string();
                let response = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}", reply.len());
                socket.write_all(response.as_bytes()).unwrap();
            }
        });
        (endpoint, asked)
    }

    fn wait(semantic: &Semantic, settings: &AiSettings) -> SemanticStatus {
        loop {
            let status = semantic.status(settings);
            if !status.running {
                return status;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn folders_are_read_once_and_searched_by_meaning() {
        let tmp = tempfile::tempdir().unwrap();
        let docs = tmp.path().join("docs");
        fs::create_dir_all(docs.join("node_modules")).unwrap();
        fs::write(docs.join("2024 return.txt"), "tax tax refund").unwrap();
        fs::write(docs.join("plan.md"), "budget for next year").unwrap();
        fs::write(docs.join("photo.jpg"), "tax").unwrap();
        fs::write(docs.join("node_modules").join("tax.txt"), "tax").unwrap();
        office(&docs.join("deal.docx"), &[("word/document.xml", "<w:p><w:t>contract draft</w:t></w:p>")]);
        let (endpoint, asked) = serve();
        let settings = AiSettings {
            enabled: true,
            endpoint,
            semantic: true,
            embedding_model: "embed".into(),
            semantic_folders: vec![PathKey(docs.clone())],
            ..AiSettings::default()
        };
        let job = || Job { settings: settings.clone(), exclude: Exclude::new(vec![], &["node_modules".into()]), shown: Shown::ALL };
        let file = tmp.path().join("data").join("semantic.bin");
        let semantic = Semantic::new(file.clone());
        semantic.update(job());
        let status = wait(&semantic, &settings);
        assert_eq!((status.files, status.chunks, status.error.is_none()), (3, 3, true));
        assert!(status.updated.is_some() && file.exists());
        let sent = lock(&asked).clone();
        assert!(sent.iter().all(|r| r["model"] == "embed"));
        assert!(sent.iter().flat_map(|r| r["input"].as_array().unwrap()).any(|i| i.as_str().unwrap().starts_with("deal.docx\n")));

        let found = semantic.find(&settings, "contracts", std::slice::from_ref(&docs), 10).unwrap();
        assert_eq!(found[0].path.0, docs.join("deal.docx"));
        assert_eq!(found[0].snippet, "contract draft");
        assert!(semantic.find(&settings, "tax", &[tmp.path().join("other")], 10).unwrap().is_empty());

        // Unchanged files are not sent again, and a renamed one keeps its vectors.
        fs::rename(docs.join("plan.md"), docs.join("budget plan.md")).unwrap();
        fs::remove_file(docs.join("2024 return.txt")).unwrap();
        let before = lock(&asked).len();
        let reopened = Semantic::new(file);
        reopened.update(job());
        let status = wait(&reopened, &settings);
        assert_eq!((status.files, lock(&asked).len()), (2, before));
        let found = reopened.find(&settings, "budget", &[], 10).unwrap();
        assert_eq!(found[0].path.0, docs.join("budget plan.md"));

        let off = AiSettings { embedding_model: " ".into(), ..settings.clone() };
        assert_eq!(reopened.find(&off, "budget", &[], 10).unwrap_err().code, Code::SemanticOff);
        reopened.clear().unwrap();
        assert_eq!(reopened.status(&settings).files, 0);
        assert!(reopened.find(&settings, "budget", &[], 10).unwrap().is_empty());
    }

    fn settings_for(endpoint: String, folders: &[&Path]) -> AiSettings {
        AiSettings {
            enabled: true,
            endpoint,
            semantic: true,
            embedding_model: "embed".into(),
            semantic_folders: folders.iter().map(|f| PathKey(f.to_path_buf())).collect(),
            ..AiSettings::default()
        }
    }

    fn job_of(settings: &AiSettings) -> Job {
        Job { settings: settings.clone(), exclude: Exclude::new(vec![], &[]), shown: Shown::ALL }
    }

    #[test]
    fn clearing_removes_interrupted_writes_and_stops_late_saves() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("semantic.bin");
        let semantic = Semantic::new(file.clone());
        let before = semantic.cleared.load(Ordering::SeqCst);
        semantic.save(before).unwrap();
        fs::write(file.with_extension("tmp"), b"unfinished").unwrap();
        semantic.clear().unwrap();
        semantic.save(before).unwrap();
        assert!(!file.exists() && !file.with_extension("tmp").exists());
    }

    #[test]
    fn older_stores_still_work_without_resending_their_text() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("document.txt");
        fs::write(&path, "tax").unwrap();
        let (endpoint, asked) = serve();
        let settings = settings_for(endpoint, &[tmp.path()]);
        let mut store = Store { model: "embed".into(), dims: 5, ..Store::default() };
        let mut old = doc(&[1.0, 0.0, 0.0, 0.0, 0.0], &["tax"]);
        old.stamp = Stamp::new(&path, &fs::metadata(&path).unwrap());
        old.stamp.revision = [0; 24];
        store.docs.insert(path.clone(), old);
        let mut bytes = store.encode();
        let start = bytes.len() - (24 + 32 + 4 + 4 + 3 + 5 * 4);
        bytes[..8].copy_from_slice(DIGEST_MAGIC);
        bytes.drain(start..start + 24);
        assert_eq!(Store::decode(&bytes).as_ref(), Some(&store));
        bytes[..8].copy_from_slice(OLD_MAGIC);
        bytes.drain(start..start + 32);
        assert_eq!(Store::decode(&bytes), Some(store));
        let file = tmp.path().join("semantic.bin");
        fs::write(&file, bytes).unwrap();
        let semantic = Semantic::new(file.clone());
        semantic.update(job_of(&settings));
        assert_eq!(wait(&semantic, &settings).files, 1);
        assert!(lock(&asked).is_empty());
        let upgraded = Store::decode(&fs::read(&file).unwrap()).unwrap();
        assert!(upgraded.docs[&path].stamp.matches(&path));
        assert_ne!(upgraded.docs[&path].digest, [0; 32]);
        assert_eq!(semantic.find(&settings, "tax", &[], 1).unwrap()[0].snippet, "tax");
        assert_eq!(lock(&asked).len(), 1);
    }

    #[test]
    fn a_document_replaced_with_the_same_length_and_time_cannot_expose_an_old_snippet() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("docs");
        fs::create_dir(&root).unwrap();
        let path = root.join("a.txt");
        fs::write(&path, "tax!").unwrap();
        let time = fs::metadata(&path).unwrap().modified().unwrap();
        let (endpoint, _) = serve();
        let settings = settings_for(endpoint, &[&root]);
        let semantic = Semantic::new(tmp.path().join("semantic.bin"));
        semantic.update(job_of(&settings));
        assert_eq!(wait(&semantic, &settings).files, 1);
        fs::rename(&path, tmp.path().join("old.txt")).unwrap();
        fs::write(&path, "trip").unwrap();
        fs::File::options().write(true).open(&path).unwrap().set_modified(time).unwrap();
        assert!(semantic.find(&settings, "tax", &[], 1).unwrap().is_empty());
        semantic.update(job_of(&settings));
        assert_eq!(wait(&semantic, &settings).files, 1);
        let found = semantic.find(&settings, "trip", &[], 1).unwrap();
        assert_eq!(found[0].snippet, "trip");
        assert!(found[0].score > 0.99);
    }

    #[test]
    fn a_deleted_top_match_does_not_hide_live_documents_before_refresh() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("a.txt"), "tax").unwrap();
        fs::write(tmp.path().join("b.txt"), "budget").unwrap();
        let (endpoint, _) = serve();
        let settings = settings_for(endpoint, &[tmp.path()]);
        let semantic = Semantic::new(tmp.path().join("semantic.bin"));
        semantic.update(job_of(&settings));
        assert_eq!(wait(&semantic, &settings).files, 2);
        fs::remove_file(tmp.path().join("a.txt")).unwrap();
        let found = semantic.find(&settings, "tax", &[], 1).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].path.0, tmp.path().join("b.txt"));
        assert_eq!(found[0].snippet, "budget");
    }

    #[test]
    fn a_different_document_with_the_same_size_and_time_is_not_a_move() {
        let tmp = tempfile::tempdir().unwrap();
        let old = tmp.path().join("old.txt");
        let new = tmp.path().join("new.txt");
        let shared = "a ".repeat(SNIPPET);
        fs::write(&old, format!("{shared}tax!")).unwrap();
        let time = fs::metadata(&old).unwrap().modified().unwrap();
        let (endpoint, _) = serve();
        let settings = settings_for(endpoint, &[tmp.path()]);
        let semantic = Semantic::new(tmp.path().join("semantic.bin"));
        semantic.update(job_of(&settings));
        assert_eq!(wait(&semantic, &settings).files, 1);
        fs::remove_file(old).unwrap();
        fs::write(&new, format!("{shared}trip")).unwrap();
        fs::File::options().write(true).open(&new).unwrap().set_modified(time).unwrap();
        semantic.update(job_of(&settings));
        assert_eq!(wait(&semantic, &settings).files, 1);
        let found = semantic.find(&settings, "trip", &[], 1).unwrap();
        assert_eq!(found[0].path.0, new);
        assert!(found[0].score > 0.99);
    }

    #[test]
    fn overlapping_folders_are_read_once_and_a_removed_folder_is_immediately_out_of_scope() {
        let tmp = tempfile::tempdir().unwrap();
        let sub = tmp.path().join("sub");
        fs::create_dir(&sub).unwrap();
        fs::write(sub.join("a.txt"), "tax").unwrap();
        let (endpoint, asked) = serve();
        let settings = settings_for(endpoint, &[&sub, tmp.path()]);
        let semantic = Semantic::new(tmp.path().join("semantic.bin"));
        semantic.update(job_of(&settings));
        assert_eq!(wait(&semantic, &settings).files, 1);
        assert_eq!(lock(&asked)[0]["input"].as_array().unwrap().len(), 1);
        let other = settings_for(settings.endpoint, &[&tmp.path().join("elsewhere")]);
        assert!(semantic.find(&other, "tax", &[tmp.path().to_path_buf()], 1).unwrap().is_empty());
    }

    #[test]
    fn a_folder_that_is_away_keeps_what_was_read() {
        let tmp = tempfile::tempdir().unwrap();
        let (here, drive, away) = (tmp.path().join("here"), tmp.path().join("drive"), tmp.path().join("away"));
        fs::create_dir_all(&here).unwrap();
        fs::create_dir_all(drive.join("sub")).unwrap();
        fs::write(here.join("a.txt"), "tax").unwrap();
        fs::write(here.join("b.txt"), "trip").unwrap();
        fs::write(drive.join("sub").join("c.txt"), "budget").unwrap();
        let (endpoint, asked) = serve();
        let settings = settings_for(endpoint, &[&here, &drive]);
        let semantic = Semantic::new(tmp.path().join("semantic.bin"));
        semantic.update(job_of(&settings));
        assert_eq!(wait(&semantic, &settings).files, 3);

        fs::rename(&drive, &away).unwrap();
        fs::remove_file(here.join("b.txt")).unwrap();
        semantic.update(job_of(&settings));
        assert_eq!(wait(&semantic, &settings).files, 2);

        // Back again, it is not read anew, and what is deleted there goes.
        fs::rename(&away, &drive).unwrap();
        let before = lock(&asked).len();
        semantic.update(job_of(&settings));
        assert_eq!((wait(&semantic, &settings).files, lock(&asked).len()), (2, before));
        fs::remove_dir_all(drive.join("sub")).unwrap();
        semantic.update(job_of(&settings));
        assert_eq!(wait(&semantic, &settings).files, 1);

        // A folder no longer chosen is forgotten.
        let fewer = settings_for(settings.endpoint.clone(), &[&drive]);
        semantic.update(job_of(&fewer));
        assert_eq!(wait(&semantic, &fewer).files, 0);
    }

    #[test]
    fn a_refused_document_does_not_stop_the_others() {
        let tmp = tempfile::tempdir().unwrap();
        let docs = tmp.path().join("docs");
        fs::create_dir_all(&docs).unwrap();
        for i in 0..40 {
            fs::write(docs.join(format!("{i:02}.txt")), if i == 7 { "REFUSED" } else { "tax" }).unwrap();
        }
        let (endpoint, asked) = serve();
        let settings = settings_for(endpoint, &[&docs]);
        let semantic = Semantic::new(tmp.path().join("semantic.bin"));
        semantic.update(job_of(&settings));
        let status = wait(&semantic, &settings);
        assert_eq!((status.files, status.error.is_none(), status.updated.is_some()), (39, true, true));
        let before = lock(&asked).len();
        semantic.update(job_of(&settings));
        assert_eq!((wait(&semantic, &settings).files, lock(&asked).len()), (39, before));
    }

    #[test]
    fn a_server_that_refuses_everything_leaves_no_document_out() {
        let tmp = tempfile::tempdir().unwrap();
        let docs = tmp.path().join("docs");
        fs::create_dir_all(&docs).unwrap();
        fs::write(docs.join("a.txt"), "tax").unwrap();
        fs::write(docs.join("b.txt"), "trip").unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://127.0.0.1:{}/v1", listener.local_addr().unwrap().port());
        std::thread::spawn(move || {
            for socket in listener.incoming() {
                let mut socket = socket.unwrap();
                let mut data = Vec::new();
                let mut buf = [0; 65536];
                // The request ends with its JSON body.
                while !data.ends_with(b"}") {
                    let n = socket.read(&mut buf).unwrap();
                    data.extend_from_slice(&buf[..n]);
                }
                socket.write_all(b"HTTP/1.1 500 Error\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}").unwrap();
            }
        });
        let settings = settings_for(endpoint, &[&docs]);
        let semantic = Semantic::new(tmp.path().join("semantic.bin"));
        semantic.update(job_of(&settings));
        let status = wait(&semantic, &settings);
        assert_eq!(status.error.unwrap().code, Code::AiConnection);
        assert!(status.updated.is_none() && semantic.with_store(|s| s.docs.is_empty()));
    }

    #[test]
    fn a_sheet_with_impossible_places_stays_small() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("a.xlsx");
        let sheet = |rows: &str| office(&path, &[("xl/worksheets/sheet1.xml", rows)]);
        sheet(r#"<row><c r="ZZZZZZZ1"><v>1</v></c><c r="ZZZZZZZZZZZZZZZZZZZZZZZZ1"><v>2</v></c><c r="D1"><v>3</v></c></row>"#);
        assert_eq!(document_text(&path).unwrap(), "[sheet1]\n1\t2\t\t3");
        sheet(&r#"<row><c r="XFD1"><v>1</v></c></row>"#.repeat(2000));
        assert_eq!(document_text(&path).unwrap_err().code, Code::TooLarge);
    }
}
