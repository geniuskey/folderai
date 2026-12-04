//! Explorer's "New" menu: the kinds of document that programs let users make
//! from nothing. Only files are made here. No command from the registry runs,
//! except Windows' own wizard for a new shortcut.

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
}

/// What Explorer offers, by name. Read once, as it rarely changes.
pub fn types() -> Vec<NewType> {
    static TYPES: OnceLock<Vec<NewType>> = OnceLock::new();
    TYPES.get_or_init(imp::types).clone()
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
                    Some(NewType { name: name(&ext, &key), ext })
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

    const TEXT: &str = "Text Document";

    pub fn types() -> Vec<NewType> {
        vec![NewType { ext: "txt".into(), name: TEXT.into() }]
    }

    pub fn create(parent: &Path, ext: &str, label: &str) -> Result<Report> {
        if ext != "txt" {
            return Err(Error::new(Code::Unsupported, ext.to_owned()));
        }
        ops::create_file_with(parent, &format!("{}.txt", label.replace("{0}", TEXT)), &[])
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
        assert!(types.iter().all(|t| !t.ext.is_empty() && !t.name.is_empty() && t.ext == t.ext.to_lowercase()));
        if cfg!(windows) {
            return;
        }
        assert_eq!(types, [NewType { ext: "txt".into(), name: "Text Document".into() }]);
        let first = create(dir.path(), ".TXT", "New {0}").unwrap();
        let second = create(dir.path(), "txt", "New {0}").unwrap();
        assert_eq!(first.created[0].0, dir.path().join("New Text Document.txt"));
        assert_eq!(second.created[0].0, dir.path().join("New Text Document (2).txt"));
        assert_eq!((first.chains.len(), std::fs::read(&first.created[0].0).unwrap().len()), (1, 0));
        assert_eq!(create(dir.path(), "docx", "New {0}").unwrap_err().code, Code::Unsupported);
    }
}
