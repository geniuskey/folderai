//! What the desktop does with files on macOS and Linux: showing them in its
//! file manager, the apps that open them, and starting the app at login.

use super::OpenApp;
use crate::{Code, Error, Result};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Shows `paths` selected in the system's file manager, as Finder's
/// "Show in Enclosing Folder" does.
pub fn reveal(paths: &[PathBuf]) -> Result<()> {
    if paths.is_empty() {
        return Err(Code::NotFound.into());
    }
    imp::reveal(paths)
}

/// The apps that can open `path`, the default one first. None on Linux.
pub fn apps_for(path: &Path) -> Vec<OpenApp> {
    imp::apps_for(path)
}

/// Opens `path` with `app`, one of those `apps_for` gives for it, so that
/// nothing else can be started this way.
pub fn open_with_app(path: &Path, app: &Path) -> Result<()> {
    if !apps_for(path).iter().any(|a| a.path.0 == app) {
        return Err(Error::new(Code::NotFound, app.display().to_string()));
    }
    imp::open_with_app(path, app)
}

/// Unmounts a disk the user mounted, and ejects it if it can be, as
/// Finder's and the desktop's Eject do.
pub fn eject(path: &Path) -> Result<()> {
    imp::eject(path)
}

/// Starts `exe` with `arg` when the user logs in, or no longer does. Where the
/// app runs from somewhere it won't be at the next login, such as its disk
/// image, what was set before stays.
pub fn run_at_login(name: &str, start: Option<(&Path, &str)>) -> Result<()> {
    if let Some((exe, _)) = start {
        let text = exe.to_string_lossy();
        if text.contains("/AppTranslocation/") || text.starts_with("/Volumes/") || text.starts_with("/tmp/.mount_") {
            return Ok(());
        }
    }
    let file = imp::login_file(name).ok_or_else(|| Error::from(Code::NotFound))?;
    set_login(&file, name, start)
}

fn set_login(file: &Path, name: &str, start: Option<(&Path, &str)>) -> Result<()> {
    match start {
        Some((exe, arg)) => {
            let text = imp::login_entry(name, exe, arg);
            if std::fs::read_to_string(file).is_ok_and(|now| now == text) {
                return Ok(());
            }
            if let Some(dir) = file.parent() {
                std::fs::create_dir_all(dir)?;
            }
            Ok(std::fs::write(file, text)?)
        }
        None => match std::fs::remove_file(file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        },
    }
}

fn ran(command: &mut Command, what: &Path) -> Result<()> {
    match command.status() {
        Ok(s) if s.success() => Ok(()),
        _ => Err(Error::new(Code::OpenFailed, what.display().to_string())),
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use super::*;
    use objc2::rc::Retained;
    use objc2::runtime::NSObjectProtocol;
    use objc2::sel;
    use objc2_app_kit::NSWorkspace;
    use crate::PathKey;
    use objc2_foundation::{NSArray, NSFileManager, NSString, NSURL};

    /// More would not fit on the screen.
    const MAX_APPS: usize = 30;

    fn url(path: &Path) -> Option<Retained<NSURL>> {
        Some(NSURL::fileURLWithPath(&NSString::from_str(path.to_str()?)))
    }

    pub fn reveal(paths: &[PathBuf]) -> Result<()> {
        let urls: Vec<Retained<NSURL>> = paths.iter().filter_map(|p| url(p)).collect();
        if urls.len() != paths.len() {
            return Err(Code::NotFound.into());
        }
        NSWorkspace::sharedWorkspace().activateFileViewerSelectingURLs(&NSArray::from_retained_slice(&urls));
        Ok(())
    }

    pub fn apps_for(path: &Path) -> Vec<OpenApp> {
        let Some(file) = url(path) else { return vec![] };
        let workspace = NSWorkspace::sharedWorkspace();
        let path_of = |u: &NSURL| u.path().map(|p| PathBuf::from(p.to_string()));
        let default = workspace.URLForApplicationToOpenURL(&file).and_then(|u| path_of(&u));
        // Only from macOS 12; before it, the default app alone.
        let all: Vec<PathBuf> = if workspace.respondsToSelector(sel!(URLsForApplicationsToOpenURL:)) {
            workspace.URLsForApplicationsToOpenURL(&file).to_vec().iter().filter_map(|u| path_of(u)).collect()
        } else {
            default.iter().cloned().collect()
        };
        let names = NSFileManager::defaultManager();
        let name = |app: &Path| {
            let shown = names.displayNameAtPath(&NSString::from_str(&app.to_string_lossy())).to_string();
            shown.strip_suffix(".app").map_or(shown.clone(), str::to_string)
        };
        let mut apps: Vec<OpenApp> = Vec::new();
        for app in default.iter().chain(all.iter()) {
            // Copies of one app, such as old versions, are listed once.
            let shown = name(app);
            if apps.len() < MAX_APPS && !apps.iter().any(|a| a.path.0 == *app || a.name == shown) {
                let is_default = default.as_ref() == Some(app);
                apps.push(OpenApp { name: shown, path: PathKey(app.clone()), default: is_default });
            }
        }
        let first = usize::from(default.is_some()).min(apps.len());
        apps[first..].sort_by_key(|a| a.name.to_lowercase());
        apps
    }

    pub fn open_with_app(path: &Path, app: &Path) -> Result<()> {
        ran(Command::new("open").arg("-a").arg(app).arg(path), path)
    }

    pub fn eject(path: &Path) -> Result<()> {
        let url = url(path).ok_or_else(|| Error::new(Code::InvalidPath, path.display().to_string()))?;
        NSWorkspace::sharedWorkspace()
            .unmountAndEjectDeviceAtURL_error(&url)
            .map_err(|e| Error::new(Code::InUse, e.localizedDescription().to_string()))
    }

    pub fn login_file(name: &str) -> Option<PathBuf> {
        let home = std::env::var_os("HOME")?;
        Some(PathBuf::from(home).join("Library/LaunchAgents").join(format!("{}.plist", label(name))))
    }

    fn label(name: &str) -> String {
        format!("com.euiyun.{}", name.to_ascii_lowercase())
    }

    /// A launch agent that only starts the app, once, when the user logs in.
    pub fn login_entry(name: &str, exe: &Path, arg: &str) -> String {
        let xml = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key>
	<string>{}</string>
	<key>ProgramArguments</key>
	<array>
		<string>{}</string>
		<string>{}</string>
	</array>
	<key>RunAtLoad</key>
	<true/>
	<key>ProcessType</key>
	<string>Interactive</string>
</dict>
</plist>
"#,
            xml(&label(name)),
            xml(&exe.to_string_lossy()),
            xml(arg)
        )
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    use super::*;

    /// Through the file manager's own interface, which selects the items,
    /// or else by opening the folder they are in.
    pub fn reveal(paths: &[PathBuf]) -> Result<()> {
        let uris: Vec<String> = paths.iter().map(|p| file_uri(p)).collect();
        // `'` is escaped in each, so they can be quoted with it.
        let list = format!("[{}]", uris.iter().map(|u| format!("'{u}'")).collect::<Vec<_>>().join(", "));
        let shown = Command::new("gdbus")
            .args(["call", "--session", "--dest", "org.freedesktop.FileManager1"])
            .args(["--object-path", "/org/freedesktop/FileManager1", "--method", "org.freedesktop.FileManager1.ShowItems"])
            .args([list.as_str(), ""])
            .output();
        if shown.is_ok_and(|o| o.status.success()) {
            return Ok(());
        }
        let folder = paths[0].parent().unwrap_or(&paths[0]);
        ran(Command::new("xdg-open").arg(folder), folder)
    }

    /// file:// and the path with everything but unreserved bytes and `/` escaped.
    pub(super) fn file_uri(path: &Path) -> String {
        use std::os::unix::ffi::OsStrExt;
        let mut out = String::from("file://");
        for &b in path.as_os_str().as_bytes() {
            if b.is_ascii_alphanumeric() || b"/-._~".contains(&b) {
                out.push(char::from(b));
            } else {
                out.push_str(&format!("%{b:02X}"));
            }
        }
        out
    }

    pub fn apps_for(_path: &Path) -> Vec<OpenApp> {
        vec![]
    }

    pub fn open_with_app(_path: &Path, _app: &Path) -> Result<()> {
        Err(Code::Unsupported.into())
    }

    /// Through GIO, which asks udisks, and waits until it is done.
    pub fn eject(path: &Path) -> Result<()> {
        use gtk::gio::{self, prelude::*};
        use gtk::glib;
        use std::cell::RefCell;
        use std::rc::Rc;
        let failed = |e: glib::Error| {
            let code = if e.matches(gio::IOErrorEnum::Busy) { Code::InUse } else { Code::OpenFailed };
            Error::new(code, e.message().to_owned())
        };
        let context = glib::MainContext::new();
        let done = context.with_thread_default(|| {
            let mount = gio::File::for_path(path).find_enclosing_mount(gio::Cancellable::NONE).map_err(failed)?;
            let result = Rc::new(RefCell::new(None));
            let answer = Rc::clone(&result);
            let finish = move |r: std::result::Result<(), glib::Error>| *answer.borrow_mut() = Some(r);
            let (flags, asking) = (gio::MountUnmountFlags::NONE, gio::MountOperation::NONE);
            if mount.can_eject() {
                mount.eject_with_operation(flags, asking, gio::Cancellable::NONE, finish);
            } else if mount.can_unmount() {
                mount.unmount_with_operation(flags, asking, gio::Cancellable::NONE, finish);
            } else {
                return Err(Error::from(Code::Unsupported));
            }
            while result.borrow().is_none() {
                context.iteration(true);
            }
            let done = result.borrow_mut().take();
            done.unwrap_or(Ok(())).map_err(failed)
        });
        done.map_err(|e| Error::new(Code::OpenFailed, e.to_string()))?
    }

    pub fn login_file(name: &str) -> Option<PathBuf> {
        let config = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
        Some(config.join("autostart").join(format!("{}.desktop", name.to_ascii_lowercase())))
    }

    /// A desktop entry in the autostart folder, as desktops other than
    /// GNOME and KDE also read.
    pub fn login_entry(name: &str, exe: &Path, arg: &str) -> String {
        // Quoted as the desktop entry spec asks, with `%` doubled.
        let quote = |s: &str| {
            let escaped: String = s
                .chars()
                .flat_map(|c| match c {
                    '"' | '`' | '$' | '\\' => vec!['\\', c],
                    '%' => vec!['%', '%'],
                    _ => vec![c],
                })
                .collect();
            format!("\"{escaped}\"")
        };
        format!(
            "[Desktop Entry]\nType=Application\nName={name}\nExec={} {}\nX-GNOME-Autostart-enabled=true\nNoDisplay=true\n",
            quote(&exe.to_string_lossy()),
            quote(arg)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_login_entry_is_written_once_and_taken_away() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("agents").join("entry");
        let exe = Path::new("/Applications/Folder AI & co.app/Contents/MacOS/folderai");
        set_login(&file, "FolderAI", Some((exe, "--background"))).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("--background"), "{text}");
        if cfg!(target_os = "macos") {
            assert!(text.contains("Folder AI &amp; co.app") && text.contains("com.euiyun.folderai"), "{text}");
        } else {
            assert!(text.contains("Exec=\"/Applications/Folder AI & co.app/Contents/MacOS/folderai\" \"--background\""), "{text}");
        }
        set_login(&file, "FolderAI", None).unwrap();
        assert!(!file.exists());
        set_login(&file, "FolderAI", None).unwrap();
        // From a disk image, nothing is written.
        run_at_login("FolderAI", Some((Path::new("/Volumes/FolderAI/FolderAI.app/Contents/MacOS/folderai"), "--background")))
            .unwrap();
        assert!(imp::login_file("FolderAI").is_some_and(|f| f.ends_with(if cfg!(target_os = "macos") {
            "Library/LaunchAgents/com.euiyun.folderai.plist"
        } else {
            "autostart/folderai.desktop"
        })));
    }

    #[test]
    fn only_an_app_that_opens_the_file_opens_it() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("a.txt");
        std::fs::write(&file, "x").unwrap();
        let err = open_with_app(&file, Path::new("/bin/sh")).unwrap_err();
        assert_eq!(err.code, Code::NotFound);
        if cfg!(target_os = "macos") {
            let apps = apps_for(&file);
            assert!(apps.first().is_some_and(|a| a.default), "{apps:?}");
            assert!(apps.iter().any(|a| a.name == "TextEdit"), "{apps:?}");
            assert!(apps.iter().all(|a| a.path.0.extension().is_some_and(|e| e == "app")), "{apps:?}");
        }
        assert!(reveal(&[]).is_err());
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn file_uris_escape_what_they_must() {
        assert_eq!(imp::file_uri(Path::new("/home/me/a b/폴더'x")), "file:///home/me/a%20b/%ED%8F%B4%EB%8D%94%27x");
    }
}
