//! The text of Hangul documents in the binary format of Hangul 5.0 and later
//! (`.hwp`), including that in tables, notes, headers and text boxes.
//!
//! The file holds streams like a small disk. `FileHeader` says how the rest is
//! stored, and each `BodyText/Section<n>` is a row of records, usually
//! compressed. One kind of record has the text of a paragraph, and those of a
//! table follow the paragraph it stands in.
//!
//! Files come from anywhere, so this is only for helpers (see `contents`).

use crate::contents::Contents;
use crate::platform;
use std::io::{self, Read, Seek};
use std::path::Path;

const SIGNATURE: &[u8] = b"HWP Document File";
/// Where `FileHeader` has its flags.
const FLAGS: usize = 36;
const COMPRESSED: u32 = 1;
/// A password, a document for distribution only, DRM, or a certificate, whose
/// text is encrypted.
const LOCKED: u32 = 1 << 1 | 1 << 2 | 1 << 4 | 1 << 8 | 1 << 10;
const PARAGRAPH: u32 = 0x10 + 51;
/// A record this long has its real size after its head.
const LONG: u32 = 0xfff;
/// Bytes read of all sections, unpacked.
const MAX_BODY: u64 = 256 << 20;

/// The text of a document, a paragraph to a line and about `limit` bytes of it.
/// `None` if it is locked, damaged, or of an older Hangul.
pub(crate) fn read(path: &Path, limit: usize) -> Option<Contents> {
    text(platform::open_present(path).ok()?, limit)
}

fn text(file: impl Read + Seek, limit: usize) -> Option<Contents> {
    let mut file = cfb::CompoundFile::open(file).ok()?;
    let mut head = Vec::new();
    file.open_stream("/FileHeader").ok()?.take(256).read_to_end(&mut head).ok()?;
    let flags = u32::from_le_bytes(head.get(FLAGS..FLAGS + 4)?.try_into().ok()?);
    if !head.starts_with(SIGNATURE) || flags & LOCKED != 0 {
        return None;
    }
    let (mut text, mut whole, mut left) = (String::new(), true, MAX_BODY);
    for n in 0.. {
        let name = format!("/BodyText/Section{n}");
        if !file.is_stream(&name) {
            break;
        }
        let Ok(stream) = file.open_stream(&name) else {
            whole = false;
            continue;
        };
        let stream: Box<dyn Read + '_> =
            if flags & COMPRESSED != 0 { Box::new(flate2::read::DeflateDecoder::new(stream)) } else { Box::new(stream) };
        let mut records = io::BufReader::new(stream.take(left));
        // What comes before damage is still good.
        whole &= section(&mut records, limit, &mut text).unwrap_or(false);
        left = records.get_ref().limit();
        if left == 0 || text.len() >= limit {
            whole = false;
            break;
        }
    }
    Some(Contents { text, whole })
}

/// Adds the paragraphs of a section, and says whether these are all.
fn section(records: &mut impl Read, limit: usize, text: &mut String) -> io::Result<bool> {
    loop {
        let mut head = Vec::new();
        if records.by_ref().take(4).read_to_end(&mut head)? == 0 {
            return Ok(true);
        }
        let Ok(head) = <[u8; 4]>::try_from(head) else { return Ok(false) };
        let head = u32::from_le_bytes(head);
        let mut size = head >> 20;
        if size == LONG {
            let mut long = [0; 4];
            records.read_exact(&mut long)?;
            size = u32::from_le_bytes(long);
        }
        let mut record = records.by_ref().take(size.into());
        if head & 0x3ff == PARAGRAPH {
            let mut bytes = Vec::new();
            record.read_to_end(&mut bytes)?;
            paragraph(&bytes, text);
            text.push('\n');
        } else {
            io::copy(&mut record, &mut io::sink())?;
        }
        if record.limit() > 0 || text.len() >= limit {
            return Ok(false);
        }
    }
}

/// UTF-16 in which the codes below a space stand for something else: a few for
/// one letter, and the others, with the seven units after them, for a table,
/// a field and the like.
fn paragraph(bytes: &[u8], text: &mut String) {
    let units: Vec<u16> = bytes.as_chunks().0.iter().map(|&unit| u16::from_le_bytes(unit)).collect();
    let mut shown = Vec::with_capacity(units.len());
    let mut at = 0;
    while let Some(&unit) = units.get(at) {
        let letter = match unit {
            9 => Some('\t'),
            10 => Some('\n'),
            24 => Some('-'),
            30 | 31 => Some(' '),
            _ => None,
        };
        match letter {
            Some(letter) => shown.push(letter as u16),
            None if unit >= 32 => shown.push(unit),
            None => {}
        }
        at += if matches!(unit, 1..=9 | 11 | 12 | 14..=23) { 8 } else { 1 };
    }
    text.push_str(&String::from_utf16_lossy(&shown));
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::{Cursor, Write};

    fn record(tag: u32, level: u32, data: &[u8]) -> Vec<u8> {
        let size = (data.len() as u32).min(LONG);
        let mut record = (tag | level << 10 | size << 20).to_le_bytes().to_vec();
        if size == LONG {
            record.extend((data.len() as u32).to_le_bytes());
        }
        record.extend(data);
        record
    }

    /// A section with a paragraph for each text, whose head and shape come around it.
    fn section_of(paragraphs: &[&str]) -> Vec<u8> {
        let one = |text: &&str| {
            let units: Vec<u8> = text.encode_utf16().chain([13]).flat_map(u16::to_le_bytes).collect();
            [record(66, 0, &[0; 24]), record(PARAGRAPH, 1, &units), record(68, 1, &[0; 8])].concat()
        };
        paragraphs.iter().flat_map(one).collect()
    }

    fn file(flags: u32, sections: &[Vec<u8>]) -> Vec<u8> {
        let mut file = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
        let mut head = [0; 256];
        head[..SIGNATURE.len()].copy_from_slice(SIGNATURE);
        head[32..36].copy_from_slice(&0x0500_0300u32.to_le_bytes());
        head[FLAGS..FLAGS + 4].copy_from_slice(&flags.to_le_bytes());
        file.create_stream("/FileHeader").unwrap().write_all(&head).unwrap();
        file.create_storage("/BodyText").unwrap();
        for (n, section) in sections.iter().enumerate() {
            let mut stored = section.clone();
            if flags & COMPRESSED != 0 {
                let mut packed = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
                packed.write_all(section).unwrap();
                stored = packed.finish().unwrap();
            }
            file.create_stream(format!("/BodyText/Section{n}")).unwrap().write_all(&stored).unwrap();
        }
        file.flush().unwrap();
        file.into_inner().into_inner()
    }

    /// A document as Hangul stores it, with a paragraph for each text.
    pub(crate) fn hwp_of(paragraphs: &[&str]) -> Vec<u8> {
        file(COMPRESSED, &[section_of(paragraphs)])
    }

    fn read(file: &[u8]) -> Option<(String, bool)> {
        text(Cursor::new(file), usize::MAX).map(|c| (c.text, c.whole))
    }

    #[test]
    fn paragraphs_of_all_sections_are_read_in_order() {
        let sections: Vec<_> = (0..11).map(|n| section_of(&[&format!("{n}장")])).collect();
        let all: String = (0..11).map(|n| format!("{n}장\n")).collect();
        for flags in [0, COMPRESSED] {
            assert_eq!(read(&file(flags, &sections)), Some((all.clone(), true)));
        }
        // Longer than the head of a record can say.
        let long = "임대차 계약 ".repeat(1000);
        assert_eq!(read(&hwp_of(&[&long, "끝 😀"])), Some((format!("{long}\n끝 😀\n"), true)));
        assert_eq!(read(&hwp_of(&[])), Some((String::new(), true)));
    }

    #[test]
    fn what_stands_for_tables_and_fields_is_left_out() {
        // Its first and last unit are the code, and those between are no text.
        let control = |code: u16| -> String {
            let units = [code, 0x7462, 0x6c20, 0x41, 0x42, 0, 0, code];
            String::from_utf16(&units).unwrap()
        };
        let line = format!("{}{}표{} 앞{}뒤{}", control(2), control(3), control(4), control(11), control(16));
        let signs = format!("가{}나\n다\u{18}라\u{1e}마\u{1f}바\u{19}사", control(9));
        assert_eq!(read(&hwp_of(&[&line, &signs, "칸"])), Some(("표 앞뒤\n가\t나\n다-라 마 바사\n칸\n".into(), true)));
        // One that is cut off ends the paragraph.
        assert_eq!(read(&hwp_of(&["가\u{b}나"])), Some(("가\n".into(), true)));
    }

    #[test]
    fn locked_older_and_other_files_have_no_text() {
        let section = [section_of(&["비밀"])];
        for bit in [1, 2, 4, 8, 10] {
            assert_eq!(read(&file(COMPRESSED | 1 << bit, &section)), None, "{bit}");
        }
        // Signed, and with a history: neither hides the text.
        assert!(read(&file(COMPRESSED | 1 << 6 | 1 << 7, &section)).is_some());
        assert_eq!(read(b"HWP Document File V3.00 \x1a\x01\x02\x03\x04\x05"), None);
        assert_eq!(read(b""), None);
        let mut other = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
        other.create_stream("/WordDocument").unwrap().write_all(b"text").unwrap();
        other.flush().unwrap();
        assert_eq!(read(&other.into_inner().into_inner()), None);
    }

    #[test]
    fn damaged_and_endless_files_give_what_they_can() {
        let whole = section_of(&["처음", "다음"]);
        let cut = whole[..whole.len() - 5].to_vec();
        assert_eq!(read(&file(0, &[cut, section_of(&["둘째 장"])])).unwrap(), ("처음\n다음\n둘째 장\n".into(), false));
        // A record that claims to be larger than the file.
        let mut huge = section_of(&["처음"]);
        huge.extend((PARAGRAPH | LONG << 20).to_le_bytes().into_iter().chain(u32::MAX.to_le_bytes()).chain([65, 0]));
        assert_eq!(read(&file(COMPRESSED, &[huge])).unwrap(), ("처음\nA\n".into(), false));
        // Only as much as asked for.
        let many = hwp_of(&["글"; 1000]);
        let some = text(Cursor::new(&many), 40).unwrap();
        assert!(!some.whole && some.text.len() < 50);
        // Broken anywhere, it neither panics nor goes on for ever.
        let good = hwp_of(&["임대차 계약서", "보증금"]);
        for at in (0..good.len()).step_by(7) {
            let _ = read(&good[..at]);
            let mut bad = good.clone();
            bad[at] ^= 0xff;
            let _ = read(&bad);
        }
    }
}
