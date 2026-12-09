//! Address bar input: a path, or a command as in Explorer.
//!
//! Commands are only looked for where programs are installed. Windows itself
//! would look in the current folder first, where anyone may have put a
//! `cmd.exe`, such as a download.

use crate::{paths, platform, Code, Error, PathKey, Result};
use serde::Serialize;
use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};

#[derive(Debug, PartialEq, Serialize)]
pub struct Target {
    pub folder: PathKey,
    /// Set when the typed path was a file.
    pub select: Option<PathKey>,
}

/// Finds what was typed, or gives it to `run` as a command. `None` means that
/// this was a command.
pub fn resolve(
    text: &str,
    dir: Option<&Path>,
    run: impl FnOnce(&str, &Path) -> Result<bool>,
) -> Result<Option<Target>> {
    let error = match paths::parse_user_path(text).and_then(target) {
        Ok(target) => return Ok(Some(target)),
        Err(e) if ![Code::NotFound, Code::NotADirectory, Code::InvalidName, Code::InvalidPath].contains(&e.code) => {
            return Err(e)
        }
        Err(e) => e,
    };
    if let Some(start) = dir.map(Path::to_path_buf).or_else(platform::home) {
        if run(text, &start)? {
            return Ok(None);
        }
    }
    let relative = dir.and_then(|dir| relative(text, dir));
    relative.and_then(|path| target(path).ok()).map(Some).ok_or(error)
}

fn target(path: PathBuf) -> Result<Target> {
    if std::fs::metadata(paths::io(&path))?.is_dir() {
        return Ok(Target { folder: PathKey(path), select: None });
    }
    let folder = path.parent().ok_or_else(|| Error::from(Code::InvalidPath))?;
    Ok(Target { folder: PathKey(folder.into()), select: Some(PathKey(path)) })
}

/// Not left to Win32, which would change names such as `report.`.
fn relative(text: &str, dir: &Path) -> Option<PathBuf> {
    let text = paths::expand_env(text.trim().trim_matches('"').trim());
    let mut out = dir.to_path_buf();
    for part in Path::new(&text).components() {
        match part {
            Component::Prefix(_) => return None,
            Component::RootDir => out = dir.ancestors().last()?.to_path_buf(),
            Component::CurDir => {}
            Component::ParentDir => drop(out.pop()),
            Component::Normal(name) => out.push(name),
        }
    }
    (!text.is_empty()).then_some(out)
}

/// Where programs are found.
struct Sources<'a> {
    path: &'a OsStr,
    pathext: &'a str,
    /// Registered paths of a program, in order.
    app_paths: &'a dyn Fn(&str) -> Vec<String>,
}

impl Sources<'_> {
    fn extensions(&self) -> impl Iterator<Item = &str> {
        self.pathext.split(';').map(str::trim).filter(|e| e.len() > 1 && e.starts_with('.'))
    }

    fn is_program(&self, path: &Path) -> bool {
        let Some(name) = path.file_name().and_then(OsStr::to_str) else { return false };
        let ext = name.rfind('.').map_or("", |dot| &name[dot..]);
        // Aliases such as those of Store apps cannot be followed, but run.
        let is_file = |path: &Path| match std::fs::symlink_metadata(path) {
            Ok(m) if m.is_symlink() => std::fs::metadata(path).is_ok_and(|m| m.is_file()),
            meta => meta.is_ok_and(|m| m.is_file()),
        };
        self.extensions().any(|e| e.eq_ignore_ascii_case(ext)) && is_file(&paths::io(path))
    }

    /// A program called `name`, with or without its extension.
    fn in_folder(&self, dir: &Path, name: &str) -> Option<PathBuf> {
        let names = std::iter::once(name.to_owned()).chain(self.extensions().map(|ext| format!("{name}{ext}")));
        names.map(|name| dir.join(name)).find(|path| self.is_program(path))
    }

    fn registered(&self, name: &str) -> Option<PathBuf> {
        let keys = [name.to_owned(), format!("{name}.exe")];
        let found = keys.iter().flat_map(|key| (self.app_paths)(key));
        found.filter_map(|text| paths::parse_user_path(&text).ok()).find(|path| self.is_program(path))
    }

    fn in_path(&self, name: &str) -> Option<PathBuf> {
        let dirs = std::env::split_paths(self.path).filter_map(|dir| PathKey::decode(dir.to_str()?).ok());
        let dirs = dirs.filter_map(|dir| std::path::absolute(dir.0).ok());
        dirs.into_iter().find_map(|dir| self.in_folder(&dir, name))
    }
}

/// The program that `text` starts with, always as an absolute path, and the
/// rest of it.
fn find<'a>(text: &'a str, dir: &Path, sources: &Sources) -> Option<(PathBuf, &'a str)> {
    let text = text.trim_start();
    let (name, args) = match text.strip_prefix('"') {
        Some(quoted) => quoted.split_once('"').unwrap_or((quoted, "")),
        None => text.split_at(text.find(char::is_whitespace).unwrap_or(text.len())),
    };
    let program = match paths::parse_user_path(name) {
        // No extension is added: with one missing and unquoted,
        // `C:\Program Files\x` must not run `C:\Program.exe`.
        Ok(path) => Some(path).filter(|path| sources.is_program(path)),
        Err(_) => {
            let name = paths::expand_env(name);
            let here = name.strip_prefix(r".\").or_else(|| name.strip_prefix("./"));
            let plain = here.unwrap_or(&name);
            if paths::validate_name(plain).is_err() {
                return None;
            }
            match here {
                Some(_) => sources.in_folder(dir, plain),
                None => sources.registered(plain).or_else(|| sources.in_path(plain)),
            }
        }
    };
    Some((program?, args.trim_start()))
}

fn is_uri(text: &str) -> bool {
    let Some((scheme, rest)) = text.split_once(':') else { return false };
    match scheme.to_ascii_lowercase().as_str() {
        "http" | "https" => rest.starts_with("//"),
        "ms-settings" | "shell" => !rest.is_empty(),
        _ => false,
    }
}

/// Windows would start the program in another folder instead of failing.
#[cfg(windows)]
fn check_start_folder(dir: &Path) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    const MAX: usize = 258;
    platform::check_shell_name(dir, Code::OpenFailed)?;
    if !std::fs::metadata(paths::io(dir))?.is_dir() || dir.as_os_str().encode_wide().count() > MAX {
        return Err(Error::new(Code::OpenFailed, dir.display().to_string()));
    }
    Ok(())
}

/// Starts the program or opens the URI that `text` names, if any.
#[cfg(windows)]
pub fn run(text: &str, dir: &Path) -> Result<bool> {
    start(text, dir, windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL)
}

#[cfg(not(windows))]
pub fn run(_text: &str, _dir: &Path) -> Result<bool> {
    Ok(false)
}

/// Where a program such as `git` is on PATH, so that it is never one that
/// happens to be in the folder it runs in.
pub fn installed(name: &str) -> Option<PathBuf> {
    let sources = Sources {
        path: &std::env::var_os("PATH").unwrap_or_default(),
        pathext: &std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into()),
        app_paths: &|_| Vec::new(),
    };
    sources.in_path(name)
}

/// Like Explorer's "Open in Terminal": Windows Terminal if it is installed,
/// otherwise PowerShell, otherwise the command prompt.
#[cfg(windows)]
pub fn open_terminal(dir: &Path) -> Result<()> {
    for command in ["wt -d .", "powershell", "cmd"] {
        if run(command, dir)? {
            return Ok(());
        }
    }
    Err(Error::new(Code::OpenFailed, dir.display().to_string()))
}

/// The Terminal app, in `dir`.
#[cfg(target_os = "macos")]
pub fn open_terminal(dir: &Path) -> Result<()> {
    match std::process::Command::new("open").args(["-a", "Terminal"]).arg(dir).status() {
        Ok(s) if s.success() => Ok(()),
        _ => Err(Error::new(Code::OpenFailed, dir.display().to_string())),
    }
}

/// The terminal the system names as its own, else the first one installed
/// of those desktops come with, in `dir`.
#[cfg(all(unix, not(target_os = "macos")))]
pub fn open_terminal(dir: &Path) -> Result<()> {
    let flag = format!("--working-directory={}", dir.display());
    let terminals: [(&str, Vec<&OsStr>); 8] = [
        ("x-terminal-emulator", vec![]),
        ("gnome-terminal", vec![flag.as_ref()]),
        ("ptyxis", vec![flag.as_ref()]),
        ("kgx", vec![flag.as_ref()]),
        ("konsole", vec!["--workdir".as_ref(), dir.as_os_str()]),
        ("xfce4-terminal", vec![flag.as_ref()]),
        ("mate-terminal", vec![flag.as_ref()]),
        ("xterm", vec![]),
    ];
    for (program, args) in terminals {
        match std::process::Command::new(program).args(args).current_dir(dir).spawn() {
            Ok(mut child) => {
                // Waited for, so that it leaves nothing behind when it closes.
                std::thread::spawn(move || child.wait());
                return Ok(());
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        }
    }
    Err(Error::new(Code::OpenFailed, dir.display().to_string()))
}

#[cfg(windows)]
fn start(text: &str, dir: &Path, show: windows::Win32::UI::WindowsAndMessaging::SHOW_WINDOW_CMD) -> Result<bool> {
    if text.contains('\0') {
        return Ok(false);
    }
    if is_uri(text.trim()) {
        platform::start(Path::new(text.trim()), "", None, show)?;
        return Ok(true);
    }
    let sources = Sources {
        path: &std::env::var_os("PATH").unwrap_or_default(),
        pathext: &std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into()),
        app_paths: &platform::app_paths,
    };
    let Some((program, args)) = find(text, dir, &sources) else { return Ok(false) };
    platform::check_shell_name(&program, Code::OpenFailed)?;
    check_start_folder(dir)?;
    platform::start(&program, args, Some(dir), show)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::fs;

    #[test]
    fn paths_come_first_then_commands_then_relative_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = paths::parse_user_path(tmp.path().to_str().unwrap()).unwrap();
        let (sub, file) = (dir.join("하위 폴더"), dir.join("파일.txt"));
        fs::create_dir(&sub).unwrap();
        fs::write(&file, "").unwrap();
        let folder = |p: &Path| Some(Target { folder: PathKey(p.into()), select: None });
        let in_dir = Some(Target { folder: PathKey(dir.clone()), select: Some(PathKey(file.clone())) });
        let unused = |_: &str, _: &Path| panic!("not a command");
        let none = |_: &str, _: &Path| Ok(false);

        assert_eq!(resolve(sub.to_str().unwrap(), None, unused).unwrap(), folder(&sub));
        assert_eq!(resolve(&format!(" \"{}\" ", file.display()), None, unused).unwrap(), in_dir);

        let calls = RefCell::new(vec![]);
        let run = |text: &str, dir: &Path| {
            calls.borrow_mut().push((text.to_owned(), dir.to_path_buf()));
            Ok(true)
        };
        assert_eq!(resolve("파일.txt", Some(&dir), run).unwrap(), None);
        assert_eq!(resolve("cmd /k", None, run).unwrap(), None);
        let home = platform::home().unwrap();
        assert_eq!(calls.take(), [("파일.txt".into(), dir.clone()), ("cmd /k".into(), home)]);

        for (text, from, want) in [
            ("파일.txt", &dir, &in_dir),
            (" \"하위 폴더\" ", &dir, &folder(&sub)),
            ("./하위 폴더/../파일.txt", &dir, &in_dir),
            (".", &dir, &folder(&dir)),
            ("..", &sub, &folder(&dir)),
            ("../파일.txt", &sub, &in_dir),
        ] {
            assert_eq!(&resolve(text, Some(from), none).unwrap(), want, "{text}");
            assert_eq!(resolve(text, None, none).unwrap_err().code, Code::InvalidPath, "{text}");
        }
        for text in ["", " \"\" ", "gone", "../gone"] {
            assert_eq!(resolve(text, Some(&dir), none).unwrap_err().code, Code::InvalidPath, "{text}");
        }
        let gone = dir.join("gone");
        assert_eq!(resolve(gone.to_str().unwrap(), Some(&dir), none).unwrap_err().code, Code::NotFound);
        let failed = |_: &str, _: &Path| Err(Code::OpenFailed.into());
        assert_eq!(resolve("파일.txt", Some(&dir), failed).unwrap_err().code, Code::OpenFailed);
    }

    #[test]
    fn only_some_uris_are_handed_over() {
        for text in ["https://example.com/a b", "HTTP://x", "ms-settings:display", "shell:startup", "shell:::{0}"] {
            assert!(is_uri(text), "{text}");
        }
        for text in ["file:///C:/x", "http:x", "javascript:x", "C:", "shell:", "a shell:x", "search-ms:x", "cmd"] {
            assert!(!is_uri(text), "{text}");
        }
    }

    #[cfg(windows)]
    mod windows {
        use super::*;
        use ::windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
        use std::process::Command;
        use std::time::{Duration, Instant};

        const PATHEXT: &str = ".COM;.EXE;;.;.BAT;.CMD";

        struct Files {
            _tmp: tempfile::TempDir,
            /// The listed folder, with planted programs.
            dir: PathBuf,
            /// Folders for PATH.
            a: PathBuf,
            b: PathBuf,
        }

        fn files() -> Files {
            let tmp = tempfile::tempdir().unwrap();
            let root = paths::parse_user_path(tmp.path().to_str().unwrap()).unwrap();
            let [dir, a, b] = ["목록", "a", "b b"].map(|name| root.join(name));
            for (folder, names) in [
                (&dir, &["cmd.exe", "tool.exe", "only here.exe", "plain", "x.txt"][..]),
                (&a, &["tool.cmd", "tool.bat", "both.bat", "both.exe", "x.txt", "v1.2.exe"][..]),
                (&b, &["tool.exe", "cmd.exe", "both.com"][..]),
            ] {
                fs::create_dir(folder).unwrap();
                names.iter().for_each(|name| fs::write(folder.join(name), "").unwrap());
            }
            fs::create_dir(a.join("cmd.exe")).unwrap();
            Files { _tmp: tmp, dir, a, b }
        }

        fn find_in<'a>(text: &'a str, dir: &Path, path: &str) -> Option<(PathBuf, &'a str)> {
            find(text, dir, &Sources { path: OsStr::new(path), pathext: PATHEXT, app_paths: &|_| vec![] })
        }

        #[test]
        fn a_planted_program_is_never_found_by_its_name() {
            let f = files();
            let before = std::env::current_dir().unwrap();
            std::env::set_current_dir(&f.dir).unwrap();
            let drive = &f.dir.to_str().unwrap()[..2];
            let relative = format!(r#";.;.\;..\목록;"";"."; ;{drive};{drive}.;\;/"#);
            let names = ["cmd", "cmd.exe", "CMD /c x", r#""cmd""#, "tool", r#""only here""#, r"목록\cmd", r"..\목록\cmd.exe"];
            let found = names.map(|text| find_in(text, &f.dir, &relative));
            // Such entries do not hide later ones, and neither do folders.
            let next = find_in("cmd", &f.dir, &format!("{relative};{};{}", f.a.display(), f.b.display()));
            std::env::set_current_dir(before).unwrap();
            assert!(found.iter().all(Option::is_none), "{found:?}");
            assert_eq!(next, Some((f.b.join("cmd.EXE"), "")));

            let found = find_in(r#".\cmd.exe -x  "y" "#, &f.dir, "");
            assert_eq!(found, Some((f.dir.join("cmd.exe"), r#"-x  "y" "#)));
            let found = find_in(r#""./only here"-x"#, &f.dir, "");
            assert_eq!(found, Some((f.dir.join("only here.EXE"), "-x")));
            for text in [r".\x.txt", r".\plain", r".\..\목록\cmd.exe", r".\", r".\.", r".\\cmd", r".\gone"] {
                assert_eq!(find_in(text, &f.dir, ""), None, "{text}");
            }
        }

        #[test]
        fn programs_are_found_in_the_order_of_path_and_then_pathext() {
            let f = files();
            let path = format!("{};\"{}\"", f.a.display(), f.b.display());
            let find = |text| find_in(text, &f.dir, &path).map(|found| found.0);
            assert_eq!(find("tool"), Some(f.a.join("tool.BAT")));
            assert_eq!(find("tool.cmd"), Some(f.a.join("tool.cmd")));
            assert_eq!(find("TOOL.exe a"), Some(f.b.join("TOOL.exe")));
            assert_eq!(find("both"), Some(f.a.join("both.EXE")));
            assert_eq!(find("v1.2"), Some(f.a.join("v1.2.EXE")));
            let wrong = [
                "x.txt", "x", "gone", "", r#""" tool"#, r#"" " tool"#, "/c tool", "tool:x", "too*", "nul", "tool.",
            ];
            for text in wrong {
                assert_eq!(find(text), None, "{text}");
            }
        }

        #[test]
        fn absolute_programs_need_their_full_name() {
            let f = files();
            let tool = f.b.join("tool.exe");
            let quoted = format!(r#""{}" /a "b c""#, tool.display());
            assert_eq!(find_in(&quoted, &f.dir, ""), Some((tool.clone(), r#"/a "b c""#)));
            for wrong in [f.b.join("tool"), f.a.join("x.txt"), f.a.join("cmd.exe"), f.a.join("gone.exe")] {
                assert_eq!(find_in(&format!("\"{}\" x", wrong.display()), &f.dir, ""), None);
            }
            // Cut at the space, this would be a program but for its extension.
            fs::write(f.b.with_file_name("b.exe"), "").unwrap();
            assert_eq!(find_in(&format!("{} x", tool.display()), &f.dir, ""), None);
            let (program, args) = find_in(r"%SystemRoot%\System32\cmd.exe /k", &f.dir, "").unwrap();
            assert!(program.is_absolute() && args == "/k", "{program:?} {args}");
        }

        #[test]
        fn registered_programs_come_before_path() {
            let f = files();
            let (a, b) = (f.a.display().to_string(), f.b.display().to_string());
            let registered = |name: &str| match name {
                "tool.exe" => vec![format!(r"{a}\gone.exe"), format!(r#""{b}\tool.exe""#)],
                "cmd.exe" => vec![r".\cmd.exe".into(), "cmd.exe".into(), String::new()],
                "other.exe" => vec![r"%SystemRoot%\explorer.exe".into()],
                _ => vec![],
            };
            let sources = Sources { path: OsStr::new(&a), pathext: PATHEXT, app_paths: &registered };
            let find = |text| find(text, &f.dir, &sources).map(|found| found.0);
            assert_eq!(find("tool"), Some(f.b.join("tool.exe")));
            assert_eq!(find("tool.exe"), Some(f.b.join("tool.exe")));
            assert_eq!(find("cmd"), None);
            assert!(find("other").unwrap().is_absolute());
            assert_eq!(platform::app_paths("folderai-no-such-program.exe"), Vec::<String>::new());
            // Windows itself registers this one.
            println!("registered: {:?}", platform::app_paths("cmmgr32.exe"));
        }

        #[test]
        fn aliases_and_links_to_programs_are_found() {
            let f = files();
            let aliases = std::env::var("LOCALAPPDATA").unwrap() + r"\Microsoft\WindowsApps";
            let mut files = fs::read_dir(&aliases).into_iter().flatten().filter_map(|e| Some(e.ok()?.path()));
            let alias = files.find(|p| {
                let empty = fs::symlink_metadata(p).is_ok_and(|m| m.is_file() && m.len() == 0);
                empty && p.extension().is_some_and(|e| e == "exe")
            });
            match alias {
                Some(alias) => {
                    let name = alias.file_name().unwrap().to_str().unwrap();
                    assert_eq!(find_in(name, &f.dir, &aliases), Some((alias.clone(), "")));
                }
                None => println!("no aliases here"),
            }
            let link = |name: &str, to: &str| std::os::windows::fs::symlink_file(f.b.join(to), f.a.join(name));
            if link("good.exe", "tool.exe").is_err() {
                return println!("no links can be made here");
            }
            link("broken.exe", "gone.exe").unwrap();
            let find = |text| find_in(text, &f.dir, f.a.to_str().unwrap());
            assert!(find("good").is_some() && find("broken").is_none());
        }

        #[test]
        fn denied_paths_are_not_taken_for_commands() {
            let f = files();
            let sub = f.dir.join("sub");
            fs::create_dir_all(sub.join("inner")).unwrap();
            let icacls = |item: &Path, args: &[&str]| {
                let out = Command::new("icacls").arg(item).args(args).output().unwrap();
                assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));
            };
            // Attributes can also be read through the folder.
            icacls(&sub.join("inner"), &["/deny", "*S-1-1-0:(RA)"]);
            icacls(&sub, &["/deny", "*S-1-1-0:(RD)"]);
            let inner = sub.join("inner");
            let run = |_: &str, _: &Path| panic!("not a command");
            let result = std::panic::catch_unwind(|| resolve(inner.to_str().unwrap(), Some(&f.dir), run));
            icacls(&sub, &["/remove:d", "*S-1-1-0"]);
            icacls(&sub.join("inner"), &["/remove:d", "*S-1-1-0"]);
            assert_eq!(result.unwrap().unwrap_err().code, Code::AccessDenied);
        }

        #[test]
        fn arguments_do_not_turn_commands_into_path_errors() {
            let f = files();
            let cmd = r"C:\Windows\System32\cmd.exe";
            for text in [
                format!(r#""{cmd}" /k"#),
                format!(r#""{cmd}" /c echo "a|b" > "x:y""#),
                format!(r"{cmd} /e,C:\"),
                format!(r"{cmd} /select,C:\a"),
                format!(r"{cmd} /c echo <a> & *.*? | http://x//y"),
                format!(r"{cmd} ::{{x}} \\a\b"),
                format!("{cmd} {}", "x".repeat(300)),
                format!("{cmd} /{}", "x".repeat(40_000)),
            ] {
                let result = resolve(&text, Some(&f.dir), |_, _| Ok(true));
                assert_eq!(result.unwrap(), None, "{text:.80}");
            }
        }

        #[test]
        fn programs_never_start_in_another_folder() {
            let f = files();
            let odd = f.dir.join("odd.");
            let long = f.dir.join("가".repeat(150)).join("나".repeat(150));
            for dir in [&odd, &long, &f.dir.join("odd")] {
                fs::create_dir_all(paths::io(dir)).unwrap();
            }
            let check = |dir: &Path| check_start_folder(dir).map_err(|e| e.code);
            let results = [&odd, &long, &f.dir.join("x.txt"), &f.dir.join("gone"), &f.dir].map(|dir| check(dir));
            fs::remove_dir_all(paths::io(&f.dir)).unwrap();
            let failed = Err(Code::OpenFailed);
            assert_eq!(results, [failed, failed, failed, Err(Code::NotFound), Ok(())]);
        }

        #[test]
        fn programs_start_in_the_folder() {
            let tmp = tempfile::tempdir().unwrap();
            let dir = paths::parse_user_path(tmp.path().to_str().unwrap()).unwrap();
            fs::write(dir.join("cmd.exe"), "planted").unwrap();
            assert!(!start("folderai-no-such-program /c", &dir, SW_HIDE).unwrap());
            assert!(!start("cmd\0", &dir, SW_HIDE).unwrap());
            assert!(start("cmd /c cd > out.txt", &dir, SW_HIDE).unwrap());
            let started = Instant::now();
            let text = loop {
                let text = fs::read_to_string(dir.join("out.txt")).unwrap_or_default();
                if text.ends_with('\n') {
                    break text;
                }
                assert!(started.elapsed() < Duration::from_secs(20));
                std::thread::sleep(Duration::from_millis(20));
            };
            assert_eq!(Path::new(text.trim_end()), dir);
            // Until cmd has ended, it keeps the folder.
            while fs::remove_dir_all(&dir).is_err() && started.elapsed() < Duration::from_secs(20) {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
}
