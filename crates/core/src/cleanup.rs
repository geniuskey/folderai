//! Items below an analyzed folder that can usually go: old installers in
//! Downloads, what development tools build or cache in a project, and the
//! contents of temporary folders. Only items in the scan are suggested, and
//! never anything in Windows, installed programs or their shared data.

use crate::scan::{Entry, Kind, NodeId, Scan};
use crate::{paths, platform, PathKey, Result};
use serde::Serialize;
use std::path::{Component, Path, PathBuf};

pub const DEFAULT_DAYS: u32 = 30;
const DAY_MS: i64 = 24 * 60 * 60 * 1000;
const MAX_ITEMS: usize = 2000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Reason {
    /// An installer or disk image in Downloads that has not changed lately.
    Installer,
    /// Rebuilt by a development tool when needed.
    Build,
    /// An old item in a folder for temporary files.
    Temp,
    /// An app's cache, which it fills again when needed.
    Cache,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Candidate {
    pub id: NodeId,
    pub path: PathKey,
    pub kind: Kind,
    pub size: u64,
    pub modified: Option<i64>,
    pub reason: Reason,
    /// What matched, such as `node_modules` or `.msi`.
    pub rule: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Cleanup {
    pub scan: u64,
    pub focus: NodeId,
    pub days: u32,
    /// Largest first. None is inside another.
    pub items: Vec<Candidate>,
    pub total: u64,
    pub truncated: bool,
}

/// Project folders that tools rebuild, and the file that shows the parent is
/// such a project. Without a marker the name alone is enough.
const BUILD: &[(&str, Option<&str>)] = &[
    ("node_modules", Some("package.json")),
    (".next", Some("package.json")),
    (".nuxt", Some("package.json")),
    (".svelte-kit", Some("package.json")),
    (".turbo", Some("package.json")),
    (".parcel-cache", Some("package.json")),
    ("target", Some("Cargo.toml")),
    ("__pycache__", None),
    (".pytest_cache", None),
    (".mypy_cache", None),
    (".ruff_cache", None),
    (".tox", Some("tox.ini")),
];

/// Folders whose old contents can go, as their last parts in the profile.
const TEMP: &[&[&str]] = &[
    &["appdata", "local", "temp"],
    &["appdata", "local", "crashdumps"],
    &["appdata", "local", "d3dscache"],
    &["appdata", "local", "microsoft", "windows", "inetcache"],
];

/// Caches that apps fill again, as their last parts.
const CACHE: &[&[&str]] = &[
    &["gpucache"],
    &["code cache"],
    &["grshadercache"],
    &["appdata", "local", "npm-cache"],
    &["appdata", "local", "pip", "cache"],
    &["appdata", "local", "yarn", "cache"],
];

const INSTALLERS: &[&str] = &["msi", "exe", "iso"];

/// Never suggested, wherever they are.
const PROTECTED: &[&str] =
    &["program files", "program files (x86)", "programdata", "$recycle.bin", "system volume information", "windowsapps"];

pub fn candidates(scan: &Scan, focus: NodeId, now_ms: i64, days: u32) -> Result<Cleanup> {
    let before = now_ms.saturating_sub(i64::from(days) * DAY_MS);
    let downloads = platform::known_folders().into_iter().find(|(name, _)| *name == "downloads").map(|(_, p)| p);
    let system = system_folders();
    let mut found: Vec<(Candidate, Option<&'static str>)> = Vec::new();
    scan.walk(focus, &mut |e| {
        if e.kind == Kind::Link || e.size == 0 || is_protected(&e.path, &system) {
            return false;
        }
        if let Some((reason, rule, marker)) = rule_for(e, before, downloads.as_deref()) {
            let c = Candidate {
                id: e.id,
                path: PathKey(e.path.clone()),
                kind: e.kind,
                size: e.size,
                modified: e.modified,
                reason,
                rule,
            };
            found.push((c, marker));
            // A project's own markers are checked later, so its build folder
            // may still turn out not to be one.
            return marker.is_some();
        }
        true
    })?;
    // Checked after the walk, which holds the scan.
    found.retain(|(c, marker)| {
        marker.is_none_or(|m| c.path.0.parent().is_some_and(|p| scan.locate(&p.join(m)).is_some()))
    });
    let mut items: Vec<Candidate> = found.into_iter().map(|(c, _)| c).collect();
    items.sort_by(|a, b| a.path.0.cmp(&b.path.0));
    let mut kept: Vec<Candidate> = Vec::with_capacity(items.len());
    for c in items {
        if !kept.last().is_some_and(|k| k.kind == Kind::Dir && paths::is_within(&c.path.0, &k.path.0)) {
            kept.push(c);
        }
    }
    kept.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.path.0.cmp(&b.path.0)));
    let truncated = kept.len() > MAX_ITEMS;
    kept.truncate(MAX_ITEMS);
    Ok(Cleanup { scan: scan.id, focus, days, total: kept.iter().map(|c| c.size).sum(), items: kept, truncated })
}

/// Whether each path still exists, without following links.
pub fn present(list: &[PathKey]) -> Vec<bool> {
    list.iter().map(|p| std::fs::symlink_metadata(paths::io(&p.0)).is_ok()).collect()
}

fn rule_for(e: &Entry, before: i64, downloads: Option<&Path>) -> Option<(Reason, String, Option<&'static str>)> {
    let name = e.path.file_name()?.to_string_lossy().to_lowercase();
    let parent = e.path.parent()?;
    let old = e.modified.is_some_and(|m| m < before);
    if e.kind == Kind::File && old {
        let ext = e.path.extension().map(|x| x.to_string_lossy().to_lowercase());
        if let Some(ext) = ext.filter(|x| INSTALLERS.contains(&x.as_str())) {
            let in_downloads = downloads.is_some_and(|d| paths::is_within(&e.path, d))
                || lower_parts(parent).iter().any(|p| p == "downloads");
            if in_downloads {
                return Some((Reason::Installer, format!(".{ext}"), None));
            }
        }
    }
    if old && TEMP.iter().any(|t| ends_with(parent, t)) {
        return Some((Reason::Temp, parent.file_name()?.to_string_lossy().into_owned(), None));
    }
    if e.kind != Kind::Dir {
        return None;
    }
    if let Some(tail) = CACHE.iter().find(|t| ends_with(&e.path, t)) {
        // Only an app's cache, never a folder of the same name in a project.
        if lower_parts(parent).iter().any(|p| p == "appdata") {
            return Some((Reason::Cache, display_name(&e.path, tail), None));
        }
    }
    let (rule, marker) = BUILD.iter().find(|(n, _)| *n == name)?;
    // Programs and tools keep what they need in such folders too.
    let tooling = lower_parts(parent).iter().any(|p| p == "appdata" || p.starts_with('.'));
    (!tooling).then(|| (Reason::Build, (*rule).to_owned(), *marker))
}

fn display_name(path: &Path, tail: &[&str]) -> String {
    let parts: Vec<_> = path.components().rev().take(tail.len()).collect();
    let parts: Vec<_> = parts.iter().rev().map(|c| c.as_os_str().to_string_lossy()).collect();
    parts.join("\\")
}

fn lower_parts(path: &Path) -> Vec<String> {
    path.components()
        .filter_map(|c| match c {
            Component::Normal(n) => Some(n.to_string_lossy().to_lowercase()),
            _ => None,
        })
        .collect()
}

fn ends_with(path: &Path, tail: &[&str]) -> bool {
    let parts = lower_parts(path);
    parts.len() >= tail.len() && parts[parts.len() - tail.len()..].iter().zip(tail).all(|(a, b)| a == b)
}

/// Folders of the system and of installed programs. On macOS and Linux,
/// tools installed for everyone also live here, such as global npm packages
/// under /usr/local/lib, which deleting would break.
fn system_folders() -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = ["SystemRoot", "windir", "ProgramFiles", "ProgramFiles(x86)", "ProgramW6432", "ProgramData"]
        .iter()
        .filter_map(std::env::var_os)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .collect();
    if cfg!(not(windows)) {
        out.extend(UNIX_SYSTEM.iter().map(PathBuf::from));
    }
    out
}

/// Everything at the root but the users' folders, mounted disks and the
/// temporary folder, which hold the user's own files.
const UNIX_SYSTEM: &[&str] = &[
    "/System", "/Library", "/Applications", "/usr", "/bin", "/sbin", "/lib", "/lib32", "/lib64", "/libx32", "/opt",
    "/etc", "/var", "/private", "/boot", "/root", "/snap", "/nix", "/srv", "/proc", "/sys", "/dev", "/run",
];

fn is_protected(path: &Path, system: &[PathBuf]) -> bool {
    let parts = lower_parts(path);
    let drive_root = path.components().any(|c| matches!(c, Component::Prefix(_)));
    (drive_root && parts.first().is_some_and(|p| p == "windows"))
        || parts.iter().any(|p| PROTECTED.contains(&p.as_str()))
        || system.iter().any(|s| paths::is_within(path, s))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    fn now() -> i64 {
        SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as i64
    }

    fn write(path: &Path, bytes: &[u8], age_days: u64) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
        let when = SystemTime::now() - Duration::from_secs(age_days * 86_400);
        fs::File::options().write(true).open(path).unwrap().set_modified(when).unwrap();
    }

    /// The system's temporary folder is itself one that the rules look at.
    fn tempdir() -> tempfile::TempDir {
        tempfile::Builder::new().prefix("cleanup-test-").tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap()
    }

    fn found(dir: &Path) -> Cleanup {
        let scan = Scan::create(1, dir.to_path_buf()).unwrap();
        scan.run(&|_| {});
        candidates(&scan, crate::scan::ROOT, now(), DEFAULT_DAYS).unwrap()
    }

    fn rel(c: &Cleanup, base: &Path) -> Vec<(String, Reason)> {
        let mut v: Vec<_> = c
            .items
            .iter()
            .map(|i| (i.path.0.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/"), i.reason))
            .collect();
        v.sort_by(|a, b| a.0.cmp(&b.0));
        v
    }

    #[test]
    fn old_installers_in_downloads() {
        let tmp = tempdir();
        let d = tmp.path();
        write(&d.join("Downloads/old.msi"), b"x", 60);
        write(&d.join("Downloads/sub/old.ISO"), b"x", 60);
        write(&d.join("Downloads/new.exe"), b"x", 1);
        write(&d.join("Downloads/old.zip"), b"x", 60);
        write(&d.join("Documents/old.exe"), b"x", 60);
        write(&d.join("Downloads/empty.msi"), b"", 60);
        let c = found(d);
        assert_eq!(
            rel(&c, d),
            [("Downloads/old.msi".into(), Reason::Installer), ("Downloads/sub/old.ISO".into(), Reason::Installer)]
        );
        assert_eq!(c.total, 2);
        assert!(c.items.iter().any(|i| i.rule == ".iso"));
    }

    #[test]
    fn build_folders_need_their_project() {
        let tmp = tempdir();
        let d = tmp.path();
        write(&d.join("web/package.json"), b"{}", 0);
        write(&d.join("web/node_modules/a/index.js"), b"abc", 0);
        write(&d.join("web/node_modules/a/node_modules/b/index.js"), b"abc", 0);
        write(&d.join("web/.next/cache/x"), b"abc", 0);
        write(&d.join("crate/Cargo.toml"), b"", 0);
        write(&d.join("crate/target/debug/app"), b"abcd", 0);
        write(&d.join("photos/target/keep.jpg"), b"abcd", 0);
        write(&d.join("loose/node_modules/x.js"), b"abcd", 0);
        write(&d.join("py/__pycache__/m.pyc"), b"abcd", 0);
        write(&d.join(".vscode/extensions/e/package.json"), b"{}", 0);
        write(&d.join(".vscode/extensions/e/node_modules/x.js"), b"abcd", 0);
        write(&d.join("AppData/Local/Programs/App/package.json"), b"{}", 0);
        write(&d.join("AppData/Local/Programs/App/node_modules/x.js"), b"abcd", 0);
        let c = found(d);
        assert_eq!(
            rel(&c, d),
            [
                ("crate/target".into(), Reason::Build),
                ("py/__pycache__".into(), Reason::Build),
                ("web/.next".into(), Reason::Build),
                ("web/node_modules".into(), Reason::Build),
            ]
        );
        let modules = c.items.iter().find(|i| i.rule == "node_modules").unwrap();
        assert_eq!(modules.size, 6);
    }

    #[test]
    fn old_temporary_files_and_app_caches() {
        let tmp = tempdir();
        let d = tmp.path();
        write(&d.join("AppData/Local/Temp/old.tmp"), b"abc", 60);
        write(&d.join("AppData/Local/Temp/new.tmp"), b"abc", 0);
        write(&d.join("AppData/Local/Temp/olddir/x"), b"abc", 60);
        write(&d.join("AppData/Local/Browser/GPUCache/data_0"), b"abc", 0);
        write(&d.join("project/GPUCache/data_0"), b"abc", 0);
        write(&d.join("other/Temp/old.tmp"), b"abc", 60);
        let c = found(d);
        let got = rel(&c, d);
        assert!(got.contains(&("AppData/Local/Temp/old.tmp".into(), Reason::Temp)), "{got:?}");
        assert!(got.contains(&("AppData/Local/Browser/GPUCache".into(), Reason::Cache)), "{got:?}");
        assert!(!got.iter().any(|(p, _)| p.contains("new.tmp") || p.starts_with("project") || p.starts_with("other")));
        // The folder itself always stays.
        assert!(!got.iter().any(|(p, _)| p == "AppData/Local/Temp"));
    }

    #[test]
    fn system_folders_are_never_suggested() {
        let tmp = tempdir();
        let d = tmp.path();
        write(&d.join("Program Files/App/package.json"), b"{}", 0);
        write(&d.join("Program Files/App/node_modules/x.js"), b"abcd", 0);
        write(&d.join("ProgramData/Tool/__pycache__/m.pyc"), b"abcd", 0);
        write(&d.join("ProgramData/Downloads/setup.msi"), b"abcd", 60);
        assert!(found(d).items.is_empty());
        if cfg!(windows) {
            assert!(is_protected(Path::new(r"C:\Windows\Temp\x"), &[]));
            assert!(!is_protected(Path::new(r"C:\Users\me\Windows\x"), &[]));
        } else {
            let system = system_folders();
            assert!(is_protected(Path::new("/usr/local/lib/node_modules/npm"), &system));
            assert!(is_protected(Path::new("/Library/Caches/x"), &system));
            assert!(!is_protected(Path::new("/Users/me/Library/Caches/x"), &system), "the user's own");
            assert!(!is_protected(Path::new("/home/me/project/node_modules"), &system));
        }
        let system = [d.join("sys")];
        assert!(is_protected(&d.join("sys").join("node_modules"), &system));
    }

    #[test]
    fn only_the_focus_is_looked_at() {
        let tmp = tempdir();
        let d = tmp.path();
        write(&d.join("a/__pycache__/m.pyc"), b"abcd", 0);
        write(&d.join("b/__pycache__/m.pyc"), b"abcd", 0);
        let scan = Scan::create(1, d.to_path_buf()).unwrap();
        scan.run(&|_| {});
        let focus = scan.locate(&d.join("a")).unwrap();
        let c = candidates(&scan, focus, now(), DEFAULT_DAYS).unwrap();
        assert_eq!(rel(&c, d), [("a/__pycache__".into(), Reason::Build)]);
    }

    #[test]
    fn presence_is_checked_without_following_links() {
        let tmp = tempdir();
        let a = tmp.path().join("a");
        fs::write(&a, b"x").unwrap();
        let gone = tmp.path().join("gone");
        assert_eq!(present(&[PathKey(a), PathKey(gone)]), [true, false]);
    }
}
