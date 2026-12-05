//! Reads complete documents and publishes edits only if their original bytes still match.

use crate::{Code, Result, paths, platform, text};
use encoding_rs::{EUC_KR, WINDOWS_1252};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::Mutex;

pub const LIMIT: usize = 16 << 20;
static SAVES: Mutex<()> = Mutex::new(());

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Encoding {
    Utf8,
    Utf8Bom,
    Utf16Le,
    Utf16Be,
    Cp949,
    Windows1252,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Document {
    text: String,
    encoding: Encoding,
    revision: String,
}

fn read(path: &Path) -> Result<(Vec<u8>, fs::Permissions)> {
    if !fs::symlink_metadata(paths::io(path))?.is_file() {
        return Err(Code::LinkUnsupported.into());
    }
    let file = platform::open_present(path)?;
    let meta = file.metadata()?;
    if meta.len() > LIMIT as u64 {
        return Err(Code::TooLarge.into());
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(LIMIT as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > LIMIT {
        return Err(Code::TooLarge.into());
    }
    Ok((bytes, meta.permissions()))
}

fn revision(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn decode(bytes: &[u8]) -> Option<(String, Encoding)> {
    use Encoding::*;
    let utf16 = |bytes: &[u8], unit: fn([u8; 2]) -> u16, encoding| {
        let (pairs, remainder) = bytes.as_chunks();
        if !remainder.is_empty() {
            return None;
        }
        let units: Vec<_> = pairs.iter().map(|pair| unit(*pair)).collect();
        String::from_utf16(&units).ok().map(|text| (text, encoding))
    };
    match bytes {
        [0xff, 0xfe, rest @ ..] => return utf16(rest, u16::from_le_bytes, Utf16Le),
        [0xfe, 0xff, rest @ ..] => return utf16(rest, u16::from_be_bytes, Utf16Be),
        [0xef, 0xbb, 0xbf, rest @ ..] => {
            return std::str::from_utf8(rest)
                .ok()
                .map(|s| (s.to_owned(), Utf8Bom));
        }
        _ => {}
    }
    if text::looks_binary(bytes) {
        return None;
    }
    if let Ok(text) = std::str::from_utf8(bytes) {
        return Some((text.to_owned(), Utf8));
    }
    // Match the preview's interpretation before offering a lossless save.
    let preview = text::decode(bytes, false)?;
    [Cp949, Windows1252]
        .into_iter()
        .find(|&encoding| encode(&preview, encoding).is_ok_and(|encoded| encoded == bytes))
        .map(|encoding| (preview, encoding))
}

fn encode(text: &str, encoding: Encoding) -> Result<Vec<u8>> {
    use Encoding::*;
    if text.contains('\0') {
        return Err(Code::Unsupported.into());
    }
    match encoding {
        Utf8 => Ok(text.as_bytes().to_vec()),
        Utf8Bom => Ok([b"\xef\xbb\xbf", text.as_bytes()].concat()),
        Utf16Le => Ok([0xff, 0xfe]
            .into_iter()
            .chain(text.encode_utf16().flat_map(u16::to_le_bytes))
            .collect()),
        Utf16Be => Ok([0xfe, 0xff]
            .into_iter()
            .chain(text.encode_utf16().flat_map(u16::to_be_bytes))
            .collect()),
        Cp949 | Windows1252 => {
            let codec = if encoding == Cp949 {
                EUC_KR
            } else {
                WINDOWS_1252
            };
            let (bytes, _, errors) = codec.encode(text);
            if errors
                || codec
                    .decode_without_bom_handling_and_without_replacement(&bytes)
                    .as_deref()
                    != Some(text)
            {
                return Err(Code::Unsupported.into());
            }
            Ok(bytes.into_owned())
        }
    }
}

pub fn open(path: &Path) -> Result<Document> {
    let (bytes, _) = read(path)?;
    let (text, encoding) = decode(&bytes)
        .filter(|(text, _)| !text.contains('\0'))
        .ok_or(Code::Unsupported)?;
    Ok(Document {
        text,
        encoding,
        revision: revision(&bytes),
    })
}

pub fn save(path: &Path, expected: &str, text: &str, encoding: Encoding) -> Result<String> {
    if text.len() > LIMIT * 2 {
        return Err(Code::TooLarge.into());
    }
    let bytes = encode(text, encoding)?;
    if bytes.len() > LIMIT {
        return Err(Code::TooLarge.into());
    }
    let _guard = SAVES.lock().unwrap_or_else(|error| error.into_inner());
    let (original, permissions) = read(path)?;
    if revision(&original) != expected {
        return Err(Code::Changed.into());
    }
    if permissions.readonly() {
        return Err(Code::AccessDenied.into());
    }
    let parent = path.parent().ok_or(Code::InvalidPath)?;
    let mut temp = tempfile::Builder::new()
        .prefix(".folderai-edit-")
        .tempfile_in(paths::io(parent))?;
    temp.write_all(&bytes)?;
    temp.as_file().set_permissions(permissions)?;
    temp.as_file().sync_all()?;
    if read(path)?.0 != original {
        return Err(Code::Changed.into());
    }
    temp.persist(paths::io(path)).map_err(|e| e.error)?;
    Ok(revision(&bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_bom_and_line_endings_and_checks_revisions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("document.txt");
        for encoding in [
            Encoding::Utf8,
            Encoding::Utf8Bom,
            Encoding::Utf16Le,
            Encoding::Utf16Be,
        ] {
            fs::write(&path, encode("한글\r\n😀\r\n", encoding).unwrap()).unwrap();
            let document = open(&path).unwrap();
            assert_eq!(document.encoding, encoding);
            assert_eq!(document.text, "한글\r\n😀\r\n");
            let updated = save(&path, &document.revision, "수정\r\n", encoding).unwrap();
            assert_eq!(
                fs::read(&path).unwrap(),
                encode("수정\r\n", encoding).unwrap()
            );
            assert_eq!(
                save(&path, &document.revision, "stale", encoding)
                    .unwrap_err()
                    .code,
                Code::Changed
            );
            fs::write(&path, encode("외부\r\n", encoding).unwrap()).unwrap();
            assert_eq!(
                save(&path, &updated, "", encoding).unwrap_err().code,
                Code::Changed
            );
        }
    }

    #[test]
    fn rejects_invalid_text_and_legacy_encoding_loss() {
        assert!(decode(b"MZ\0image").is_none());
        assert!(decode(b"\xff\xfe\x00").is_none());
        assert!(decode(b"\xef\xbb\xbf\xff").is_none());
        assert_eq!(
            encode("한글", Encoding::Cp949).unwrap(),
            b"\xc7\xd1\xb1\xdb"
        );
        assert_eq!(
            encode("한글😀", Encoding::Cp949).unwrap_err().code,
            Code::Unsupported
        );
    }
}
