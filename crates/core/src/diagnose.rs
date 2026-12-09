//! Why a drive is full: what takes its space, how safe each part is to
//! remove and the way to remove it. Sizes come from the file system through
//! the scan engine, from saved analyses and from the daily size records.
//! Nothing is read inside files, and nothing is changed here.
//!
//! Only what the user's own Recycle Bin can take back is offered to be
//! recycled. What Windows manages is shown with its size and the tool or
//! command that clears it, which the user runs.

use crate::cleanup::{self, Reason};
use crate::progress::Progress;
use crate::scan::{Coverage, Kind, Scan, Snapshot, ROOT};
use crate::scan_cache::ScanCache;
use crate::trend::{self, Grown, TrendStore};
use crate::{paths, platform, PathKey, Result};
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Temporary files must be this old to be suggested.
const TEMP_DAYS: u32 = 7;
/// Largest folders shown, and how deep they are looked for.
const LARGEST: usize = 8;
const LARGEST_DEPTH: u8 = 4;
/// Growth in a week that is worth telling.
const GREW: u64 = 1 << 30;
/// Steps that progress counts: the drive's root, the profile, Windows,
/// the development tools and apps, and the records.
const STEPS: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum What {
    RecycleBin,
    UserTemp,
    WindowsTemp,
    Hibernation,
    Pagefile,
    Swapfile,
    WindowsUpdate,
    DeliveryOptimization,
    Winsxs,
    WindowsOld,
    WindowsSetup,
    SystemDumps,
    Npm,
    Pnpm,
    Yarn,
    Pip,
    Uv,
    Cargo,
    Gradle,
    Maven,
    Nuget,
    GoModules,
    Conda,
    HuggingFace,
    Ollama,
    LmStudio,
    Docker,
    Wsl,
    Android,
    Unity,
    Unreal,
    Browser,
    CrashDumps,
    ErrorReports,
    BuildFolders,
    Installers,
    AppCaches,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Safety {
    /// Nothing needs it any more.
    Safe,
    /// Its app or tool makes it again when needed.
    Regenerated,
    /// Windows manages it; only its own tools should remove it.
    System,
    /// Probably kept on purpose, such as models or virtual disks.
    Wanted,
}

/// Windows' own way to clear something.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Tool {
    RecycleBin,
    DiskCleanup,
    StorageSense,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Part {
    pub path: PathKey,
    pub size: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Finding {
    pub what: What,
    /// Which one, such as a browser or a WSL distribution.
    pub label: Option<String>,
    pub size: u64,
    pub safety: Safety,
    /// Largest first.
    pub parts: Vec<Part>,
    /// The parts may go to the Recycle Bin.
    pub recycle: bool,
    /// What the user can run to clear it.
    pub command: Option<String>,
    /// The command needs an administrator's rights.
    pub admin: bool,
    pub tool: Option<Tool>,
    /// Some of it could not be read, so it may hold more.
    pub partial: bool,
}

impl Finding {
    fn new(what: What, safety: Safety) -> Self {
        Self { what, label: None, size: 0, safety, parts: vec![], recycle: false, command: None, admin: false, tool: None, partial: false }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub root: PathKey,
    pub total: Option<u64>,
    pub free: Option<u64>,
    /// Largest first.
    pub findings: Vec<Finding>,
    /// The biggest folders in the last saved analysis or size record.
    pub largest: Vec<Part>,
    /// When `largest` was measured.
    pub largest_ms: Option<i64>,
    /// What grew in the last week of size records.
    pub grown: Vec<Grown>,
    /// The day the growth is measured from.
    pub grown_since: Option<String>,
    /// To leave the user's name out of what is shared.
    pub profile: Option<PathKey>,
}

/// Where Windows and the user's things are.
pub struct Places {
    pub profile: Option<PathBuf>,
    pub windows: Option<PathBuf>,
    pub program_data: Option<PathBuf>,
    /// Variables that move a tool's cache elsewhere.
    pub vars: Vec<(&'static str, PathBuf)>,
}

const VARS: &[&str] = &["CARGO_HOME", "GRADLE_USER_HOME", "NUGET_PACKAGES", "GOMODCACHE", "HF_HOME", "OLLAMA_MODELS"];

impl Places {
    pub fn current() -> Self {
        let var = |name: &str| std::env::var_os(name).map(PathBuf::from).filter(|p| p.is_absolute());
        Self {
            profile: platform::home(),
            windows: var("SystemRoot"),
            program_data: var("ProgramData"),
            vars: VARS.iter().filter_map(|n| Some((*n, var(n)?))).collect(),
        }
    }

    fn var(&self, name: &str) -> Option<&Path> {
        self.vars.iter().find(|(n, _)| *n == name).map(|(_, p)| p.as_path())
    }
}

/// A tool's cache: below the profile unless a variable moves it, with the
/// tool's own way to clear it.
struct Cache {
    what: What,
    safety: Safety,
    paths: &'static [&'static str],
    /// The variable and the folders below what it names.
    var: Option<(&'static str, &'static [&'static str])>,
    command: Option<&'static str>,
    recycle: bool,
}

const fn cache(what: What, safety: Safety, paths: &'static [&'static str], command: Option<&'static str>, recycle: bool) -> Cache {
    Cache { what, safety, paths, var: None, command, recycle }
}

const CACHES: &[Cache] = &[
    cache(What::Npm, Safety::Regenerated, &[r"AppData\Local\npm-cache"], Some("npm cache clean --force"), true),
    // Projects link to the store's files, so only pnpm itself should prune it.
    cache(What::Pnpm, Safety::Regenerated, &[r"AppData\Local\pnpm\store", ".pnpm-store"], Some("pnpm store prune"), false),
    cache(What::Yarn, Safety::Regenerated, &[r"AppData\Local\Yarn\Cache"], Some("yarn cache clean"), true),
    cache(What::Pip, Safety::Regenerated, &[r"AppData\Local\pip\cache"], Some("pip cache purge"), true),
    cache(What::Uv, Safety::Regenerated, &[r"AppData\Local\uv\cache"], Some("uv cache clean"), true),
    Cache { var: Some(("CARGO_HOME", &["registry", "git"])), ..cache(What::Cargo, Safety::Regenerated, &[r".cargo\registry", r".cargo\git"], Some("cargo cache --autoclean"), true) },
    Cache { var: Some(("GRADLE_USER_HOME", &["caches"])), ..cache(What::Gradle, Safety::Regenerated, &[r".gradle\caches"], None, true) },
    cache(What::Maven, Safety::Regenerated, &[r".m2\repository"], None, true),
    Cache { var: Some(("NUGET_PACKAGES", &[""])), ..cache(What::Nuget, Safety::Regenerated, &[r".nuget\packages"], Some("dotnet nuget locals all --clear"), true) },
    Cache { var: Some(("GOMODCACHE", &[""])), ..cache(What::GoModules, Safety::Regenerated, &[r"go\pkg\mod"], Some("go clean -modcache"), true) },
    // Environments link to the packages, so only conda should clean them.
    cache(What::Conda, Safety::Regenerated, &[r"anaconda3\pkgs", r"miniconda3\pkgs", r"miniforge3\pkgs", r".conda\pkgs"], Some("conda clean --all"), false),
    Cache { var: Some(("HF_HOME", &[""])), ..cache(What::HuggingFace, Safety::Regenerated, &[r".cache\huggingface"], Some("huggingface-cli delete-cache"), true) },
    Cache { var: Some(("OLLAMA_MODELS", &[""])), ..cache(What::Ollama, Safety::Wanted, &[r".ollama\models"], Some("ollama list"), false) },
    cache(What::LmStudio, Safety::Wanted, &[r".lmstudio\models", r".cache\lm-studio\models"], None, false),
    cache(What::Android, Safety::Wanted, &[r"AppData\Local\Android\Sdk\system-images", r".android\avd"], None, false),
    cache(What::Unity, Safety::Regenerated, &[r"AppData\Local\Unity\cache"], None, true),
    cache(What::Unreal, Safety::Regenerated, &[r"AppData\Local\UnrealEngine\Common\DerivedDataCache"], None, true),
    cache(What::CrashDumps, Safety::Safe, &[r"AppData\Local\CrashDumps"], None, true),
    cache(
        What::ErrorReports,
        Safety::Safe,
        &[r"AppData\Local\Microsoft\Windows\WER\ReportArchive", r"AppData\Local\Microsoft\Windows\WER\ReportQueue"],
        None,
        true,
    ),
];

/// Browsers whose disk cache is in a folder of each profile.
const BROWSERS: &[(&str, &str, &str)] = &[
    ("Edge", r"AppData\Local\Microsoft\Edge\User Data", "Cache"),
    ("Chrome", r"AppData\Local\Google\Chrome\User Data", "Cache"),
    ("Brave", r"AppData\Local\BraveSoftware\Brave-Browser\User Data", "Cache"),
    ("Whale", r"AppData\Local\Naver\Naver Whale\User Data", "Cache"),
    ("Firefox", r"AppData\Local\Mozilla\Firefox\Profiles", "cache2"),
];

/// Measures what takes space on the drive at `root`, as job `progress`.
pub fn run(root: &Path, places: &Places, saved: &ScanCache, records: &TrendStore, now_ms: i64, progress: &Progress) -> Result<Report> {
    progress.start(STEPS);
    let (total, free) = platform::disk_space(root).unzip();
    let mut m = Measure { root, progress, profile: None, findings: vec![], claimed: vec![] };
    m.drive_root()?;
    progress.item_done();

    let profile = places.profile.as_deref().filter(|p| paths::is_within(p, root));
    if let Some(home) = profile {
        if paths::io(home).is_dir() {
            m.profile = Some(m.scan(home)?);
        }
    }
    progress.item_done();

    if let Some(windows) = places.windows.as_deref() {
        m.windows(windows, places.program_data.as_deref())?;
    }
    progress.item_done();

    if let Some(home) = profile {
        m.caches(home, places)?;
        m.virtual_disks(home)?;
        m.browsers(home)?;
        m.cleanup(now_ms)?;
    }
    progress.item_done();

    let (largest, largest_ms) = largest(root, saved, records);
    let (grown, grown_since) = match records.last_week(root) {
        Some((before, now)) => (trend::grown(&before, &now, GREW), Some(before.day.to_string())),
        None => (vec![], None),
    };
    progress.item_done();

    let mut findings = m.findings;
    findings.sort_by_key(|f| Reverse(f.size));
    Ok(Report {
        root: PathKey(root.to_path_buf()),
        total,
        free,
        findings,
        largest,
        largest_ms,
        grown,
        grown_since,
        profile: profile.map(|p| PathKey(p.to_path_buf())),
    })
}

/// Opens Windows' own tool for the drive.
pub fn open(tool: Tool, root: &Path) -> Result<()> {
    match tool {
        Tool::RecycleBin => platform::open_recycle_bin(),
        Tool::DiskCleanup => platform::open_disk_cleanup(root),
        Tool::StorageSense => platform::open_url("ms-settings:storagesense"),
    }
}

struct Measure<'a> {
    root: &'a Path,
    progress: &'a Progress,
    /// The user's profile, read once and looked up for everything inside it.
    profile: Option<Arc<Scan>>,
    findings: Vec<Finding>,
    /// Everything already in a finding, so nothing is counted twice.
    claimed: Vec<PathBuf>,
}

impl Measure<'_> {
    /// Reads a folder with the scan engine, which skips links and cloud files.
    fn scan(&self, dir: &Path) -> Result<Arc<Scan>> {
        let scan = Scan::create(0, dir.to_path_buf())?;
        scan.run(&|at| {
            if self.progress.is_cancelled() {
                scan.cancel();
            }
            self.progress.working_on(at);
        });
        self.progress.check()?;
        Ok(scan)
    }

    /// The size of a file or folder on this drive, and whether some of it
    /// could not be read. `None` when it is not there, or is a link.
    fn size(&self, path: &Path) -> Result<Option<(u64, bool)>> {
        if !paths::is_within(path, self.root) {
            return Ok(None);
        }
        if let Some(scan) = self.profile.as_ref().filter(|s| paths::is_within(path, &s.root)) {
            let Some(id) = scan.locate(path) else { return Ok(None) };
            let view = scan.node(id)?.view;
            return Ok((view.kind != Kind::Link).then_some((view.size, matches!(view.coverage, Coverage::Partial | Coverage::Denied))));
        }
        let meta = match std::fs::symlink_metadata(paths::io(path)) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Ok(Some((0, true))),
        };
        if meta.is_file() {
            return Ok(Some((meta.len(), false)));
        }
        if !meta.is_dir() {
            return Ok(None);
        }
        let summary = self.scan(path)?.summary();
        Ok(Some((summary.size, summary.partial)))
    }

    /// Adds what is there of `paths` to `f`, and keeps `f` if anything is.
    fn add(&mut self, mut f: Finding, paths: impl IntoIterator<Item = PathBuf>) -> Result<()> {
        for path in paths {
            if self.is_claimed(&path) {
                continue;
            }
            let Some((size, partial)) = self.size(&path)? else { continue };
            f.size += size;
            f.partial |= partial;
            f.parts.push(Part { path: PathKey(path), size });
        }
        self.keep(f);
        Ok(())
    }

    fn keep(&mut self, mut f: Finding) {
        if f.size == 0 && !(f.partial && f.tool.is_some()) {
            return;
        }
        f.parts.sort_by_key(|p| Reverse(p.size));
        self.claimed.extend(f.parts.iter().map(|p| p.path.0.clone()));
        self.findings.push(f);
    }

    fn is_claimed(&self, path: &Path) -> bool {
        self.claimed.iter().any(|c| paths::is_within(path, c) || paths::is_within(c, path))
    }

    /// The Recycle Bin, and the files Windows keeps at the root for memory.
    fn drive_root(&mut self) -> Result<()> {
        if self.root.parent().is_none() {
            if let Some((size, _)) = platform::recycle_bin(self.root) {
                self.keep(Finding { size, tool: Some(Tool::RecycleBin), ..Finding::new(What::RecycleBin, Safety::Safe) });
            }
        }
        let Ok(entries) = std::fs::read_dir(paths::io(self.root)) else { return Ok(()) };
        // The listing has their sizes; these files can't be opened.
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_lowercase();
            let what = match name.as_str() {
                "hiberfil.sys" => What::Hibernation,
                "pagefile.sys" => What::Pagefile,
                "swapfile.sys" => What::Swapfile,
                _ => continue,
            };
            let Ok(meta) = entry.metadata() else { continue };
            let path = self.root.join(entry.file_name());
            let mut f = Finding { size: meta.len(), parts: vec![Part { path: PathKey(path), size: meta.len() }], ..Finding::new(what, Safety::System) };
            if what == What::Hibernation {
                (f.command, f.admin) = (Some("powercfg /h off".into()), true);
            }
            self.keep(f);
        }
        let root = self.root;
        for (what, names) in [(What::WindowsOld, &["Windows.old"][..]), (What::WindowsSetup, &["$Windows.~BT", "$Windows.~WS"][..])] {
            let f = Finding { tool: Some(Tool::StorageSense), ..Finding::new(what, Safety::System) };
            self.add(f, names.iter().map(|n| root.join(n)))?;
        }
        Ok(())
    }

    fn windows(&mut self, windows: &Path, program_data: Option<&Path>) -> Result<()> {
        if !paths::is_within(windows, self.root) {
            return Ok(());
        }
        let system = |what, tool| Finding { tool: Some(tool), ..Finding::new(what, Safety::System) };
        self.add(system(What::WindowsTemp, Tool::StorageSense), [windows.join("Temp")])?;
        self.add(system(What::WindowsUpdate, Tool::DiskCleanup), [windows.join(r"SoftwareDistribution\Download")])?;
        let delivery = [
            windows.join(r"ServiceProfiles\NetworkService\AppData\Local\Microsoft\Windows\DeliveryOptimization\Cache"),
            windows.join(r"SoftwareDistribution\DeliveryOptimization"),
        ];
        self.add(system(What::DeliveryOptimization, Tool::DiskCleanup), delivery)?;
        let mut dumps = vec![windows.join("Minidump"), windows.join("MEMORY.DMP")];
        dumps.extend(program_data.map(|p| p.join(r"Microsoft\Windows\WER")));
        self.add(system(What::SystemDumps, Tool::DiskCleanup), dumps)?;
        let sxs = Finding {
            command: Some("Dism /Online /Cleanup-Image /StartComponentCleanup".into()),
            admin: true,
            ..system(What::Winsxs, Tool::DiskCleanup)
        };
        self.add(sxs, [windows.join("WinSxS")])
    }

    fn caches(&mut self, home: &Path, places: &Places) -> Result<()> {
        for c in CACHES {
            let moved = c.var.and_then(|(name, below)| {
                let dir = places.var(name)?;
                Some(below.iter().map(|b| if b.is_empty() { dir.to_path_buf() } else { dir.join(b) }).collect::<Vec<_>>())
            });
            let list = moved.unwrap_or_else(|| c.paths.iter().map(|p| home.join(p)).collect());
            let f = Finding { recycle: c.recycle, command: c.command.map(str::to_owned), ..Finding::new(c.what, c.safety) };
            self.add(f, list)?;
        }
        Ok(())
    }

    /// Disks of WSL distributions and of Docker Desktop, which grow and are
    /// only made smaller by compacting them.
    fn virtual_disks(&mut self, home: &Path) -> Result<()> {
        let docker = home.join(r"AppData\Local\Docker\wsl");
        for (distro, base) in platform::wsl_distros() {
            let disk = base.join("ext4.vhdx");
            if paths::is_within(&disk, &docker) {
                continue;
            }
            let command = format!("wsl --shutdown\nwsl --manage \"{distro}\" --set-sparse true");
            let f = Finding { label: Some(distro), command: Some(command), ..Finding::new(What::Wsl, Safety::Wanted) };
            self.add(f, [disk])?;
        }
        let disks = self.files_below(&docker, "vhdx");
        let mut command = String::from("docker system prune\nwsl --shutdown");
        for disk in &disks {
            command.push_str(&format!("\nOptimize-VHD -Path \"{}\" -Mode Full", disk.display()));
        }
        let f = Finding { admin: !disks.is_empty(), command: Some(command), ..Finding::new(What::Docker, Safety::Wanted) };
        self.add(f, [docker])
    }

    /// Files with the extension below `dir` in the profile.
    fn files_below(&self, dir: &Path, ext: &str) -> Vec<PathBuf> {
        let Some(scan) = self.profile.as_ref() else { return vec![] };
        let Some(id) = scan.locate(dir) else { return vec![] };
        let mut out = Vec::new();
        let _ = scan.walk(id, &mut |e| {
            if e.kind == Kind::File && e.path.extension().is_some_and(|x| x.eq_ignore_ascii_case(ext)) {
                out.push(e.path.clone());
            }
            true
        });
        out
    }

    fn browsers(&mut self, home: &Path) -> Result<()> {
        for (name, data, cache) in BROWSERS {
            let profiles = self.subfolders(&home.join(data));
            let f = Finding { label: Some((*name).to_owned()), recycle: true, ..Finding::new(What::Browser, Safety::Regenerated) };
            self.add(f, profiles.into_iter().map(|p| p.join(cache)))?;
        }
        Ok(())
    }

    fn subfolders(&self, dir: &Path) -> Vec<PathBuf> {
        let Some(scan) = self.profile.as_ref() else { return vec![] };
        let Some(id) = scan.locate(dir) else { return vec![] };
        let Ok(page) = scan.children(id, 0, crate::scan::MAX_PAGE) else { return vec![] };
        page.rows.into_iter().filter(|r| r.kind == Kind::Dir).map(|r| dir.join(r.name)).collect()
    }

    /// What the cleanup rules find in the profile that no finding holds yet.
    fn cleanup(&mut self, now_ms: i64) -> Result<()> {
        let Some(scan) = self.profile.clone() else { return Ok(()) };
        let temp = cleanup::candidates(&scan, ROOT, now_ms, TEMP_DAYS)?.items.into_iter().filter(|c| c.reason == Reason::Temp);
        let rest = cleanup::candidates(&scan, ROOT, now_ms, cleanup::DEFAULT_DAYS)?.items.into_iter().filter(|c| c.reason != Reason::Temp);
        let mut by: Vec<Finding> = [
            (What::UserTemp, Safety::Safe),
            (What::Installers, Safety::Safe),
            (What::BuildFolders, Safety::Regenerated),
            (What::AppCaches, Safety::Regenerated),
        ]
        .into_iter()
        .map(|(what, safety)| Finding { recycle: true, ..Finding::new(what, safety) })
        .collect();
        for c in temp.chain(rest) {
            if self.is_claimed(&c.path.0) {
                continue;
            }
            let at = match c.reason {
                Reason::Temp => 0,
                Reason::Installer => 1,
                Reason::Build => 2,
                Reason::Cache => 3,
            };
            by[at].size += c.size;
            by[at].parts.push(Part { path: c.path, size: c.size });
        }
        by.into_iter().for_each(|f| self.keep(f));
        Ok(())
    }
}

/// The biggest folders in the newest saved analysis of the drive, or else
/// in its newest size record, with when they were measured.
fn largest(root: &Path, saved: &ScanCache, records: &TrendStore) -> (Vec<Part>, Option<i64>) {
    if let Some(snap) = saved.latest(root) {
        return (from_snapshot(&snap), Some(snap.saved_ms));
    }
    let Some(day) = records.days(root).last().copied() else { return (vec![], None) };
    let Some(s) = records.load(root, day) else { return (vec![], None) };
    let sizes: Vec<u64> = s.folders.iter().map(|f| if f.ended { 0 } else { f.size }).collect();
    let children: Vec<Vec<usize>> = (0..s.folders.len()).map(|i| s.children(i).collect()).collect();
    let parts = biggest(&sizes, &children).into_iter().map(|i| Part { path: PathKey(s.path(i)), size: sizes[i] }).collect();
    (parts, Some(s.saved_ms))
}

fn from_snapshot(snap: &Snapshot) -> Vec<Part> {
    let n = snap.nodes.len();
    let mut children = vec![Vec::new(); n];
    let mut parent = vec![0usize; n];
    // Each folder comes before its contents, `below` of them.
    let mut open: Vec<(usize, usize)> = Vec::new();
    for (i, node) in snap.nodes.iter().enumerate() {
        while open.last().is_some_and(|(_, end)| *end <= i) {
            open.pop();
        }
        if let Some(&(p, _)) = open.last() {
            parent[i] = p;
            if node.kind == Kind::Dir {
                children[p].push(i);
            }
        }
        open.push((i, i + 1 + node.below as usize));
    }
    let sizes: Vec<u64> = snap.nodes.iter().map(|n| n.size).collect();
    let path = |mut i: usize| {
        let mut names = Vec::new();
        while i != 0 {
            names.push(&snap.nodes[i].name);
            i = parent[i];
        }
        let mut p = snap.root.clone();
        p.extend(names.iter().rev());
        p
    };
    biggest(&sizes, &children).into_iter().map(|i| Part { path: PathKey(path(i)), size: sizes[i] }).collect()
}

/// The biggest folders below the first, down to `LARGEST_DEPTH` levels. A
/// folder gives way to what it holds while one folder inside has at least
/// half of it, so that the one shown says where the space is.
fn biggest(sizes: &[u64], children: &[Vec<usize>]) -> Vec<usize> {
    let mut out = Vec::new();
    let mut stack = vec![(0usize, 0u8)];
    while let Some((at, depth)) = stack.pop() {
        let kids = &children[at];
        let held = kids.iter().any(|c| sizes[*c] >= sizes[at].div_ceil(2));
        if at == 0 || depth < LARGEST_DEPTH && held {
            stack.extend(kids.iter().filter(|c| sizes[**c] > 0).map(|c| (*c, depth + 1)));
        } else {
            out.push(at);
        }
    }
    out.sort_by_key(|i| Reverse(sizes[*i]));
    out.truncate(LARGEST);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};


    /// A Windows-style relative path in this system's separators.
    fn sep(path: &str) -> String {
        path.replace('\\', std::path::MAIN_SEPARATOR_STR)
    }

    fn now() -> i64 {
        SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as i64
    }

    fn write(path: &Path, size: usize, age_days: u64) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, vec![b'x'; size]).unwrap();
        let when = SystemTime::now() - Duration::from_secs(age_days * 86_400);
        fs::File::options().write(true).open(path).unwrap().set_modified(when).unwrap();
    }

    /// Not in the system's temporary folder, which the rules look at.
    fn tempdir() -> tempfile::TempDir {
        tempfile::Builder::new().prefix("diagnose-test-").tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap()
    }

    fn places(root: &Path) -> Places {
        Places { profile: Some(root.join(sep(r"Users\me"))), windows: Some(root.join("Windows")), program_data: Some(root.join("ProgramData")), vars: vec![] }
    }

    fn diagnose(root: &Path, places: &Places) -> Report {
        let store = TrendStore::new(root.join("records"));
        run(root, places, &ScanCache::new(root.join("saved")), &store, now(), &Progress::default()).unwrap()
    }

    fn find(r: &Report, what: What) -> &Finding {
        r.findings.iter().find(|f| f.what == what).unwrap_or_else(|| panic!("{what:?} in {:?}", r.findings))
    }

    /// Windows' own folders, such as its update downloads, exist only there.
    #[test]
    #[cfg(windows)]
    fn a_drive_is_measured_by_what_takes_its_space() {
        let tmp = tempdir();
        let root = tmp.path();
        let me = root.join(sep(r"Users\me"));
        write(&root.join("hiberfil.sys"), 50, 0);
        write(&root.join(sep(r"Windows\SoftwareDistribution\Download\a\b.cab")), 40, 0);
        write(&root.join(sep(r"Windows\WinSxS\x\y.dll")), 30, 0);
        write(&root.join(sep(r"Windows.old\Windows\z")), 25, 0);
        write(&me.join(sep(r"AppData\Local\npm-cache\_cacache\x")), 20, 0);
        write(&me.join(sep(r".cargo\registry\cache\crate")), 18, 0);
        write(&me.join(sep(r".cargo\git\db\x")), 2, 0);
        write(&me.join(sep(r"AppData\Local\pnpm\store\v3\x")), 15, 0);
        write(&me.join(sep(r".ollama\models\blobs\x")), 60, 0);
        write(&me.join(sep(r"AppData\Local\Google\Chrome\User Data\Default\Cache\Cache_Data\f")), 12, 0);
        write(&me.join(sep(r"AppData\Local\Google\Chrome\User Data\Profile 1\Cache\Cache_Data\f")), 3, 0);
        write(&me.join(sep(r"AppData\Local\Google\Chrome\User Data\Default\History")), 99, 0);
        write(&me.join(sep(r"AppData\Local\Temp\old.tmp")), 9, 30);
        write(&me.join(sep(r"AppData\Local\Temp\new.tmp")), 9, 0);
        write(&me.join(sep(r"AppData\Local\CrashDumps\app.dmp")), 8, 0);
        write(&me.join(sep(r"Downloads\setup.msi")), 7, 60);
        write(&me.join(sep(r"web\package.json")), 2, 0);
        write(&me.join(sep(r"web\node_modules\x\index.js")), 6, 0);

        let r = diagnose(root, &places(root));
        let sizes: Vec<u64> = r.findings.iter().map(|f| f.size).collect();
        assert!(sizes.windows(2).all(|w| w[0] >= w[1]), "largest first: {sizes:?}");
        assert_eq!(r.profile, Some(PathKey(me.clone())));

        let hib = find(&r, What::Hibernation);
        assert_eq!((hib.size, hib.safety, hib.recycle, hib.admin), (50, Safety::System, false, true));
        assert_eq!(hib.command.as_deref(), Some("powercfg /h off"));
        let update = find(&r, What::WindowsUpdate);
        assert_eq!((update.size, update.tool), (40, Some(Tool::DiskCleanup)));
        assert!(find(&r, What::Winsxs).command.as_deref().unwrap().starts_with("Dism "));
        assert_eq!(find(&r, What::WindowsOld).tool, Some(Tool::StorageSense));

        let npm = find(&r, What::Npm);
        assert_eq!((npm.size, npm.recycle, npm.safety), (20, true, Safety::Regenerated));
        assert_eq!(npm.parts, [Part { path: PathKey(me.join(sep(r"AppData\Local\npm-cache"))), size: 20 }]);
        let cargo = find(&r, What::Cargo);
        assert_eq!((cargo.size, cargo.parts.len()), (20, 2));
        assert!(!find(&r, What::Pnpm).recycle, "pnpm prunes its own store");
        let ollama = find(&r, What::Ollama);
        assert_eq!((ollama.size, ollama.safety, ollama.recycle), (60, Safety::Wanted, false));

        let chrome = find(&r, What::Browser);
        assert_eq!((chrome.label.as_deref(), chrome.size, chrome.parts.len()), (Some("Chrome"), 15, 2));

        assert_eq!(find(&r, What::UserTemp).parts, [Part { path: PathKey(me.join(sep(r"AppData\Local\Temp\old.tmp"))), size: 9 }]);
        assert_eq!(find(&r, What::CrashDumps).size, 8);
        assert_eq!(find(&r, What::Installers).size, 7);
        assert_eq!(find(&r, What::BuildFolders).parts[0].path, PathKey(me.join(sep(r"web\node_modules"))));
        // npm's cache is a cleanup rule too, but is told about once.
        assert!(r.findings.iter().all(|f| f.what != What::AppCaches), "{:?}", r.findings);
        let every: Vec<&PathKey> = r.findings.iter().flat_map(|f| f.parts.iter().map(|p| &p.path)).collect();
        assert!(every.iter().all(|p| every.iter().filter(|q| paths::is_within(&q.0, &p.0)).count() == 1), "{every:?}");
        assert!(r.findings.iter().all(|f| f.what != What::Swapfile && f.what != What::Docker));
    }

    #[test]
    fn caches_moved_by_a_variable_are_followed_on_the_drive() {
        let tmp = tempdir();
        let root = tmp.path();
        write(&root.join(sep(r"tools\cargo\registry\x")), 11, 0);
        write(&root.join(sep(r"Users\me\.cargo\registry\x")), 99, 0);
        let mut p = places(root);
        p.vars.push(("CARGO_HOME", root.join(sep(r"tools\cargo"))));
        let r = diagnose(root, &p);
        let cargo = find(&r, What::Cargo);
        assert_eq!((cargo.size, &cargo.parts[0].path), (11, &PathKey(root.join(sep(r"tools\cargo\registry")))));
    }

    #[test]
    fn a_profile_on_another_drive_is_left_alone() {
        let tmp = tempdir();
        let (drive, other) = (tmp.path().join("d"), tmp.path().join("c"));
        write(&other.join(sep(r"Users\me\AppData\Local\npm-cache\x")), 20, 0);
        write(&drive.join(sep(r"data\x")), 5, 0);
        let r = diagnose(&drive, &places(&other));
        assert!(r.findings.is_empty(), "{:?}", r.findings);
        assert_eq!(r.profile, None);
    }

    #[test]
    fn cancelling_stops_the_measuring() {
        let tmp = tempdir();
        write(&tmp.path().join(sep(r"Users\me\x")), 1, 0);
        let progress = Progress::default();
        progress.cancel();
        let store = TrendStore::new(tmp.path().join("records"));
        let got = run(tmp.path(), &places(tmp.path()), &ScanCache::new(tmp.path().join("saved")), &store, now(), &progress);
        assert_eq!(got.unwrap_err().code, crate::Code::Cancelled);
    }

    #[test]
    fn the_biggest_folders_say_where_the_space_is() {
        // 0 drive 100 > 1 Users 70 > 2 me 60 > (3 Videos 40, 4 Docs 20); 5 Windows 30.
        let sizes = [100, 70, 60, 40, 20, 30];
        let children = vec![vec![1, 5], vec![2], vec![3, 4], vec![], vec![], vec![]];
        assert_eq!(biggest(&sizes, &children), [3, 5, 4]);
    }

    #[test]
    fn the_biggest_folders_come_from_a_saved_analysis() {
        let tmp = tempdir();
        let root = tmp.path().join("drive");
        write(&root.join(sep(r"Games\A\a.pak")), 70, 0);
        write(&root.join(sep(r"Games\B\b.pak")), 40, 0);
        write(&root.join(sep(r"Docs\d.txt")), 10, 0);
        let scan = Scan::create(1, root.clone()).unwrap();
        scan.run(&|_| {});
        let saved = ScanCache::new(tmp.path().join("saved"));
        saved.save(&scan.export(1_000)).unwrap();
        let (parts, when) = largest(&root, &saved, &TrendStore::new(tmp.path().join("records")));
        assert_eq!(when, Some(1_000));
        let got: Vec<_> = parts.iter().map(|p| (p.path.0.strip_prefix(&root).unwrap().to_path_buf(), p.size)).collect();
        assert_eq!(got, [(PathBuf::from(sep(r"Games\A")), 70), (PathBuf::from(sep(r"Games\B")), 40), (PathBuf::from("Docs"), 10)]);
    }
}
