//! Looking into a ZIP, 7z or RAR file without extracting it, and extracting
//! only some of its entries. Entry names are never used as paths before they are checked.

use super::formats::{self, Raw, Sink};
use crate::ops::{self, Report};
use crate::progress::Progress;
use crate::{paths, Code, Error, PathKey, Result};
use encoding_rs::EUC_KR;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::hash::{BuildHasher, RandomState};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Entries shown at most. The totals still count all of them.
pub const MAX_LISTED: usize = 20_000;
/// Uncompressed bytes that one extraction may write.
const MAX_TOTAL: u64 = 64 << 30;
/// Private folders that dragged and copied entries are extracted to.
const STAGE_PREFIX: &str = "folderai-archive-";

/// Why an entry can't be extracted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Problem {
    /// The name would lead out of the folder, or can't be used on Windows.
    Name,
    Link,
    /// Compressed in a way that can't be read here.
    Method,
    /// It would unpack to far more than it takes up.
    Bomb,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    /// Parts joined by `/`, or the name as it is if it has a `problem`.
    pub path: String,
    pub dir: bool,
    pub size: u64,
    pub packed: u64,
    pub modified: Option<i64>,
    pub encrypted: bool,
    pub problem: Option<Problem>,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Contents {
    pub entries: Vec<Entry>,
    /// Only the first `MAX_LISTED` entries are listed.
    pub truncated: bool,
    pub files: usize,
    /// Including those only implied by the paths of others.
    pub folders: usize,
    pub size: u64,
    pub packed: u64,
    pub encrypted: usize,
    pub problems: usize,
}

/// UTF-8, or else CP949 as Korean Windows writes it, or else CP437 as the ZIP
/// format has it.
pub(crate) fn decode_name(raw: &[u8]) -> String {
    if let Ok(name) = std::str::from_utf8(raw) {
        return name.to_owned();
    }
    let hangul = |c: char| matches!(c, '\u{ac00}'..='\u{d7a3}' | '\u{3131}'..='\u{318e}');
    match EUC_KR.decode_without_bom_handling_and_without_replacement(raw) {
        Some(name) if name.chars().any(hangul) => name.into_owned(),
        _ => raw.iter().map(|&b| if b < 0x80 { char::from(b) } else { CP437[usize::from(b - 0x80)] }).collect(),
    }
}

const CP437: [char; 128] = [
    'Ç', 'ü', 'é', 'â', 'ä', 'à', 'å', 'ç', 'ê', 'ë', 'è', 'ï', 'î', 'ì', 'Ä', 'Å', 'É', 'æ', 'Æ', 'ô', 'ö', 'ò', 'û', 'ù',
    'ÿ', 'Ö', 'Ü', '¢', '£', '¥', '₧', 'ƒ', 'á', 'í', 'ó', 'ú', 'ñ', 'Ñ', 'ª', 'º', '¿', '⌐', '¬', '½', '¼', '¡', '«', '»',
    '░', '▒', '▓', '│', '┤', '╡', '╢', '╖', '╕', '╣', '║', '╗', '╝', '╜', '╛', '┐', '└', '┴', '┬', '├', '─', '┼', '╞', '╟',
    '╚', '╔', '╩', '╦', '╠', '═', '╬', '╧', '╨', '╤', '╥', '╙', '╘', '╒', '╓', '╫', '╪', '┘', '┌', '█', '▄', '▌', '▐', '▀',
    'α', 'ß', 'Γ', 'π', 'Σ', 'σ', 'µ', 'τ', 'Φ', 'Θ', 'Ω', 'δ', '∞', 'φ', 'ε', '∩', '≡', '±', '≥', '≤', '⌠', '⌡', '÷', '≈',
    '°', '∙', '·', '√', 'ⁿ', '²', '■', '\u{a0}',
];

/// The parts of a name, if none of them climbs out or can't be used.
pub(crate) fn safe_parts(name: &str) -> Option<Vec<&str>> {
    let mut parts = Vec::new();
    for part in name.split(['/', '\\']) {
        match part {
            "" | "." => continue,
            ".." => return None,
            _ => paths::validate_name(part).ok()?,
        }
        parts.push(part);
    }
    (!parts.is_empty()).then_some(parts)
}

/// Reads only the archive's directory, never the contents of its entries.
pub fn list(archive: &Path) -> Result<Contents> {
    let (_, raws) = formats::entries(archive)?;
    let mut contents = Contents::default();
    let mut folders = HashSet::new();
    for raw in raws {
        let parts = safe_parts(&raw.name);
        let dir = raw.dir;
        let problem = if parts.is_none() {
            Some(Problem::Name)
        } else if raw.link {
            Some(Problem::Link)
        } else if raw.method {
            Some(Problem::Method)
        } else {
            raw.bomb.then_some(Problem::Bomb)
        };
        if let Some(parts) = &parts {
            let ancestors = if dir { parts.len() } else { parts.len() - 1 };
            for n in 1..=ancestors {
                folders.insert(parts[..n].join("/"));
            }
        }
        if !dir {
            contents.files += 1;
            contents.size += raw.size;
            contents.packed += raw.packed;
        }
        contents.encrypted += usize::from(raw.encrypted);
        contents.problems += usize::from(problem.is_some());
        if contents.entries.len() == MAX_LISTED {
            contents.truncated = true;
            continue;
        }
        contents.entries.push(Entry {
            path: parts.map_or_else(|| raw.name.clone(), |p| p.join("/")),
            dir,
            size: raw.size,
            packed: raw.packed,
            modified: raw.modified,
            encrypted: raw.encrypted,
            problem,
        });
    }
    contents.folders = folders.len();
    Ok(contents)
}

struct Work {
    index: usize,
    pick: usize,
    rest: Vec<String>,
    dir: bool,
    size: u64,
}

/// Extracts what is at each of `picks`, paths as `list` gives them, into
/// `dest`. A picked folder comes with all that is in it. Each pick gets the
/// last part of its path as its name, or a numbered one if that is taken.
pub fn extract_entries(archive: &Path, picks: &[String], dest: &Path, progress: &Progress) -> Result<Report> {
    let (format, raws) = formats::entries(archive)?;
    let picks = picks
        .iter()
        .map(|p| safe_parts(p).ok_or_else(|| Error::new(Code::InvalidName, p.clone())))
        .collect::<Result<Vec<_>>>()?;
    // By their first part, so that extracting all of a large archive stays quick.
    let mut by_first: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, pick) in picks.iter().enumerate() {
        by_first.entry(pick[0]).or_default().push(i);
    }
    let mut work = Vec::new();
    let mut folder = vec![false; picks.len()];
    for (index, raw) in raws.iter().enumerate() {
        let Some(parts) = safe_parts(&raw.name) else { continue };
        let candidates = by_first.get(parts[0]).map_or(&[][..], Vec::as_slice);
        let found = candidates.iter().copied().find(|&i| {
            let p = &picks[i];
            parts.len() >= p.len() && parts[..p.len()] == p[..]
        });
        let Some(pick) = found else { continue };
        let rest: Vec<String> = parts[picks[pick].len()..].iter().map(|s| (*s).to_owned()).collect();
        folder[pick] |= raw.dir || !rest.is_empty();
        work.push(Work { index, pick, rest, dir: raw.dir, size: raw.size });
    }
    let total = work.iter().map(|w| w.size).sum::<u64>();
    if total > MAX_TOTAL {
        return Err(Error::new(Code::TooLarge, archive.display().to_string()));
    }
    progress.start(work.len());
    progress.expect(total);

    // Where each entry goes. Folders and entries that can't be read are
    // done here; the rest come in the order the archive has them.
    let mut report = Report::default();
    let mut targets: Vec<Option<PathBuf>> = vec![None; picks.len()];
    let mut places: HashMap<usize, PathBuf> = HashMap::new();
    let mut wanted = Vec::new();
    for w in &work {
        let target = match &targets[w.pick] {
            Some(target) => target.clone(),
            None => {
                let name = picks[w.pick].last().ok_or(Code::InvalidName)?;
                let target = dest.join(name);
                let taken = fs::symlink_metadata(paths::io(&target)).is_ok();
                let target = if taken { ops::free_name(&target)? } else { target };
                if folder[w.pick] {
                    fs::create_dir(paths::io(&target))?;
                }
                report.created.push(PathKey(target.clone()));
                targets[w.pick] = Some(target.clone());
                target
            }
        };
        let path = w.rest.iter().fold(target, |path, part| path.join(part));
        let raw = &raws[w.index];
        let refused = if raw.link {
            Some(Code::LinkUnsupported)
        } else if w.dir {
            None
        } else if raw.encrypted {
            Some(Code::Encrypted)
        } else if raw.method {
            Some(Code::Unsupported)
        } else if raw.bomb {
            Some(Code::TooLarge)
        } else {
            None
        };
        match refused {
            Some(code) => {
                report.fail(&path, Error::new(code, path.display().to_string()));
                progress.item_done();
            }
            None if w.dir => {
                match fs::create_dir_all(paths::io(&path)) {
                    Ok(()) => report.done += 1,
                    Err(e) => report.fail(&path, e.into()),
                }
                progress.item_done();
            }
            None => {
                places.insert(w.index, path);
                wanted.push(w.index);
            }
        }
    }
    wanted.sort_unstable();
    let mut writer = Writer { places: &places, progress, report: &mut report, out: None };
    formats::read(archive, format, &raws, &wanted, &mut writer)?;
    report.cancelled |= progress.is_cancelled();
    Ok(report)
}

/// Writes each entry to its place, as a new file that replaces nothing.
struct Writer<'a> {
    places: &'a HashMap<usize, PathBuf>,
    progress: &'a Progress,
    report: &'a mut Report,
    /// The file being written, what it may still take, and when it was
    /// last changed.
    out: Option<(File, u64, Option<i64>)>,
}

impl Sink for Writer<'_> {
    fn begin(&mut self, index: usize, raw: &Raw) -> Result<()> {
        let path = &self.places[&index];
        self.progress.working_on(path);
        let created = path
            .parent()
            .map_or(Ok(()), |dir| fs::create_dir_all(paths::io(dir)))
            .and_then(|()| fs::OpenOptions::new().write(true).create_new(true).open(paths::io(path)));
        match created {
            Ok(file) => self.out = Some((file, raw.size, raw.modified)),
            Err(e) => {
                self.out = None;
                self.report.fail(path, e.into());
            }
        }
        Ok(())
    }

    fn data(&mut self, bytes: &[u8]) -> Result<()> {
        self.progress.check()?;
        let Some((file, left, _)) = &mut self.out else { return Ok(()) };
        // An entry that turns out larger than it said it was is not written on.
        *left = left.checked_sub(bytes.len() as u64).ok_or_else(|| Error::new(Code::TooLarge, String::new()))?;
        file.write_all(bytes)?;
        self.progress.copied(bytes.len() as u64);
        Ok(())
    }

    fn end(&mut self, index: usize, failure: Option<Error>) {
        let path = &self.places[&index];
        let Some((mut file, _, modified)) = self.out.take() else {
            self.progress.item_done();
            return;
        };
        let failure = failure.or_else(|| file.flush().err().map(Error::from));
        match failure {
            None => {
                if let Some(time) = modified.and_then(system_time) {
                    let _ = file.set_modified(time);
                }
                self.report.done += 1;
            }
            Some(e) => {
                drop(file);
                let _ = fs::remove_file(paths::io(path));
                if e.code == Code::Cancelled {
                    self.report.cancelled = true;
                } else {
                    self.report.fail(path, e);
                }
            }
        }
        self.progress.item_done();
    }

    fn stopped(&self) -> bool {
        self.progress.is_cancelled()
    }
}

/// None for times before 1970 or past what the system can hold.
fn system_time(ms: i64) -> Option<SystemTime> {
    UNIX_EPOCH.checked_add(Duration::from_millis(u64::try_from(ms).ok()?))
}

/// Extracts the picks into a new private folder, to hand them on like any
/// other files. `sweep` deletes the folder the next time the app starts.
pub fn stage(archive: &Path, picks: &[String], progress: &Progress) -> Result<Report> {
    let random = || RandomState::new().hash_one(archive);
    let dir = std::env::temp_dir().join(format!("{STAGE_PREFIX}{:016x}{:016x}", random(), random()));
    fs::create_dir(paths::io(&dir))?;
    let report = extract_entries(archive, picks, &dir, progress);
    if report.as_ref().map_or(true, |r| r.created.is_empty()) {
        let _ = fs::remove_dir_all(paths::io(&dir));
    }
    report
}

/// Deletes what earlier runs extracted to hand on.
pub fn sweep(temp: &Path) {
    let Ok(entries) = fs::read_dir(paths::io(temp)) else { return };
    for entry in entries.flatten() {
        let ours = entry.file_name().to_str().is_some_and(|n| n.starts_with(STAGE_PREFIX));
        if ours && entry.file_type().is_ok_and(|t| t.is_dir()) {
            // This does not follow links.
            let _ = fs::remove_dir_all(paths::io(&entry.path()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform;
    use std::io;
    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, DateTime, ZipWriter};

    /// Entries with stand-in names, which are then replaced byte for byte, so
    /// that names can be in any encoding and as unsafe as wanted.
    fn make_zip(path: &Path, entries: &[(&[u8], &[u8])]) {
        let mut zip = ZipWriter::new(io::Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Deflated)
            .last_modified_time(DateTime::from_date_and_time(2024, 5, 6, 7, 8, 10).unwrap());
        let stand_in = |i: usize, name: &[u8]| match name.strip_suffix(b"/") {
            Some(dir) => format!("{i:q>0$}/", dir.len()),
            None => format!("{i:q>0$}", name.len()),
        };
        for (i, (name, data)) in entries.iter().enumerate() {
            let fake = stand_in(i + 1, name);
            if let Some(dir) = fake.strip_suffix('/') {
                zip.add_directory(dir, options).unwrap();
            } else {
                zip.start_file(&fake, options).unwrap();
                zip.write_all(data).unwrap();
            }
        }
        let mut bytes = zip.finish().unwrap().into_inner();
        for (i, (name, _)) in entries.iter().enumerate() {
            let fake = stand_in(i + 1, name);
            let mut at = 0;
            while let Some(found) = bytes[at..].windows(name.len()).position(|w| w == fake.as_bytes()) {
                bytes[at + found..at + found + name.len()].copy_from_slice(name);
                at += found + name.len();
            }
        }
        fs::write(path, bytes).unwrap();
    }

    #[test]
    fn names_are_decoded() {
        assert_eq!(decode_name("자료/a.txt".as_bytes()), "자료/a.txt");
        // "한글.txt" as Korean Windows writes it.
        assert_eq!(decode_name(b"\xc7\xd1\xb1\xdb.txt"), "한글.txt");
        assert_eq!(decode_name(b"caf\x82.txt"), "café.txt");
    }

    #[test]
    fn listing_shows_entries_without_extracting() {
        let dir = tempfile::tempdir().unwrap();
        let zip = dir.path().join("a.zip");
        make_zip(
            &zip,
            &[
                (b"docs/", b""),
                (b"docs/\xc7\xd1\xb1\xdb.txt", b"hello hello hello"),
                (b"docs/deep/b.txt", b"b"),
                (b"../evil.txt", b"x"),
                (b"top.txt", b"t"),
            ],
        );
        let contents = list(&zip).unwrap();
        let paths: Vec<_> = contents.entries.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(paths, ["docs", "docs/한글.txt", "docs/deep/b.txt", "../evil.txt", "top.txt"]);
        assert_eq!(contents.files, 4);
        assert_eq!(contents.folders, 2);
        assert_eq!(contents.problems, 1);
        assert_eq!(contents.entries[3].problem, Some(Problem::Name));
        assert!(contents.entries[0].dir);
        assert_eq!(contents.entries[1].size, 17);
        assert!(!contents.truncated);
        let modified = contents.entries[1].modified.unwrap();
        if let Some(clock) = platform::local_clock(modified) {
            assert_eq!(clock, [2024, 5, 6, 7, 8, 10]);
        }
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn only_the_picked_entries_are_extracted() {
        let dir = tempfile::tempdir().unwrap();
        let zip = dir.path().join("a.zip");
        make_zip(
            &zip,
            &[
                (b"docs/\xc7\xd1\xb1\xdb.txt", b"korean"),
                (b"docs/deep/b.txt", b"b"),
                (b"other/c.txt", b"c"),
                (b"top.txt", b"t"),
                (b"docs/../../escape.txt", b"x"),
            ],
        );
        let out = dir.path().join("out");
        fs::create_dir(&out).unwrap();
        fs::write(out.join("top.txt"), "taken").unwrap();
        let picks = ["docs".to_owned(), "top.txt".to_owned()];
        let report = extract_entries(&zip, &picks, &out, &Progress::default()).unwrap();
        assert!(report.failures.is_empty(), "{:?}", report.failures);
        assert_eq!(report.created, [PathKey(out.join("docs")), PathKey(out.join("top (2).txt"))]);
        assert_eq!(fs::read_to_string(out.join("docs/한글.txt")).unwrap(), "korean");
        assert_eq!(fs::read_to_string(out.join("docs/deep/b.txt")).unwrap(), "b");
        assert_eq!(fs::read_to_string(out.join("top (2).txt")).unwrap(), "t");
        assert_eq!(fs::read_to_string(out.join("top.txt")).unwrap(), "taken");
        assert!(!out.join("other").exists());
        assert!(!dir.path().join("escape.txt").exists());

        // A file deep inside, picked alone, comes out on its own.
        let report = extract_entries(&zip, &["docs/deep/b.txt".to_owned()], &out, &Progress::default()).unwrap();
        assert_eq!(report.created, [PathKey(out.join("b.txt"))]);
    }

    #[test]
    fn unsafe_picks_and_encrypted_entries_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let zip = dir.path().join("a.zip");
        make_zip(&zip, &[(b"secret.txt", b"s"), (b"plain.txt", b"p")]);
        // Marks the first entry as encrypted in both of its headers.
        let mut bytes = fs::read(&zip).unwrap();
        bytes[6] |= 1;
        let central = bytes.windows(4).position(|w| w == b"PK\x01\x02").unwrap();
        bytes[central + 8] |= 1;
        fs::write(&zip, bytes).unwrap();

        assert!(list(&zip).unwrap().entries[0].encrypted);
        let out = dir.path().join("out");
        fs::create_dir(&out).unwrap();
        let drive = if cfg!(windows) { "C:/x" } else { "../../x" };
        for bad in ["../x", "a/../../x", drive, ""] {
            let picked = extract_entries(&zip, &[bad.to_owned()], &out, &Progress::default());
            assert_eq!(picked.unwrap_err().code, Code::InvalidName, "{bad}");
        }
        let picks = ["secret.txt".to_owned(), "plain.txt".to_owned()];
        let report = extract_entries(&zip, &picks, &out, &Progress::default()).unwrap();
        assert_eq!(report.failures.len(), 1);
        assert_eq!(report.failures[0].error.code, Code::Encrypted);
        assert!(!out.join("secret.txt").exists());
        assert_eq!(fs::read_to_string(out.join("plain.txt")).unwrap(), "p");
    }

    #[test]
    fn a_cancelled_extraction_stops() {
        let dir = tempfile::tempdir().unwrap();
        let zip = dir.path().join("a.zip");
        make_zip(&zip, &[(b"a.txt", b"a"), (b"b.txt", b"b")]);
        let progress = Progress::default();
        progress.cancel();
        let report = extract_entries(&zip, &["a.txt".to_owned()], dir.path(), &progress).unwrap();
        assert!(report.cancelled);
        assert!(!dir.path().join("a.txt").exists());
    }

    #[test]
    fn staged_entries_are_swept() {
        let dir = tempfile::tempdir().unwrap();
        let zip = dir.path().join("a.zip");
        make_zip(&zip, &[(b"a.txt", b"a")]);
        let report = stage(&zip, &["a.txt".to_owned()], &Progress::default()).unwrap();
        let staged = &report.created[0].0;
        assert_eq!(fs::read_to_string(staged).unwrap(), "a");
        let folder = staged.parent().unwrap();
        assert!(folder.file_name().unwrap().to_str().unwrap().starts_with(STAGE_PREFIX));
        sweep(folder.parent().unwrap());
        assert!(!folder.exists());
    }

    #[test]
    fn times_out_of_range_are_left_out() {
        assert_eq!(system_time(1_000), UNIX_EPOCH.checked_add(Duration::from_secs(1)));
        assert_eq!(system_time(-1), None);
        assert!(cfg!(not(windows)) || system_time(i64::MAX).is_none());
    }

    #[test]
    fn bombs_are_told_apart() {
        assert!(!formats::is_bomb(1 << 30, 10 << 20));
        assert!(formats::is_bomb(1 << 30, 1 << 10));
        assert!(!formats::is_bomb(1 << 20, 1));
    }
}
