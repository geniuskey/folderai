//! Native paths and the lossless string form that crosses the UI boundary.

use crate::{Code, Error, Result};
use serde::{de, Deserialize, Deserializer, Serialize, Serializer};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

/// An absolute native path. The UI treats the serialized form as opaque.
///
/// Unicode paths serialize as themselves. Others (lone surrogates on Windows)
/// become NUL + hex: NUL never occurs in a path, so the forms cannot collide.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PathKey(pub PathBuf);

impl PathKey {
    pub fn encode(&self) -> String {
        match self.0.to_str() {
            Some(s) => s.to_owned(),
            None => {
                let mut out = String::from("\0");
                for unit in raw_units(self.0.as_os_str()) {
                    out.push_str(&format!("{unit:04x}"));
                }
                out
            }
        }
    }

    pub fn decode(s: &str) -> Result<Self> {
        let bad = || Error::new(Code::InvalidPath, display_text(s));
        let path = match s.strip_prefix('\0') {
            None if s.contains('\0') => return Err(bad()),
            None => PathBuf::from(s),
            Some(hex) => {
                if !hex.is_ascii() || hex.len() % 4 != 0 {
                    return Err(bad());
                }
                let units = (0..hex.len())
                    .step_by(4)
                    .map(|i| u16::from_str_radix(&hex[i..i + 4], 16).map_err(|_| bad()))
                    .collect::<Result<Vec<_>>>()?;
                if units.contains(&0) {
                    return Err(bad());
                }
                PathBuf::from(from_raw_units(&units))
            }
        };
        if !path.is_absolute() || is_device(&path) {
            return Err(bad());
        }
        Ok(Self(path))
    }
}

impl Serialize for PathKey {
    fn serialize<S: Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.serialize_str(&self.encode())
    }
}

impl<'de> Deserialize<'de> for PathKey {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Self::decode(&s).map_err(de::Error::custom)
    }
}

fn display_text(s: &str) -> String {
    s.replace('\0', "\u{fffd}")
}

#[cfg(windows)]
fn raw_units(s: &OsStr) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    s.encode_wide().collect()
}
#[cfg(windows)]
fn from_raw_units(units: &[u16]) -> OsString {
    use std::os::windows::ffi::OsStringExt;
    OsString::from_wide(units)
}
#[cfg(not(windows))]
fn raw_units(s: &OsStr) -> Vec<u16> {
    use std::os::unix::ffi::OsStrExt;
    s.as_bytes().iter().map(|b| u16::from(*b)).collect()
}
#[cfg(not(windows))]
fn from_raw_units(units: &[u16]) -> OsString {
    use std::os::unix::ffi::OsStringExt;
    OsString::from_vec(units.iter().map(|u| *u as u8).collect())
}

/// `\\.\` names devices, not folders.
fn is_device(path: &Path) -> bool {
    cfg!(windows) && path.as_os_str().to_string_lossy().starts_with(r"\\.\")
}

/// Form used for file system calls. Verbatim paths lift MAX_PATH and keep
/// names such as `report.` that Win32 normalization would change.
#[cfg(windows)]
pub fn io(path: &Path) -> PathBuf {
    let mut units = raw_units(path.as_os_str());
    let starts = |p: &str| units.iter().copied().take(p.len()).eq(p.encode_utf16());
    if starts(r"\\?\") || starts(r"\\.\") {
        return path.to_path_buf();
    }
    // Ordinary Windows paths accept both separators. Verbatim paths only accept backslashes.
    for unit in &mut units {
        if *unit == u16::from(b'/') {
            *unit = u16::from(b'\\');
        }
    }
    let (prefix, skip) = if units.starts_with(&[u16::from(b'\\'); 2]) { (r"\\?\UNC\", 2) } else { (r"\\?\", 0) };
    let mut out = OsString::from(prefix);
    out.push(from_raw_units(&units[skip..]));
    PathBuf::from(out)
}
#[cfg(not(windows))]
pub fn io(path: &Path) -> PathBuf {
    path.to_path_buf()
}

/// Final name for display; a drive or share root shows as the whole path.
pub fn display_name(path: &Path) -> String {
    path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned()
}

/// Interprets address bar input: quotes, `%VAR%`, `~`, `C:` and verbatim forms.
pub fn parse_user_path(text: &str) -> Result<PathBuf> {
    let bad = || Error::new(Code::InvalidPath, display_text(text));
    let trimmed = text.trim().trim_matches('"').trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err(bad());
    }
    // As copied from a browser or another app.
    if trimmed.get(..5).is_some_and(|s| s.eq_ignore_ascii_case("file:")) {
        let path = url::Url::parse(trimmed).ok().and_then(|url| url.to_file_path().ok()).ok_or_else(bad)?;
        return if path.is_absolute() && !is_device(&path) { Ok(path) } else { Err(bad()) };
    }
    if cfg!(windows) {
        if let Some(rest) = trimmed.strip_prefix(r"\\?\") {
            let plain = match rest.strip_prefix(r"UNC\") {
                Some(unc) => format!(r"\\{unc}"),
                None => rest.to_owned(),
            };
            return PathKey::decode(&plain).map(|k| k.0).map_err(|_| bad());
        }
    }
    let mut expanded = if cfg!(windows) { expand_env(trimmed) } else { trimmed.to_owned() };
    if expanded == "~" || expanded.starts_with("~/") || expanded.starts_with(r"~\") {
        let home = crate::platform::home().ok_or_else(bad)?;
        let tail = expanded[1..].trim_start_matches(['/', '\\']).to_owned();
        return Ok(if tail.is_empty() { home } else { home.join(tail) });
    }
    // `C:` alone means "current directory on C:" to Win32; people mean the root.
    if cfg!(windows) && expanded.len() == 2 && expanded.ends_with(':') {
        expanded.push('\\');
    }
    let path = PathBuf::from(&expanded);
    if !path.is_absolute() || is_device(&path) {
        return Err(bad());
    }
    let path = std::path::absolute(&path).map_err(|_| bad())?;
    if is_device(&path) {
        return Err(bad());
    }
    Ok(path)
}

pub(crate) fn expand_env(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(start) = rest.find('%') {
        let after = &rest[start + 1..];
        let Some(len) = after.find('%') else { break };
        out.push_str(&rest[..start]);
        match std::env::var(&after[..len]) {
            Ok(v) if len > 0 => out.push_str(&v),
            // Not a variable: `%` is a legal file name character.
            _ => out.push_str(&rest[start..start + len + 2]),
        }
        rest = &after[len + 1..];
    }
    out.push_str(rest);
    out
}

/// Component comparison with Windows' default case-insensitivity.
pub fn same_name(a: &OsStr, b: &OsStr) -> bool {
    a == b || (cfg!(windows) && fold(a) == fold(b))
}

fn fold(s: &OsStr) -> Vec<u16> {
    // Per-unit simple upcasing, as NTFS does; lone surrogates pass through.
    raw_units(s)
        .into_iter()
        .map(|u| {
            let Some(c) = char::from_u32(u32::from(u)) else { return u };
            let mut up = c.to_uppercase();
            match (up.next(), up.next()) {
                (Some(x), None) => u16::try_from(u32::from(x)).unwrap_or(u),
                _ => u,
            }
        })
        .collect()
}

/// True if `path` is `base` or lies inside it.
pub fn is_within(path: &Path, base: &Path) -> bool {
    let mut p = path.components();
    base.components().all(|b| p.next().is_some_and(|c| same_name(c.as_os_str(), b.as_os_str())))
}

/// `C:\a` for `\\?\C:\a`. Other verbatim paths, such as a network share's,
/// stay as they are, which is on no drive.
fn without_verbatim(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => PathBuf::from(rest),
        _ => path,
    }
}

/// The path with links followed and short names made long, if it exists.
pub(crate) fn resolved(path: &Path) -> Option<PathBuf> {
    std::fs::canonicalize(io(path)).ok().map(without_verbatim)
}

/// Where `path` is once `from` has become `to`.
pub fn rebase(path: &Path, from: &Path, to: &Path) -> PathBuf {
    if !is_within(path, from) {
        return path.to_path_buf();
    }
    let mut out = to.to_path_buf();
    out.extend(path.components().skip(from.components().count()));
    out
}

/// Rejects names that cannot be created or would escape the folder.
pub fn validate_name(name: &str) -> Result<()> {
    let bad = || Err(Error::new(Code::InvalidName, display_text(name)));
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\', '\0']) {
        return bad();
    }
    if name.encode_utf16().count() > 255 {
        return bad();
    }
    if cfg!(windows) {
        if name.ends_with(['.', ' ']) || name.chars().any(|c| c < ' ' || r#"<>:"|?*"#.contains(c)) {
            return bad();
        }
        let stem = name.split('.').next().unwrap_or("").trim_end().to_uppercase();
        let numbered = |p: &str| {
            stem.strip_prefix(p).is_some_and(|d| {
                let mut c = d.chars();
                matches!((c.next(), c.next()), (Some('1'..='9' | '¹' | '²' | '³'), None))
            })
        };
        if ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].contains(&stem.as_str())
            || numbered("COM")
            || numbered("LPT")
        {
            return bad();
        }
    }
    Ok(())
}

/// Extensions of files that run code, or reach out to other computers, when
/// they are opened or merely shown in a folder: programs, scripts, libraries,
/// installers, shortcuts and shell files.
const RISKY_EXTENSIONS: &[&str] = &[
    // Windows
    "exe", "com", "scr", "pif", "cpl", "dll", "ocx", "msc", "bat", "cmd", "ps1", "psm1", "psd1", "ps1xml", "psc1",
    "vb", "vbs", "vbe", "js", "jse", "ws", "wsf", "wsc", "wsh", "sct", "hta", "chm", "jar", "jnlp", "py", "pyw",
    "pyz", "pyzw", "msi", "msp", "mst", "msu", "msix", "msixbundle", "appx", "appxbundle", "appinstaller",
    "application", "appref-ms", "gadget", "diagcab", "inf", "reg", "xll", "wsb", "lnk", "url", "website", "scf",
    "searchconnector-ms", "library-ms", "settingcontent-ms", "theme", "themepack", "deskthemepack", "rdp", "iqy",
    // macOS
    "app", "command", "tool", "terminal", "workflow", "pkg", "mpkg", "webloc", "inetloc", "fileloc",
    // Linux, and Git Bash on Windows
    "desktop", "sh",
];

/// Names that the shell acts on wherever they are, or that a shell runs
/// when it starts.
const RISKY_NAMES: &[&str] = &[
    "desktop.ini", "autorun.inf", ".directory", ".autorun", "autorun", ".profile", ".bash_profile", ".bash_login",
    ".bashrc", ".zshenv", ".zprofile", ".zshrc", ".zlogin", ".xprofile", ".xsessionrc",
];

/// What makes an item of this name risky, if anything: the name itself or
/// its last extension, which is what Windows goes by once it has dropped
/// dots and spaces at the end. An extension in braces names a shell class.
/// A folder only counts by that, or as an app bundle.
fn risk(name: &str, folder: bool) -> Option<String> {
    let name = name.trim_end_matches(['.', ' ']).to_lowercase();
    let ext = name.rsplit_once('.').map(|(_, ext)| ext).filter(|ext| !ext.is_empty());
    let class = ext.is_some_and(|ext| ext.starts_with('{') && ext.ends_with('}'));
    if folder {
        return (class || ext == Some("app")).then(|| format!(".{}", ext.unwrap_or_default()));
    }
    if RISKY_NAMES.contains(&name.as_str()) {
        return Some(name);
    }
    ext.filter(|ext| class || RISKY_EXTENSIONS.contains(ext)).map(|ext| format!(".{ext}"))
}

/// Refuses a new name that could make an item run code, or reach out to
/// other computers, when it is opened or shown, unless the old name did so
/// in the same way: `setup.exe` may become `setup-old.exe`.
pub fn check_risky_name(old: &str, new: &str, folder: bool) -> Result<()> {
    match risk(new, folder) {
        Some(why) if risk(old, folder).as_ref() != Some(&why) => Err(Error::new(
            Code::InvalidName,
            format!("{}: opening or even showing an item named like this could run a program or reach out to other computers.", display_text(new)),
        )),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root() -> &'static str {
        if cfg!(windows) { r"C:\" } else { "/" }
    }

    #[test]
    fn unicode_paths_round_trip_as_plain_text() {
        let p = PathBuf::from(root()).join("내 문서 📁").join("한글 파일.txt");
        let key = PathKey(p.clone());
        assert_eq!(key.encode(), p.to_str().unwrap());
        assert_eq!(PathKey::decode(&key.encode()).unwrap().0, p);
    }

    #[test]
    fn non_unicode_paths_round_trip() {
        #[cfg(windows)]
        let name = from_raw_units(&[0x41, 0xd800, 0x42]);
        #[cfg(not(windows))]
        let name = from_raw_units(&[0x41, 0xff, 0x42]);
        let p = PathBuf::from(root()).join(name);
        assert!(p.to_str().is_none());
        assert_eq!(PathKey::decode(&PathKey(p.clone()).encode()).unwrap().0, p);
    }

    #[test]
    fn keys_reject_relative_and_malformed_input() {
        for s in ["", "a", "../x", "\0zz", "\0é000", "a\0b", "\x000000"] {
            assert!(PathKey::decode(s).is_err(), "{s:?}");
        }
    }

    #[test]
    fn file_urls_are_paths() {
        let (url, want) = if cfg!(windows) {
            ("file:///C:/Users/%EA%B9%80/My%20Docs/a.txt", PathBuf::from(r"C:\Users\김\My Docs\a.txt"))
        } else {
            ("FILE:///home/%EA%B9%80/My%20Docs/a.txt", PathBuf::from("/home/김/My Docs/a.txt"))
        };
        assert_eq!(parse_user_path(&format!(" \"{url}\" ")).unwrap(), want);
        #[cfg(windows)]
        assert_eq!(parse_user_path("file://server/share/a").unwrap(), PathBuf::from(r"\\server\share\a"));
        // Another computer's file has no path here.
        #[cfg(not(windows))]
        assert!(parse_user_path("file://nas/share/a").is_err());
    }

    #[test]
    fn names_cannot_escape_the_folder() {
        for s in ["", ".", "..", "a/b", r"a\b", "a\0"] {
            assert!(validate_name(s).is_err(), "{s:?}");
        }
        assert!(validate_name("새 폴더 🎉").is_ok());
        assert!(validate_name(&"가".repeat(256)).is_err());
    }

    #[test]
    fn names_that_run_code_or_reach_out_are_risky() {
        for name in [
            "a.exe", "a.CMD", "a.Ps1", "a.lnk", "a.url", "a.searchConnector-ms", "a.library-ms", "a.desktop", "a.app",
            "a.webloc", "a.txt.cmd", "a.cmd.", "a.cmd . ", ".cmd", "DESKTOP.INI", "Desktop.ini.", "autorun.inf", ".bashrc",
            "a.{3050f4d8-98b5-11cf-bb82-00aa00bdce0b}",
        ] {
            assert!(risk(name, false).is_some(), "{name}");
        }
        for name in ["a.txt", "a.cmd.txt", "README", "a.md", "a.", "cmd", "desktop.ini.bak", "a.exe1", "bashrc", "a.{x"] {
            assert_eq!(risk(name, false), None, "{name}");
        }
        assert_eq!(risk("Node.js", true), None);
        assert!(risk("Tools.app", true).is_some() && risk("x.{21EC2020-3AEA-1069-A2DD-08002B30309D}", true).is_some());

        assert!(check_risky_name("notes.txt", "notes.cmd", false).is_err());
        assert!(check_risky_name("README", "README.cmd", false).is_err());
        assert!(check_risky_name("a.ini", "desktop.ini", false).is_err());
        assert_eq!(check_risky_name("notes.txt", "notes.cmd", false).unwrap_err().code, Code::InvalidName);
        assert!(check_risky_name("setup.exe", "setup-old.EXE", false).is_ok());
        assert!(check_risky_name("Desktop.ini", "desktop.ini", false).is_ok());
        assert!(check_risky_name("a.lnk", "a.exe", false).is_err());
        assert!(check_risky_name("a.cmd", "a.txt", false).is_ok());
        assert!(check_risky_name("Docs", "Node.js", true).is_ok());
        assert!(check_risky_name("", "x.{645FF040-5081-101B-9F08-00AA002F954E}", true).is_err());
    }

    #[test]
    fn containment_is_by_component() {
        let base = PathBuf::from(root()).join("data");
        assert!(is_within(&base, &base));
        assert!(is_within(&base.join("x"), &base));
        assert!(!is_within(&PathBuf::from(root()).join("database"), &base));
    }

    #[test]
    fn rebasing_follows_a_renamed_folder() {
        let root = PathBuf::from(root());
        let (from, to) = (root.join("data"), root.join("새 폴더 📁"));
        // Compares the text, as `Path` ignores a trailing separator.
        let rebased = |path: &Path| rebase(path, &from, &to).into_os_string();
        assert_eq!(rebased(&from), to.as_os_str());
        assert_eq!(rebased(&from.join("")), to.as_os_str());
        assert_eq!(rebased(&from.join("a").join("data")), to.join("a").join("data").as_os_str());
        for other in [root.clone(), root.join("database"), root.join("x").join("data"), root.join("x").join("")] {
            assert_eq!(rebased(&other), other.as_os_str());
        }
        let cased = root.join("DATA").join("Sub");
        let moved = if cfg!(windows) { to.join("Sub") } else { cased.clone() };
        assert_eq!(rebased(&cased), moved.as_os_str());
    }

    #[test]
    fn typed_paths_are_unquoted_and_must_be_absolute() {
        let want = PathBuf::from(root()).join("한글 폴더");
        assert_eq!(parse_user_path(&format!("  \"{}\" ", want.display())).unwrap(), want);
        assert!(parse_user_path("relative").is_err());
        assert!(parse_user_path("  ").is_err());
    }

    #[cfg(windows)]
    #[test]
    fn windows_specific_forms() {
        assert_eq!(io(Path::new(r"C:\a")), Path::new(r"\\?\C:\a"));
        assert_eq!(io(Path::new(r"\\srv\share\a")), Path::new(r"\\?\UNC\srv\share\a"));
        assert_eq!(parse_user_path("C:").unwrap(), Path::new(r"C:\"));
        assert_eq!(parse_user_path(r"\\?\C:\x.").unwrap(), Path::new(r"C:\x."));
        assert_eq!(parse_user_path("C:/a/../b").unwrap(), Path::new(r"C:\b"));
        assert!(parse_user_path(r"\\.\PhysicalDrive0").is_err());
        assert!(parse_user_path("%SystemRoot%").unwrap().is_absolute());
        assert!(is_within(Path::new(r"c:\DATA\Ä"), Path::new(r"C:\data\ä")));
        for s in ["a:b", "a?", "CON", "nul.txt", "COM1", "end.", "end "] {
            assert!(validate_name(s).is_err(), "{s:?}");
        }
        for s in ["COM", "COM10", "console", "한글.txt"] {
            assert!(validate_name(s).is_ok(), "{s:?}");
        }
    }
}
