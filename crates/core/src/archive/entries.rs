//! Looking into a ZIP file without extracting it, and extracting only some of
//! its entries. Entry names are never used as paths before they are checked.

use super::zip_error;
use crate::ops::{self, Report};
use crate::progress::Progress;
use crate::{paths, platform, Code, Error, PathKey, Result};
use encoding_rs::EUC_KR;
use serde::Serialize;
use std::collections::HashSet;
use std::fs::{self, File};
use std::hash::{BuildHasher, RandomState};
use std::io::{self, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};
use zip::{DateTime, ZipArchive, SUPPORTED_COMPRESSION_METHODS};

/// Entries shown at most. The totals still count all of them.
pub const MAX_LISTED: usize = 20_000;
/// Uncompressed bytes that one extraction may write.
const MAX_TOTAL: u64 = 64 << 30;
/// Larger entries that shrank more than this are taken for ZIP bombs.
const BOMB_SIZE: u64 = 256 << 20;
const BOMB_RATIO: u64 = 1_000;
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

fn is_bomb(size: u64, packed: u64) -> bool {
    size > BOMB_SIZE && size / packed.max(1) > BOMB_RATIO
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

fn clock_ms([y, mo, d, h, mi, s]: [i64; 6]) -> i64 {
    ((days_from_civil(y, mo, d) * 24 + h) * 60 + mi) * 60_000 + s * 1000
}

/// ZIP keeps the local time of the computer that made it, which is taken to
/// be in the same time zone as this one.
fn zip_ms(t: DateTime) -> i64 {
    let fields = [t.year(), t.month().into(), t.day().into(), t.hour().into(), t.minute().into(), t.second().into()];
    let naive = clock_ms(fields.map(i64::from));
    match platform::local_clock(naive) {
        Some(local) => naive - (clock_ms(local.map(i64::from)) - naive),
        None => naive,
    }
}

fn open(archive: &Path) -> Result<ZipArchive<BufReader<File>>> {
    let meta = fs::metadata(paths::io(archive))?;
    if !platform::is_present(&meta) {
        return Err(Error::new(Code::Offline, archive.display().to_string()));
    }
    let file = platform::open_present(archive)?;
    ZipArchive::new(BufReader::new(file)).map_err(|e| zip_error(archive, e))
}

/// Reads only the archive's directory, never the contents of its entries.
pub fn list(archive: &Path) -> Result<Contents> {
    let zip = open(archive)?;
    let mut contents = Contents::default();
    let mut folders = HashSet::new();
    for i in 0..zip.len() {
        let entry = zip.by_index_data(i).map_err(|e| zip_error(archive, e))?;
        let name = decode_name(entry.name_raw());
        let parts = safe_parts(&name);
        let dir = entry.is_dir();
        let (size, packed) = if dir { (0, 0) } else { (entry.size(), entry.compressed_size()) };
        let problem = if parts.is_none() {
            Some(Problem::Name)
        } else if entry.is_symlink() {
            Some(Problem::Link)
        } else if !dir && !SUPPORTED_COMPRESSION_METHODS.contains(&entry.compression()) {
            Some(Problem::Method)
        } else {
            (!dir && is_bomb(size, packed)).then_some(Problem::Bomb)
        };
        if let Some(parts) = &parts {
            let ancestors = if dir { parts.len() } else { parts.len() - 1 };
            for n in 1..=ancestors {
                folders.insert(parts[..n].join("/"));
            }
        }
        if !dir {
            contents.files += 1;
            contents.size += size;
            contents.packed += packed;
        }
        contents.encrypted += usize::from(entry.encrypted());
        contents.problems += usize::from(problem.is_some());
        if contents.entries.len() == MAX_LISTED {
            contents.truncated = true;
            continue;
        }
        contents.entries.push(Entry {
            path: parts.map_or_else(|| name.clone(), |p| p.join("/")),
            dir,
            size,
            packed,
            modified: entry.last_modified().map(zip_ms),
            encrypted: entry.encrypted(),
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
    let mut zip = open(archive)?;
    let picks = picks
        .iter()
        .map(|p| safe_parts(p).ok_or_else(|| Error::new(Code::InvalidName, p.clone())))
        .collect::<Result<Vec<_>>>()?;
    let mut work = Vec::new();
    let mut folder = vec![false; picks.len()];
    for index in 0..zip.len() {
        let entry = zip.by_index_data(index).map_err(|e| zip_error(archive, e))?;
        let name = decode_name(entry.name_raw());
        let Some(parts) = safe_parts(&name) else { continue };
        let found = picks.iter().position(|p| parts.len() >= p.len() && parts[..p.len()] == p[..]);
        let Some(pick) = found else { continue };
        let rest: Vec<String> = parts[picks[pick].len()..].iter().map(|s| (*s).to_owned()).collect();
        let dir = entry.is_dir();
        folder[pick] |= dir || !rest.is_empty();
        work.push(Work { index, pick, rest, dir, size: if dir { 0 } else { entry.size() } });
    }
    let total = work.iter().map(|w| w.size).sum::<u64>();
    if total > MAX_TOTAL {
        return Err(Error::new(Code::TooLarge, archive.display().to_string()));
    }
    progress.start(work.len());
    progress.expect(total);

    let mut report = Report::default();
    let mut targets: Vec<Option<PathBuf>> = vec![None; picks.len()];
    for w in &work {
        if progress.is_cancelled() {
            report.cancelled = true;
            break;
        }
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
        progress.working_on(&path);
        match extract_one(&mut zip, w, &path, progress) {
            Ok(()) => report.done += 1,
            Err(e) if e.code == Code::Cancelled => {
                report.cancelled = true;
                break;
            }
            Err(e) => report.fail(&path, e),
        }
        progress.item_done();
    }
    Ok(report)
}

fn extract_one(zip: &mut ZipArchive<BufReader<File>>, w: &Work, path: &Path, progress: &Progress) -> Result<()> {
    let shown = || path.display().to_string();
    let data = zip.by_index_data(w.index).map_err(|e| zip_error(path, e))?;
    if data.is_symlink() {
        return Err(Error::new(Code::LinkUnsupported, shown()));
    }
    if w.dir {
        return Ok(fs::create_dir_all(paths::io(path))?);
    }
    if data.encrypted() {
        return Err(Error::new(Code::Encrypted, shown()));
    }
    if !SUPPORTED_COMPRESSION_METHODS.contains(&data.compression()) {
        return Err(Error::new(Code::Unsupported, shown()));
    }
    if is_bomb(data.size(), data.compressed_size()) {
        return Err(Error::new(Code::TooLarge, shown()));
    }
    let modified = data.last_modified().map(zip_ms);
    let size = data.size();
    if let Some(dir) = path.parent() {
        fs::create_dir_all(paths::io(dir))?;
    }
    let mut entry = zip.by_index(w.index).map_err(|e| zip_error(path, e))?;
    let mut out = fs::OpenOptions::new().write(true).create_new(true).open(paths::io(path))?;
    let written = copy_at_most(&mut entry, &mut out, size, progress);
    if let Err(e) = written {
        drop(out);
        let _ = fs::remove_file(paths::io(path));
        return Err(e);
    }
    if let Some(ms) = modified.and_then(|ms| u64::try_from(ms).ok()) {
        let _ = out.set_modified(UNIX_EPOCH + Duration::from_millis(ms));
    }
    Ok(())
}

/// An entry that turns out larger than it said it was is not written on.
fn copy_at_most(from: &mut impl Read, to: &mut File, size: u64, progress: &Progress) -> Result<()> {
    let mut buffer = vec![0; 256 * 1024];
    let mut written = 0u64;
    loop {
        progress.check()?;
        let n = match from.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into()),
        };
        written += n as u64;
        if written > size {
            return Err(Error::new(Code::TooLarge, String::new()));
        }
        to.write_all(&buffer[..n])?;
        progress.copied(n as u64);
    }
    Ok(to.flush()?)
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
    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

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
        for bad in ["../x", "a/../../x", "C:/x", ""] {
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
    fn bombs_are_told_apart() {
        assert!(!is_bomb(1 << 30, 10 << 20));
        assert!(is_bomb(1 << 30, 1 << 10));
        assert!(!is_bomb(1 << 20, 1));
    }
}
