//! What the desktop lets users add to its file manager's menu: Quick Actions
//! on macOS, which Finder lists, and scripts on Linux, which Nautilus, Nemo
//! and Caja list. Only what is offered for the items at the time is run.

use crate::{Code, Error, Result};
use serde::Serialize;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Action {
    /// What `run` is given back.
    pub id: String,
    /// As the menu shows it, with ` › ` between submenus.
    pub name: String,
}

/// The ones that apply to all of `items`, in the menu's order.
pub fn list(items: &[PathBuf]) -> Vec<Action> {
    if items.is_empty() {
        return vec![];
    }
    let mut found = imp::list(items);
    found.sort_by(|a, b| crate::listing::natural(&a.name.to_lowercase(), &b.name.to_lowercase()));
    found
}

/// Runs an action that `list` offers for `items` now, and returns once it
/// has started. `folder` is where the items are, for scripts that work there.
pub fn run(id: &str, items: &[PathBuf], folder: &Path) -> Result<()> {
    if !list(items).iter().any(|a| a.id == id) {
        return Err(Error::new(Code::NotFound, id));
    }
    imp::run(id, items, folder)
}

#[cfg(target_os = "macos")]
mod imp {
    use super::*;
    use objc2::rc::Retained;
    use objc2::runtime::ProtocolObject;
    use objc2_app_kit::{NSPasteboard, NSPasteboardWriting, NSPerformService};
    use objc2_foundation::{NSArray, NSString};
    use objc2_uniform_type_identifiers::UTType;

    /// Quick Actions the user made or installed. Those of apps come with the
    /// apps, and AppKit offers no list of them.
    fn folders() -> Vec<PathBuf> {
        crate::platform::home().map(|h| h.join("Library/Services")).into_iter().collect()
    }

    /// A service of a workflow: its name, and the kinds of file it takes.
    pub(super) fn services(workflow: &Path) -> Vec<(String, Vec<String>)> {
        let Ok(info) = plist::Value::from_file(workflow.join("Contents/Info.plist")) else { return vec![] };
        let services = info.as_dictionary().and_then(|d| d.get("NSServices")).and_then(|s| s.as_array());
        let text = |v: &plist::Value| v.as_string().map(str::to_owned);
        services
            .into_iter()
            .flatten()
            .filter_map(|service| {
                let service = service.as_dictionary()?;
                let name = service.get("NSMenuItem")?.as_dictionary()?.get("default").and_then(text)?;
                let kinds = service.get("NSSendFileTypes")?.as_array()?.iter().filter_map(text).collect();
                Some((name, kinds))
            })
            .filter(|(name, _): &(String, Vec<String>)| !name.trim().is_empty())
            .collect()
    }

    /// As Finder decides it, by what the files conform to.
    fn takes(kinds: &[String], item: &Path) -> bool {
        let kind = if item.is_dir() {
            UTType::typeWithIdentifier(&NSString::from_str("public.folder"))
        } else {
            let ext = item.extension().and_then(|e| e.to_str()).unwrap_or_default();
            UTType::typeWithFilenameExtension(&NSString::from_str(ext))
        };
        let Some(kind) = kind else { return false };
        kinds.iter().any(|k| UTType::typeWithIdentifier(&NSString::from_str(k)).is_some_and(|k| kind.conformsToType(&k)))
    }

    pub fn list(items: &[PathBuf]) -> Vec<Action> {
        let mut found = Vec::new();
        for folder in folders() {
            let Ok(entries) = std::fs::read_dir(&folder) else { continue };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().is_none_or(|e| e != "workflow") {
                    continue;
                }
                for (name, kinds) in services(&path) {
                    if items.iter().all(|item| takes(&kinds, item)) && !found.iter().any(|a: &Action| a.id == name) {
                        found.push(Action { id: name.clone(), name });
                    }
                }
            }
        }
        found
    }

    /// Hands the files to the service as Finder does, on a pasteboard of their own.
    pub fn run(id: &str, items: &[PathBuf], _folder: &Path) -> Result<()> {
        let board = NSPasteboard::pasteboardWithUniqueName();
        let urls = items.iter().map(|p| crate::transfer::file_url(p)).collect::<Result<Vec<_>>>()?;
        let writers: Vec<Retained<ProtocolObject<dyn NSPasteboardWriting>>> =
            urls.into_iter().map(ProtocolObject::from_retained).collect();
        board.clearContents();
        let written = board.writeObjects(&NSArray::from_retained_slice(&writers));
        let done = written && NSPerformService(&NSString::from_str(id), Some(&board));
        // SAFETY: it is no longer used; AppKit has no binding of its own for this.
        let () = unsafe { objc2::msg_send![&board, releaseGlobally] };
        if done { Ok(()) } else { Err(Error::new(Code::OpenFailed, id)) }
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod imp {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// Folders below are submenus, to this depth.
    const DEPTH: usize = 3;
    const MOST: usize = 200;

    /// Each file manager's folder, and the start of what it tells its scripts.
    fn folders() -> Vec<(&'static str, PathBuf)> {
        // Run in the sandbox, a script would not find the programs it calls.
        if std::env::var_os("FLATPAK_ID").is_some() {
            return vec![];
        }
        let Some(home) = crate::platform::home() else { return vec![] };
        let absolute = |var: &str| std::env::var_os(var).map(PathBuf::from).filter(|p| p.is_absolute());
        let data = absolute("XDG_DATA_HOME").unwrap_or_else(|| home.join(".local/share"));
        let config = absolute("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config"));
        vec![
            ("NAUTILUS", data.join("nautilus/scripts")),
            ("NEMO", data.join("nemo/scripts")),
            ("CAJA", config.join("caja/scripts")),
        ]
    }

    pub(super) fn scripts(dir: &Path, within: &Path, depth: usize, found: &mut Vec<(String, PathBuf)>) {
        let Ok(entries) = std::fs::read_dir(dir.join(within)) else { return };
        for entry in entries.flatten() {
            if found.len() >= MOST {
                return;
            }
            let Ok(name) = entry.file_name().into_string() else { continue };
            if name.starts_with('.') || name.ends_with('~') {
                continue;
            }
            let path = within.join(&name);
            let Ok(meta) = std::fs::metadata(dir.join(&path)) else { continue };
            if meta.is_dir() {
                if depth > 1 {
                    scripts(dir, &path, depth - 1, found);
                }
            } else if meta.is_file() && meta.permissions().mode() & 0o111 != 0 {
                let shown: Vec<&str> = path.iter().filter_map(|c| c.to_str()).collect();
                found.push((shown.join(" › "), path));
            }
        }
    }

    pub fn list(_items: &[PathBuf]) -> Vec<Action> {
        let mut found = Vec::new();
        let mut names = std::collections::HashSet::new();
        for (manager, dir) in folders() {
            let mut listed = Vec::new();
            scripts(&dir, Path::new(""), DEPTH, &mut listed);
            for (name, path) in listed {
                // The same script is often linked into each file manager's folder.
                if names.insert(name.clone()) {
                    found.push(Action { id: format!("{manager}:{}", path.display()), name });
                }
            }
        }
        found
    }

    fn uri(path: &Path) -> String {
        gtk::glib::filename_to_uri(path, None).map(String::from).unwrap_or_default()
    }

    /// As Nautilus runs them: the items as arguments, from the folder they are in.
    pub fn run(id: &str, items: &[PathBuf], folder: &Path) -> Result<()> {
        let (manager, path) = id.split_once(':').ok_or_else(|| Error::new(Code::NotFound, id))?;
        let (_, dir) = folders().into_iter().find(|(m, _)| *m == manager).ok_or_else(|| Error::new(Code::NotFound, id))?;
        let lines = |each: &dyn Fn(&PathBuf) -> String| items.iter().map(|p| each(p) + "\n").collect::<String>();
        let mut command = std::process::Command::new(dir.join(path));
        command
            .args(items)
            .current_dir(folder)
            .env(format!("{manager}_SCRIPT_SELECTED_FILE_PATHS"), lines(&|p| p.display().to_string()))
            .env(format!("{manager}_SCRIPT_SELECTED_URIS"), lines(&|p| uri(p)))
            .env(format!("{manager}_SCRIPT_CURRENT_URI"), uri(folder))
            .stdin(std::process::Stdio::null());
        let mut child = command.spawn().map_err(|e| Error::new(Code::OpenFailed, e.to_string()))?;
        std::thread::spawn(move || child.wait());
        Ok(())
    }
}

#[cfg(windows)]
mod imp {
    use super::*;

    /// Explorer's menu brings what programs add, through `shell_menu`.
    pub fn list(_items: &[PathBuf]) -> Vec<Action> {
        vec![]
    }

    pub fn run(id: &str, _items: &[PathBuf], _folder: &Path) -> Result<()> {
        Err(Error::new(Code::Unsupported, id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_only_what_is_offered() {
        let dir = tempfile::tempdir().unwrap();
        let item = dir.path().join("a.txt");
        std::fs::write(&item, b"").unwrap();
        assert!(list(&[]).is_empty());
        for id in ["", "/bin/sh", "NAUTILUS:../../../bin/sh", "Make Something Up"] {
            assert_eq!(run(id, std::slice::from_ref(&item), dir.path()).unwrap_err().code, Code::NotFound, "{id}");
        }
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn lists_executable_scripts_as_nautilus_does() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        std::fs::create_dir_all(d.join("Images/Deep/Deeper")).unwrap();
        for (name, mode) in [("Resize", 0o755), ("notes.txt", 0o644), (".hidden", 0o755), ("Images/To PNG", 0o700), ("Images/Deep/Deeper/Lost", 0o755)] {
            std::fs::write(d.join(name), b"#!/bin/sh\n").unwrap();
            std::fs::set_permissions(d.join(name), std::fs::Permissions::from_mode(mode)).unwrap();
        }
        let mut found = Vec::new();
        imp::scripts(d, Path::new(""), 3, &mut found);
        found.sort();
        let expected: [(String, PathBuf); 2] =
            [("Images › To PNG".into(), "Images/To PNG".into()), ("Resize".into(), "Resize".into())];
        assert_eq!(found, expected);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn reads_the_services_of_a_workflow() {
        let dir = tempfile::tempdir().unwrap();
        let workflow = dir.path().join("Shrink.workflow");
        std::fs::create_dir_all(workflow.join("Contents")).unwrap();
        let info = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict><key>NSServices</key><array>
<dict><key>NSMenuItem</key><dict><key>default</key><string>Shrink Images</string></dict>
<key>NSSendFileTypes</key><array><string>public.image</string></array></dict>
<dict><key>NSMenuItem</key><dict><key>default</key><string>Text Only</string></dict>
<key>NSSendTypes</key><array><string>NSStringPboardType</string></array></dict>
</array></dict></plist>"#;
        std::fs::write(workflow.join("Contents/Info.plist"), info).unwrap();
        assert_eq!(imp::services(&workflow), [("Shrink Images".to_owned(), vec!["public.image".to_owned()])]);
        assert!(imp::services(dir.path()).is_empty());
    }
}
