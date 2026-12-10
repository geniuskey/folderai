//! Explorer's "New" menu: the kinds of document that programs let users make
//! from nothing. Only files are made here. No command from the registry runs,
//! except Windows' own wizard for a new shortcut. On macOS and Linux it offers
//! plain text and the files in the templates folder, as Nautilus does.

use crate::ops::{self, Report};
use crate::{Code, Error, Result};
use serde::Serialize;
use std::path::Path;
use std::sync::OnceLock;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NewType {
    /// Lowercase, without the dot.
    pub ext: String,
    pub name: String,
    /// Where it comes from in the templates folder, with `/` between folders.
    /// None for the kinds that are made from nothing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub template: Option<String>,
}

/// What Explorer offers, by name. Windows' list is read once, as it rarely
/// changes; a templates folder is read each time, as users fill it.
pub fn types() -> Vec<NewType> {
    if cfg!(windows) {
        static TYPES: OnceLock<Vec<NewType>> = OnceLock::new();
        return TYPES.get_or_init(imp::types).clone();
    }
    imp::types()
}

/// Makes a new document of this type in `parent`, under a name that is free.
/// `label` has `{0}` in place of the type's name, for types that do not name
/// new files themselves. A new shortcut is left to Windows' wizard, which
/// fills and names it, or deletes it if the user cancels.
pub fn create(parent: &Path, ext: &str, label: &str) -> Result<Report> {
    let ext = ext.trim_start_matches('.').to_lowercase();
    if ext.is_empty() || ext.contains(['.', '\\', '/', '\0']) {
        return Err(Error::new(Code::InvalidName, ext));
    }
    imp::create(parent, &ext, label)
}

/// Copies a file of the templates folder into `parent`, under its own name,
/// or a numbered one if that is taken. `template` is as `types` gives it.
pub fn create_from(parent: &Path, template: &str) -> Result<Report> {
    let path = Path::new(template);
    let within = path.components().all(|c| matches!(c, std::path::Component::Normal(_)));
    if template.is_empty() || !within {
        return Err(Error::new(Code::InvalidName, template));
    }
    imp::create_from(parent, path)
}

#[cfg(windows)]
mod imp {
    use super::*;
    use crate::listing::natural;
    use crate::{paths, platform, PathKey};
    use std::collections::HashSet;
    use std::os::windows::ffi::OsStringExt;
    use std::os::windows::process::CommandExt;
    use std::path::PathBuf;
    use windows::core::{GUID, PCWSTR, PWSTR};
    use windows::Win32::Foundation::{ERROR_MORE_DATA, ERROR_SUCCESS};
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::System::Registry::*;
    use windows::Win32::UI::Shell::{
        SHGetKnownFolderPath, SHLoadIndirectString, FOLDERID_CommonTemplates, FOLDERID_Templates, KF_FLAG_DEFAULT,
    };

    const ROOT: HKEY = HKEY_CLASSES_ROOT;
    /// Explorer's own list of the extensions in its menu.
    const LISTED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\Discardable\PostSetup\ShellNew";
    /// Offered elsewhere, or not files that can be made here.
    const LEFT_OUT: [&str; 2] = ["lnk", "library-ms"];

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    /// A value's type and bytes, as stored. `None` names the default value.
    fn value(root: HKEY, key: &str, name: Option<&str>) -> Option<(REG_VALUE_TYPE, Vec<u8>)> {
        let (key, name) = (wide(key), name.map(wide));
        let name = name.as_ref().map_or(PCWSTR::null(), |n| PCWSTR(n.as_ptr()));
        let flags = RRF_RT_ANY | RRF_NOEXPAND;
        let (mut kind, mut len) = (REG_VALUE_TYPE::default(), 0u32);
        unsafe {
            let sized = RegGetValueW(root, PCWSTR(key.as_ptr()), name, flags, Some(&mut kind), None, Some(&mut len));
            if sized != ERROR_SUCCESS {
                return None;
            }
            let mut data = vec![0u8; len as usize];
            let read = RegGetValueW(
                root,
                PCWSTR(key.as_ptr()),
                name,
                flags,
                Some(&mut kind),
                Some(data.as_mut_ptr().cast()),
                Some(&mut len),
            );
            data.truncate(len as usize);
            (read == ERROR_SUCCESS).then_some((kind, data))
        }
    }

    fn units(data: &[u8]) -> Vec<u16> {
        data.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect()
    }

    fn text(kind: REG_VALUE_TYPE, data: &[u8]) -> Option<String> {
        if kind != REG_SZ && kind != REG_EXPAND_SZ {
            return None;
        }
        let units: Vec<u16> = units(data).into_iter().take_while(|u| *u != 0).collect();
        let text = String::from_utf16_lossy(&units);
        Some(if kind == REG_EXPAND_SZ { paths::expand_env(&text) } else { text })
    }

    fn string(root: HKEY, key: &str, name: Option<&str>) -> Option<String> {
        let (kind, data) = value(root, key, name)?;
        text(kind, &data)
    }

    fn strings(root: HKEY, key: &str, name: &str) -> Vec<String> {
        let Some((REG_MULTI_SZ, data)) = value(root, key, Some(name)) else { return vec![] };
        let units = units(&data);
        units.split(|u| *u == 0).filter(|s| !s.is_empty()).map(String::from_utf16_lossy).collect()
    }

    fn subkeys(root: HKEY, key: &str) -> Vec<String> {
        let key = wide(key);
        let mut open = HKEY::default();
        if unsafe { RegOpenKeyExW(root, PCWSTR(key.as_ptr()), None, KEY_READ, &mut open) } != ERROR_SUCCESS {
            return vec![];
        }
        let mut names = Vec::new();
        for i in 0u32.. {
            let mut buf = [0u16; 256];
            let mut len = buf.len() as u32;
            let found = unsafe { RegEnumKeyExW(open, i, Some(PWSTR(buf.as_mut_ptr())), &mut len, None, None, None, None) };
            // Longer than any key name may be.
            if found == ERROR_MORE_DATA {
                continue;
            }
            if found != ERROR_SUCCESS {
                break;
            }
            names.push(String::from_utf16_lossy(&buf[..len as usize]));
        }
        let _ = unsafe { RegCloseKey(open) };
        names
    }

    fn has_key(key: &str) -> bool {
        let key = wide(key);
        let mut open = HKEY::default();
        let found = unsafe { RegOpenKeyExW(ROOT, PCWSTR(key.as_ptr()), None, KEY_READ, &mut open) } == ERROR_SUCCESS;
        if found {
            let _ = unsafe { RegCloseKey(open) };
        }
        found
    }

    /// Text such as `@%SystemRoot%\system32\notepad.exe,-470`, in the user's language.
    fn indirect(text: &str) -> Option<String> {
        if !text.starts_with('@') {
            return Some(text.to_owned());
        }
        let source = wide(text);
        let mut buf = [0u16; 1024];
        unsafe { SHLoadIndirectString(PCWSTR(source.as_ptr()), &mut buf, None) }.ok()?;
        let len = buf.iter().position(|c| *c == 0)?;
        Some(String::from_utf16_lossy(&buf[..len]))
    }

    /// Where a type keeps its "New" settings: under the extension, or under a
    /// class of it, such as the program's.
    fn shell_new(ext: &str, usable: impl Fn(&str) -> bool) -> Option<String> {
        let dot = format!(".{ext}");
        let mut keys = vec![format!(r"{dot}\ShellNew")];
        if let Some(class) = string(ROOT, &dot, None).filter(|c| !c.is_empty() && !c.contains('\\')) {
            keys.push(format!(r"{dot}\{class}\ShellNew"));
        }
        let classes = subkeys(ROOT, &dot).into_iter().filter(|k| !k.eq_ignore_ascii_case("ShellNew"));
        keys.extend(classes.map(|k| format!(r"{dot}\{k}\ShellNew")));
        keys.into_iter().find(|key| has_key(key) && usable(key))
    }

    fn makes_file(key: &str) -> bool {
        ["Data", "FileName", "NullFile"].iter().any(|v| value(ROOT, key, Some(v)).is_some())
    }

    fn named(key: &str, value: &str) -> Option<String> {
        let text = indirect(&string(ROOT, key, Some(value))?)?;
        let text = text.trim();
        (!text.is_empty()).then(|| text.to_owned())
    }

    /// The menu's name for it, as Explorer picks it.
    fn name(ext: &str, key: &str) -> String {
        let class = || {
            let class = string(ROOT, &format!(".{ext}"), None)?;
            string(ROOT, &class, None).filter(|n| !n.trim().is_empty())
        };
        named(key, "MenuText")
            .or_else(|| platform::type_name(ext))
            .or_else(class)
            .unwrap_or_else(|| format!("{} file", ext.to_uppercase()))
    }

    /// What a new file starts with, in the order Explorer uses.
    fn contents(key: &str) -> Result<Vec<u8>> {
        if let Some((kind, data)) = value(ROOT, key, Some("Data")) {
            return Ok(text(kind, &data).map_or(data, String::into_bytes));
        }
        if let Some(name) = string(ROOT, key, Some("FileName")).filter(|n| !n.trim().is_empty()) {
            let file = template(name.trim()).ok_or_else(|| Error::new(Code::NotFound, name.clone()))?;
            return Ok(std::fs::read(paths::io(&file))?);
        }
        if value(ROOT, key, Some("NullFile")).is_some() {
            return Ok(vec![]);
        }
        Err(Code::Unsupported.into())
    }

    fn known_folder(id: &GUID) -> Option<PathBuf> {
        unsafe {
            let raw = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
            let path = std::ffi::OsString::from_wide(raw.as_wide());
            CoTaskMemFree(Some(raw.0 as *const _));
            Some(path.into())
        }
    }

    /// A full path, or a file name in one of the folders for templates.
    fn template(name: &str) -> Option<PathBuf> {
        let is_file = |p: &PathBuf| std::fs::metadata(paths::io(p)).is_ok_and(|m| m.is_file());
        let path = PathBuf::from(paths::expand_env(name));
        if path.is_absolute() {
            return Some(path).filter(is_file);
        }
        if path.components().count() != 1 {
            return None;
        }
        let mut dirs: Vec<PathBuf> = std::env::var_os("SystemRoot").map(|r| PathBuf::from(r).join("ShellNew")).into_iter().collect();
        dirs.extend([&FOLDERID_Templates, &FOLDERID_CommonTemplates].into_iter().filter_map(known_folder));
        dirs.into_iter().map(|d| d.join(&path)).find(is_file)
    }

    pub fn types() -> Vec<NewType> {
        platform::on_sta(|| {
            let mut exts = strings(HKEY_CURRENT_USER, LISTED, "Classes");
            if !exts.iter().any(|e| e.starts_with('.')) {
                exts = subkeys(ROOT, "");
            }
            let mut seen = HashSet::new();
            let mut found: Vec<NewType> = exts
                .iter()
                .filter_map(|e| e.strip_prefix('.'))
                .map(str::to_lowercase)
                .filter(|e| !e.is_empty() && !e.contains(['.', '\\', '/']) && !LEFT_OUT.contains(&e.as_str()))
                .filter(|e| seen.insert(e.clone()))
                .filter_map(|ext| {
                    let key = shell_new(&ext, makes_file)?;
                    Some(NewType { name: name(&ext, &key), ext, template: None })
                })
                .collect();
            found.sort_by(|a, b| natural(&a.name.to_lowercase(), &b.name.to_lowercase()).then_with(|| a.ext.cmp(&b.ext)));
            Ok(found)
        })
        .unwrap_or_default()
    }

    pub fn create(parent: &Path, ext: &str, label: &str) -> Result<Report> {
        if ext == "lnk" {
            return shortcut(parent, label);
        }
        let (contents, base) = platform::on_sta(|| {
            let key = shell_new(ext, makes_file).ok_or_else(|| Error::new(Code::Unsupported, ext.to_owned()))?;
            let base = named(&key, "ItemName")
                .filter(|n| paths::validate_name(n).is_ok())
                .unwrap_or_else(|| label.replace("{0}", &name(ext, &key)));
            Ok((contents(&key)?, base))
        })?;
        ops::create_file_with(parent, &format!("{base}.{ext}"), &contents)
    }

    /// Windows keeps its templates in the registry, which `create` reads.
    pub fn create_from(_parent: &Path, template: &Path) -> Result<Report> {
        Err(Error::new(Code::Unsupported, template.display().to_string()))
    }

    /// Like Explorer: an empty file that Windows' wizard then makes a shortcut of.
    fn shortcut(parent: &Path, label: &str) -> Result<Report> {
        let named = platform::on_sta(|| Ok(shell_new("lnk", |_| true).and_then(|key| named(&key, "ItemName"))));
        let base = named.ok().flatten().filter(|n| paths::validate_name(n).is_ok());
        let base = base.unwrap_or_else(|| label.replace("{0}", "Shortcut"));
        let report = ops::create_file_with(parent, &format!("{base}.lnk"), &[])?;
        let Some(PathKey(path)) = report.created.first() else { return Ok(report) };
        let root = std::env::var_os("SystemRoot").map(PathBuf::from);
        // As Explorer does it, with the path unquoted after the comma.
        let started = root.ok_or_else(|| std::io::Error::other("no SystemRoot")).and_then(|root| {
            std::process::Command::new(root.join("System32").join("rundll32.exe"))
                .raw_arg(format!("appwiz.cpl,NewLinkHere {}", path.display()))
                .spawn()
        });
        if let Err(e) = started {
            let _ = std::fs::remove_file(paths::io(path));
            return Err(Error::new(Code::OpenFailed, e.to_string()));
        }
        Ok(report)
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;
    use crate::listing::natural;
    use std::path::PathBuf;

    /// What any editor opens empty. The page names them in the user's language.
    const MADE_FROM_NOTHING: [(&str, &str); 2] = [("txt", "Text Document"), ("md", "Markdown Document")];
    /// Folders in the templates folder are shown as Nautilus shows its submenus,
    /// to this depth.
    const DEPTH: usize = 3;
    /// A menu longer than this is not read.
    const MOST: usize = 200;
    /// Templates are small; this is a mistake, or a disk image.
    const LARGEST: u64 = 256 << 20;

    pub fn types() -> Vec<NewType> {
        let made = MADE_FROM_NOTHING.map(|(ext, name)| NewType { ext: ext.into(), name: name.into(), template: None });
        let mut found = Vec::new();
        if let Some(dir) = templates() {
            list(&dir, Path::new(""), DEPTH, &mut found);
        }
        found.sort_by(|a, b| natural(&a.name.to_lowercase(), &b.name.to_lowercase()).then_with(|| a.template.cmp(&b.template)));
        made.into_iter().chain(found).collect()
    }

    pub(super) fn list(dir: &Path, within: &Path, depth: usize, found: &mut Vec<NewType>) {
        let Ok(entries) = std::fs::read_dir(dir.join(within)) else { return };
        for entry in entries.flatten() {
            if found.len() >= MOST {
                return;
            }
            // Named by text, which the page sends back.
            let Ok(name) = entry.file_name().into_string() else { continue };
            if name.starts_with('.') || name.ends_with('~') {
                continue;
            }
            let path = within.join(&name);
            // Links are followed, as Nautilus follows them.
            let Ok(meta) = std::fs::metadata(dir.join(&path)) else { continue };
            if meta.is_dir() {
                if depth > 1 {
                    list(dir, &path, depth - 1, found);
                }
                continue;
            }
            if !meta.is_file() {
                continue;
            }
            let file = Path::new(&name);
            let ext = file.extension().and_then(|e| e.to_str()).map(str::to_lowercase).unwrap_or_default();
            let stem = file.file_stem().and_then(|s| s.to_str()).unwrap_or(&name);
            let folders = within.iter().filter_map(|c| c.to_str());
            let shown: Vec<&str> = folders.chain([stem]).collect();
            found.push(NewType { ext, name: shown.join(" › "), template: path.to_str().map(str::to_owned) });
        }
    }

    pub fn create(parent: &Path, ext: &str, label: &str) -> Result<Report> {
        let (_, name) = MADE_FROM_NOTHING
            .iter()
            .find(|(made, _)| *made == ext)
            .ok_or_else(|| Error::new(Code::Unsupported, ext.to_owned()))?;
        ops::create_file_with(parent, &format!("{}.{ext}", label.replace("{0}", name)), &[])
    }

    pub fn create_from(parent: &Path, template: &Path) -> Result<Report> {
        let dir = templates().ok_or_else(|| Error::new(Code::NotFound, template.display().to_string()))?;
        copy(&dir, parent, template)
    }

    pub(super) fn copy(dir: &Path, parent: &Path, template: &Path) -> Result<Report> {
        let missing = || Error::new(Code::NotFound, template.display().to_string());
        let source = dir.join(template);
        let meta = std::fs::metadata(&source)?;
        if !meta.is_file() {
            return Err(missing());
        }
        if meta.len() > LARGEST {
            return Err(Error::new(Code::TooLarge, template.display().to_string()));
        }
        let name = template.file_name().and_then(|n| n.to_str()).ok_or_else(missing)?;
        let report = ops::create_file_with(parent, name, &std::fs::read(&source)?)?;
        // A script stays one.
        if let Some(made) = report.created.first() {
            let _ = std::fs::set_permissions(&made.0, meta.permissions());
        }
        Ok(report)
    }

    /// The desktop's templates folder, which Nautilus and Dolphin read. macOS
    /// has none of its own, so the same name in the home folder is used.
    fn templates() -> Option<PathBuf> {
        let home = crate::platform::home()?;
        #[cfg(not(target_os = "macos"))]
        if let Some(dir) = configured(&home) {
            // Set to the home folder, it is turned off.
            return (dir != home).then_some(dir).filter(|d| d.is_dir());
        }
        Some(home.join("Templates")).filter(|d| d.is_dir())
    }

    /// From `user-dirs.dirs`, which xdg-user-dirs writes in the user's language.
    #[cfg(not(target_os = "macos"))]
    fn configured(home: &Path) -> Option<PathBuf> {
        let config = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|p| p.is_absolute());
        let file = config.unwrap_or_else(|| home.join(".config")).join("user-dirs.dirs");
        user_dir(&std::fs::read_to_string(file).ok()?, "TEMPLATES", home)
    }

    /// Lines such as `XDG_TEMPLATES_DIR="$HOME/Templates"`; the path is either
    /// absolute or starts with `$HOME`.
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    pub(super) fn user_dir(dirs: &str, name: &str, home: &Path) -> Option<PathBuf> {
        let key = format!("XDG_{name}_DIR=");
        let value = dirs.lines().filter_map(|l| l.trim().strip_prefix(&key)).next_back()?;
        let value = value.trim().strip_prefix('"')?.strip_suffix('"')?.replace("\\\"", "\"");
        if let Some(rest) = value.strip_prefix("$HOME") {
            return Some(home.join(rest.trim_start_matches('/')));
        }
        Some(PathBuf::from(value)).filter(|p| p.is_absolute())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn makes_numbered_files_of_a_listed_type_only() {
        let dir = tempfile::tempdir().unwrap();
        for bad in ["", ".", "../x", "a.b", "x/y"] {
            assert_eq!(create(dir.path(), bad, "New {0}").unwrap_err().code, Code::InvalidName, "{bad}");
        }
        let types = types();
        assert!(types.iter().all(|t| !t.name.is_empty() && t.ext == t.ext.to_lowercase()));
        assert!(types.iter().filter(|t| t.template.is_none()).all(|t| !t.ext.is_empty()));
        if cfg!(windows) {
            return;
        }
        let made: Vec<_> = types.iter().take(2).map(|t| (t.ext.as_str(), t.name.as_str(), t.template.is_none())).collect();
        assert_eq!(made, [("txt", "Text Document", true), ("md", "Markdown Document", true)]);
        let first = create(dir.path(), ".TXT", "New {0}").unwrap();
        let second = create(dir.path(), "txt", "New {0}").unwrap();
        assert_eq!(first.created[0].0, dir.path().join("New Text Document.txt"));
        assert_eq!(second.created[0].0, dir.path().join("New Text Document (2).txt"));
        assert_eq!((first.chains.len(), std::fs::read(&first.created[0].0).unwrap().len()), (1, 0));
        assert_eq!(create(dir.path(), "md", "새 {0}").unwrap().created[0].0, dir.path().join("새 Markdown Document.md"));
        assert_eq!(create(dir.path(), "docx", "New {0}").unwrap_err().code, Code::Unsupported);
    }

    #[test]
    fn a_template_is_named_within_its_folder_only() {
        let dir = tempfile::tempdir().unwrap();
        for bad in ["", "..", "../x.txt", "/etc/passwd", "a/../../b", "./a"] {
            assert_eq!(create_from(dir.path(), bad).unwrap_err().code, Code::InvalidName, "{bad}");
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn templates_are_listed_and_copied_as_nautilus_does() {
        use std::os::unix::fs::PermissionsExt;
        let templates = tempfile::tempdir().unwrap();
        let t = templates.path();
        std::fs::create_dir_all(t.join("Office/Deep/Deeper/Deepest")).unwrap();
        std::fs::write(t.join("Letter.ODT"), b"odt").unwrap();
        std::fs::write(t.join("Empty file"), b"").unwrap();
        std::fs::write(t.join(".hidden.txt"), b"").unwrap();
        std::fs::write(t.join("Letter.ODT~"), b"").unwrap();
        std::fs::write(t.join("Office/Sheet.ods"), b"ods").unwrap();
        std::fs::write(t.join("Office/Deep/Deeper/Deepest/Lost.txt"), b"").unwrap();
        std::fs::write(t.join("script.sh"), b"#!/bin/sh\n").unwrap();
        std::fs::set_permissions(t.join("script.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut found = Vec::new();
        imp::list(t, Path::new(""), 3, &mut found);
        found.sort_by(|a, b| a.name.cmp(&b.name));
        let listed: Vec<_> = found.iter().map(|f| (f.ext.as_str(), f.name.as_str(), f.template.as_deref().unwrap())).collect();
        assert_eq!(
            listed,
            [
                ("", "Empty file", "Empty file"),
                ("odt", "Letter", "Letter.ODT"),
                ("ods", "Office › Sheet", "Office/Sheet.ods"),
                ("sh", "script", "script.sh"),
            ]
        );
        let into = tempfile::tempdir().unwrap();
        let first = imp::copy(t, into.path(), Path::new("Office/Sheet.ods")).unwrap();
        let second = imp::copy(t, into.path(), Path::new("Office/Sheet.ods")).unwrap();
        assert_eq!(first.created[0].0, into.path().join("Sheet.ods"));
        assert_eq!(second.created[0].0, into.path().join("Sheet (2).ods"));
        assert_eq!(std::fs::read(&first.created[0].0).unwrap(), b"ods");
        let script = imp::copy(t, into.path(), Path::new("script.sh")).unwrap();
        assert_eq!(std::fs::metadata(&script.created[0].0).unwrap().permissions().mode() & 0o777, 0o755);
        assert_eq!(imp::copy(t, into.path(), Path::new("Office")).unwrap_err().code, Code::NotFound);
        assert_eq!(imp::copy(t, into.path(), Path::new("gone.txt")).unwrap_err().code, Code::NotFound);
    }

    #[cfg(not(windows))]
    #[test]
    fn reads_the_templates_folder_from_user_dirs() {
        let home = Path::new("/home/kim");
        let dirs = "# written by xdg-user-dirs-update\nXDG_DESKTOP_DIR=\"$HOME/바탕화면\"\nXDG_TEMPLATES_DIR=\"$HOME/템플릿\"\n";
        assert_eq!(imp::user_dir(dirs, "TEMPLATES", home), Some(home.join("템플릿")));
        assert_eq!(imp::user_dir("XDG_TEMPLATES_DIR=\"$HOME/\"", "TEMPLATES", home), Some(home.to_path_buf()));
        assert_eq!(imp::user_dir("XDG_TEMPLATES_DIR=\"/srv/t\"", "TEMPLATES", home), Some("/srv/t".into()));
        assert_eq!(imp::user_dir("XDG_TEMPLATES_DIR=\"rel\"", "TEMPLATES", home), None);
        assert_eq!(imp::user_dir("XDG_DESKTOP_DIR=\"$HOME/D\"", "TEMPLATES", home), None);
    }
}
