//! Reading the bytes of a file as text, for search, preview and the assistant.

use crate::platform;
use encoding_rs::{Encoding, EUC_KR, UTF_16BE, UTF_16LE, UTF_8};

type Decoder = fn(&[u8]) -> Option<String>;

/// The encoding a text was read in: an encoding's WHATWG name, such as
/// `EUC-KR` for CP949, or [`SYSTEM`] for the system's code page.
pub(crate) type Label = &'static str;

/// The system's code page, as Windows reads it.
pub(crate) const SYSTEM: Label = "system";

/// Text never has NUL, and has few other control characters.
pub(crate) fn looks_binary(bytes: &[u8]) -> bool {
    let head = &bytes[..bytes.len().min(8192)];
    let control = head.iter().filter(|&&b| b < 0x20 && !b"\t\n\r\x0c\x1b".contains(&b)).count();
    head.contains(&0) || control * 20 > head.len()
}

/// Whether the bytes start with a byte order mark for UTF-16, where NUL is
/// part of the text.
pub(crate) fn is_utf16(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0xff, 0xfe]) || bytes.starts_with(&[0xfe, 0xff])
}

/// UTF-8, UTF-16 with a byte order mark, CP949, or the system's code page.
/// `None` if it does not look like text. When the bytes are `cut` from a
/// longer file, a character they end in the middle of is left out.
pub(crate) fn decode(bytes: &[u8], cut: bool) -> Option<String> {
    detect(bytes, cut).map(|(text, _)| text)
}

/// Like [`decode`], and also which encoding it took the bytes to be in.
pub(crate) fn detect(bytes: &[u8], cut: bool) -> Option<(String, Label)> {
    decode_with(bytes, cut, platform::is_korean_system() != Some(false))
}

/// The bytes in an encoding the user chose, by any of its WHATWG labels,
/// even if they don't look like text. A byte order mark for it is left out,
/// and so is a character the bytes end in the middle of if they are `cut`.
/// `None` if no encoding goes by that label.
pub(crate) fn decode_as(bytes: &[u8], cut: bool, label: &str) -> Option<(String, Label)> {
    if label == SYSTEM {
        let text = platform::ansi_text(bytes).or_else(|| cut.then(|| platform::ansi_text(&bytes[..bytes.len() - 1])).flatten());
        return Some((text.unwrap_or_else(|| String::from_utf8_lossy(bytes).into_owned()), SYSTEM));
    }
    let encoding = Encoding::for_label(label.as_bytes())?;
    // Text in UTF-16 without a byte order mark is read as it was asked for.
    let mut decoder = encoding.new_decoder_with_bom_removal();
    let mut text = String::with_capacity(decoder.max_utf8_buffer_length(bytes.len())?);
    let _ = decoder.decode_to_string(bytes, &mut text, !cut);
    Some((text, encoding.name()))
}

/// The encoding a Windows code page stands for, if it is one of those that
/// programs that are not Unicode use.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn code_page(page: u32) -> Option<&'static Encoding> {
    let label = match page {
        932 => "shift_jis".to_owned(),
        936 => "gbk".to_owned(),
        949 => "windows-949".to_owned(),
        950 => "big5".to_owned(),
        866 => "ibm866".to_owned(),
        874 | 1250..=1258 => format!("windows-{page}"),
        _ => return None,
    };
    Encoding::for_label(label.as_bytes())
}

/// UTF-16 without a byte order mark, as some Windows tools write it: most
/// characters are ASCII, so every other byte is NUL, and few other bytes are,
/// such as the low byte of 글, U+AE00.
fn bomless_utf16(bytes: &[u8]) -> Option<&'static Encoding> {
    let head = &bytes[..bytes.len().min(8192) & !1];
    if head.len() < 4 {
        return None;
    }
    let zeros = |odd: usize| head.iter().skip(odd).step_by(2).filter(|&&b| b == 0).count();
    let (even, odd) = (zeros(0), zeros(1));
    let pairs = head.len() / 2;
    let encoding = match (even, odd) {
        (few, many) if many * 2 >= pairs && few * 8 <= pairs => UTF_16LE,
        (many, few) if many * 2 >= pairs && few * 8 <= pairs => UTF_16BE,
        _ => return None,
    };
    let (text, errors) = encoding.decode_without_bom_handling(&bytes[..bytes.len() & !1]);
    (!errors && !looks_binary(text.as_bytes())).then_some(encoding)
}

/// Windows-1252 accepts every byte, even a whole Korean document. Prefer
/// strict CP949 when two adjacent Hangul syllables use four high bytes.
/// Isolated western accents followed by ASCII letters are ambiguous.
fn korean_on_western_windows(bytes: &[u8]) -> bool {
    let mut pairs = bytes.windows(4).filter(|w| w.iter().all(|b| *b >= 0x80));
    pairs.any(|pair| {
        EUC_KR.decode_without_bom_handling_and_without_replacement(pair)
            .is_some_and(|text| text.chars().all(|c| ('가'..='힣').contains(&c)))
    })
}

/// Korean text in CP949 is tried before the system's code page on a Korean
/// system, where they are the same, or where the code page is unknown.
fn decode_with(bytes: &[u8], cut: bool, korean_first: bool) -> Option<(String, Label)> {
    let utf16 = |bytes: &[u8], unit: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = bytes.as_chunks().0.iter().map(|b| unit(*b)).collect();
        let units = match units.last() {
            Some(0xd800..=0xdbff) if cut => &units[..units.len() - 1],
            _ => &units[..],
        };
        String::from_utf16_lossy(units)
    };
    match bytes {
        [0xff, 0xfe, rest @ ..] => return Some((utf16(rest, u16::from_le_bytes), UTF_16LE.name())),
        [0xfe, 0xff, rest @ ..] => return Some((utf16(rest, u16::from_be_bytes), UTF_16BE.name())),
        _ => {}
    }
    let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
    if looks_binary(bytes) {
        return bomless_utf16(bytes).and_then(|encoding| decode_as(bytes, cut, encoding.name()));
    }
    match std::str::from_utf8(bytes) {
        Ok(text) => return Some((text.to_owned(), UTF_8.name())),
        Err(e) if cut && e.error_len().is_none() => {
            return Some((String::from_utf8_lossy(&bytes[..e.valid_up_to()]).into_owned(), UTF_8.name()));
        }
        Err(_) => {}
    }
    let korean = |b: &[u8]| EUC_KR.decode_without_bom_handling_and_without_replacement(b).map(|t| t.into_owned());
    let system = platform::ansi_encoding().map_or(SYSTEM, Encoding::name);
    let tries: [(Decoder, Label); 2] = [(korean, EUC_KR.name()), (platform::ansi_text, system)];
    let korean_first = korean_first || (system == "windows-1252" && korean_on_western_windows(bytes));
    let tries = if korean_first { tries } else { [tries[1], tries[0]] };
    // CP949 characters are at most two bytes long.
    let text = tries.iter().find_map(|(f, label)| {
        f(bytes).or_else(|| cut.then(|| f(&bytes[..bytes.len() - 1])).flatten()).map(|text| (text, *label))
    });
    Some(text.unwrap_or_else(|| (String::from_utf8_lossy(bytes).into_owned(), UTF_8.name())))
}

/// The start of a text, cut to a number of characters.
pub(crate) fn head(text: &str, chars: usize) -> &str {
    text.char_indices().nth(chars).map_or(text, |(i, _)| &text[..i])
}

#[cfg(test)]
mod tests {
    use super::*;

    // "한글 문서" in CP949.
    const CP949: &[u8] = b"\xc7\xd1\xb1\xdb \xb9\xae\xbc\xad";

    #[test]
    fn western_code_pages_do_not_hide_korean_text() {
        assert!(korean_on_western_windows(CP949));
        assert!(!korean_on_western_windows(b"caf\xe9, d\xe9j\xe0 vu"));
        assert!(!korean_on_western_windows(b"\x93\xfa\x96\x7b\x8c\xea"));
        if platform::ansi_encoding().is_some_and(|e| e.name() == "windows-1252") {
            assert_eq!(decode_with(CP949, false, false), Some(("한글 문서".into(), "EUC-KR")));
            assert_eq!(decode_with(b"caf\xe9", false, false), Some(("café".into(), "windows-1252")));
        }
    }

    #[test]
    fn encodings_are_told_apart() {
        let decode = |b: &[u8]| decode_with(b, false, true).map(|(text, _)| text);
        assert_eq!(decode(b"\xef\xbb\xbfa\xed\x95\x9c").as_deref(), Some("a한"));
        assert_eq!(decode(b"\xff\xfe\x5c\xd5").as_deref(), Some("한"));
        assert_eq!(decode(b"\xfe\xff\xd5\x5c\x00").as_deref(), Some("한"));
        assert_eq!(decode("한글".as_bytes()).as_deref(), Some("한글"));
        assert_eq!(decode(CP949).as_deref(), Some("한글 문서"));
        // "똠방각하" uses characters only in CP949, not in EUC-KR.
        assert_eq!(decode(b"\x8c\x63\xb9\xe6\xb0\xa2\xc7\xcf").as_deref(), Some("똠방각하"));
        assert_eq!(decode(b"MZ\x90\0\x03\0\0\0"), None);
        assert_eq!(decode(b"\x01\x02\x03\x04\x05ab"), None);
        assert_eq!(decode(b"").as_deref(), Some(""));
    }

    #[test]
    fn a_cut_character_is_left_out() {
        let cut = |b: &[u8]| decode_with(b, true, true).map(|(text, _)| text);
        assert_eq!(cut(&CP949[..3]).as_deref(), Some("한"));
        assert_eq!(cut(&"가나".as_bytes()[..4]).as_deref(), Some("가"));
        assert_eq!(cut(&"\u{feff}a😀".encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<_>>()[..6]).as_deref(), Some("a"));
    }

    #[test]
    fn the_encoding_read_is_named() {
        let label = |b: &[u8]| decode_with(b, false, true).map(|(_, label)| label);
        assert_eq!(label(b"a\r\nb"), Some("UTF-8"));
        assert_eq!(label(CP949), Some("EUC-KR"));
        assert_eq!(label(b"\xff\xfea\0"), Some("UTF-16LE"));
    }

    #[test]
    fn code_pages_are_named() {
        assert_eq!(code_page(949).map(Encoding::name), Some("EUC-KR"));
        assert_eq!(code_page(932).map(Encoding::name), Some("Shift_JIS"));
        assert_eq!(code_page(1252).map(Encoding::name), Some("windows-1252"));
        assert_eq!(code_page(65001), None);
    }

    #[test]
    fn utf16_without_a_byte_order_mark_is_found() {
        let le: Vec<u8> = "key=값\r\n".encode_utf16().flat_map(u16::to_le_bytes).collect();
        let be: Vec<u8> = "key=값\r\n".encode_utf16().flat_map(u16::to_be_bytes).collect();
        assert_eq!(decode_with(&le, false, true), Some(("key=값\r\n".into(), "UTF-16LE")));
        assert_eq!(decode_with(&be, false, true), Some(("key=값\r\n".into(), "UTF-16BE")));
        assert_eq!(decode_with(&le[..7], true, true), Some(("key".into(), "UTF-16LE")));
        assert_eq!(decode_with(b"MZ\x90\0\x03\0\0\0", false, true), None);
    }

    #[test]
    fn text_is_read_in_a_chosen_encoding() {
        assert_eq!(decode_as(CP949, false, "windows-949"), Some(("한글 문서".into(), "EUC-KR")));
        // "日本" in Shift_JIS, then cut in the middle of a character.
        assert_eq!(decode_as(b"\x93\xfa\x96\x7b", false, "shift_jis"), Some(("日本".into(), "Shift_JIS")));
        assert_eq!(decode_as(b"\x93\xfa\x96", true, "shift_jis"), Some(("日".into(), "Shift_JIS")));
        assert_eq!(decode_as(b"caf\xe9", false, "latin1"), Some(("café".into(), "windows-1252")));
        assert_eq!(decode_as(b"\xef\xbb\xbfhi", false, "utf-8"), Some(("hi".into(), "UTF-8")));
        assert_eq!(decode_as(b"h\0i\0", false, "utf-16le"), Some(("hi".into(), "UTF-16LE")));
        assert_eq!(decode_as(b"hi", false, "nonsense"), None);
    }

    #[test]
    fn text_is_cut_between_characters() {
        assert_eq!(head("한글 문서", 2), "한글");
        assert_eq!(head("ab", 5), "ab");
    }
}
