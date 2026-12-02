//! What the preview pane shows of a file: its text, its bytes for the webview
//! to draw, or the thumbnail that Windows makes of it. Only ever reads.
//!
//! Which kind of preview a file gets is the UI's choice, from its extension
//! and the user's settings. Whatever is asked for, the bytes are only ever
//! served as an image, a PDF or media, never as a page that could run.

use crate::{platform, Code, Error, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// How a file is previewed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Text,
    Image,
    Pdf,
    Video,
    Audio,
    /// What Windows shows for it, such as the first page of an Office file.
    Thumbnail,
    None,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PreviewSettings {
    /// Extensions, in lowercase and without the dot, that are previewed
    /// differently than by default.
    pub types: BTreeMap<String, Kind>,
    /// Files of unknown types are shown as text if they look like text.
    pub sniff_text: bool,
}

impl Default for PreviewSettings {
    fn default() -> Self {
        Self { types: BTreeMap::new(), sniff_text: true }
    }
}

impl PreviewSettings {
    /// Accepts `.INI` as `ini`, and drops what can't be an extension.
    pub fn normalized(self) -> Self {
        let types = self
            .types
            .into_iter()
            .filter_map(|(ext, kind)| Some((extension(&ext)?, kind)))
            .collect();
        Self { types, ..self }
    }
}

/// An extension as the list gives it: lowercase, without the dot.
pub fn extension(text: &str) -> Option<String> {
    let ext = text.trim().trim_start_matches('.').to_lowercase();
    let fits = !ext.is_empty() && ext.chars().count() <= 32;
    let allowed = ext.chars().all(|c| !c.is_control() && !r#"\/:*?"<>|. "#.contains(c));
    (fits && allowed).then_some(ext)
}

/// At most this much of a file is shown as text.
pub const TEXT_LIMIT: usize = 512 << 10;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Text {
    pub text: String,
    /// Only the start of the file is shown.
    pub truncated: bool,
    /// It does not look like text, so `text` is empty.
    pub binary: bool,
}

/// Opens a file to read, but never a folder, and never brings back contents
/// that have been moved to the cloud.
fn open(path: &Path) -> Result<(File, u64)> {
    let file = platform::open_present(path)?;
    let meta = file.metadata()?;
    if meta.is_dir() {
        return Err(Error::new(Code::NotADirectory, path.display().to_string()));
    }
    Ok((file, meta.len()))
}

/// The start of a file, as text. Unless `force`d, a file that does not look
/// like text is left as it is.
pub fn text(path: &Path, force: bool) -> Result<Text> {
    let (file, len) = open(path)?;
    let mut bytes = Vec::with_capacity(len.min(TEXT_LIMIT as u64 + 1) as usize);
    file.take(TEXT_LIMIT as u64 + 1).read_to_end(&mut bytes)?;
    let truncated = bytes.len() > TEXT_LIMIT;
    bytes.truncate(TEXT_LIMIT);
    Ok(match decode(&bytes, truncated, force) {
        Some(text) => Text { text, truncated, binary: false },
        None => Text { text: String::new(), truncated: false, binary: true },
    })
}

/// UTF-8, UTF-16 with a byte order mark, or the system's code page, such as
/// CP949 on Korean Windows. `None` if it does not look like text. A cut file
/// may end in the middle of a character, which is left out.
fn decode(bytes: &[u8], cut: bool, force: bool) -> Option<String> {
    let utf16 = |bytes: &[u8], unit: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = bytes.as_chunks().0.iter().map(|b| unit(*b)).collect();
        let units = match units.last() {
            Some(0xd800..=0xdbff) if cut => &units[..units.len() - 1],
            _ => &units[..],
        };
        String::from_utf16_lossy(units)
    };
    match bytes {
        [0xff, 0xfe, rest @ ..] => return Some(utf16(rest, u16::from_le_bytes)),
        [0xfe, 0xff, rest @ ..] => return Some(utf16(rest, u16::from_be_bytes)),
        _ => {}
    }
    let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
    if looks_binary(bytes) {
        // NUL would end the text in some places, so it shows as a symbol.
        return force.then(|| String::from_utf8_lossy(bytes).replace('\0', "\u{2400}"));
    }
    match std::str::from_utf8(bytes) {
        Ok(text) => Some(text.to_owned()),
        Err(e) if cut && e.error_len().is_none() => Some(std::str::from_utf8(&bytes[..e.valid_up_to()]).ok()?.to_owned()),
        Err(_) => {
            let whole = platform::ansi_text(bytes);
            let ansi = if cut { whole.or_else(|| platform::ansi_text(&bytes[..bytes.len() - 1])) } else { whole };
            Some(ansi.unwrap_or_else(|| String::from_utf8_lossy(bytes).into_owned()))
        }
    }
}

/// Text never has NUL, and has few other control characters.
fn looks_binary(bytes: &[u8]) -> bool {
    let head = &bytes[..bytes.len().min(8192)];
    let control = head.iter().filter(|&&b| b < 0x20 && !b"\t\n\r\x0c\x1b".contains(&b)).count();
    head.contains(&0) || control * 20 > head.len()
}

/// What the webview may get as bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Media {
    Image,
    Pdf,
    Video,
    Audio,
}

impl Media {
    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "image" => Self::Image,
            "pdf" => Self::Pdf,
            "video" => Self::Video,
            "audio" => Self::Audio,
            _ => return None,
        })
    }

    /// Images and PDFs are read whole, up to this size. Media is streamed.
    pub fn whole_limit(self) -> u64 {
        match self {
            Self::Image => 64 << 20,
            Self::Pdf => 256 << 20,
            Self::Video | Self::Audio => 0,
        }
    }

    /// The type it is served as. Always one of this kind, whatever the file
    /// holds: an HTML file shown as an image must not become a page.
    pub fn content_type(self, ext: &str, head: &[u8]) -> &'static str {
        match self {
            Self::Image => sniff_image(head).unwrap_or("image/png"),
            Self::Pdf => "application/pdf",
            Self::Video => match ext {
                "webm" => "video/webm",
                "ogv" | "ogg" => "video/ogg",
                "mov" => "video/quicktime",
                _ => "video/mp4",
            },
            Self::Audio => match ext {
                "wav" => "audio/wav",
                "ogg" | "oga" | "opus" => "audio/ogg",
                "m4a" | "aac" => "audio/mp4",
                "flac" => "audio/flac",
                "weba" | "webm" => "audio/webm",
                _ => "audio/mpeg",
            },
        }
    }
}

/// The image type that a file's first bytes show.
pub fn sniff_image(head: &[u8]) -> Option<&'static str> {
    let text = String::from_utf8_lossy(&head[..head.len().min(512)]).to_lowercase();
    Some(match head {
        [0x89, b'P', b'N', b'G', ..] => "image/png",
        [0xff, 0xd8, 0xff, ..] => "image/jpeg",
        [b'G', b'I', b'F', b'8', ..] => "image/gif",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => "image/webp",
        [b'B', b'M', ..] => "image/bmp",
        [0, 0, 1, 0, ..] | [0, 0, 2, 0, ..] => "image/x-icon",
        [_, _, _, _, b'f', b't', b'y', b'p', b'a', b'v', b'i', b'f', ..] => "image/avif",
        _ if text.contains("<svg") => "image/svg+xml",
        _ => return None,
    })
}

/// A part of a file, for a request that may ask for a range of bytes.
#[derive(Debug, PartialEq, Eq)]
pub struct Part {
    pub bytes: Vec<u8>,
    pub start: u64,
    pub total: u64,
    /// Only this part was asked for, or is sent.
    pub partial: bool,
}

/// Media is sent at most this much at a time.
pub const CHUNK: u64 = 4 << 20;

/// Reads the bytes that a `Range` header asks for. Without one, images and
/// PDFs are read whole, and media from the start in chunks.
pub fn read(path: &Path, media: Media, range: Option<&str>) -> Result<Part> {
    let (mut file, total) = open(path)?;
    let asked = range.map(|r| parse_range(r, total)).transpose()?;
    let (start, end, partial) = match asked {
        Some((start, end)) => (start, end.min(start + CHUNK - 1), true),
        None if media.whole_limit() == 0 => (0, total.min(CHUNK).saturating_sub(1), true),
        None if total > media.whole_limit() => return Err(Error::new(Code::TooMany, path.display().to_string())),
        None => (0, total.saturating_sub(1), false),
    };
    let len = if total == 0 { 0 } else { end + 1 - start };
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::with_capacity(len as usize);
    file.take(len).read_to_end(&mut bytes)?;
    Ok(Part { bytes, start, total, partial })
}

/// `bytes=10-20`, `bytes=10-` or `bytes=-20`, as the first and last byte.
fn parse_range(text: &str, total: u64) -> Result<(u64, u64)> {
    let bad = || Error::new(Code::InvalidPath, text.to_owned());
    let spec = text.trim().strip_prefix("bytes=").ok_or_else(bad)?;
    let (from, to) = spec.split(',').next().unwrap_or("").split_once('-').ok_or_else(bad)?;
    let number = |s: &str| s.trim().parse::<u64>().map_err(|_| bad());
    let last = total.checked_sub(1).ok_or_else(bad)?;
    let (start, end) = match (from.trim(), to.trim()) {
        ("", suffix) => (total.saturating_sub(number(suffix)?), last),
        (from, "") => (number(from)?, last),
        (from, to) => (number(from)?, number(to)?.min(last)),
    };
    if start > end || start > last {
        return Err(bad());
    }
    Ok((start, end))
}

/// What Windows shows for a file in its large icon views, as a BMP file.
pub fn thumbnail(path: &Path, size: u32) -> Option<Vec<u8>> {
    Some(platform::thumbnail(path, size.clamp(32, 1024))?.into_bmp())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn extensions_are_normalized() {
        assert_eq!(extension(" .INI "), Some("ini".into()));
        assert_eq!(extension("tar.gz"), None);
        for bad in ["", ".", "a/b", "a\\b", "a:b", "a b", "\0"] {
            assert_eq!(extension(bad), None, "{bad:?}");
        }
        let s = PreviewSettings {
            types: [(".Ini".to_owned(), Kind::Text), ("..".to_owned(), Kind::Image)].into(),
            sniff_text: false,
        };
        assert_eq!(s.normalized().types, [("ini".to_owned(), Kind::Text)].into());
    }

    #[test]
    fn text_is_decoded_and_binary_is_not() {
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str, bytes: &[u8]| {
            let path = dir.path().join(name);
            fs::write(&path, bytes).unwrap();
            text(&path, false).unwrap()
        };
        let plain = file("a.ini", "[섹션]\r\nkey=값\r\n".as_bytes());
        assert_eq!((plain.text.as_str(), plain.truncated, plain.binary), ("[섹션]\r\nkey=값\r\n", false, false));
        assert_eq!(file("bom.txt", b"\xef\xbb\xbfhi").text, "hi");
        let utf16: Vec<u8> = "\u{feff}한글 ini".encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert_eq!(file("u16.ini", &utf16).text, "한글 ini");
        assert!(file("a.bin", b"MZ\x90\0\x03\0\0\0").binary);
        let forced = text(&dir.path().join("a.bin"), true).unwrap();
        assert_eq!((forced.text.as_str(), forced.binary), ("MZ\u{fffd}\u{2400}\u{3}\u{2400}\u{2400}\u{2400}", false));
        assert_eq!(file("empty.txt", b"").text, "");
        assert!(text(dir.path(), false).is_err());
    }

    #[test]
    fn long_text_is_cut_between_characters() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("long.log");
        // Three bytes each, so the limit falls inside one.
        fs::write(&path, "가".repeat(TEXT_LIMIT / 3 + 10)).unwrap();
        let t = text(&path, false).unwrap();
        assert!(t.truncated && !t.binary);
        assert_eq!(t.text.chars().count(), TEXT_LIMIT / 3);
        assert!(t.text.chars().all(|c| c == '가'));
    }

    #[test]
    fn ranges_are_read_and_checked() {
        assert_eq!(parse_range("bytes=0-", 10).unwrap(), (0, 9));
        assert_eq!(parse_range("bytes=2-4", 10).unwrap(), (2, 4));
        assert_eq!(parse_range("bytes=5-100", 10).unwrap(), (5, 9));
        assert_eq!(parse_range("bytes=-3", 10).unwrap(), (7, 9));
        for bad in ["", "bytes=", "bytes=4-2", "bytes=10-", "items=0-1", "bytes=x-1"] {
            assert!(parse_range(bad, 10).is_err(), "{bad}");
        }
        assert!(parse_range("bytes=0-", 0).is_err());

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v.mp4");
        fs::write(&path, b"0123456789").unwrap();
        let part = read(&path, Media::Video, Some("bytes=3-5")).unwrap();
        assert_eq!(part, Part { bytes: b"345".to_vec(), start: 3, total: 10, partial: true });
        let first = read(&path, Media::Video, None).unwrap();
        assert_eq!((first.bytes.len(), first.partial), (10, true));
        let whole = read(&path, Media::Image, None).unwrap();
        assert_eq!((whole.bytes.len(), whole.partial), (10, false));
        fs::write(&path, b"").unwrap();
        assert_eq!(read(&path, Media::Image, None).unwrap().bytes, b"");
    }

    #[test]
    fn content_types_stay_within_their_kind() {
        assert_eq!(Media::Image.content_type("ini", b"\x89PNG\r\n"), "image/png");
        assert_eq!(Media::Image.content_type("x", b"<?xml?><svg xmlns=''/>"), "image/svg+xml");
        assert_eq!(Media::Image.content_type("html", b"<html><script>"), "image/png");
        assert_eq!(Media::Pdf.content_type("html", b"<html>"), "application/pdf");
        assert_eq!(Media::Video.content_type("webm", b""), "video/webm");
        assert_eq!(Media::Audio.content_type("flac", b""), "audio/flac");
        assert_eq!(Media::parse("text"), None);
    }
}
