//! Git's view of the folder on screen, as VS Code shows it beside each name.
//! The user's own `git` is asked, in the background and never while a folder
//! is listed, so nothing is shown where it is not installed.

use crate::{launch, lock, paths, Code, PathKey, Result};
use serde::Serialize;
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf, MAIN_SEPARATOR_STR};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

/// Beyond this many items only the branch is shown.
const MAX_ITEMS: usize = 100_000;
/// Well past what `MAX_ITEMS` takes.
const MAX_OUTPUT: usize = 32 << 20;
const TIMEOUT: Duration = Duration::from_secs(10);
/// The watcher only sees the folders on screen, so changes deeper down and to
/// the branches are noticed after this long.
const MAX_AGE: Duration = Duration::from_secs(10);
const MAX_REPOS: usize = 16;

/// What Git says about an item, from least to most worth seeing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum State {
    Ignored,
    Untracked,
    Added,
    Renamed,
    Deleted,
    Modified,
    Conflict,
}

/// What is reported further down in a folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Below {
    /// The most notable of it.
    pub state: State,
    /// How many items, not counting ignored ones.
    pub count: u32,
}

/// What `git status` printed.
#[derive(Debug, Default, PartialEq)]
pub struct Status {
    /// `None` when no branch is checked out.
    pub branch: Option<String>,
    /// `None` before the first commit.
    pub commit: Option<String>,
    /// Commits ahead of and behind the upstream branch, if there is one.
    pub ahead_behind: Option<(u32, u32)>,
    /// Paths from the root, with `/`. Folders end with one.
    pub items: Vec<(String, State)>,
    /// Too many items, or Git did not finish: only the branch is known.
    pub partial: bool,
    /// Something is changed, not counting ignored items.
    pub dirty: bool,
}

/// Reads `git status --porcelain=v2 --branch -z`. `cut` says the output
/// stopped short, so its items cannot be trusted.
pub fn parse(out: &[u8], cut: bool) -> Status {
    let mut status = Status { partial: cut, ..Status::default() };
    let mut records = out.split(|&b| b == 0);
    while let Some(record) = records.next() {
        let text = String::from_utf8_lossy(record);
        let Some((kind, rest)) = text.split_once(' ') else { continue };
        let item = match kind {
            "#" => {
                header(&mut status, rest);
                continue;
            }
            "1" => entry(rest, 7).map(|(xy, path)| (path, changed(xy, false))),
            // The path it was renamed from comes as a record of its own.
            "2" => entry(rest, 8).inspect(|_| {
                records.next();
            }).map(|(xy, path)| (path, changed(xy, true))),
            "u" => entry(rest, 9).map(|(_, path)| (path, State::Conflict)),
            "?" => Some((rest, State::Untracked)),
            "!" => Some((rest, State::Ignored)),
            _ => None,
        };
        let Some((path, state)) = item else { continue };
        if status.items.len() == MAX_ITEMS {
            status.partial = true;
            break;
        }
        status.dirty |= state != State::Ignored;
        status.items.push((path.to_owned(), state));
    }
    if status.partial {
        status.items = Vec::new();
    }
    status
}

fn header(status: &mut Status, line: &str) {
    match line.split_once(' ') {
        Some(("branch.oid", oid)) if oid != "(initial)" => status.commit = Some(oid.into()),
        Some(("branch.head", head)) if head != "(detached)" => status.branch = Some(head.into()),
        Some(("branch.ab", ab)) => {
            let counts = ab.split_once(' ');
            status.ahead_behind = counts.and_then(|(a, b)| Some((a.strip_prefix('+')?.parse().ok()?, b.strip_prefix('-')?.parse().ok()?)));
        }
        _ => {}
    }
}

/// The XY field and the path of a record whose path comes after `before` fields.
fn entry(rest: &str, before: usize) -> Option<(&str, &str)> {
    let mut fields = rest.splitn(before + 1, ' ');
    let xy = fields.next()?;
    Some((xy, fields.nth(before - 1)?))
}

/// From the states in the index and in the working tree.
fn changed(xy: &str, moved: bool) -> State {
    if xy.contains('D') {
        State::Deleted
    } else if moved && xy.contains('R') {
        State::Renamed
    } else if xy.starts_with(['A', 'C']) {
        State::Added
    } else {
        State::Modified
    }
}

/// What the page shows of a folder in a working tree.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct View {
    pub root: PathKey,
    /// Staging and committing change only what is in it, so it is watched too.
    pub git_dir: PathKey,
    /// The branch, or the commit when none is checked out.
    pub head: String,
    pub detached: bool,
    pub ahead_behind: Option<(u32, u32)>,
    pub dirty: bool,
    pub partial: bool,
    /// The items in the folder that Git reports, by lowercase name, as
    /// Windows ignores case.
    pub items: HashMap<String, State>,
    /// Folders in it with something reported further down.
    pub inside: HashMap<String, Below>,
    /// The folder is untracked or ignored as a whole, so all in it is too.
    pub all: Option<State>,
    /// VS Code's `code` command is installed.
    pub code: bool,
}

impl View {
    fn of(dir: &Path, root: &Path, git_dir: &Path, status: &Status, code: bool) -> Self {
        let prefix: String = dir.strip_prefix(root).map_or_else(
            |_| String::new(),
            |rel| rel.components().map(|c| format!("{}/", c.as_os_str().to_string_lossy().to_lowercase())).collect(),
        );
        let (mut items, mut inside, mut all) = (HashMap::new(), HashMap::<String, Below>::new(), None);
        let mut all_depth = 0;
        for (path, state) in &status.items {
            let path = path.to_lowercase();
            if path.ends_with('/') && prefix.starts_with(&path) {
                if path.len() > all_depth {
                    (all, all_depth) = (Some(*state), path.len());
                }
                continue;
            }
            let Some(rest) = path.strip_prefix(&prefix) else { continue };
            let (name, deeper) = rest.split_once('/').unwrap_or((rest, ""));
            if !deeper.is_empty() {
                if *state != State::Ignored {
                    let below = inside.entry(name.to_owned()).or_insert(Below { state: *state, count: 0 });
                    (below.state, below.count) = (below.state.max(*state), below.count + 1);
                }
            } else if *state != State::Deleted {
                items.insert(name.to_owned(), *state);
            }
        }
        let head = match (&status.branch, &status.commit) {
            (Some(branch), _) => branch.clone(),
            (None, Some(commit)) => commit.chars().take(7).collect(),
            (None, None) => "HEAD".into(),
        };
        Self {
            root: PathKey(root.into()),
            git_dir: PathKey(git_dir.into()),
            head,
            detached: status.branch.is_none(),
            ahead_behind: status.ahead_behind,
            dirty: status.dirty,
            partial: status.partial,
            items,
            inside,
            all,
            code,
        }
    }
}

/// The working tree that `dir` is in, and its Git folder. Nothing inside a
/// Git folder counts.
fn repository(dir: &Path) -> Option<(PathBuf, PathBuf)> {
    if dir.components().any(|c| c.as_os_str().eq_ignore_ascii_case(".git")) {
        return None;
    }
    dir.ancestors().find_map(|folder| {
        let dot = folder.join(".git");
        if std::fs::metadata(paths::io(&dot)).ok()?.is_dir() {
            return Some((folder.into(), dot));
        }
        // A linked working tree or a submodule says where its Git folder is.
        let text = std::fs::read_to_string(paths::io(&dot)).ok()?;
        Some((folder.into(), folder.join(text.trim().strip_prefix("gitdir:")?.trim())))
    })
}

/// Settings that keep a repository's own configuration from running
/// programs, since anyone can put one in a folder that is then downloaded.
/// `None` when it includes other files, which could do the same unseen.
fn guards(git_dir: &Path) -> Option<Vec<String>> {
    let common = std::fs::read_to_string(git_dir.join("commondir")).ok().map(|c| git_dir.join(c.trim()));
    let mut set = vec!["core.fsmonitor=false".to_owned()];
    for dir in std::iter::once(git_dir).chain(common.as_deref()) {
        for file in ["config", "config.worktree"] {
            let Ok(text) = std::fs::read_to_string(paths::io(&dir.join(file))) else { continue };
            for line in text.lines().filter_map(|l| l.trim().strip_prefix('[')) {
                let section = line.split(']').next().unwrap_or_default();
                let kind: String = section.chars().take_while(char::is_ascii_alphanumeric).collect();
                match kind.to_ascii_lowercase().as_str() {
                    "include" | "includeif" => return None,
                    "filter" => {
                        let name = section[kind.len()..].trim().trim_start_matches('.').trim_matches('"');
                        set.extend(["clean=", "process=", "required=false"].map(|v| format!("filter.{name}.{v}")));
                    }
                    _ => {}
                }
            }
        }
    }
    Some(set)
}

/// Asks Git in `root`, so that it writes nothing and runs no hook or program
/// the repository names. The output, and whether it was cut short.
fn guarded_command(git: &Path, root: &Path, git_dir: &Path) -> Option<Command> {
    let mut command = Command::new(git);
    command.arg("--no-optional-locks");
    for setting in guards(git_dir)? {
        command.args(["-c", &setting]);
    }
    command
        .current_dir(root)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(windows::Win32::System::Threading::CREATE_NO_WINDOW.0);
    }
    Some(command)
}

fn run(git: &Path, root: &Path, git_dir: &Path) -> Option<(Vec<u8>, bool)> {
    let mut command = guarded_command(git, root, git_dir)?;
    command.args(["status", "--porcelain=v2", "--branch", "-z", "--ignored=matching", "--untracked-files=normal"])
        .arg("--ignore-submodules=dirty");
    output(command, MAX_OUTPUT)
}

fn output(mut command: Command, limit: usize) -> Option<(Vec<u8>, bool)> {
    let mut child = command.spawn().ok()?;
    let mut stdout = child.stdout.take()?;
    // Reading stops at the limit and closes the pipe, which makes Git stop.
    let reader = std::thread::spawn(move || {
        let mut out = Vec::new();
        let _ = (&mut stdout).take(limit as u64 + 1).read_to_end(&mut out);
        out
    });
    let started = Instant::now();
    let finished = loop {
        match child.try_wait() {
            Ok(Some(exit)) => break Some(exit.success()),
            Ok(None) if started.elapsed() < TIMEOUT => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let out = reader.join().ok()?;
    let cut = finished.is_none() || out.len() > limit;
    (cut || finished == Some(true)).then_some((out, cut))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Changes {
    path: String,
    staged: String,
    unstaged: String,
    untracked: Option<String>,
    limited: bool,
}

fn relative(path: &Path, root: &Path) -> PathBuf {
    let path = paths::rebase(path, root, Path::new(""));
    if path.as_os_str().is_empty() { PathBuf::from(".") } else { path }
}

fn slash(path: &Path) -> String {
    path.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/")
}

pub fn relative_paths(root: &Path, selected: &[PathKey]) -> Result<Vec<String>> {
    if repository(root).is_none_or(|(worktree, _)| !paths::is_within(root, &worktree)) {
        return Err(Code::Unsupported.into());
    }
    selected.iter().map(|PathKey(path)| {
        if paths::is_within(path, root) {
            Ok(slash(&relative(path, root)))
        } else {
            Err(Code::OutOfScope.into())
        }
    }).collect()
}

type Stamp = [Option<(Option<SystemTime>, u64)>; 2];

/// Staging, committing and switching branches all change one of these.
fn stamp(git_dir: &Path) -> Stamp {
    ["index", "HEAD"].map(|name| std::fs::metadata(paths::io(&git_dir.join(name))).ok().map(|m| (m.modified().ok(), m.len())))
}

/// What was last read of each repository, until something in it changes.
#[derive(Default)]
pub struct Repos {
    git: OnceLock<Option<PathBuf>>,
    code: OnceLock<bool>,
    known: Mutex<HashMap<PathBuf, Arc<Repo>>>,
}

#[derive(Default)]
struct Repo {
    /// Goes up with each change the watcher reports in the working tree.
    epoch: AtomicU64,
    last: Mutex<Option<Reading>>,
}

struct Reading {
    status: Arc<Status>,
    epoch: u64,
    stamp: Stamp,
    at: Instant,
}

impl Repos {
    pub fn diff(&self, file: &Path) -> Result<Changes> {
        let (root, git_dir) = file.parent().and_then(repository).ok_or(Code::Unsupported)?;
        let git = self.git.get_or_init(|| launch::installed("git")).as_ref().ok_or(Code::Unsupported)?;
        let spec = relative(file, &root);
        let path = slash(&spec);
        let read = |cached| -> Result<(String, bool)> {
            let mut command = guarded_command(git, &root, &git_dir).ok_or(Code::Unsupported)?;
            command.args(["--literal-pathspecs", "diff", "--no-ext-diff", "--no-textconv", "--no-renames", "--no-color",
                "--ignore-submodules=all", "--submodule=short", "--unified=3"]);
            if cached { command.arg("--cached"); }
            command.arg("--").arg(&path);
            let (mut bytes, limited) = output(command, 512 << 10).ok_or(Code::Io)?;
            bytes.truncate(512 << 10);
            Ok((String::from_utf8_lossy(&bytes).into_owned(), limited))
        };
        let (staged, first) = read(true)?;
        let (unstaged, second) = read(false)?;
        let mut limited = first || second;
        let untracked = if staged.is_empty() && unstaged.is_empty() && self.status(&root, &git_dir).is_some_and(|status| {
            status.items.iter().any(|(key, state)| *state == State::Untracked &&
                (key == &path || key.ends_with('/') && path.starts_with(key)))
        }) {
            let text = crate::preview::text(file, false)?;
            limited |= text.truncated;
            (!text.binary).then_some(text.text)
        } else {
            None
        };
        Ok(Changes { path, staged, unstaged, untracked, limited })
    }

    /// Git's view of `dir`, if it is in a working tree and Git is installed.
    pub fn view(&self, dir: &Path) -> Option<View> {
        let (root, git_dir) = repository(dir)?;
        let status = self.status(&root, &git_dir)?;
        let code = *self.code.get_or_init(|| launch::installed("code").is_some());
        Some(View::of(dir, &root, &git_dir, &status, code))
    }

    /// The items that are changed in the working tree that `dir` is in, for
    /// `git:changed`. Deleted ones are gone, and ignored ones are not changes.
    pub fn changed(&self, dir: &Path) -> Vec<PathBuf> {
        let Some((root, git_dir)) = repository(dir) else { return Vec::new() };
        let Some(status) = self.status(&root, &git_dir) else { return Vec::new() };
        let shown = status.items.iter().filter(|(_, state)| !matches!(state, State::Ignored | State::Deleted));
        shown.map(|(path, _)| root.join(path.trim_end_matches('/').replace('/', MAIN_SEPARATOR_STR))).collect()
    }

    /// Something changed in these folders, so what was read of the
    /// repositories they are in is out of date.
    pub fn forget(&self, folders: &[PathBuf]) {
        for (root, repo) in lock(&self.known).iter() {
            if folders.iter().any(|folder| paths::is_within(folder, root)) {
                repo.epoch.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    fn status(&self, root: &Path, git_dir: &Path) -> Option<Arc<Status>> {
        let git = self.git.get_or_init(|| launch::installed("git")).as_ref()?;
        let repo = {
            let mut known = lock(&self.known);
            if known.len() >= MAX_REPOS && !known.contains_key(root) {
                known.clear();
            }
            Arc::clone(known.entry(root.to_path_buf()).or_default())
        };
        // One reading at a time, which those waiting then share.
        let mut last = lock(&repo.last);
        let epoch = repo.epoch.load(Ordering::Relaxed);
        let stamp = stamp(git_dir);
        if let Some(reading) = last.as_ref().filter(|r| r.epoch == epoch && r.stamp == stamp && r.at.elapsed() < MAX_AGE) {
            return Some(Arc::clone(&reading.status));
        }
        let (out, cut) = run(git, root, git_dir)?;
        let status = Arc::new(parse(&out, cut));
        *last = Some(Reading { status: Arc::clone(&status), epoch, stamp, at: Instant::now() });
        Some(status)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const OUT: &str = concat!(
        "# branch.oid 1234567890abcdef\0# branch.head main\0# branch.upstream origin/main\0# branch.ab +2 -1\0",
        "1 .M N... 100644 100644 100644 aaa aaa src/lib.rs\0",
        "1 A. N... 000000 100644 100644 000 bbb src/new.rs\0",
        "1 .D N... 100644 100644 000000 ccc ccc docs/old.md\0",
        "2 R. N... 100644 100644 100644 ddd ddd R100 src/moved name.rs\0src/was.rs\0",
        "u UU N... 100644 100644 100644 100644 eee fff 000 merge.txt\0",
        "? notes/\0? todo.txt\0! target/\0",
    );

    fn state(status: &Status, path: &str) -> Option<State> {
        status.items.iter().find(|(p, _)| p == path).map(|(_, s)| *s)
    }

    #[test]
    fn reads_each_kind_of_record() {
        let status = parse(OUT.as_bytes(), false);
        assert_eq!(status.branch.as_deref(), Some("main"));
        assert_eq!(status.commit.as_deref(), Some("1234567890abcdef"));
        assert_eq!(status.ahead_behind, Some((2, 1)));
        assert!(status.dirty && !status.partial);
        assert_eq!(state(&status, "src/lib.rs"), Some(State::Modified));
        assert_eq!(state(&status, "src/new.rs"), Some(State::Added));
        assert_eq!(state(&status, "docs/old.md"), Some(State::Deleted));
        assert_eq!(state(&status, "src/moved name.rs"), Some(State::Renamed));
        assert_eq!(state(&status, "src/was.rs"), None);
        assert_eq!(state(&status, "merge.txt"), Some(State::Conflict));
        assert_eq!(state(&status, "notes/"), Some(State::Untracked));
        assert_eq!(state(&status, "target/"), Some(State::Ignored));
        assert_eq!(status.items.len(), 8);
    }

    #[test]
    fn detached_new_and_clean_repositories() {
        let detached = parse(b"# branch.oid abcdef1234\0# branch.head (detached)\0! build/\0", false);
        assert_eq!((detached.branch, detached.ahead_behind, detached.dirty), (None, None, false));
        let view = View::of(Path::new("r"), Path::new("r"), Path::new("r/.git"), &parse(b"# branch.oid abcdef1234\0# branch.head (detached)\0", false), false);
        assert_eq!((view.head.as_str(), view.detached), ("abcdef1", true));
        let new = parse(b"# branch.oid (initial)\0# branch.head work\0", false);
        assert_eq!((new.branch.as_deref(), new.commit), (Some("work"), None));
    }

    #[test]
    fn too_much_leaves_only_the_branch() {
        let cut = parse(&OUT.as_bytes()[..OUT.len() - 5], true);
        assert!(cut.partial && cut.items.is_empty());
        assert_eq!((cut.branch.as_deref(), cut.ahead_behind), (Some("main"), Some((2, 1))));
        let many: Vec<u8> = (0..=MAX_ITEMS).flat_map(|i| format!("? f{i}\0").into_bytes()).collect();
        let many = parse(&many, false);
        assert!(many.partial && many.items.is_empty() && many.dirty);
    }

    #[test]
    fn folders_sum_up_what_is_below_them() {
        let status = parse(OUT.as_bytes(), false);
        let root = Path::new("repo");
        let top = View::of(root, root, &root.join(".git"), &status, false);
        assert_eq!(top.items, HashMap::from([("merge.txt".into(), State::Conflict), ("notes".into(), State::Untracked), ("todo.txt".into(), State::Untracked), ("target".into(), State::Ignored)]));
        let below = |state, count| Below { state, count };
        assert_eq!(top.inside, HashMap::from([("src".into(), below(State::Modified, 3)), ("docs".into(), below(State::Deleted, 1))]));
        assert_eq!((top.head.as_str(), top.all), ("main", None));
        let src = View::of(&root.join("SRC"), root, &root.join(".git"), &status, false);
        assert_eq!(src.items.len(), 3);
        assert_eq!(src.items["moved name.rs"], State::Renamed);
        let docs = View::of(&root.join("docs"), root, &root.join(".git"), &status, false);
        assert!(docs.items.is_empty());
        let ignored = View::of(&root.join("target").join("debug"), root, &root.join(".git"), &status, false);
        assert_eq!(ignored.all, Some(State::Ignored));
    }

    #[test]
    fn a_repository_cannot_name_programs_to_run() {
        let dir = tempfile::tempdir().unwrap();
        let config = "[core]\n\tfsmonitor = evil\n[filter \"lfs\"]\n\tclean = evil\n[filter.Old]\n";
        fs::write(dir.path().join("config"), config).unwrap();
        let set = guards(dir.path()).unwrap();
        assert!(set.contains(&"core.fsmonitor=false".into()));
        assert!(set.contains(&"filter.lfs.clean=".into()) && set.contains(&"filter.Old.process=".into()));
        fs::write(dir.path().join("config"), "[includeIf \"gitdir:x\"]\n\tpath = other\n").unwrap();
        assert_eq!(guards(dir.path()), None);
    }

    /// Runs only where Git is installed.
    #[test]
    fn reads_a_real_repository_and_follows_changes() {
        let Some(git) = launch::installed("git") else { return };
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let ok = Command::new(&git).args(["init", "-q", "-b", "work"]).current_dir(root).status().unwrap().success();
        assert!(ok);
        fs::create_dir(root.join("src")).unwrap();
        fs::write(root.join("src").join("a.txt"), "a").unwrap();
        fs::write(root.join(".gitignore"), "*.log\n").unwrap();
        fs::write(root.join("debug.log"), "x").unwrap();
        assert!(Command::new(&git).args(["add", "src"]).current_dir(root).status().unwrap().success());
        let repos = Repos::default();
        let view = repos.view(root).unwrap();
        assert_eq!((view.head.as_str(), view.detached, view.dirty, view.ahead_behind), ("work", false, true, None));
        assert_eq!(view.items.get(".gitignore"), Some(&State::Untracked));
        assert_eq!(view.items.get("debug.log"), Some(&State::Ignored));
        assert_eq!(view.inside.get("src"), Some(&Below { state: State::Added, count: 1 }));
        assert_eq!(repos.view(&root.join("src")).unwrap().items.get("a.txt"), Some(&State::Added));
        assert!(repos.view(&root.join(".git")).is_none());
        assert_eq!(repos.changed(root).len(), 2);
        // Until the watcher tells, what was read is kept.
        fs::write(root.join("b.txt"), "b").unwrap();
        assert!(!repos.view(root).unwrap().items.contains_key("b.txt"));
        repos.forget(&[root.to_path_buf()]);
        assert_eq!(repos.view(root).unwrap().items.get("b.txt"), Some(&State::Untracked));
    }
}
