//! Finds an item's own icon without the shell. Shortcuts, desktop.ini files
//! and folder names can make the shell contact a server, which reveals the
//! user's credentials to it. So these are parsed here and only local files are
//! read. Nothing in this file opens a path; anything unclear means no icon.

use crate::paths;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// Accepts only a plain `X:\a\b` that Win32 would not turn into another path.
/// That leaves out UNC, WebDAV, device, verbatim and relative paths, and URLs.
/// Whether drive X is local, or a folder on the way is a link, is not known yet.
pub fn local_path(text: &str) -> Option<PathBuf> {
    const MAX_PATH: usize = 260;
    let (drive, rest) = text.split_once(r":\")?;
    let letter = drive.len() == 1 && drive.as_bytes()[0].is_ascii_alphabetic();
    let names = rest.is_empty() || rest.split('\\').all(|n| paths::validate_name(n).is_ok());
    // `%` might still be a variable to someone.
    let plain = letter && names && !text.contains('%') && text.encode_utf16().count() < MAX_PATH;
    plain.then(|| text.into())
}

/// Whether the target of a drive letter is a local disk. Network and
/// substituted drives look like `\Device\Mup\..` and `\??\..`.
pub fn is_local_device(target: &str) -> bool {
    [r"\Device\HarddiskVolume", r"\Device\CdRom"].iter().any(|prefix| {
        target.strip_prefix(prefix).is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    })
}

/// Classifies a path found in a file. A bare name is in `folder`, if given.
pub fn referenced_path(text: &str, folder: Option<&Path>) -> Option<PathBuf> {
    let text = paths::expand_env(text.trim().trim_matches('"'));
    match folder {
        Some(folder) if paths::validate_name(&text).is_ok() => local_path(folder.join(text).to_str()?),
        _ => local_path(&text),
    }
}

pub fn extension(path: &Path) -> String {
    path.extension().map_or(String::new(), |e| e.to_string_lossy().to_lowercase())
}

/// Files that contain icons. Leaving out links means no chains to follow.
pub fn holds_icons(path: &Path) -> bool {
    ["exe", "dll", "scr", "cpl", "ico", "cur"].contains(&extension(path).as_str())
}

type Ansi = fn(&[u8]) -> Option<String>;

fn utf16(bytes: &[u8]) -> Option<String> {
    String::from_utf16(&bytes.as_chunks::<2>().0.iter().map(|b| u16::from_le_bytes([b[0], b[1]])).collect::<Vec<_>>()).ok()
}

fn ini_text(bytes: &[u8], ansi: Ansi) -> Option<String> {
    match bytes {
        [0xff, 0xfe, rest @ ..] => utf16(rest),
        [0xef, 0xbb, 0xbf, rest @ ..] => String::from_utf8(rest.to_vec()).ok(),
        _ => ansi(bytes),
    }
}

/// `path,index`, as the registry, desktop.ini and autorun.inf name an icon.
pub fn icon_location(text: &str) -> Option<(String, i32)> {
    let text = text.trim().trim_matches('"');
    Some(match text.rsplit_once(',') {
        Some((path, n)) => (path.trim().trim_matches('"').to_owned(), n.trim().parse().ok()?),
        None => (text.to_owned(), 0),
    })
}

/// The icon a drive's autorun.inf names for it, as `icon=` in `[autorun]`.
pub fn parse_autorun_inf(bytes: &[u8], ansi: Ansi) -> Option<(String, i32)> {
    let mut in_section = false;
    for line in ini_text(bytes, ansi)?.lines().map(str::trim) {
        if line.starts_with('[') {
            in_section = line.eq_ignore_ascii_case("[autorun]");
            continue;
        }
        let Some((key, value)) = line.split_once('=').filter(|_| in_section) else { continue };
        if key.trim().eq_ignore_ascii_case("icon") {
            return icon_location(value).filter(|(path, _)| !path.is_empty());
        }
    }
    None
}

/// A path an autorun.inf names: either a whole one, or one from the drive's
/// root, as in `icons\a.ico`.
pub fn on_drive(text: &str, root: &Path) -> Option<PathBuf> {
    // `\\server\x` is a UNC path, not `server\x` on the drive, and an
    // empty name is no file at all, not the drive's root.
    let relative = text.strip_prefix('\\').unwrap_or(text);
    if relative.is_empty() || relative.starts_with('\\') {
        return None;
    }
    local_path(text).or_else(|| local_path(root.join(relative).to_str()?))
}

/// Icon locations in a desktop.ini, most important first.
pub fn parse_desktop_ini(bytes: &[u8], ansi: Ansi) -> Option<Vec<(String, i32)>> {
    let text = ini_text(bytes, ansi)?;
    let (mut resource, mut file, mut index) = (vec![], vec![], 0);
    let mut in_section = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            in_section = line.eq_ignore_ascii_case("[.ShellClassInfo]");
            continue;
        }
        let Some((key, value)) = line.split_once('=').filter(|_| in_section) else { continue };
        let (key, value) = (key.trim().to_ascii_lowercase(), value.trim().trim_matches('"'));
        match key.as_str() {
            // Such a folder is run by a shell extension.
            k if k.contains("clsid") => return None,
            "iconresource" => resource.push(icon_location(value)?),
            "iconfile" => file.push(value.to_owned()),
            "iconindex" => index = value.parse().ok()?,
            _ => {}
        }
    }
    resource.extend(file.into_iter().map(|f| (f, index)));
    Some(resource)
}

fn slice(b: &[u8], at: usize, len: usize) -> Option<&[u8]> {
    b.get(at..at.checked_add(len)?)
}

fn u16_at(b: &[u8], at: usize) -> Option<usize> {
    slice(b, at, 2).map(|s| usize::from(u16::from_le_bytes([s[0], s[1]])))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    slice(b, at, 4).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn ansi_until_nul(b: &[u8], ansi: Ansi) -> Option<String> {
    ansi(&b[..b.iter().position(|c| *c == 0)?])
}

fn utf16_until_nul(b: &[u8]) -> Option<String> {
    utf16(&b[..b.as_chunks::<2>().0.iter().position(|c| *c == [0, 0])? * 2])
}

#[derive(Debug, Default, PartialEq)]
pub struct Shortcut {
    pub targets: Vec<String>,
    pub icons: Vec<String>,
    pub icon_index: i32,
    pub to_folder: bool,
}

/// Reads a .lnk file ([MS-SHLLINK]). The target's ID list is skipped, as only
/// the shell could interpret it.
pub fn parse_shortcut(b: &[u8], ansi: Ansi) -> Option<Shortcut> {
    const HEADER: &[u8] = &[
        0x4c, 0, 0, 0, 0x01, 0x14, 0x02, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46,
    ];
    const DIRECTORY: u32 = 0x10;
    if !b.starts_with(HEADER) {
        return None;
    }
    let flags = u32_at(b, 20)?;
    let has = |bit: u32| flags & bit != 0;
    let mut out = Shortcut {
        to_folder: u32_at(b, 24)? & DIRECTORY != 0,
        icon_index: u32_at(b, 56)? as i32,
        ..Default::default()
    };
    let mut at = 76usize;
    if has(0x1) {
        at += 2 + u16_at(b, at)?;
    }
    if has(0x2) {
        let len = u32_at(b, at)? as usize;
        let info = slice(b, at, len)?;
        at += len;
        match u32_at(info, 8)? {
            0 => {}
            1 => out.targets.push(link_info_path(info, ansi)?),
            // Bit 1 marks a network share.
            _ => return None,
        }
    }
    // Name, relative path, working folder, arguments, icon.
    for bit in [0x4, 0x8, 0x10, 0x20, 0x40] {
        if has(bit) {
            let len = u16_at(b, at)? * if has(0x80) { 2 } else { 1 };
            let raw = slice(b, at + 2, len)?;
            at += 2 + len;
            if bit == 0x40 {
                out.icons.push(if has(0x80) { utf16(raw)? } else { ansi(raw)? });
            }
        }
    }
    while at < b.len() {
        let len = u32_at(b, at)? as usize;
        if len < 4 {
            break;
        }
        let block = slice(b, at, len)?;
        at += len;
        // The same paths again, with environment variables.
        let list = match u32_at(block, 4)? {
            0xa000_0001 => &mut out.targets,
            0xa000_0007 => &mut out.icons,
            _ => continue,
        };
        let wide = utf16_until_nul(slice(block, 268, 520)?)?;
        list.insert(0, if wide.is_empty() { ansi_until_nul(slice(block, 8, 260)?, ansi)? } else { wide });
    }
    out.targets.retain(|s| !s.is_empty());
    out.icons.retain(|s| !s.is_empty());
    Some(out)
}

fn link_info_path(info: &[u8], ansi: Ansi) -> Option<String> {
    let part = |ansi_at: usize, wide_at: usize| {
        let wide = if u32_at(info, 4)? >= 0x24 { u32_at(info, wide_at)? as usize } else { 0 };
        match (wide, u32_at(info, ansi_at)? as usize) {
            (0, 0) => None,
            (0, at) => ansi_until_nul(info.get(at..)?, ansi),
            (at, _) => utf16_until_nul(info.get(at..)?),
        }
    };
    Some(part(16, 28)? + &part(24, 32)?)
}

/// One image as `CreateIconFromResourceEx` takes it: a PNG or a DIB. Windows
/// could read these files too, but might follow links to language files.
pub fn read_image<R: Read + Seek>(file: &mut R, index: i32, size: u32) -> Option<Vec<u8>> {
    let head = read_at(file, 0, 6)?;
    if head.starts_with(b"MZ") {
        return read_pe_image(file, index, size);
    }
    let count = u16_at(&head, 4)?;
    if u16_at(&head, 0)? != 0 || ![1, 2].contains(&u16_at(&head, 2)?) {
        return None;
    }
    let entries = read_at(file, 6, count * 16)?;
    let entry = best_image(entries.as_chunks::<16>().0.iter().map(|e| &e[..]), size)?;
    read_at(file, u64::from(u32_at(entry, 12)?), u32_at(entry, 8)? as usize)
}

fn read_at<R: Read + Seek>(file: &mut R, at: u64, len: usize) -> Option<Vec<u8>> {
    const MAX: usize = 4 << 20;
    if len > MAX {
        return None;
    }
    let mut out = vec![0; len];
    file.seek(SeekFrom::Start(at)).ok()?;
    file.read_exact(&mut out).ok()?;
    Some(out)
}

/// The smallest image that is large enough, or else the largest one. Among
/// equals, the one with the most colors.
fn best_image<'a>(entries: impl Iterator<Item = &'a [u8]>, size: u32) -> Option<&'a [u8]> {
    entries.min_by_key(|e| {
        let width = if e[0] == 0 { 256 } else { u32::from(e[0]) };
        let bits = u16::from_le_bytes([e[6], e[7]]);
        (width < size, width.abs_diff(size), std::cmp::Reverse(bits))
    })
}

fn read_pe_image<R: Read + Seek>(file: &mut R, index: i32, size: u32) -> Option<Vec<u8>> {
    const ICON: u32 = 3;
    const GROUP_ICON: u32 = 14;
    const SUBDIRECTORY: u32 = 0x8000_0000;
    let pe = u64::from(u32_at(&read_at(file, 0x3c, 4)?, 0)?);
    let head = read_at(file, pe, 26)?;
    if !head.starts_with(b"PE\0\0") {
        return None;
    }
    let directories = match u16_at(&head, 24)? {
        0x10b => 96,
        0x20b => 112,
        _ => return None,
    };
    let root_rva = u32_at(&read_at(file, pe + 24 + directories + 16, 4)?, 0)?;
    let sections = read_at(file, pe + 24 + u16_at(&head, 20)? as u64, u16_at(&head, 6)? * 40)?;
    let offset = |rva: u32| {
        sections.as_chunks::<40>().0.iter().find_map(|s| {
            let within = rva.checked_sub(u32_at(s, 12)?)?;
            (within < u32_at(s, 16)?).then_some(u64::from(u32_at(s, 20)?) + u64::from(within))
        })
    };
    let root = offset(root_rva).filter(|_| root_rva != 0)?;
    // Types hold ids, which hold languages, which hold the data.
    let list = |file: &mut R, at: u32| -> Option<Vec<(u32, u32)>> {
        let at = root + u64::from(at & !SUBDIRECTORY);
        let head = read_at(file, at, 16)?;
        let entries = read_at(file, at + 16, (u16_at(&head, 12)? + u16_at(&head, 14)?) * 8)?;
        entries.as_chunks::<8>().0.iter().map(|e| Some((u32_at(e, 0)?, u32_at(e, 4)?))).collect()
    };
    let data = |file: &mut R, languages: u32| {
        let at = list(file, languages)?.first()?.1;
        let entry = read_at(file, root + u64::from(at), 8)?;
        read_at(file, offset(u32_at(&entry, 0)?)?, u32_at(&entry, 4)? as usize)
    };
    let by_id = |entries: &[(u32, u32)], id: u32| entries.iter().find(|e| e.0 == id).map(|e| e.1);
    let types = list(file, 0)?;
    let groups = list(file, by_id(&types, GROUP_ICON)?)?;
    let group = match index {
        n if n < 0 => by_id(&groups, n.unsigned_abs())?,
        n => groups.get(n as usize)?.1,
    };
    let group = data(file, group)?;
    let entry = best_image(group.get(6..)?.as_chunks::<14>().0.iter().map(|e| &e[..]), size)?;
    let icons = list(file, by_id(&types, ICON)?)?;
    data(file, by_id(&icons, u16_at(entry, 12)? as u32)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ansi(b: &[u8]) -> Option<String> {
        String::from_utf8(b.to_vec()).ok()
    }

    #[cfg(windows)]
    #[test]
    fn only_plain_drive_paths_are_local() {
        for ok in [r"C:\", r"c:\a.ico", r"D:\한글 폴더\a b.exe", r"C:\PROGRA~1\x,y.dll"] {
            assert_eq!(local_path(ok), Some(ok.into()), "{ok}");
        }
        let long = format!(r"C:\{}", r"aaaaaaaaa\".repeat(26));
        for bad in [
            "",
            "a.ico",
            r"\a.ico",
            r"C:a.ico",
            r"\\folderai-test.invalid\x\a.ico",
            "//folderai-test.invalid/x/a.ico",
            r"\/folderai-test.invalid\x",
            r"\\folderai-test.invalid@SSL\DavWWWRoot\a.ico",
            r"\\folderai-test.invalid@8080\a.ico",
            r"\\?\UNC\folderai-test.invalid\x\a.ico",
            r"\\?\C:\a.ico",
            r"\\.\C:\a.ico",
            r"\??\UNC\folderai-test.invalid\x",
            r"C:\\\folderai-test.invalid\x",
            "C:/a.ico",
            r"C:\a/b",
            r"C:\..\a.ico",
            r"C:\a\.\b",
            r"C:\a.\b",
            r"C:\a \b",
            r"C:\a.ico:stream",
            r"C:\NUL",
            r"C:\::{20D04FE0-3AEA-1069-A2D8-08002B30309D}",
            r"C:\%X%\a.ico",
            "C:\\a\0b",
            r" C:\a.ico",
            r"CC:\a.ico",
            r"가:\a.ico",
            "http://folderai-test.invalid/a.ico",
            "file://folderai-test.invalid/a.ico",
            r"file:\\folderai-test.invalid\a.ico",
            "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}",
            "shell:Desktop",
            &long,
        ] {
            assert_eq!(local_path(bad), None, "{bad}");
        }
    }

    #[test]
    fn only_local_disks_are_local_devices() {
        for ok in [r"\Device\HarddiskVolume3", r"\Device\HarddiskVolume12", r"\Device\CdRom0"] {
            assert!(is_local_device(ok), "{ok}");
        }
        for bad in [
            "",
            r"\Device\HarddiskVolume",
            r"\Device\HarddiskVolume3\x",
            r"\Device\LanmanRedirector\;Z:0\server\x",
            r"\Device\Mup\server\x",
            r"\Device\WebDavRedirector\;Z:0\server\x",
            r"\??\UNC\server\x",
            r"\??\C:\x",
        ] {
            assert!(!is_local_device(bad), "{bad}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn references_are_expanded_before_they_are_classified() {
        let system = std::env::var("SystemRoot").unwrap();
        let dll = r"%SystemRoot%\system32\imageres.dll";
        assert_eq!(referenced_path(dll, None), Some(format!(r"{system}\system32\imageres.dll").into()));
        assert_eq!(referenced_path("a.ico", Some(Path::new(r"C:\x"))), Some(r"C:\x\a.ico".into()));
        assert_eq!(referenced_path("a.ico", None), None);
        assert_eq!(referenced_path(r"%FOLDERAI_UNSET%\a.ico", None), None);
        assert_eq!(referenced_path(r"..\a.ico", Some(Path::new(r"C:\x"))), None);
        std::env::set_var("FOLDERAI_TEST_SHARE", r"\\folderai-test.invalid\x");
        assert_eq!(referenced_path(r"%FOLDERAI_TEST_SHARE%\a.ico", None), None);
        assert!(holds_icons(Path::new("a.DLL")));
        assert!(["a.lnk", "a.url", "a.txt", "a"].iter().all(|p| !holds_icons(Path::new(p))));
    }

    #[test]
    fn desktop_ini_icons_are_found_in_every_encoding() {
        let parse = |text: &str| parse_desktop_ini(text.as_bytes(), ansi);
        let text = "[Other]\r\nIconResource=no,1\r\n[.shellclassinfo]\r\n\
            IconFile=b.ico\r\n IconResource = C:\\한글, x.dll,-183\r\nIconIndex=2\r\n";
        let want = Some(vec![(r"C:\한글, x.dll".to_owned(), -183), ("b.ico".to_owned(), 2)]);
        assert_eq!(parse(text), want);
        assert_eq!(parse(&format!("\u{feff}{text}")), want);
        let wide: Vec<u8> = format!("\u{feff}{text}").encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert_eq!(parse_desktop_ini(&wide, ansi), want);
        assert_eq!(parse("[.ShellClassInfo]\nIconResource=a.ico"), Some(vec![("a.ico".into(), 0)]));
        for bad in ["CLSID={0}", "clsid2 = {0}", "UICLSID={0}", "IconResource=a.ico,x"] {
            assert_eq!(parse(&format!("[.ShellClassInfo]\nIconFile=a.ico\n{bad}")), None, "{bad}");
        }
    }

    #[test]
    fn autorun_inf_icons_are_found() {
        let parse = |text: &str| parse_autorun_inf(text.as_bytes(), ansi);
        let text = "[Other]\r\nicon=no.ico\r\n[AutoRun]\r\n;icon=comment.ico\r\nlabel=Backup\r\n ICON = \"drive.ico\" \r\n";
        assert_eq!(parse(text), Some(("drive.ico".into(), 0)));
        assert_eq!(parse("[autorun]\nicon=icons\\a.dll,-5"), Some((r"icons\a.dll".into(), -5)));
        assert_eq!(parse("[autorun]\nicon=C:\\a,b.exe, 2"), Some((r"C:\a,b.exe".into(), 2)));
        for bad in ["", "[autorun]\nlabel=x", "[autorun]\nicon=", "[autorun]\nicon=a.dll,x", "[other]\nicon=a.ico"] {
            assert_eq!(parse(bad), None, "{bad}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn autorun_paths_stay_on_plain_drives() {
        let root = Path::new(r"E:\");
        assert_eq!(on_drive("a.ico", root), Some(r"E:\a.ico".into()));
        assert_eq!(on_drive(r"\icons\a.ico", root), Some(r"E:\icons\a.ico".into()));
        assert_eq!(on_drive(r"C:\b.ico", root), Some(r"C:\b.ico".into()));
        for bad in [r"..\a.ico", r"\\server\x\a.ico", "http://x/a.ico", "%TEMP%\\a.ico", ""] {
            assert_eq!(on_drive(bad, root), None, "{bad}");
        }
    }

    #[test]
    fn damaged_files_are_rejected_without_panicking() {
        let mut link = vec![0xffu8; 400];
        link[..20].copy_from_slice(&[0x4c, 0, 0, 0, 1, 0x14, 2, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46]);
        for len in 0..link.len() {
            assert_eq!(parse_shortcut(&link[..len], ansi), None);
        }
        for head in [&b"MZ"[..], &[0, 0, 1, 0, 9, 0], &[]] {
            let mut bytes = head.to_vec();
            bytes.resize(head.len() + 200, 0xff);
            for len in 0..bytes.len() {
                assert_eq!(read_image(&mut std::io::Cursor::new(&bytes[..len]), 0, 16), None);
            }
        }
    }
}
