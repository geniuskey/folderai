//! The words in scans and photos, read with the text recognition of Windows,
//! which works on this computer alone.
//!
//! It needs a part of Windows for each language, which comes with the
//! language or can be added in Windows' settings. One language is read at a
//! time. Those for Korean, Japanese and Chinese know Latin letters too, so
//! they go before others that the user has.
//!
//! `read` is only for helpers (see `contents`): pictures and PDFs come from anywhere.

use crate::contents::Contents;
use serde::Serialize;
use std::path::Path;
use std::time::{Duration, Instant};

/// How long the pages of one file are read.
const MAX_PAGES_TIME: Duration = Duration::from_secs(90);
/// Letters that stand for more than noise in a photo.
const MIN_LETTERS: usize = 3;

/// What this computer can read.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Reading {
    /// The language that is read, such as `ko` or `en-US`. `None` if none can be.
    pub language: Option<String>,
    /// The user's first language, if it cannot be read.
    pub missing: Option<String>,
}

/// What can be read now. The user can add languages while the app runs.
pub fn reading() -> Reading {
    choose(&imp::preferred(), &imp::available())
}

/// The user's `preferred` languages, best first, and those `available`.
fn choose(preferred: &[String], available: &[String]) -> Reading {
    let same = |a: &str, b: &str| a.eq_ignore_ascii_case(b);
    let base = |tag: &str| tag.split('-').next().unwrap_or_default().to_ascii_lowercase();
    let script = |tag: &str| tag.split('-').nth(1).map(str::to_ascii_lowercase);
    let find = |wanted: &String| {
        // Chinese in one script is not read with the other.
        let fits = |a: &&String| base(a) == base(wanted) && (base(a) != "zh" || script(a) == script(wanted));
        available.iter().find(|a| same(a, wanted)).or_else(|| available.iter().find(fits))
    };
    let found: Vec<&String> = preferred.iter().filter_map(find).collect();
    let wide = found.iter().find(|tag| matches!(base(tag).as_str(), "ko" | "ja" | "zh"));
    Reading {
        language: wide.or(found.first()).copied().or(available.first()).cloned(),
        missing: preferred.first().filter(|p| find(p).is_none()).cloned(),
    }
}

/// Whether files of this kind may be scans or photos of text.
pub(crate) fn takes(path: &Path) -> bool {
    let ext = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    ext == "pdf" || is_picture(&ext)
}

fn is_picture(ext: &str) -> bool {
    matches!(ext, "jpg" | "jpeg" | "jfif" | "png" | "bmp" | "tif" | "tiff" | "webp" | "heic" | "heif")
}

/// The words that can be seen in a file, page by page. `None` if there are none.
pub(crate) fn read(path: &Path, language: &str) -> Option<Contents> {
    let started = Instant::now();
    let mut text = String::new();
    let whole = imp::pages(path, language, &mut |page| {
        text.push_str(page);
        text.push('\n');
        started.elapsed() < MAX_PAGES_TIME
    })?;
    (text.chars().filter(|c| c.is_alphanumeric()).count() >= MIN_LETTERS).then_some(Contents { text, whole })
}

/// Words of one line as they were written: Japanese and Chinese come letter by letter.
#[cfg_attr(not(windows), allow(dead_code))]
fn line(words: &[String], language: &str) -> String {
    let spaced = !language.starts_with("ja") && !language.starts_with("zh");
    let mut text = String::new();
    for word in words {
        let latin = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric());
        if !text.is_empty() && (spaced || (latin(text.chars().next_back()) && latin(word.chars().next()))) {
            text.push(' ');
        }
        text.push_str(word);
    }
    text
}

#[cfg(windows)]
mod imp {
    use crate::platform;
    use std::io::Read;
    use std::path::Path;
    use windows::core::{Interface, Result, HSTRING};
    use windows::Data::Pdf::{PdfDocument, PdfPageRenderOptions};
    use windows::Globalization::Language;
    use windows::Graphics::Imaging::{
        BitmapAlphaMode, BitmapDecoder, BitmapInterpolationMode, BitmapPixelFormat, BitmapTransform, ColorManagementMode,
        ExifOrientationMode,
    };
    use windows::Media::Ocr::OcrEngine;
    use windows::Storage::Streams::{DataWriter, InMemoryRandomAccessStream};
    use windows::System::UserProfile::GlobalizationPreferences;
    use windows_future::IAsyncOperation;

    const MAX_FILE: u64 = 64 << 20;
    /// The longest side of what is read, which is enough for the small print
    /// of a page and keeps memory and time in bounds.
    const MAX_SIDE: u32 = 4000;
    /// Smaller pictures are icons.
    const MIN_SIDE: u32 = 40;
    /// A page's size is in 96ths of an inch, and print is read best at about 200 dots per inch.
    const PAGE_SCALE: f32 = 200.0 / 96.0;

    pub fn preferred() -> Vec<String> {
        let list = GlobalizationPreferences::Languages();
        list.map(|list| list.into_iter().map(|tag| tag.to_string()).collect()).unwrap_or_default()
    }

    pub fn available() -> Vec<String> {
        let list = OcrEngine::AvailableRecognizerLanguages();
        list.map(|list| list.into_iter().filter_map(|l| Some(l.LanguageTag().ok()?.to_string())).collect()).unwrap_or_default()
    }

    /// Gives the text of each page to `page` for as long as that says to go
    /// on. `None` if nothing could be read, and otherwise whether all was.
    pub fn pages(path: &Path, language: &str, page: &mut dyn FnMut(&str) -> bool) -> Option<bool> {
        let mut bytes = Vec::new();
        platform::open_present(path).ok()?.take(MAX_FILE + 1).read_to_end(&mut bytes).ok()?;
        if bytes.len() as u64 > MAX_FILE {
            return None;
        }
        let pdf = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf"));
        let mut read = || {
            let engine = OcrEngine::TryCreateFromLanguage(&Language::CreateLanguage(&HSTRING::from(language))?)?;
            let file = stream(&bytes)?;
            if pdf { document(&engine, language, &file, page) } else { picture(&engine, language, &file, page) }
        };
        read().ok()
    }

    fn stream(bytes: &[u8]) -> Result<InMemoryRandomAccessStream> {
        let stream = InMemoryRandomAccessStream::new()?;
        let writer = DataWriter::CreateDataWriter(&stream)?;
        writer.WriteBytes(bytes)?;
        writer.StoreAsync()?.cast::<IAsyncOperation<u32>>()?.join()?;
        writer.DetachStream()?;
        stream.Seek(0)?;
        Ok(stream)
    }

    /// Each page of a PDF as a picture. One that cannot be read is left out.
    fn document(engine: &OcrEngine, language: &str, file: &InMemoryRandomAccessStream, page: &mut dyn FnMut(&str) -> bool) -> Result<bool> {
        let document = PdfDocument::LoadFromStreamAsync(file)?.join()?;
        let (count, mut whole) = (document.PageCount()?, true);
        for i in 0..count {
            let draw = || {
                let page = document.GetPage(i)?;
                let size = page.Size()?;
                let scale = PAGE_SCALE.min(MAX_SIDE as f32 / size.Width.max(size.Height).max(1.0));
                let options = PdfPageRenderOptions::new()?;
                options.SetDestinationWidth(((size.Width * scale) as u32).max(1))?;
                options.SetDestinationHeight(((size.Height * scale) as u32).max(1))?;
                let drawn = InMemoryRandomAccessStream::new()?;
                page.RenderWithOptionsToStreamAsync(&drawn, &options)?.join()?;
                drawn.Seek(0)?;
                recognize(engine, language, &BitmapDecoder::CreateAsync(&drawn)?.join()?, 0)
            };
            let text = draw();
            whole &= text.is_ok();
            if !page(&text.unwrap_or_default()) && i + 1 < count {
                return Ok(false);
            }
        }
        Ok(whole)
    }

    /// The picture, or each page of a scan that has several.
    fn picture(engine: &OcrEngine, language: &str, file: &InMemoryRandomAccessStream, page: &mut dyn FnMut(&str) -> bool) -> Result<bool> {
        let decoder = BitmapDecoder::CreateAsync(file)?.join()?;
        // Only a TIFF's are pages.
        let tiff = decoder.DecoderInformation()?.CodecId()? == BitmapDecoder::TiffDecoderId()?;
        let count = if tiff { decoder.FrameCount()? } else { 1 };
        for i in 0..count {
            if !page(&recognize(engine, language, &decoder, i)?) && i + 1 < count {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn recognize(engine: &OcrEngine, language: &str, decoder: &BitmapDecoder, frame: u32) -> Result<String> {
        let frame = decoder.GetFrameAsync(frame)?.join()?;
        let (width, height) = (frame.PixelWidth()?, frame.PixelHeight()?);
        if width.min(height) < MIN_SIDE {
            return Ok(String::new());
        }
        let most = MAX_SIDE.min(OcrEngine::MaxImageDimension()?);
        let transform = BitmapTransform::new()?;
        let longest = width.max(height);
        if longest > most {
            let fit = |side: u32| ((u64::from(side) * u64::from(most) / u64::from(longest)) as u32).max(1);
            transform.SetScaledWidth(fit(width))?;
            transform.SetScaledHeight(fit(height))?;
            transform.SetInterpolationMode(BitmapInterpolationMode::Fant)?;
        }
        let bitmap = frame
            .GetSoftwareBitmapTransformedAsync(
                BitmapPixelFormat::Bgra8,
                BitmapAlphaMode::Premultiplied,
                &transform,
                // A photo taken with the phone turned.
                ExifOrientationMode::RespectExifOrientation,
                ColorManagementMode::DoNotColorManage,
            )?
            .join()?;
        let mut text = String::new();
        for line in engine.RecognizeAsync(&bitmap)?.join()?.Lines()? {
            let words = line.Words()?.into_iter().map(|w| Ok(w.Text()?.to_string())).collect::<Result<Vec<_>>>()?;
            text.push_str(&super::line(&words, language));
            text.push('\n');
        }
        Ok(text)
    }
}

#[cfg(not(windows))]
mod imp {
    use std::path::Path;

    pub fn preferred() -> Vec<String> {
        Vec::new()
    }

    pub fn available() -> Vec<String> {
        Vec::new()
    }

    pub fn pages(_path: &Path, _language: &str, _page: &mut dyn FnMut(&str) -> bool) -> Option<bool> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_language_the_user_has_is_read_and_the_widest_first() {
        let tags = |list: &str| list.split_whitespace().map(String::from).collect::<Vec<_>>();
        let chosen = |preferred: &str, available: &str| {
            let Reading { language, missing } = choose(&tags(preferred), &tags(available));
            (language.unwrap_or_default(), missing.unwrap_or_default())
        };
        let pair = |a: &str, b: &str| (a.to_owned(), b.to_owned());
        assert_eq!(chosen("ko", "en-US ko"), pair("ko", ""));
        assert_eq!(chosen("ko-KR en-US", "en-US ko"), pair("ko", ""));
        assert_eq!(chosen("en-US ko", "en-US ko"), pair("ko", ""));
        assert_eq!(chosen("en-GB de-DE", "de-DE en-US"), pair("en-US", ""));
        assert_eq!(chosen("ko en-US", "en-US"), pair("en-US", "ko"));
        assert_eq!(chosen("de-DE", "en-US"), pair("en-US", "de-DE"));
        assert_eq!(chosen("zh-Hant-TW", "zh-Hans-CN zh-Hant-TW"), pair("zh-Hant-TW", ""));
        assert_eq!(chosen("zh-Hans-SG", "zh-Hant-TW zh-Hans-CN"), pair("zh-Hans-CN", ""));
        assert_eq!(chosen("ko", ""), pair("", "ko"));
        assert_eq!(chosen("", ""), pair("", ""));
    }

    #[test]
    fn words_are_joined_as_they_are_written() {
        let join = |words: &[&str], language: &str| line(&words.iter().map(|w| (*w).to_owned()).collect::<Vec<_>>(), language);
        assert_eq!(join(&["임대차", "계약서"], "ko"), "임대차 계약서");
        assert_eq!(join(&["東", "京", "Tower", "2", "階"], "ja"), "東京Tower 2階");
        assert_eq!(join(&["Tax", "return"], "en-US"), "Tax return");
        assert_eq!(join(&[], "ko"), "");
    }

    #[test]
    fn only_scans_and_photos_are_taken() {
        for (name, taken) in [("a.PDF", true), ("b.Jpg", true), ("c.tiff", true), ("d.docx", false), ("e.mp4", false), ("pdf", false)] {
            assert_eq!(takes(Path::new(name)), taken, "{name}");
        }
    }

    /// Reads real pictures where Windows has a language that knows Latin letters.
    #[cfg(windows)]
    #[test]
    fn words_in_pictures_and_scanned_pages_are_read() {
        let Some(language) = reading().language else {
            // Or the test would say nothing where it matters.
            assert!(std::env::var_os("CI").is_none(), "no text recognition on this computer");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let (width, height, gray) = drawn("Rental agreement 2026");
        let picture = dir.path().join("photo.bmp");
        std::fs::write(&picture, bmp(width, height, &gray)).unwrap();
        let scan = dir.path().join("scan.pdf");
        std::fs::write(&scan, scanned(width, height, &gray, 2)).unwrap();
        for (path, pages) in [(&picture, 1), (&scan, 2)] {
            let read = read(path, &language).unwrap();
            assert_eq!(read.text.matches("Rental agreement 2026").count(), pages, "{}", read.text);
            assert!(read.whole);
        }
        assert!(crate::semantic::extract(&scan, 1000).is_none_or(|c| c.text.trim().is_empty()));
        let blank = dir.path().join("blank.bmp");
        std::fs::write(&blank, bmp(width, height, &vec![255; gray.len()])).unwrap();
        assert_eq!(read(&blank, &language), None);
        std::fs::write(&blank, "BM no picture").unwrap();
        assert_eq!(read(&blank, &language), None);
        assert_eq!(read(&picture, "xx-none"), None);
    }

    /// Black text on white, a byte per pixel, top row first.
    #[cfg(windows)]
    pub(crate) fn drawn(text: &str) -> (usize, usize, Vec<u8>) {
        use windows::core::w;
        use windows::Win32::Foundation::COLORREF;
        use windows::Win32::Graphics::Gdi::*;
        let (width, height) = (1000, 200);
        let mut info = BITMAPINFO::default();
        info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        (info.bmiHeader.biWidth, info.bmiHeader.biHeight) = (width as i32, -(height as i32));
        (info.bmiHeader.biPlanes, info.bmiHeader.biBitCount) = (1, 32);
        unsafe {
            let dc = CreateCompatibleDC(None);
            let mut bits = std::ptr::null_mut();
            let bitmap = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0).unwrap();
            let old = SelectObject(dc, bitmap.into());
            std::ptr::write_bytes(bits.cast::<u8>(), 255, width * height * 4);
            let font = CreateFontW(
                64, 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, ANTIALIASED_QUALITY, 0, w!("Arial"),
            );
            let before = SelectObject(dc, font.into());
            SetTextColor(dc, COLORREF(0));
            SetBkMode(dc, TRANSPARENT);
            assert!(TextOutW(dc, 40, 60, &text.encode_utf16().collect::<Vec<_>>()).as_bool());
            let _ = GdiFlush();
            let gray = std::slice::from_raw_parts(bits.cast::<u8>(), width * height * 4).chunks(4).map(|p| p[1]).collect();
            SelectObject(dc, before);
            SelectObject(dc, old);
            let _ = DeleteObject(font.into());
            let _ = DeleteObject(bitmap.into());
            let _ = DeleteDC(dc);
            (width, height, gray)
        }
    }

    #[cfg(windows)]
    pub(crate) fn bmp(width: usize, height: usize, gray: &[u8]) -> Vec<u8> {
        let size = width * height * 4;
        let mut file = b"BM".to_vec();
        for n in [54 + size as u32, 0, 54, 40, width as u32, height as u32, 1 | 32 << 16, 0, size as u32, 2835, 2835, 0, 0] {
            file.extend(n.to_le_bytes());
        }
        for row in gray.chunks(width).rev() {
            file.extend(row.iter().flat_map(|&v| [v, v, v, 255]));
        }
        file
    }

    /// A PDF whose pages are only a picture, as a scanner makes them.
    #[cfg(windows)]
    fn scanned(width: usize, height: usize, gray: &[u8], pages: usize) -> Vec<u8> {
        let draw = b"q 500 0 0 100 50 600 cm /I Do Q";
        let kids: Vec<String> = (0..pages).map(|i| format!("{} 0 R", 5 + i)).collect();
        let mut parts: Vec<Vec<u8>> = vec![
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            format!("<< /Type /Pages /Kids [{}] /Count {pages} >>", kids.join(" ")).into_bytes(),
            [format!("<< /Type /XObject /Subtype /Image /Width {width} /Height {height} /ColorSpace /DeviceGray /BitsPerComponent 8 /Length {} >>\nstream\n", gray.len()).as_bytes(), gray, b"\nendstream"].concat(),
            [format!("<< /Length {} >>\nstream\n", draw.len()).as_bytes(), draw, b"\nendstream"].concat(),
        ];
        let page = b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /XObject << /I 3 0 R >> >> /Contents 4 0 R >>";
        parts.extend((0..pages).map(|_| page.to_vec()));
        let mut file = b"%PDF-1.4\n".to_vec();
        let mut places = Vec::new();
        for (i, part) in parts.iter().enumerate() {
            places.push(file.len());
            file.extend(format!("{} 0 obj\n", i + 1).bytes().chain(part.iter().copied()).chain(*b"\nendobj\n"));
        }
        let start = file.len();
        let count = parts.len() + 1;
        file.extend(format!("xref\n0 {count}\n0000000000 65535 f \n").bytes());
        file.extend(places.iter().flat_map(|at| format!("{at:010} 00000 n \n").into_bytes()));
        file.extend(format!("trailer\n<< /Size {count} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n").bytes());
        file
    }
}
