//! A glimpse of what is in a file, for the assistant: the start of a text,
//! when and with what a photo was taken, or a document's title. Only read
//! when the settings allow it, and never from the cloud.

use crate::{paths, platform, text, vision};
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;

/// Larger files are left alone.
const MAX_SIZE: u64 = 100 << 20;
/// Enough for 500 characters in any encoding that `text::decode` knows.
const HEAD: u64 = 2048;
/// EXIF is in the first 64 KB of a JPEG.
const JPEG_HEAD: u64 = 128 << 10;
const MAX_XML: u64 = 64 << 10;
const MAX_FIELD: usize = 80;

/// At most `limit` characters of the contents, labelled and quoted.
pub(crate) fn of(path: &Path, limit: usize) -> Option<String> {
    let meta = fs::symlink_metadata(paths::io(path)).ok()?;
    if !meta.is_file() || meta.len() > MAX_SIZE || !platform::is_present(&meta) {
        return None;
    }
    let mut file = platform::open_present(path).ok()?;
    let mut head = Vec::new();
    file.by_ref().take(HEAD).read_to_end(&mut head).ok()?;
    if is_jpeg(&head) {
        file.take(JPEG_HEAD - HEAD).read_to_end(&mut head).ok()?;
        return photo(&head);
    }
    if let Some(ext) = path.extension().and_then(|e| e.to_str()).filter(|e| vision::is_picture(e)) {
        let shot = platform::shot(path, vision::is_video(ext))?;
        let taken = shot.taken.and_then(platform::local_clock).map(|[y, mo, d, h, mi, s]| {
            format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02}")
        });
        return described(if vision::is_video(ext) { "video" } else { "photo" }, taken, camera(shot.make, shot.model));
    }
    if head.starts_with(b"PK\x03\x04") {
        return title(file).map(|t| format!("document title: {}", quoted(&t, limit)));
    }
    let start = start(&head, (head.len() as u64) < meta.len())?;
    Some(format!("text: {}", quoted(&start, limit)))
}

fn is_jpeg(head: &[u8]) -> bool {
    head.starts_with(&[0xff, 0xd8, 0xff])
}

/// The day a photo was taken or a video recorded, as `2024-05-01`, from
/// what the camera wrote into it. JPEG files are read here, others by
/// Windows if it can. Read on this computer only.
pub(crate) fn taken(path: &Path) -> Option<String> {
    let meta = fs::symlink_metadata(paths::io(path)).ok()?;
    let ext = path.extension().and_then(|e| e.to_str()).filter(|e| vision::is_picture(e))?;
    if !meta.is_file() || !platform::is_present(&meta) {
        return None;
    }
    let mut head = Vec::new();
    platform::open_present(path).ok()?.take(JPEG_HEAD).read_to_end(&mut head).ok()?;
    let exif = Exif::find(&head).filter(|_| is_jpeg(&head)).and_then(|e| e.taken());
    let day = match exif {
        Some(exif) => exif.chars().take(10).collect::<String>().replace(':', "-"),
        None => {
            let (y, m, d) = platform::local_date(platform::shot(path, vision::is_video(ext))?.taken?)?;
            format!("{y:04}-{m:02}-{d:02}")
        }
    };
    let digits = |r: std::ops::Range<usize>| day.get(r).is_some_and(|d| d.bytes().all(|b| b.is_ascii_digit()));
    let valid = day.len() == 10 && digits(0..4) && digits(5..7) && digits(8..10) && !day.starts_with("0000");
    valid.then_some(day)
}

/// When a photo was taken, in seconds on the local clock, from what the
/// camera wrote into it, or else from when it was last changed. Only the
/// difference between two of these means anything.
pub(crate) fn taken_at(path: &Path, modified: i64) -> i64 {
    let shot = || {
        let ext = path.extension().and_then(|e| e.to_str()).filter(|e| vision::is_picture(e))?;
        let mut head = Vec::new();
        platform::open_present(path).ok()?.take(JPEG_HEAD).read_to_end(&mut head).ok()?;
        if let Some(exif) = Exif::find(&head).filter(|_| is_jpeg(&head)).and_then(|e| e.taken()) {
            let n = |r: std::ops::Range<usize>| exif.get(r)?.parse::<u16>().ok();
            return seconds([n(0..4)?, n(5..7)?, n(8..10)?, n(11..13)?, n(14..16)?, n(17..19)?]);
        }
        seconds(platform::local_clock(platform::shot(path, vision::is_video(ext))?.taken?)?)
    };
    shot().or_else(|| seconds(platform::local_clock(modified)?)).unwrap_or(modified.div_euclid(1000))
}

/// `[2024, 5, 1, 12, 30, 0]` as seconds since 1970 on the same clock.
fn seconds([y, mo, d, h, mi, s]: [u16; 6]) -> Option<i64> {
    if y == 0 || !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || s > 60 {
        return None;
    }
    // Days from civil, as in Howard Hinnant's date algorithms.
    let (y, mo, d) = (i64::from(y) - i64::from(mo <= 2), i64::from(mo), i64::from(d));
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (mo + if mo > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let days = era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468;
    Some(days * 86_400 + i64::from(h) * 3600 + i64::from(mi) * 60 + i64::from(s))
}

/// The text a file starts with, on one line, or `None` if it is not text.
fn start(bytes: &[u8], cut: bool) -> Option<String> {
    let text = text::decode(bytes, cut)?;
    let words: Vec<_> = text.split(|c: char| c.is_whitespace() || c.is_control()).filter(|w| !w.is_empty()).collect();
    Some(words.join(" ")).filter(|t| !t.is_empty())
}

/// Shown as JSON, so that nothing in it reads as part of the message.
fn quoted(text: &str, limit: usize) -> String {
    serde_json::to_string(text::head(text, limit)).unwrap_or_default()
}

fn photo(jpeg: &[u8]) -> Option<String> {
    let exif = Exif::find(jpeg)?;
    let ifd0 = exif.u32(4)? as usize;
    let field = |ifd, tag| exif.ascii(ifd, tag).filter(|s| !s.is_empty());
    // "2024:05:01 12:30:00" has colons in the date, too.
    let taken = exif.taken().map(|t| t.replacen(':', "-", 2));
    described("photo", taken, camera(field(ifd0, 0x010f), field(ifd0, 0x0110)))
}

/// "Apple iPhone 15", but "Canon EOS R5" where the model already says it.
fn camera(make: Option<String>, model: Option<String>) -> Option<String> {
    match (make, model) {
        (Some(make), Some(model)) if !model.to_lowercase().starts_with(&make.to_lowercase()) => Some(format!("{make} {model}")),
        (make, model) => model.or(make),
    }
}

fn described(what: &str, taken: Option<String>, camera: Option<String>) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(taken) = taken {
        parts.push(format!("taken {taken}"));
    }
    if let Some(camera) = camera {
        parts.push(format!("camera {}", serde_json::to_string(text::head(&camera, MAX_FIELD * 2)).ok()?));
    }
    (!parts.is_empty()).then(|| format!("{what} {}", parts.join(", ")))
}

/// The TIFF structure in a JPEG's APP1 segment.
struct Exif<'a> {
    b: &'a [u8],
    le: bool,
}

impl<'a> Exif<'a> {
    fn find(jpeg: &'a [u8]) -> Option<Self> {
        let mut at = 2;
        loop {
            let marker = *jpeg.get(at + 1)?;
            if jpeg[at] != 0xff || matches!(marker, 0xd9 | 0xda) {
                return None;
            }
            if marker == 0xff {
                at += 1;
                continue;
            }
            let len = u16::from_be_bytes([*jpeg.get(at + 2)?, *jpeg.get(at + 3)?]) as usize;
            let data = jpeg.get(at + 4..at + 2 + len)?;
            if marker == 0xe1 {
                if let Some(b) = data.strip_prefix(b"Exif\0\0") {
                    let le = match b.get(..4)? {
                        b"II*\0" => true,
                        b"MM\0*" => false,
                        _ => return None,
                    };
                    return Some(Self { b, le });
                }
            }
            at += 2 + len;
        }
    }

    /// DateTimeOriginal, or else DateTime, such as `2024:05:01 12:30:00`.
    fn taken(&self) -> Option<String> {
        let ifd0 = self.u32(4)? as usize;
        let field = |ifd, tag| self.ascii(ifd, tag).filter(|s| !s.is_empty());
        self.pointer(ifd0, 0x8769).and_then(|sub| field(sub, 0x9003)).or_else(|| field(ifd0, 0x0132))
    }

    fn u16(&self, at: usize) -> Option<u16> {
        let b = [*self.b.get(at)?, *self.b.get(at + 1)?];
        Some(if self.le { u16::from_le_bytes(b) } else { u16::from_be_bytes(b) })
    }

    fn u32(&self, at: usize) -> Option<u32> {
        let b = self.b.get(at..at + 4)?.try_into().ok()?;
        Some(if self.le { u32::from_le_bytes(b) } else { u32::from_be_bytes(b) })
    }

    /// Where the entry for `tag` is in the directory at `ifd`.
    fn entry(&self, ifd: usize, tag: u16) -> Option<usize> {
        let count = self.u16(ifd)? as usize;
        (0..count.min(500)).map(|i| ifd + 2 + i * 12).find(|&at| self.u16(at) == Some(tag))
    }

    fn pointer(&self, ifd: usize, tag: u16) -> Option<usize> {
        Some(self.u32(self.entry(ifd, tag)? + 8)? as usize)
    }

    fn ascii(&self, ifd: usize, tag: u16) -> Option<String> {
        let at = self.entry(ifd, tag)?;
        if self.u16(at + 2)? != 2 {
            return None;
        }
        let len = self.u32(at + 4)? as usize;
        let start = if len <= 4 { at + 8 } else { self.u32(at + 8)? as usize };
        let raw = self.b.get(start..start.checked_add(len)?)?;
        let raw = &raw[..raw.iter().position(|&c| c == 0).unwrap_or(raw.len())];
        let text: String = String::from_utf8_lossy(raw).chars().filter(|c| !c.is_control()).take(MAX_FIELD).collect();
        Some(text.trim().to_owned())
    }
}

/// The title of an Office or OpenDocument file.
fn title(file: File) -> Option<String> {
    let mut zip = zip::ZipArchive::new(file).ok()?;
    let mut xml = String::new();
    for name in ["docProps/core.xml", "meta.xml"] {
        if let Ok(entry) = zip.by_name(name) {
            entry.take(MAX_XML).read_to_string(&mut xml).ok()?;
            break;
        }
    }
    let (_, rest) = xml.split_once("<dc:title>")?;
    let (raw, _) = rest.split_once("</dc:title>")?;
    let text = raw.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&");
    let text: String = text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(MAX_FIELD * 2).collect();
    Some(text).filter(|t| !t.is_empty())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::Write;

    /// A JPEG with EXIF in big- or little-endian order.
    pub(crate) fn jpeg(le: bool, make: &str, model: &str, taken: &str) -> Vec<u8> {
        let u16b = |v: u16| if le { v.to_le_bytes() } else { v.to_be_bytes() };
        let u32b = |v: u32| if le { v.to_le_bytes() } else { v.to_be_bytes() };
        let mut tiff = Vec::new();
        tiff.extend(if le { b"II*\0" } else { b"MM\0*" });
        tiff.extend(u32b(8));
        // IFD0 has Make, Model and a pointer to the Exif IFD.
        let ifd0_end = 8 + 2 + 3 * 12 + 4;
        let exif_ifd = ifd0_end;
        let exif_end = exif_ifd + 2 + 12 + 4;
        let strings = [make, model, taken].map(|s| format!("{s}\0"));
        let make_at = exif_end;
        let model_at = make_at + strings[0].len();
        let taken_at = model_at + strings[1].len();
        let entry = |tiff: &mut Vec<u8>, tag: u16, kind: u16, count: u32, value: [u8; 4]| {
            tiff.extend(u16b(tag));
            tiff.extend(u16b(kind));
            tiff.extend(u32b(count));
            tiff.extend(value);
        };
        // Up to four bytes are in the entry itself.
        let text = |s: &String, at: usize| match s.len() {
            ..=4 => std::array::from_fn(|i| s.as_bytes().get(i).copied().unwrap_or(0)),
            _ => u32b(at as u32),
        };
        tiff.extend(u16b(3));
        entry(&mut tiff, 0x010f, 2, strings[0].len() as u32, text(&strings[0], make_at));
        entry(&mut tiff, 0x0110, 2, strings[1].len() as u32, text(&strings[1], model_at));
        entry(&mut tiff, 0x8769, 4, 1, u32b(exif_ifd as u32));
        tiff.extend(u32b(0));
        tiff.extend(u16b(1));
        entry(&mut tiff, 0x9003, 2, strings[2].len() as u32, text(&strings[2], taken_at));
        tiff.extend(u32b(0));
        strings.iter().for_each(|s| tiff.extend(s.as_bytes()));

        let mut out = vec![0xff, 0xd8, 0xff, 0xe0, 0, 4, 0, 0];
        let len = (2 + 6 + tiff.len()) as u16;
        out.extend([0xff, 0xe1]);
        out.extend(len.to_be_bytes());
        out.extend(b"Exif\0\0");
        out.extend(tiff);
        out.extend([0xff, 0xda, 0, 2, 1, 2, 3]);
        out
    }

    fn write(dir: &Path, name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let path = dir.join(name);
        fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn texts_start_on_one_line_and_are_cut() {
        let dir = tempfile::tempdir().unwrap();
        let plain = write(dir.path(), "a.md", "회의록:\r\n\r\n- 예산\t검토\n".as_bytes());
        assert_eq!(of(&plain, 500).unwrap(), r#"text: "회의록: - 예산 검토""#);
        assert_eq!(of(&plain, 3).unwrap(), r#"text: "회의록""#);
        // "한글 문서" in CP949.
        let cp949 = write(dir.path(), "b.txt", b"\xc7\xd1\xb1\xdb \xb9\xae\xbc\xad");
        if platform::is_korean_system() != Some(false) {
            assert_eq!(of(&cp949, 500).unwrap(), r#"text: "한글 문서""#);
        }
        let long = write(dir.path(), "c.txt", "가".repeat(5000).as_bytes());
        assert_eq!(of(&long, 500).unwrap().chars().filter(|&c| c == '가').count(), 500);
        // Quotes and instructions stay inside the string.
        let tricky = write(dir.path(), "d.txt", br#"say "hi""#);
        assert_eq!(of(&tricky, 500).unwrap(), r#"text: "say \"hi\"""#);

        assert_eq!(of(&write(dir.path(), "e.bin", b"MZ\x90\0\x03\0"), 500), None);
        assert_eq!(of(&write(dir.path(), "f.txt", b" \r\n"), 500), None);
        assert_eq!(of(dir.path(), 500), None);
        assert_eq!(of(&dir.path().join("missing"), 500), None);
        let big = fs::File::create(dir.path().join("big.txt")).unwrap();
        big.set_len(MAX_SIZE + 1).unwrap();
        assert_eq!(of(&dir.path().join("big.txt"), 500), None);
    }

    #[test]
    fn photos_tell_when_and_with_what() {
        let dir = tempfile::tempdir().unwrap();
        for le in [true, false] {
            let path = write(dir.path(), "p.jpg", &jpeg(le, "Canon", "Canon EOS R5", "2024:05:01 12:30:00"));
            assert_eq!(of(&path, 500).unwrap(), r#"photo taken 2024-05-01 12:30:00, camera "Canon EOS R5""#);
        }
        assert_eq!(photo(&jpeg(true, "Apple", "iPhone 15", "")).unwrap(), r#"photo camera "Apple iPhone 15""#);
        assert_eq!(photo(&[0xff, 0xd8, 0xff, 0xda, 0, 2]), None);
        // Offsets that point outside are ignored.
        let mut broken = jpeg(true, "Canon", "R5", "2024:05:01 12:30:00");
        let len = broken.len();
        broken.truncate(len - 30);
        assert!(photo(&broken).is_none_or(|p| p.starts_with("photo")));
    }

    #[test]
    fn the_day_a_photo_was_taken_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = write(dir.path(), "p.jpg", &jpeg(false, "Canon", "R5", "2019:04:30 23:59:00"));
        assert_eq!(taken(&path).as_deref(), Some("2019-04-30"));
        for bad in ["", "0000:00:00 00:00:00", "    :  :     :  :  ", "2019"] {
            let path = write(dir.path(), "q.jpg", &jpeg(true, "Canon", "R5", bad));
            assert_eq!(taken(&path), None, "{bad:?}");
        }
        assert_eq!(taken(&write(dir.path(), "a.txt", b"2019:04:30")), None);
        assert_eq!(taken(dir.path()), None);
    }

    #[test]
    fn photos_tell_the_second_they_were_taken() {
        assert_eq!(seconds([1970, 1, 1, 0, 0, 0]), Some(0));
        assert_eq!(seconds([2024, 3, 1, 0, 0, 1]), Some(1_709_251_201));
        assert_eq!(seconds([2024, 13, 1, 0, 0, 0]), None);
        let dir = tempfile::tempdir().unwrap();
        let a = write(dir.path(), "a.jpg", &jpeg(true, "Canon", "R5", "2019:04:30 23:59:00"));
        let b = write(dir.path(), "b.jpg", &jpeg(false, "Canon", "R5", "2019:05:01 00:01:30"));
        assert_eq!(taken_at(&b, 0) - taken_at(&a, 0), 150);
        // Without a date in it, when it was last changed.
        let c = write(dir.path(), "c.jpg", &jpeg(true, "Canon", "R5", ""));
        let d = write(dir.path(), "d.png", b"png");
        assert_eq!(taken_at(&d, 1_700_000_090_000) - taken_at(&c, 1_700_000_000_000), 90);
    }

    /// A JPEG that decoders can read, with the EXIF of `jpeg`.
    fn real_jpeg(make: &str, model: &str, taken: &str) -> Vec<u8> {
        let fake = jpeg(true, make, model, taken);
        let len = usize::from(u16::from_be_bytes([fake[10], fake[11]]));
        let mut out = Vec::new();
        let mut encoder = jpeg_encoder::Encoder::new(&mut out, 80);
        encoder.add_app_segment(1, fake[12..10 + len].to_vec()).unwrap();
        encoder.encode(&[90; 16 * 16 * 3], 16, 16, jpeg_encoder::ColorType::Rgb).unwrap();
        out
    }

    #[test]
    fn real_jpegs_tell_when_and_with_what_they_were_taken() {
        let dir = tempfile::tempdir().unwrap();
        let path = write(dir.path(), "사진.jpg", &real_jpeg("Apple", "iPhone 15", "2019:04:30 23:59:00"));
        assert_eq!(taken(&path).as_deref(), Some("2019-04-30"));
        assert_eq!(of(&path, 500).unwrap(), r#"photo taken 2019-04-30 23:59:00, camera "Apple iPhone 15""#);
    }

    /// What Windows' own property handlers read, which is what HEIC, RAW
    /// and video files are left to.
    #[cfg(windows)]
    #[test]
    fn windows_tells_when_and_with_what_pictures_were_taken() {
        let dir = tempfile::tempdir().unwrap();
        let path = write(dir.path(), "사진.jpg", &real_jpeg("Apple", "iPhone 15", "2019:04:30 23:59:00"));
        let shot = platform::shot(&path, false).unwrap();
        assert_eq!(shot.taken.and_then(platform::local_clock), Some([2019, 4, 30, 23, 59, 0]));
        assert_eq!((shot.make.as_deref(), shot.model.as_deref()), (Some("Apple"), Some("iPhone 15")));
        let plain = write(dir.path(), "plain.jpg", &real_jpeg("", "", ""));
        assert_eq!(platform::shot(&plain, false), None);
        assert_eq!(platform::shot(dir.path(), false), None);
        assert_eq!(camera(shot.make, shot.model).as_deref(), Some("Apple iPhone 15"));
    }

    #[test]
    fn cameras_are_named_once() {
        let some = |s: &str| Some(s.to_owned());
        assert_eq!(camera(some("Canon"), some("Canon EOS R5")).as_deref(), Some("Canon EOS R5"));
        assert_eq!(camera(some("SONY"), some("ILCE-7M4")).as_deref(), Some("SONY ILCE-7M4"));
        assert_eq!(camera(None, some("X100V")).as_deref(), Some("X100V"));
        assert_eq!(camera(some("Apple"), None).as_deref(), Some("Apple"));
        assert_eq!(camera(None, None), None);
    }

    #[test]
    fn documents_tell_their_title() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.docx");
        let mut zip = zip::ZipWriter::new(fs::File::create(&path).unwrap());
        zip.start_file("docProps/core.xml", zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all("<cp:coreProperties><dc:title>2024 예산 &amp; 계획</dc:title></cp:coreProperties>".as_bytes()).unwrap();
        zip.finish().unwrap();
        assert_eq!(of(&path, 500).unwrap(), r#"document title: "2024 예산 & 계획""#);

        let path = dir.path().join("b.xlsx");
        let mut zip = zip::ZipWriter::new(fs::File::create(&path).unwrap());
        zip.start_file("xl/workbook.xml", zip::write::SimpleFileOptions::default()).unwrap();
        zip.finish().unwrap();
        assert_eq!(of(&path, 500), None);
    }
}
