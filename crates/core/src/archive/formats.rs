//! The archive formats that can be looked into: ZIP, 7z and RAR. Each gives
//! its entries the same way, and the data of the entries asked for in the
//! order they are in the archive, so that solid 7z and RAR archives are
//! decoded once from the start.

use super::entries::decode_name;
use super::zip_error;
use crate::{paths, platform, Code, Error, Result};
use std::fs::{self, File};
use std::io::{BufReader, Read};
use std::path::Path;
use zip::{DateTime, ZipArchive, SUPPORTED_COMPRESSION_METHODS};

/// Larger entries that shrank more than this are taken for ZIP bombs.
const BOMB_SIZE: u64 = 256 << 20;
const BOMB_RATIO: u64 = 1_000;
const CHUNK: usize = 256 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Zip,
    SevenZip,
    Rar,
}

impl Format {
    /// By the file's extension. Only the first part of a multi-volume RAR
    /// archive can be opened, and only with the others next to it.
    pub fn of(path: &Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        match ext.as_str() {
            "zip" => Some(Self::Zip),
            "7z" => Some(Self::SevenZip),
            "rar" => Some(Self::Rar),
            _ => None,
        }
    }
}

/// One entry, as any format tells it.
#[derive(Clone, Debug, Default)]
pub(crate) struct Raw {
    pub name: String,
    pub dir: bool,
    pub size: u64,
    pub packed: u64,
    pub modified: Option<i64>,
    pub encrypted: bool,
    pub link: bool,
    /// Compressed in a way that can't be read here.
    pub method: bool,
    /// It would unpack to far more than it takes up.
    pub bomb: bool,
}

pub(crate) fn is_bomb(size: u64, packed: u64) -> bool {
    size > BOMB_SIZE && size / packed.max(1) > BOMB_RATIO
}

/// What is done with the data of each entry asked for. `end` is called for
/// every `begin` that succeeded, with whether all the data came.
pub(crate) trait Sink {
    fn begin(&mut self, index: usize, raw: &Raw) -> Result<()>;
    fn data(&mut self, bytes: &[u8]) -> Result<()>;
    fn end(&mut self, index: usize, failure: Option<Error>);
    /// Ends the whole run, leaving out the entries not reached yet.
    fn stopped(&self) -> bool;
}

fn opened(archive: &Path) -> Result<File> {
    let meta = fs::metadata(paths::io(archive))?;
    if !platform::is_present(&meta) {
        return Err(Error::new(Code::Offline, archive.display().to_string()));
    }
    Ok(platform::open_present(archive)?)
}

pub(crate) fn entries(archive: &Path) -> Result<(Format, Vec<Raw>)> {
    let format = Format::of(archive).unwrap_or(Format::Zip);
    let raws = match format {
        Format::Zip => zip_entries(archive)?,
        Format::SevenZip => seven::entries(archive)?,
        Format::Rar => rar::entries(archive)?,
    };
    Ok((format, raws))
}

/// Gives `sink` the data of the entries at `wanted`, sorted, which are files
/// with none of the problems that `Raw` tells, in the order they are in.
pub(crate) fn read(archive: &Path, format: Format, raws: &[Raw], wanted: &[usize], sink: &mut dyn Sink) -> Result<()> {
    match format {
        Format::Zip => zip_read(archive, raws, wanted, sink),
        Format::SevenZip => seven::read(archive, raws, wanted, sink),
        Format::Rar => rar::read(archive, raws, wanted, sink),
    }
}

/// Pushes what `from` gives, a chunk at a time.
fn pump(from: &mut dyn Read, sink: &mut dyn Sink) -> Result<()> {
    let mut buffer = vec![0; CHUNK];
    loop {
        let n = match from.read(&mut buffer) {
            Ok(0) => return Ok(()),
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into()),
        };
        sink.data(&buffer[..n])?;
    }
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

/// A local time as ZIP and old RAR archives keep it, taken to be in the same
/// time zone as this computer.
pub(crate) fn local_ms(fields: [i64; 6]) -> i64 {
    let naive = clock_ms(fields);
    match platform::local_clock(naive) {
        Some(local) => naive - (clock_ms(local.map(i64::from)) - naive),
        None => naive,
    }
}

/// Windows counts in 100 ns from 1601.
fn filetime_ms(ticks: u64) -> Option<i64> {
    (ticks > 0).then(|| (ticks / 10_000) as i64 - 11_644_473_600_000)
}

fn zip_ms(t: DateTime) -> i64 {
    let fields = [t.year(), t.month().into(), t.day().into(), t.hour().into(), t.minute().into(), t.second().into()];
    local_ms(fields.map(i64::from))
}

fn zip_open(archive: &Path) -> Result<ZipArchive<BufReader<File>>> {
    ZipArchive::new(BufReader::new(opened(archive)?)).map_err(|e| zip_error(archive, e))
}

fn zip_entries(archive: &Path) -> Result<Vec<Raw>> {
    let zip = zip_open(archive)?;
    let mut raws = Vec::with_capacity(zip.len());
    for i in 0..zip.len() {
        let entry = zip.by_index_data(i).map_err(|e| zip_error(archive, e))?;
        let dir = entry.is_dir();
        let (size, packed) = if dir { (0, 0) } else { (entry.size(), entry.compressed_size()) };
        raws.push(Raw {
            name: decode_name(entry.name_raw()),
            dir,
            size,
            packed,
            modified: entry.last_modified().map(zip_ms),
            encrypted: entry.encrypted(),
            link: entry.is_symlink(),
            method: !dir && !SUPPORTED_COMPRESSION_METHODS.contains(&entry.compression()),
            bomb: !dir && is_bomb(size, packed),
        });
    }
    Ok(raws)
}

fn zip_read(archive: &Path, raws: &[Raw], wanted: &[usize], sink: &mut dyn Sink) -> Result<()> {
    let mut zip = zip_open(archive)?;
    for &index in wanted {
        if sink.stopped() {
            break;
        }
        sink.begin(index, &raws[index])?;
        let failure = match zip.by_index(index) {
            Ok(mut entry) => pump(&mut entry, sink).err(),
            Err(e) => Some(zip_error(archive, e)),
        };
        sink.end(index, failure);
    }
    Ok(())
}

mod seven {
    use super::*;
    use sevenz_rust2::{Archive, ArchiveEntry, BlockDecoder, Password};

    /// The Unix mode, which 7-Zip keeps above the Windows attributes.
    const UNIX_EXTENSION: u32 = 0x8000;
    const REPARSE_POINT: u32 = 0x400;

    fn error(archive: &Path, e: sevenz_rust2::Error) -> Error {
        use sevenz_rust2::Error as E;
        let shown = || archive.display().to_string();
        match e {
            E::Io(e, _) | E::FileOpen(e, _) => e.into(),
            E::PasswordRequired | E::MaybeBadPassword(_) => Error::new(Code::Encrypted, shown()),
            E::UnsupportedCompressionMethod(m) => Error::new(Code::Unsupported, m),
            E::Unsupported(m) => Error::new(Code::Unsupported, m.into_owned()),
            e => Error::new(Code::Io, format!("{}: {e}", shown())),
        }
    }

    fn open(archive: &Path) -> Result<(Archive, BufReader<File>)> {
        let mut file = BufReader::new(opened(archive)?);
        let read = Archive::read(&mut file, &Password::empty()).map_err(|e| error(archive, e))?;
        Ok((read, file))
    }

    fn is_link(entry: &ArchiveEntry) -> bool {
        let attributes = entry.windows_attributes;
        let unix_link = attributes & UNIX_EXTENSION != 0 && (attributes >> 16) & 0o170_000 == 0o120_000;
        entry.has_windows_attributes && (attributes & REPARSE_POINT != 0 || unix_link)
    }

    pub(super) fn entries(archive: &Path) -> Result<Vec<Raw>> {
        let (read, _) = open(archive)?;
        // Solid blocks pack many files together, so they count together.
        let mut blocks = vec![(0u64, 0u64); read.blocks.len()];
        for (i, file) in read.files.iter().enumerate() {
            if let Some(b) = read.stream_map.file_block_index[i].filter(|_| file.has_stream) {
                blocks[b].0 += file.size;
                blocks[b].1 += file.compressed_size;
            }
        }
        let raws = read.files.iter().enumerate().map(|(i, file)| {
            let block = read.stream_map.file_block_index[i].filter(|_| file.has_stream);
            let dir = file.is_directory;
            Raw {
                name: file.name.clone(),
                dir,
                size: if dir { 0 } else { file.size },
                packed: file.compressed_size,
                modified: file.has_last_modified_date.then(|| filetime_ms(file.last_modified_date.into())).flatten(),
                encrypted: read.is_file_encrypted(i),
                link: is_link(file),
                method: file.is_anti_item,
                bomb: block.is_some_and(|b| is_bomb(blocks[b].0, blocks[b].1)),
            }
        });
        Ok(raws.collect())
    }

    pub(super) fn read(archive: &Path, raws: &[Raw], wanted: &[usize], sink: &mut dyn Sink) -> Result<()> {
        let (read, mut file) = open(archive)?;
        let password = Password::empty();
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get().min(4)) as u32;
        let mut by_block: Vec<Vec<usize>> = vec![Vec::new(); read.blocks.len()];
        for &index in wanted {
            match read.stream_map.file_block_index[index].filter(|_| read.files[index].has_stream) {
                Some(b) => by_block[b].push(index),
                // Empty files have no data to decode.
                None if !sink.stopped() => {
                    sink.begin(index, &raws[index])?;
                    sink.end(index, None);
                }
                None => {}
            }
        }
        for (block, wanted) in by_block.iter().enumerate() {
            let Some(&last) = wanted.last() else { continue };
            if sink.stopped() {
                break;
            }
            // The block gives the data of its files with a stream, in order.
            let mut streams = (0..read.files.len())
                .filter(|&i| read.files[i].has_stream && read.stream_map.file_block_index[i] == Some(block));
            let (mut failure, mut reached): (Option<Error>, Vec<usize>) = (None, Vec::new());
            let decoder = BlockDecoder::new(threads, block, &read, &password, &mut file);
            let decoded = decoder.for_each_entries(&mut |_, data| {
                let Some(index) = streams.next() else { return Ok(false) };
                if wanted.binary_search(&index).is_err() {
                    // Read past to reach the next one.
                    return Ok(!sink.stopped());
                }
                reached.push(index);
                if let Err(e) = sink.begin(index, &raws[index]) {
                    failure = Some(e);
                    return Ok(false);
                }
                let pumped = pump(data, sink);
                let more = pumped.is_ok() && index != last && !sink.stopped();
                sink.end(index, pumped.err());
                Ok(more)
            });
            if let Some(e) = failure {
                return Err(e);
            }
            if let Err(e) = decoded {
                // The block could not be decoded. What it had left is reported.
                let e = error(archive, e);
                for &index in wanted.iter().filter(|i| reached.binary_search(i).is_err()) {
                    sink.begin(index, &raws[index])?;
                    sink.end(index, Some(e.clone()));
                }
            }
        }
        Ok(())
    }
}

mod rar {
    use super::*;
    use std::ffi::c_int;
    use unrar_sys as sys;

    // UnRAR takes random bytes from it, but its crate does not link to it.
    #[cfg(windows)]
    #[link(name = "advapi32")]
    extern "system" {}

    /// RAR keeps whether an entry is a link, a junction or a hard link here.
    const NO_REDIRECTION: u32 = 0;

    struct Handle(*const sys::Handle);

    impl Drop for Handle {
        fn drop(&mut self) {
            unsafe { sys::RARCloseArchive(self.0) };
        }
    }

    /// As it is: the library makes long paths reachable itself.
    fn wide(path: &Path) -> Vec<sys::WCHAR> {
        #[cfg(windows)]
        let mut wide: Vec<sys::WCHAR> = std::os::windows::ffi::OsStrExt::encode_wide(path.as_os_str()).collect();
        #[cfg(not(windows))]
        let mut wide: Vec<sys::WCHAR> = path.to_string_lossy().chars().map(|c| c as sys::WCHAR).collect();
        wide.push(0);
        wide
    }

    fn text(wide: &[sys::WCHAR]) -> String {
        let end = wide.iter().position(|&c| c == 0).unwrap_or(wide.len());
        #[cfg(windows)]
        return String::from_utf16_lossy(&wide[..end]);
        #[cfg(not(windows))]
        wide[..end].iter().map(|&c| char::from_u32(c as u32).unwrap_or('\u{fffd}')).collect()
    }

    fn failed(archive: &Path, code: c_int) -> Error {
        let shown = archive.display().to_string();
        match code {
            sys::ERAR_MISSING_PASSWORD | sys::ERAR_BAD_PASSWORD => Error::new(Code::Encrypted, shown),
            sys::ERAR_EOPEN => Error::new(Code::NotFound, shown),
            sys::ERAR_NO_MEMORY => Error::new(Code::TooLarge, shown),
            code => Error::new(Code::Io, format!("{shown}: RAR error {code}")),
        }
    }

    /// Takes the data of the entry being read to `sink`.
    struct Pump<'a> {
        sink: &'a mut dyn Sink,
        failure: Option<Error>,
    }

    extern "C" fn callback(message: sys::UINT, user: sys::LPARAM, p1: sys::LPARAM, p2: sys::LPARAM) -> c_int {
        match message {
            // Skipped entries of a solid archive are decoded too, for nothing.
            sys::UCM_PROCESSDATA if user == 0 => 1,
            sys::UCM_PROCESSDATA => {
                let pump = unsafe { &mut *(user as *mut Pump<'_>) };
                let bytes = unsafe { std::slice::from_raw_parts(p1 as *const u8, p2 as usize) };
                match pump.sink.data(bytes) {
                    Ok(()) => 1,
                    Err(e) => {
                        pump.failure = Some(e);
                        -1
                    }
                }
            }
            // The next volume is next to this one, or the entry ends here.
            sys::UCM_CHANGEVOLUME | sys::UCM_CHANGEVOLUMEW if p2 == sys::RAR_VOL_NOTIFY => 1,
            // No passwords are asked for.
            _ => -1,
        }
    }

    fn open(archive: &Path, mode: u32) -> Result<Handle> {
        let name = wide(archive);
        let mut data = sys::OpenArchiveDataEx {
            archive_name: std::ptr::null(),
            archive_name_w: name.as_ptr(),
            open_mode: mode,
            open_result: 0,
            comment_buffer: std::ptr::null_mut(),
            comment_buffer_size: 0,
            comment_size: 0,
            comment_state: 0,
            flags: 0,
            callback: Some(callback),
            user_data: 0,
            op_flags: 0,
            comment_buffer_w: std::ptr::null_mut(),
            reserved: [0; 25],
        };
        let handle = unsafe { sys::RAROpenArchiveEx(&mut data as *mut _) };
        if handle.is_null() || data.open_result != 0 {
            if !handle.is_null() {
                drop(Handle(handle));
            }
            return Err(failed(archive, data.open_result as c_int));
        }
        Ok(Handle(handle))
    }

    /// Calls `each` with every header until the end, which decides what is
    /// done with the entry's data.
    fn walk(archive: &Path, mode: u32, mut each: impl FnMut(&Handle, usize, &sys::HeaderDataEx) -> Result<bool>) -> Result<()> {
        opened(archive)?;
        let handle = open(archive, mode)?;
        let mut header = Box::<sys::HeaderDataEx>::default();
        for index in 0.. {
            let split = index > 0 && header.flags & sys::RHDF_SPLITAFTER != 0;
            match unsafe { sys::RARReadHeaderEx(handle.0, &mut *header as *mut _) } {
                sys::ERAR_SUCCESS => {}
                sys::ERAR_END_ARCHIVE => break,
                // The next volume is not there: what this one has is all.
                _ if split => break,
                sys::ERAR_EOPEN if index > 0 => break,
                code => return Err(failed(archive, code)),
            }
            if !each(&handle, index, &header)? {
                break;
            }
        }
        Ok(())
    }

    fn skip(archive: &Path, handle: &Handle) -> Result<()> {
        match unsafe { sys::RARProcessFileW(handle.0, sys::RAR_SKIP, std::ptr::null(), std::ptr::null()) } {
            // An entry that goes on in a volume that is not there ends it.
            sys::ERAR_SUCCESS | sys::ERAR_EOPEN => Ok(()),
            code => Err(failed(archive, code)),
        }
    }

    fn raw(h: &sys::HeaderDataEx) -> Raw {
        let wide = |low: u32, high: u32| u64::from(high) << 32 | u64::from(low);
        let dir = h.flags & sys::RHDF_DIRECTORY != 0;
        let (size, packed) = if dir { (0, 0) } else { (wide(h.unp_size, h.unp_size_high), wide(h.pack_size, h.pack_size_high)) };
        // DOS time, as RAR 4 keeps it, in local time.
        let dos = h.file_time;
        let fields = [1980 + (dos >> 25), dos >> 21 & 15, dos >> 16 & 31, dos >> 11 & 31, dos >> 5 & 63, (dos & 31) * 2];
        let modified = filetime_ms(wide(h.mtime_low, h.mtime_high)).or_else(|| (dos != 0).then(|| local_ms(fields.map(i64::from))));
        Raw {
            name: text(&h.filename_w),
            dir,
            size,
            packed,
            modified,
            encrypted: h.flags & sys::RHDF_ENCRYPTED != 0,
            link: h.redir_type != NO_REDIRECTION,
            // Split across volumes.
            method: h.flags & (sys::RHDF_SPLITBEFORE | sys::RHDF_SPLITAFTER) != 0,
            bomb: !dir && is_bomb(size, packed),
        }
    }

    pub(super) fn entries(archive: &Path) -> Result<Vec<Raw>> {
        let mut raws = Vec::new();
        walk(archive, sys::RAR_OM_LIST, |handle, _, header| {
            raws.push(raw(header));
            skip(archive, handle)?;
            Ok(true)
        })?;
        Ok(raws)
    }

    pub(super) fn read(archive: &Path, raws: &[Raw], wanted: &[usize], sink: &mut dyn Sink) -> Result<()> {
        let Some(&last) = wanted.last() else { return Ok(()) };
        walk(archive, sys::RAR_OM_EXTRACT, |handle, index, _| {
            if wanted.binary_search(&index).is_err() || sink.stopped() {
                skip(archive, handle)?;
                return Ok(index < last && !sink.stopped());
            }
            sink.begin(index, &raws[index])?;
            let mut pump = Pump { sink: &mut *sink, failure: None };
            // Tested, not extracted: the data comes to the callback, and the
            // library writes no file of its own.
            let code = unsafe {
                sys::RARSetCallback(handle.0, Some(callback), &mut pump as *mut Pump<'_> as sys::LPARAM);
                let code = sys::RARProcessFileW(handle.0, sys::RAR_TEST, std::ptr::null(), std::ptr::null());
                sys::RARSetCallback(handle.0, Some(callback), 0);
                code
            };
            let failure = pump.failure.take().or_else(|| (code != sys::ERAR_SUCCESS).then(|| failed(archive, code)));
            sink.end(index, failure);
            Ok(index < last && !sink.stopped())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::entries::{self, Problem};
    use super::*;
    use crate::progress::Progress;
    use sevenz_rust2::encoder_options::AesEncoderOptions;
    use sevenz_rust2::{ArchiveEntry, ArchiveWriter, EncoderMethod, Password, SourceReader};

    fn testdata(name: &str) -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("src/archive/testdata").join(name)
    }

    fn file(name: &str) -> ArchiveEntry {
        let mut entry = ArchiveEntry::new_file(name);
        entry.has_last_modified_date = true;
        // 2024-05-06 07:08:10 UTC.
        entry.last_modified_date = ((1_714_979_290_000 + 11_644_473_600_000) * 10_000u64).into();
        entry
    }

    /// Files in one solid block, a folder, an empty file and a link.
    fn seven(path: &Path) {
        let mut writer = ArchiveWriter::create(path).unwrap();
        writer.push_archive_entry(ArchiveEntry::new_directory("문서"), None::<&[u8]>).unwrap();
        let files = vec![file("문서/한글.txt"), file("문서/deep/b.txt"), file("top.txt")];
        let data: [&[u8]; 3] = ["안녕하세요".as_bytes(), b"b", b"t"];
        writer.push_archive_entries(files, data.into_iter().map(SourceReader::new).collect()).unwrap();
        writer.push_archive_entry(file("empty.txt"), None::<&[u8]>).unwrap();
        let mut link = file("link");
        link.has_windows_attributes = true;
        link.windows_attributes = 0x8000 | (0o120_777 << 16);
        writer.push_archive_entry(link, Some(&b"/etc/passwd"[..])).unwrap();
        writer.push_archive_entry(file("../evil.txt"), Some(&b"x"[..])).unwrap();
        writer.finish().unwrap();
    }

    #[test]
    fn formats_go_by_the_extension() {
        assert_eq!(Format::of(Path::new("a.ZIP")), Some(Format::Zip));
        assert_eq!(Format::of(Path::new("a.7z")), Some(Format::SevenZip));
        assert_eq!(Format::of(Path::new("a.part1.rar")), Some(Format::Rar));
        assert_eq!(Format::of(Path::new("a.tar")), None);
    }

    #[test]
    fn seven_zip_files_are_listed_and_extracted_in_part() {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("a.7z");
        seven(&archive);
        let contents = entries::list(&archive).unwrap();
        let listed: Vec<_> = contents.entries.iter().map(|e| (e.path.as_str(), e.problem)).collect();
        assert_eq!(
            listed,
            [
                ("문서", None),
                ("문서/한글.txt", None),
                ("문서/deep/b.txt", None),
                ("top.txt", None),
                ("empty.txt", None),
                ("link", Some(Problem::Link)),
                ("../evil.txt", Some(Problem::Name)),
            ]
        );
        assert_eq!((contents.files, contents.folders, contents.problems), (6, 2, 2));
        assert_eq!(contents.entries[1].size, 15);
        assert_eq!(contents.entries[1].modified, Some(1_714_979_290_000));

        let out = dir.path().join("out");
        fs::create_dir(&out).unwrap();
        let picks = ["문서/deep".to_owned(), "top.txt".to_owned(), "empty.txt".to_owned(), "link".to_owned()];
        let report = entries::extract_entries(&archive, &picks, &out, &Progress::default()).unwrap();
        assert_eq!(report.done, 3);
        assert_eq!(report.failures.len(), 1);
        assert_eq!(report.failures[0].error.code, Code::LinkUnsupported);
        assert_eq!(fs::read(out.join("deep/b.txt")).unwrap(), b"b");
        assert_eq!(fs::read(out.join("top.txt")).unwrap(), b"t");
        assert_eq!(fs::read(out.join("empty.txt")).unwrap(), b"");
        assert!(!out.join("link").exists() && !out.join("한글.txt").exists());
        let modified = fs::metadata(out.join("top.txt")).unwrap().modified().unwrap();
        assert_eq!(modified.duration_since(std::time::UNIX_EPOCH).unwrap().as_millis(), 1_714_979_290_000);

        // All of it, next to the archive.
        let report = super::super::extract(&archive, &Progress::default()).unwrap();
        let folder = dir.path().join("a");
        assert_eq!(report.created[0].0, folder);
        assert_eq!(fs::read_to_string(folder.join("문서/한글.txt")).unwrap(), "안녕하세요");
        assert!(folder.join("문서/deep/b.txt").exists() && folder.join("empty.txt").exists());
        let codes: Vec<_> = report.failures.iter().map(|f| f.error.code).collect();
        assert_eq!(codes, [Code::LinkUnsupported, Code::InvalidName]);
        assert!(!dir.path().join("evil.txt").exists());
    }

    #[test]
    fn times_past_what_windows_holds_are_left_out() {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("far.7z");
        let mut writer = ArchiveWriter::create(&archive).unwrap();
        let mut far = file("far.txt");
        far.last_modified_date = u64::MAX.into();
        writer.push_archive_entry(far, Some(&b"far"[..])).unwrap();
        writer.finish().unwrap();
        let report = super::super::extract(&archive, &Progress::default()).unwrap();
        assert_eq!((report.done, report.failures.len()), (1, 0));
        assert_eq!(fs::read(dir.path().join("far/far.txt")).unwrap(), b"far");
    }

    #[test]
    fn encrypted_seven_zip_files_are_listed_but_not_extracted() {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("secret.7z");
        let mut writer = ArchiveWriter::create(&archive).unwrap();
        writer.set_encrypt_header(false);
        writer.set_content_methods(vec![
            AesEncoderOptions::new(Password::from("pw")).into(),
            EncoderMethod::LZMA2.into(),
        ]);
        writer.push_archive_entry(file("비밀.txt"), Some(&b"secret"[..])).unwrap();
        writer.finish().unwrap();
        let contents = entries::list(&archive).unwrap();
        assert_eq!((contents.encrypted, contents.entries[0].encrypted), (1, true));
        let report = entries::extract_entries(&archive, &["비밀.txt".to_owned()], dir.path(), &Progress::default()).unwrap();
        assert_eq!(report.failures[0].error.code, Code::Encrypted);
        assert!(!dir.path().join("비밀.txt").exists());

        // With the names hidden too, nothing can be listed.
        let hidden = dir.path().join("hidden.7z");
        let mut writer = ArchiveWriter::create(&hidden).unwrap();
        writer.set_content_methods(vec![AesEncoderOptions::new(Password::from("pw")).into(), EncoderMethod::LZMA2.into()]);
        writer.push_archive_entry(file("x.txt"), Some(&b"x"[..])).unwrap();
        writer.finish().unwrap();
        assert_eq!(entries::list(&hidden).unwrap_err().code, Code::Encrypted);
    }

    #[test]
    fn cancelling_a_seven_zip_extraction_keeps_what_is_finished() {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("a.7z");
        seven(&archive);
        let progress = Progress::default();
        progress.cancel();
        let report = entries::extract_entries(&archive, &["top.txt".to_owned()], dir.path(), &progress).unwrap();
        assert!(report.cancelled);
        assert!(!dir.path().join("top.txt").exists());
    }

    #[test]
    fn rar_files_are_listed_and_extracted() {
        let dir = tempfile::tempdir().unwrap();
        let contents = entries::list(&testdata("version.rar")).unwrap();
        assert_eq!(contents.entries.len(), 1);
        assert_eq!((contents.entries[0].path.as_str(), contents.entries[0].size), ("VERSION", 11));
        assert!(contents.entries[0].modified.is_some());
        let report =
            entries::extract_entries(&testdata("version.rar"), &["VERSION".to_owned()], dir.path(), &Progress::default()).unwrap();
        assert_eq!((report.done, report.failures.len()), (1, 0));
        assert_eq!(fs::read_to_string(dir.path().join("VERSION")).unwrap(), "unrar-0.4.0");

        let unicode = entries::list(&testdata("unicode.rar")).unwrap();
        let name = unicode.entries[0].path.clone();
        assert_eq!(name, "te…―st✌");
        entries::extract_entries(&testdata("unicode.rar"), std::slice::from_ref(&name), dir.path(), &Progress::default()).unwrap();
        assert_eq!(fs::read_to_string(dir.path().join(&name)).unwrap(), "🆃🄴🆂🅃\n");

        let solid = entries::list(&testdata("solid.rar")).unwrap();
        assert_eq!(solid.entries[0].path, ".gitignore");
        entries::extract_entries(&testdata("solid.rar"), &[".gitignore".to_owned()], dir.path(), &Progress::default()).unwrap();
        assert_eq!(fs::read_to_string(dir.path().join(".gitignore")).unwrap(), "target\nCargo.lock\n");
    }

    #[test]
    fn rar_entries_after_others_and_split_ones() {
        let dir = tempfile::tempdir().unwrap();
        let archive = testdata("archive.part1.rar");
        let contents = entries::list(&archive).unwrap();
        let names: Vec<_> = contents.entries.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(names[..3], ["build.rs", "Cargo.toml", "examples/lister.rs"]);
        // The last one goes on in the next volume, which is not there.
        let last = contents.entries.last().unwrap();
        assert_eq!(last.problem, Some(Problem::Method));
        assert!(contents.entries[..contents.entries.len() - 1].iter().all(|e| e.problem.is_none()));

        let picks = ["Cargo.toml".to_owned(), last.path.clone()];
        let report = entries::extract_entries(&archive, &picks, dir.path(), &Progress::default()).unwrap();
        assert_eq!((report.done, report.failures.len()), (1, 1));
        assert_eq!(report.failures[0].error.code, Code::Unsupported);
        let text = fs::read_to_string(dir.path().join("Cargo.toml")).unwrap();
        assert!(text.starts_with("[package]\nname = \"unrar_sys\"\nversion = \"0.2.0\""), "{text}");
        assert_eq!(text.len(), 313);
    }

    #[test]
    fn encrypted_rar_entries_are_not_extracted() {
        let dir = tempfile::tempdir().unwrap();
        let contents = entries::list(&testdata("crypted.rar")).unwrap();
        assert_eq!(contents.encrypted, 1);
        let report =
            entries::extract_entries(&testdata("crypted.rar"), &[".gitignore".to_owned()], dir.path(), &Progress::default()).unwrap();
        assert_eq!(report.failures[0].error.code, Code::Encrypted);
        assert!(!dir.path().join(".gitignore").exists());
        assert_eq!(entries::list(&dir.path().join("none.rar")).unwrap_err().code, Code::NotFound);
    }
}
