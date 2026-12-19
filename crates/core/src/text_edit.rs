//! Reads complete documents and publishes edits only if their original bytes still match.

use crate::ops::{self, Report};
use crate::{Code, Result, edit, paths, platform, text};
use encoding_rs::{EUC_KR, UTF_16BE, UTF_16LE, UTF_8, WINDOWS_1252};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub const LIMIT: usize = 16 << 20;
static SAVES: Mutex<()> = Mutex::new(());

/// What a document is read and saved in: a form of Unicode, or any other
/// encoding the web knows, such as CP949 or Shift_JIS.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Encoding {
    Utf8,
    Utf8Bom,
    Utf16Le,
    Utf16Be,
    /// UTF-16 without a byte order mark, as some Windows tools write it.
    Utf16LeNoBom,
    Utf16BeNoBom,
    Legacy(&'static encoding_rs::Encoding),
}

impl Encoding {
    /// `utf8`, `utf8Bom`, `utf16Le`, `utf16Be`, `utf16LeNoBom` or
    /// `utf16BeNoBom`, or any WHATWG label of
    /// another encoding, such as `shift_jis`, or `system` for the Windows
    /// code page. `cp949` and `windows1252` are what they were called before.
    pub fn parse(label: &str) -> Option<Self> {
        Some(match label {
            "utf8" => Self::Utf8,
            "utf8Bom" => Self::Utf8Bom,
            "utf16Le" => Self::Utf16Le,
            "utf16Be" => Self::Utf16Be,
            "utf16LeNoBom" => Self::Utf16LeNoBom,
            "utf16BeNoBom" => Self::Utf16BeNoBom,
            "cp949" => Self::Legacy(EUC_KR),
            "windows1252" => Self::Legacy(WINDOWS_1252),
            "system" => Self::Legacy(platform::ansi_encoding()?),
            _ => match encoding_rs::Encoding::for_label(label.as_bytes())? {
                e if e == UTF_8 => Self::Utf8,
                e if e == UTF_16LE => Self::Utf16Le,
                e if e == UTF_16BE => Self::Utf16Be,
                // Such as `replacement`, which writes UTF-8.
                e if e.output_encoding() != e => return None,
                e => Self::Legacy(e),
            },
        })
    }

    fn id(self) -> &'static str {
        match self {
            Self::Utf8 => "utf8",
            Self::Utf8Bom => "utf8Bom",
            Self::Utf16Le => "utf16Le",
            Self::Utf16Be => "utf16Be",
            Self::Utf16LeNoBom => "utf16LeNoBom",
            Self::Utf16BeNoBom => "utf16BeNoBom",
            Self::Legacy(e) => e.name(),
        }
    }

    /// The same Unicode form with a byte order mark if this one has none, or
    /// the other way round, which a file chosen to be read in may be in.
    fn sibling(self) -> Option<Self> {
        Some(match self {
            Self::Utf8 => Self::Utf8Bom,
            Self::Utf8Bom => Self::Utf8,
            Self::Utf16Le => Self::Utf16LeNoBom,
            Self::Utf16LeNoBom => Self::Utf16Le,
            Self::Utf16Be => Self::Utf16BeNoBom,
            Self::Utf16BeNoBom => Self::Utf16Be,
            Self::Legacy(_) => return None,
        })
    }
}

impl Serialize for Encoding {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(self.id())
    }
}

impl<'de> Deserialize<'de> for Encoding {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let label = String::deserialize(deserializer)?;
        Self::parse(&label).ok_or_else(|| serde::de::Error::custom(format!("unknown encoding {label}")))
    }
}

#[derive(Debug, Serialize)]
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

/// The text of a file in whatever encoding it is, to compare it by; nothing for what is not text.
pub(crate) fn text_of(path: &Path) -> Result<Option<String>> {
    let (bytes, _) = read(path)?;
    Ok(decode(&bytes).map(|(text, _)| text))
}

fn revision(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn decode(bytes: &[u8]) -> Option<(String, Encoding)> {
    use Encoding::*;
    match bytes {
        [0xff, 0xfe, ..] => return decode_in(bytes, Utf16Le).map(|text| (text, Utf16Le)),
        [0xfe, 0xff, ..] => return decode_in(bytes, Utf16Be).map(|text| (text, Utf16Be)),
        [0xef, 0xbb, 0xbf, ..] => return decode_in(bytes, Utf8Bom).map(|text| (text, Utf8Bom)),
        _ => {}
    }
    // Match the preview's interpretation before offering a lossless save.
    if text::looks_binary(bytes) {
        let encoding = match text::detect(bytes, false)?.1 {
            "UTF-16LE" => Utf16LeNoBom,
            "UTF-16BE" => Utf16BeNoBom,
            _ => return None,
        };
        return decode_in(bytes, encoding).map(|text| (text, encoding));
    }
    if let Ok(text) = std::str::from_utf8(bytes) {
        return Some((text.to_owned(), Utf8));
    }
    let (_, detected) = text::detect(bytes, false)?;
    let detected = Encoding::parse(detected).filter(|e| matches!(e, Legacy(_)));
    detected
        .into_iter()
        .chain([Legacy(EUC_KR), Legacy(WINDOWS_1252)])
        .find_map(|encoding| decode_in(bytes, encoding).map(|text| (text, encoding)))
}

/// The bytes as text in an encoding, only if saving the text in it again
/// would write the same bytes, so that what is not edited stays as it was.
fn decode_in(bytes: &[u8], encoding: Encoding) -> Option<String> {
    use Encoding::*;
    let utf16 = |bytes: &[u8], bom: &[u8], unit: fn([u8; 2]) -> u16| {
        let (pairs, remainder) = bytes.strip_prefix(bom)?.as_chunks();
        if !remainder.is_empty() {
            return None;
        }
        String::from_utf16(&pairs.iter().map(|pair| unit(*pair)).collect::<Vec<_>>()).ok()
    };
    let text = match encoding {
        Utf8 if bytes.starts_with(b"\xef\xbb\xbf") => return None,
        Utf8 => std::str::from_utf8(bytes).ok()?.to_owned(),
        Utf8Bom => std::str::from_utf8(bytes.strip_prefix(b"\xef\xbb\xbf")?).ok()?.to_owned(),
        Utf16Le => utf16(bytes, &[0xff, 0xfe], u16::from_le_bytes)?,
        Utf16Be => utf16(bytes, &[0xfe, 0xff], u16::from_be_bytes)?,
        Utf16LeNoBom => utf16(bytes, &[], u16::from_le_bytes)?,
        Utf16BeNoBom => utf16(bytes, &[], u16::from_be_bytes)?,
        Legacy(codec) => codec.decode_without_bom_handling_and_without_replacement(bytes)?.into_owned(),
    };
    encode(&text, encoding).is_ok_and(|encoded| encoded == bytes).then_some(text)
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
        Utf16LeNoBom => Ok(text.encode_utf16().flat_map(u16::to_le_bytes).collect()),
        Utf16BeNoBom => Ok(text.encode_utf16().flat_map(u16::to_be_bytes).collect()),
        Legacy(codec) => {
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

/// Reads a document in the encoding it looks to be in, or in the one given.
pub fn open(path: &Path, encoding: Option<Encoding>) -> Result<Document> {
    let (bytes, _) = read(path)?;
    let decoded = match encoding {
        Some(encoding) => [Some(encoding), encoding.sibling()]
            .into_iter()
            .flatten()
            .find_map(|encoding| decode_in(&bytes, encoding).map(|text| (text, encoding))),
        None => decode(&bytes),
    };
    let (text, encoding) = decoded
        .filter(|(text, _)| !text.contains('\0'))
        .ok_or(Code::Unsupported)?;
    Ok(Document {
        text,
        encoding,
        revision: revision(&bytes),
    })
}

/// Saves the text in place of the file, which goes to the Recycle Bin, as with
/// an edited image: the report holds what undo needs to bring it back. A drive
/// without a Recycle Bin, such as a USB stick or a share, gets the file
/// replaced as any editor does, and nothing to undo. Elsewhere a file the
/// Recycle Bin does not take stays as it is.
pub fn save(path: &Path, expected: &str, text: &str, encoding: Encoding) -> Result<(String, Report)> {
    if text.len() > LIMIT * 2 {
        return Err(Code::TooLarge.into());
    }
    let bytes = encode(text, encoding)?;
    if bytes.len() > LIMIT {
        return Err(Code::TooLarge.into());
    }
    let _guard = SAVES.lock().unwrap_or_else(|error| error.into_inner());
    // Taken before the contents are read, so that a write after that shows.
    let seen = ops::stamp(path)?;
    let (original, permissions) = read(path)?;
    if revision(&original) != expected {
        return Err(Code::Changed.into());
    }
    if permissions.readonly() {
        return Err(Code::AccessDenied.into());
    }
    let report = match edit::swap(path, &bytes, seen) {
        Err(e) if ops::lacks_bin(&e, path) => {
            overwrite(path, &bytes, &original, permissions)?;
            Report::default()
        }
        other => other?,
    };
    Ok((revision(&bytes), report))
}

/// Writes the text to a new file at `path`, or beside it under a numbered
/// name if that one is taken: nothing is replaced. The file made, and the
/// revision to save it again by.
pub fn create(path: &Path, text: &str, encoding: Encoding) -> Result<(PathBuf, String, Report)> {
    if text.len() > LIMIT * 2 {
        return Err(Code::TooLarge.into());
    }
    let bytes = encode(text, encoding)?;
    if bytes.len() > LIMIT {
        return Err(Code::TooLarge.into());
    }
    let (Some(parent), Some(name)) = (path.parent(), path.file_name().and_then(|name| name.to_str())) else {
        return Err(Code::InvalidPath.into());
    };
    if !fs::metadata(paths::io(parent))?.is_dir() {
        return Err(Code::NotFound.into());
    }
    let report = ops::create_file_with(parent, name, &bytes)?;
    let made = report.created.first().map(|made| made.0.clone()).ok_or(Code::Io)?;
    Ok((made, revision(&bytes), report))
}

fn overwrite(path: &Path, bytes: &[u8], original: &[u8], permissions: fs::Permissions) -> Result<()> {
    let parent = path.parent().ok_or(Code::InvalidPath)?;
    let mut temp = tempfile::Builder::new()
        .prefix(".folderai-edit-")
        .tempfile_in(paths::io(parent))?;
    temp.write_all(bytes)?;
    temp.as_file().set_permissions(permissions)?;
    temp.as_file().sync_all()?;
    if read(path)?.0 != original {
        return Err(Code::Changed.into());
    }
    temp.persist(paths::io(path)).map_err(|e| e.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Saving recycles what it replaces, which tests leave to Windows.
    #[cfg(windows)]
    #[test]
    fn preserves_bom_and_line_endings_and_checks_revisions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("document.txt");
        for encoding in [
            Encoding::Utf8,
            Encoding::Utf8Bom,
            Encoding::Utf16Le,
            Encoding::Utf16Be,
            Encoding::Utf16LeNoBom,
            Encoding::Utf16BeNoBom,
        ] {
            // Without a byte order mark, UTF-16 is told by its many ASCII characters.
            let text = "[한글]\r\nname=value 😀\r\n";
            fs::write(&path, encode(text, encoding).unwrap()).unwrap();
            let document = open(&path, None).unwrap();
            assert_eq!(document.encoding, encoding);
            assert_eq!(document.text, text);
            let updated = save(&path, &document.revision, "수정\r\n", encoding).unwrap().0;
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
        let cp949 = Encoding::Legacy(EUC_KR);
        assert_eq!(encode("한글", cp949).unwrap(), b"\xc7\xd1\xb1\xdb");
        assert_eq!(encode("한글😀", cp949).unwrap_err().code, Code::Unsupported);
    }

    #[test]
    fn a_new_document_never_replaces_a_file_and_saves_again_by_its_revision() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("merged.txt");
        fs::write(&path, "kept").unwrap();
        let (made, revision, report) = create(&path, "합침\r\n", Encoding::Utf8Bom).unwrap();
        assert_ne!(made, path);
        assert_eq!(fs::read_to_string(&path).unwrap(), "kept");
        assert_eq!(fs::read(&made).unwrap(), encode("합침\r\n", Encoding::Utf8Bom).unwrap());
        assert_eq!((open(&made, None).unwrap().revision, report.created.len()), (revision, 1));
        assert_eq!(create(&dir.path().join("none").join("a.txt"), "", Encoding::Utf8).unwrap_err().code, Code::NotFound);
        assert_eq!(create(&dir.path().join("b.txt"), "😀", Encoding::Legacy(EUC_KR)).unwrap_err().code, Code::Unsupported);
        assert!(!dir.path().join("b.txt").exists());
    }

    #[test]
    fn a_chosen_unicode_form_opens_with_or_without_a_byte_order_mark() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("reg.txt");
        fs::write(&path, encode("키=값\r\n", Encoding::Utf16LeNoBom).unwrap()).unwrap();
        assert_eq!(open(&path, Some(Encoding::Utf16Le)).unwrap().encoding, Encoding::Utf16LeNoBom);
        fs::write(&path, encode("키=값\r\n", Encoding::Utf8Bom).unwrap()).unwrap();
        assert_eq!(open(&path, Some(Encoding::Utf8)).unwrap().encoding, Encoding::Utf8Bom);
    }

    #[test]
    fn encodings_go_by_their_ids_and_web_labels() {
        use Encoding::*;
        assert_eq!(Encoding::parse("utf8Bom"), Some(Utf8Bom));
        assert_eq!(Encoding::parse("cp949"), Some(Legacy(EUC_KR)));
        assert_eq!(Encoding::parse("EUC-KR"), Some(Legacy(EUC_KR)));
        assert_eq!(Encoding::parse("Shift_JIS"), Some(Legacy(encoding_rs::SHIFT_JIS)));
        assert_eq!(Encoding::parse("utf-16le"), Some(Utf16Le));
        assert_eq!(Encoding::parse("replacement"), None);
        assert_eq!(Encoding::parse("nonsense"), None);
        assert_eq!(serde_json::to_string(&Legacy(EUC_KR)).unwrap(), "\"EUC-KR\"");
        assert_eq!(serde_json::from_str::<Encoding>("\"utf16Be\"").unwrap(), Utf16Be);
    }

    #[cfg(windows)]
    #[test]
    fn a_document_opens_in_a_chosen_encoding_only_without_loss() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("japanese.txt");
        // "日本語" in Shift_JIS, with Windows line ends.
        fs::write(&path, b"\x93\xfa\x96\x7b\x8c\xea\r\n").unwrap();
        let sjis = Encoding::parse("shift_jis").unwrap();
        let document = open(&path, Some(sjis)).unwrap();
        assert_eq!((document.text.as_str(), document.encoding), ("日本語\r\n", sjis));
        save(&path, &document.revision, "東京\r\n", sjis).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"\x93\x8c\x8b\x9e\r\n");
        // Not UTF-8, and a lone lead byte is not Shift_JIS.
        assert_eq!(open(&path, Some(Encoding::Utf8)).unwrap_err().code, Code::Unsupported);
        fs::write(&path, b"a\x93").unwrap();
        assert_eq!(open(&path, Some(sjis)).unwrap_err().code, Code::Unsupported);
    }

    #[cfg(windows)]
    #[test]
    fn a_saved_document_can_be_undone_and_redone() {
        use crate::history::{reverse, History, Kind};
        use crate::progress::Progress;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("메모.txt");
        fs::write(&path, "first\r\n").unwrap();
        let document = open(&path, None).unwrap();
        let (revision, mut report) = save(&path, &document.revision, "second\r\n", Encoding::Utf8).unwrap();
        assert_eq!(open(&path, None).unwrap().revision, revision);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        let mut history = History::default();
        history.record(1, Kind::Edit, &mut report);
        let preview = history.preview(false).unwrap();
        assert_eq!(preview.recycles, [crate::PathKey(path.clone())]);
        let (undone, outcome) = reverse(history.take(preview.id, false).unwrap(), &Progress::default());
        assert!(undone.failures.is_empty(), "{undone:?}");
        assert_eq!(fs::read(&path).unwrap(), b"first\r\n");
        history.put(false, outcome, || 2);
        let preview = history.preview(true).unwrap();
        let (redone, _) = reverse(history.take(preview.id, true).unwrap(), &Progress::default());
        assert!(redone.failures.is_empty(), "{redone:?}");
        assert_eq!(fs::read(&path).unwrap(), b"second\r\n");
    }

    /// The admin share has no Recycle Bin, as a USB drive or another computer's share.
    #[cfg(windows)]
    #[test]
    #[ignore = "needs the admin share \\\\localhost\\C$"]
    fn a_drive_without_recycle_bin_gets_the_file_replaced_with_nothing_to_undo() {
        let dir = tempfile::tempdir().unwrap();
        let local = dir.path().to_str().unwrap();
        let share = std::path::PathBuf::from(format!(r"\\localhost\{}${}", &local[..1], &local[2..]));
        let path = share.join("메모.txt");
        fs::write(&path, "first").unwrap();
        let document = open(&path, None).unwrap();
        let (_, report) = save(&path, &document.revision, "second", Encoding::Utf8).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "second");
        assert!(report.chains.is_empty());
    }
}
