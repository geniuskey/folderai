//! An image's size, bits per pixel and format, read from its header, as an
//! image viewer shows them: `1024x572 24b webp`. Only the start of the file
//! is read, and for a JPEG only its segment headers.

use crate::{platform, Result};
use serde::Serialize;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageInfo {
    pub width: u32,
    pub height: u32,
    /// Bits per pixel over all channels: 24 for RGB, 32 with alpha.
    pub bits: Option<u16>,
    /// What the bytes are, whatever the extension says.
    pub format: &'static str,
}

/// Enough for every header here but a JPEG's and an AVIF's, which are searched.
const HEAD: u64 = 64 << 10;

/// `None` if the file is not an image that is known here.
pub fn read(path: &Path) -> Result<Option<ImageInfo>> {
    let mut file = platform::open_present(path)?;
    Ok(info(&mut file))
}

pub fn info<R: Read + Seek>(file: &mut R) -> Option<ImageInfo> {
    let mut head = Vec::new();
    file.by_ref().take(HEAD).read_to_end(&mut head).ok()?;
    match head.as_slice() {
        [0x89, b'P', b'N', b'G', ..] => png(&head),
        [0xff, 0xd8, 0xff, ..] => jpeg(file),
        [b'G', b'I', b'F', b'8', ..] => gif(&head),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => webp(&head),
        [b'B', b'M', ..] => bmp(&head, 0, "bmp"),
        [0, 0, 1, 0, ..] => ico(file, &head, "ico"),
        [0, 0, 2, 0, ..] => ico(file, &head, "cur"),
        [_, _, _, _, b'f', b't', b'y', b'p', b'a', b'v', b'i', b'f' | b's', ..] => avif(&head),
        _ => None,
    }
}

fn u16_le(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}
fn u16_be(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(b.get(at..at + 2)?.try_into().ok()?))
}
fn u24_le(b: &[u8], at: usize) -> Option<u32> {
    let s = b.get(at..at + 3)?;
    Some(u32::from(s[0]) | u32::from(s[1]) << 8 | u32::from(s[2]) << 16)
}
fn u32_le(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}
fn u32_be(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

fn sized(width: u32, height: u32, bits: Option<u16>, format: &'static str) -> Option<ImageInfo> {
    (width > 0 && height > 0).then_some(ImageInfo { width, height, bits, format })
}

fn png(b: &[u8]) -> Option<ImageInfo> {
    let depth = u16::from(*b.get(24)?);
    let channels = match b.get(25)? {
        0 | 3 => 1, // gray, or a palette
        2 => 3,
        4 => 2,
        6 => 4,
        _ => return None,
    };
    sized(u32_be(b, 16)?, u32_be(b, 20)?, Some(depth * channels), "png")
}

fn gif(b: &[u8]) -> Option<ImageInfo> {
    let packed = *b.get(10)?;
    // The size of the global color table, or the color resolution without one.
    let bits = if packed & 0x80 != 0 { (packed & 7) + 1 } else { ((packed >> 4) & 7) + 1 };
    sized(u16_le(b, 6)?.into(), u16_le(b, 8)?.into(), Some(bits.into()), "gif")
}

fn webp(b: &[u8]) -> Option<ImageInfo> {
    match b.get(12..16)? {
        b"VP8 " => {
            (b.get(23..26)? == [0x9d, 0x01, 0x2a]).then_some(())?;
            let w = u16_le(b, 26)? & 0x3fff;
            let h = u16_le(b, 28)? & 0x3fff;
            sized(w.into(), h.into(), Some(24), "webp")
        }
        b"VP8L" => {
            (*b.get(20)? == 0x2f).then_some(())?;
            let v = u32_le(b, 21)?;
            let alpha = v >> 28 & 1 != 0;
            sized((v & 0x3fff) + 1, (v >> 14 & 0x3fff) + 1, Some(if alpha { 32 } else { 24 }), "webp")
        }
        b"VP8X" => {
            let alpha = b.get(20)? & 0x10 != 0;
            sized(u24_le(b, 24)? + 1, u24_le(b, 27)? + 1, Some(if alpha { 32 } else { 24 }), "webp")
        }
        _ => None,
    }
}

/// A BMP file at `at`, or with `at` past its file header, the DIB inside an icon.
fn bmp(b: &[u8], at: usize, format: &'static str) -> Option<ImageInfo> {
    let dib = if format == "bmp" { at + 14 } else { at };
    let (w, h, bits) = if u32_le(b, dib)? == 12 {
        (u16_le(b, dib + 4)?.into(), u16_le(b, dib + 6)?.into(), u16_le(b, dib + 10)?)
    } else {
        let w = u32_le(b, dib + 4)? as i32;
        let h = u32_le(b, dib + 8)? as i32;
        (w.unsigned_abs(), h.unsigned_abs(), u16_le(b, dib + 14)?)
    };
    sized(w, h, (bits > 0).then_some(bits), format)
}

/// The largest picture in it.
fn ico<R: Read + Seek>(file: &mut R, b: &[u8], format: &'static str) -> Option<ImageInfo> {
    let count = usize::from(u16_le(b, 4)?);
    let side = |v: u8| if v == 0 { 256 } else { u32::from(v) };
    let (_, entry) = (0..count)
        .filter_map(|i| {
            let e = b.get(6 + i * 16..6 + (i + 1) * 16)?;
            Some((side(e[0]) * side(e[1]) * 64 + u32::from(u16_le(e, 6)?), e))
        })
        .max_by_key(|(rank, _)| *rank)?;
    let (w, h) = (side(entry[0]), side(entry[1]));
    let mut bits = u16_le(entry, 6)?;
    if bits == 0 {
        // Left out, so it is in the picture itself: a PNG or a DIB.
        file.seek(SeekFrom::Start(u32_le(entry, 12)?.into())).ok()?;
        let mut inner = [0; 32];
        file.read_exact(&mut inner).ok()?;
        let found = if inner.starts_with(&[0x89, b'P', b'N', b'G']) { png(&inner) } else { bmp(&inner, 0, format) };
        bits = found?.bits?;
    }
    sized(w, h, Some(bits), format)
}

/// Walks the segments to the frame header, seeking past the rest, which may be
/// large: Exif with its own thumbnail, or a color profile.
fn jpeg<R: Read + Seek>(file: &mut R) -> Option<ImageInfo> {
    let mut at = 2u64;
    for _ in 0..1024 {
        file.seek(SeekFrom::Start(at)).ok()?;
        let mut marker = [0; 2];
        file.read_exact(&mut marker).ok()?;
        if marker[0] != 0xff {
            return None;
        }
        match marker[1] {
            // Fill bytes before a marker.
            0xff => {
                at += 1;
                continue;
            }
            0x01 | 0xd0..=0xd7 => {
                at += 2;
                continue;
            }
            0xd9 | 0xda => return None,
            _ => {}
        }
        let mut len = [0; 2];
        file.read_exact(&mut len).ok()?;
        let len = u16::from_be_bytes(len);
        if matches!(marker[1], 0xc0..=0xcf) && !matches!(marker[1], 0xc4 | 0xc8 | 0xcc) {
            let mut frame = [0; 6];
            file.read_exact(&mut frame).ok()?;
            let bits = u16::from(frame[0]) * u16::from(frame[5]);
            return sized(u16_be(&frame, 3)?.into(), u16_be(&frame, 1)?.into(), Some(bits), "jpg");
        }
        at += 2 + u64::from(len);
    }
    None
}

/// The first image's spatial extent and bits per channel, wherever the boxes are.
fn avif(b: &[u8]) -> Option<ImageInfo> {
    let find = |tag: &[u8]| b.windows(4).position(|w| w == tag);
    let ispe = find(b"ispe")?;
    let (w, h) = (u32_be(b, ispe + 8)?, u32_be(b, ispe + 12)?);
    let bits = find(b"pixi").and_then(|p| {
        let n = usize::from(*b.get(p + 8)?);
        Some(b.get(p + 9..p + 9 + n)?.iter().map(|&c| u16::from(c)).sum())
    });
    sized(w, h, bits, "avif")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn of(bytes: &[u8]) -> Option<ImageInfo> {
        info(&mut Cursor::new(bytes))
    }
    fn is(width: u32, height: u32, bits: Option<u16>, format: &'static str) -> Option<ImageInfo> {
        Some(ImageInfo { width, height, bits, format })
    }

    #[test]
    fn png_counts_every_channel() {
        let mut b = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
        b.extend_from_slice(&1024u32.to_be_bytes());
        b.extend_from_slice(&572u32.to_be_bytes());
        b.extend_from_slice(&[8, 6, 0, 0, 0]);
        assert_eq!(of(&b), is(1024, 572, Some(32), "png"));
        b[25] = 2;
        assert_eq!(of(&b), is(1024, 572, Some(24), "png"));
        b[25] = 3;
        assert_eq!(of(&b), is(1024, 572, Some(8), "png"));
    }

    #[test]
    fn jpeg_skips_to_the_frame() {
        let mut b = vec![0xff, 0xd8, 0xff, 0xe1, 0x01, 0x02];
        b.extend(std::iter::repeat_n(0, 0x0100));
        b.extend_from_slice(&[0xff, 0xff, 0xc2, 0x00, 0x11, 8, 0x02, 0x3c, 0x04, 0x00, 3]);
        b.extend_from_slice(&[0; 12]);
        assert_eq!(of(&b), is(1024, 572, Some(24), "jpg"));
    }

    #[test]
    fn webp_has_three_kinds() {
        let riff = |chunk: &[u8], body: &[u8]| [b"RIFF\0\0\0\0WEBP", chunk, b"\0\0\0\0", body].concat();
        let lossy = riff(b"VP8 ", &[0, 0, 0, 0x9d, 0x01, 0x2a, 0x00, 0x04, 0x3c, 0x02]);
        assert_eq!(of(&lossy), is(1024, 572, Some(24), "webp"));
        let v = 1023u32 | 571 << 14 | 1 << 28;
        let lossless = riff(b"VP8L", &[[0x2f].as_slice(), &v.to_le_bytes()].concat());
        assert_eq!(of(&lossless), is(1024, 572, Some(32), "webp"));
        let extended = riff(b"VP8X", &[0, 0, 0, 0, 0xff, 0x03, 0, 0x3b, 0x02, 0]);
        assert_eq!(of(&extended), is(1024, 572, Some(24), "webp"));
    }

    #[test]
    fn gif_bmp_and_ico() {
        assert_eq!(of(b"GIF89a\x00\x04\x3c\x02\xf7\0\0"), is(1024, 572, Some(8), "gif"));

        let mut bmp = vec![0; 54];
        bmp[..2].copy_from_slice(b"BM");
        bmp[14] = 40;
        bmp[18..22].copy_from_slice(&1024i32.to_le_bytes());
        bmp[22..26].copy_from_slice(&(-572i32).to_le_bytes());
        bmp[28] = 24;
        assert_eq!(of(&bmp), is(1024, 572, Some(24), "bmp"));

        let mut ico = vec![0, 0, 1, 0, 2, 0];
        ico.extend_from_slice(&[16, 16, 0, 0, 1, 0, 32, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        ico.extend_from_slice(&[0, 0, 0, 0, 1, 0, 32, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(of(&ico), is(256, 256, Some(32), "ico"));
    }

    #[test]
    fn avif_reads_its_boxes() {
        let mut b = b"\0\0\0\x1cftypavif".to_vec();
        b.extend_from_slice(&[0; 20]);
        b.extend_from_slice(b"\0\0\0\x14ispe\0\0\0\0");
        b.extend_from_slice(&1024u32.to_be_bytes());
        b.extend_from_slice(&572u32.to_be_bytes());
        b.extend_from_slice(b"\0\0\0\x10pixi\0\0\0\0\x03\x0a\x0a\x0a");
        assert_eq!(of(&b), is(1024, 572, Some(30), "avif"));
    }

    #[test]
    fn other_files_are_not_images() {
        assert_eq!(of(b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>"), None);
        assert_eq!(of(b""), None);
        assert_eq!(of(&[0x89, b'P', b'N', b'G']), None);
    }
}
