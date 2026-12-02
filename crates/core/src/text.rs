//! Reading the bytes of a file as text, for search, preview and the assistant.

use crate::platform;
use encoding_rs::EUC_KR;

type Decoder = fn(&[u8]) -> Option<String>;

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
    decode_with(bytes, cut, platform::is_korean_system() != Some(false))
}

/// Korean text in CP949 is tried before the system's code page on a Korean
/// system, where they are the same, or where the code page is unknown.
fn decode_with(bytes: &[u8], cut: bool, korean_first: bool) -> Option<String> {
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
        return None;
    }
    match std::str::from_utf8(bytes) {
        Ok(text) => return Some(text.to_owned()),
        Err(e) if cut && e.error_len().is_none() => return Some(String::from_utf8_lossy(&bytes[..e.valid_up_to()]).into_owned()),
        Err(_) => {}
    }
    let korean = |b: &[u8]| EUC_KR.decode_without_bom_handling_and_without_replacement(b).map(|t| t.into_owned());
    let tries: [Decoder; 2] = [korean, platform::ansi_text];
    let tries = if korean_first { tries } else { [tries[1], tries[0]] };
    let whole = tries.iter().find_map(|f| f(bytes));
    // CP949 characters are at most two bytes long.
    let shorter = || cut.then(|| tries.iter().find_map(|f| f(&bytes[..bytes.len() - 1]))).flatten();
    Some(whole.or_else(shorter).unwrap_or_else(|| String::from_utf8_lossy(bytes).into_owned()))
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
    fn encodings_are_told_apart() {
        let decode = |b: &[u8]| decode_with(b, false, true);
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
        let cut = |b: &[u8]| decode_with(b, true, true);
        assert_eq!(cut(&CP949[..3]).as_deref(), Some("한"));
        assert_eq!(cut(&"가나".as_bytes()[..4]).as_deref(), Some("가"));
        assert_eq!(cut(&"\u{feff}a😀".encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<_>>()[..6]).as_deref(), Some("a"));
    }

    #[test]
    fn text_is_cut_between_characters() {
        assert_eq!(head("한글 문서", 2), "한글");
        assert_eq!(head("ab", 5), "ab");
    }
}
