//! The always-on name index: what it finds, and that it follows the disk.
#![cfg(windows)]

use folderai_core::index::{DriveState, Exclude, Index};
use folderai_core::listing::Shown;
use folderai_core::scan::Kind;
use std::fs;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::{Duration, Instant};

const LONG: Duration = Duration::from_secs(20);
const HIDDEN: u32 = 0x2;
const SYSTEM: u32 = 0x4;

fn tree(root: &Path) {
    for d in ["a", "a/deep", "b", "Other"] {
        fs::create_dir_all(root.join(d)).unwrap();
    }
    for f in ["top.txt", "a/one.txt", "a/deep/two.TXT", "b/three.md", "Other/four.txt"] {
        fs::write(root.join(f), "x").unwrap();
    }
}

fn ready(roots: &[&Path]) -> (Arc<Index>, tempfile::TempDir) {
    let saved = tempfile::tempdir().unwrap();
    let index = started(saved.path(), roots);
    (index, saved)
}

fn started(saved: &Path, roots: &[&Path]) -> Arc<Index> {
    let index = Index::for_roots(saved.to_path_buf(), roots.iter().map(|r| r.to_path_buf()).collect());
    index.set_enabled(true);
    let end = Instant::now() + LONG;
    loop {
        let status = index.status();
        assert_eq!(status.drives.len(), roots.len(), "every root is followed");
        if status.drives.iter().all(|d| d.state == DriveState::Ready) {
            return index;
        }
        assert!(Instant::now() < end, "not ready: {status:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Names below `roots` that contain `part`, sorted, relative to `base`.
fn names(index: &Index, roots: &[&Path], subfolders: bool, part: &str, base: &Path) -> Vec<String> {
    let roots: Vec<PathBuf> = roots.iter().map(|r| r.to_path_buf()).collect();
    let (hits, cut) = index.find(&roots, subfolders, &AtomicBool::new(false), usize::MAX, |e| e.lower().contains(part));
    assert!(!cut);
    let mut out: Vec<String> = hits
        .iter()
        .map(|h| h.path.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/"))
        .collect();
    out.sort();
    out
}

/// Gives `to` the creation time of `from`, as a folder made in the same clock
/// tick, or copied with its times, has.
fn same_birth(from: &Path, to: &Path) {
    use std::os::windows::fs::FileTimesExt;
    let born = fs::metadata(from).unwrap().created().unwrap();
    let dir = fs::OpenOptions::new()
        .access_mode(0x100) // FILE_WRITE_ATTRIBUTES
        .custom_flags(0x0200_0000) // backup semantics
        .open(to)
        .unwrap();
    dir.set_times(fs::FileTimes::new().set_created(born)).unwrap();
}

fn eventually(what: &str, check: impl Fn() -> bool) {
    let end = Instant::now() + LONG;
    while !check() {
        assert!(Instant::now() < end, "never happened: {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn finds_below_the_chosen_folders() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    tree(root);
    let (index, _saved) = ready(&[root]);
    assert_eq!(index.status().drives[0].entries, 9);
    assert!(index.covers(&[root.to_path_buf(), root.join("A")]));
    assert!(!index.covers(&[root.join("missing")]));
    assert!(!index.covers(&[root.join("top.txt")]));
    assert!(!index.covers(&[std::env::temp_dir()]));

    let texts = ["Other/four.txt", "a/deep/two.TXT", "a/one.txt", "top.txt"];
    assert_eq!(names(&index, &[root], true, ".txt", root), texts);
    assert_eq!(names(&index, &[root], false, "", root), ["Other", "a", "b", "top.txt"]);
    let (a, b, deep) = (root.join("a"), root.join("b"), root.join("A/DEEP"));
    let (a, b, deep) = (a.as_path(), b.as_path(), deep.as_path());
    assert_eq!(names(&index, &[a, b], true, "", root), ["a/deep", "a/deep/two.TXT", "a/one.txt", "b/three.md"]);
    assert_eq!(names(&index, &[a, deep], false, "", root), ["a/deep", "a/deep/two.TXT", "a/one.txt"]);

    let roots = [root.to_path_buf()];
    let (hits, _) = index.find(&roots, true, &AtomicBool::new(false), 10, |e| e.name() == "deep");
    assert_eq!((hits.len(), hits[0].kind), (1, Kind::Dir));
    let (hits, cut) = index.find(&roots, true, &AtomicBool::new(false), 3, |_| true);
    assert_eq!((hits.len(), cut), (3, true));
    let (hits, cut) = index.find(&roots, true, &AtomicBool::new(false), 9, |_| true);
    assert_eq!((hits.len(), cut), (9, false));
    let (hits, cut) = index.find(&roots, true, &AtomicBool::new(true), 9, |_| true);
    assert_eq!((hits.len(), cut), (0, false));

    let (hits, _) = index.find(&roots, true, &AtomicBool::new(false), 9, |e| {
        e.name() == "one.txt" && e.size() == Some(1) && e.modified_ms().is_some() && e.created_ms().is_some()
    });
    assert_eq!(hits.len(), 1);

    index.set_enabled(false);
    assert!(!index.status().enabled && index.status().drives.is_empty());
    assert!(!index.covers(&[root.to_path_buf()]));
}

#[test]
fn hidden_and_system_items_follow_the_listing_options() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let make = |name: &str, attributes: u32| {
        fs::OpenOptions::new().write(true).create_new(true).attributes(attributes).open(root.join(name)).unwrap();
    };
    make("plain", 0);
    make("hidden", HIDDEN);
    make("system", HIDDEN | SYSTEM);
    let (index, _saved) = ready(&[root]);
    let shown = |shown: Shown| {
        let roots = [root.to_path_buf()];
        let (hits, _) = index.find(&roots, true, &AtomicBool::new(false), 9, |e| e.shown(shown));
        let mut names: Vec<_> = hits.iter().map(|h| h.path.file_name().unwrap().to_owned()).collect();
        names.sort();
        names
    };
    assert_eq!(shown(Shown { hidden: false, system: false }), ["plain"]);
    assert_eq!(shown(Shown { hidden: true, system: false }), ["hidden", "plain"]);
    assert_eq!(shown(Shown::ALL), ["hidden", "plain", "system"]);
}

#[test]
fn changes_on_disk_are_followed() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    tree(root);
    let (index, _saved) = ready(&[root]);
    let all = || names(&index, &[root], true, "", root);

    fs::write(root.join("new.txt"), "x").unwrap();
    eventually("a new file", || all().contains(&"new.txt".into()));

    fs::write(root.join("new.txt"), "longer").unwrap();
    let size = || {
        let (hits, _) = index.find(&[root.to_path_buf()], false, &AtomicBool::new(false), 9, |e| {
            e.name() == "new.txt" && e.size() == Some(6)
        });
        hits.len() == 1
    };
    eventually("a file written to", size);

    fs::rename(root.join("new.txt"), root.join("renamed.txt")).unwrap();
    eventually("a renamed file", || {
        let all = all();
        all.contains(&"renamed.txt".into()) && !all.contains(&"new.txt".into())
    });

    fs::rename(root.join("renamed.txt"), root.join("RENAMED.txt")).unwrap();
    eventually("a new case", || all().contains(&"RENAMED.txt".into()));

    fs::remove_file(root.join("RENAMED.txt")).unwrap();
    eventually("a deleted file", || !all().iter().any(|n| n.eq_ignore_ascii_case("renamed.txt")));

    // Made elsewhere and moved in whole, so only the folder itself is reported.
    let outside = tempfile::tempdir().unwrap();
    fs::create_dir_all(outside.path().join("moved/inner")).unwrap();
    fs::write(outside.path().join("moved/inner/deep.txt"), "x").unwrap();
    fs::rename(outside.path().join("moved"), root.join("moved")).unwrap();
    eventually("a folder moved in", || all().contains(&"moved/inner/deep.txt".into()));

    fs::rename(root.join("a"), root.join("z")).unwrap();
    eventually("a renamed folder", || {
        let all = all();
        all.contains(&"z/deep/two.TXT".into()) && !all.iter().any(|n| n.starts_with("a/") || n == "a")
    });

    fs::remove_dir_all(root.join("z")).unwrap();
    eventually("a deleted folder", || !all().iter().any(|n| n.starts_with('z')));

    let left = ["Other", "Other/four.txt", "b", "b/three.md", "moved", "moved/inner", "moved/inner/deep.txt"];
    assert_eq!(all(), [&left[..], &["top.txt"]].concat());
    assert_eq!(index.status().drives[0].entries, 8);
}

#[test]
fn a_folder_replaced_by_another_of_the_same_name_shows_the_new_contents() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    tree(root);
    let outside = tempfile::tempdir().unwrap();
    std::thread::sleep(Duration::from_millis(50));
    for d in ["a_new/inner", "b"] {
        fs::create_dir_all(outside.path().join(d)).unwrap();
    }
    fs::write(outside.path().join("a_new/inner/fresh.txt"), "x").unwrap();
    fs::write(outside.path().join("b/moved.txt"), "x").unwrap();
    fs::rename(outside.path().join("a_new"), root.join("a_new")).unwrap();
    let (index, _saved) = ready(&[root]);
    let all = || names(&index, &[root], true, "", root);

    // Swapped by renames, and deleted then replaced by one moved in, all at once.
    same_birth(&root.join("a"), &root.join("a_new"));
    same_birth(&root.join("b"), &outside.path().join("b"));
    fs::rename(root.join("a"), root.join("a_old")).unwrap();
    fs::rename(root.join("a_new"), root.join("a")).unwrap();
    fs::remove_dir_all(root.join("b")).unwrap();
    fs::rename(outside.path().join("b"), root.join("b")).unwrap();
    let want = [
        "Other", "Other/four.txt", "a", "a/inner", "a/inner/fresh.txt", "a_old", "a_old/deep", "a_old/deep/two.TXT",
        "a_old/one.txt", "b", "b/moved.txt", "top.txt",
    ];
    eventually("the new contents", || all() == want);
}

#[test]
fn copies_are_saved_and_damaged_ones_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    tree(root);
    let saved = tempfile::tempdir().unwrap();
    let index = started(saved.path(), &[root]);
    index.set_enabled(false);
    drop(index);
    let copies = || -> Vec<PathBuf> { fs::read_dir(saved.path()).unwrap().map(|e| e.unwrap().path()).collect() };
    eventually("one saved copy", || copies().len() == 1 && copies()[0].extension().unwrap() == "idx");
    let copies = copies();

    let index = Index::for_roots(saved.path().to_path_buf(), vec![root.to_path_buf()]);
    index.set_enabled(true);
    eventually("the saved copy", || index.covers(&[root.to_path_buf()]));
    assert_eq!(names(&index, &[root], true, "four", root), ["Other/four.txt"]);
    index.set_enabled(false);

    fs::write(&copies[0], b"damaged").unwrap();
    let index = started(saved.path(), &[root]);
    assert_eq!(names(&index, &[root], true, "four", root), ["Other/four.txt"]);
}

#[test]
fn changes_made_while_off_are_found_on_the_next_start() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    tree(root);
    let saved = tempfile::tempdir().unwrap();
    let index = started(saved.path(), &[root]);
    index.set_enabled(false);
    drop(index);
    eventually("a saved copy", || fs::read_dir(saved.path()).unwrap().count() == 1);
    std::thread::sleep(Duration::from_millis(200));

    fs::write(root.join("a/deep/new.txt"), "x").unwrap();
    fs::remove_dir_all(root.join("b")).unwrap();
    fs::write(root.join("b"), "now a file").unwrap();
    fs::rename(root.join("top.txt"), root.join("Top.TXT")).unwrap();
    fs::create_dir_all(root.join("Other/fresh/inner")).unwrap();
    fs::write(root.join("Other/fresh/inner/five.txt"), "x").unwrap();
    fs::write(root.join("a/one.txt"), "longer than before").unwrap();

    let index = started(saved.path(), &[root]);
    assert_eq!(
        names(&index, &[root], true, "", root),
        ["Other", "Other/four.txt", "Other/fresh", "Other/fresh/inner", "Other/fresh/inner/five.txt", "Top.TXT", "a", "a/deep", "a/deep/new.txt", "a/deep/two.TXT", "a/one.txt", "b"]
    );
    let seen = std::sync::Mutex::new(Vec::new());
    index.find(&[root.to_path_buf()], true, &AtomicBool::new(false), usize::MAX, |e| {
        if e.name() == "one.txt" || e.name() == "b" {
            seen.lock().unwrap().push((e.name().to_owned(), e.kind(), e.size()));
        }
        false
    });
    let mut seen = seen.into_inner().unwrap();
    seen.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(seen, [("b".into(), Kind::File, Some(10)), ("one.txt".into(), Kind::File, Some(18))]);

    // A rule added while off leaves the folder's contents out.
    index.set_enabled(false);
    drop(index);
    std::thread::sleep(Duration::from_millis(200));
    let index = Index::for_roots(saved.path().to_path_buf(), vec![root.to_path_buf()]);
    index.set_exclude(Exclude::new(vec![], &["fresh".into()]));
    index.set_enabled(true);
    eventually("ready", || index.status().drives[0].state == DriveState::Ready);
    assert_eq!(names(&index, &[root], true, "fresh", root), ["Other/fresh"]);
    assert_eq!(names(&index, &[root], true, "five", root), Vec::<String>::new());
}

#[test]
fn searches_below_an_indexed_folder_are_answered_from_it() {
    use folderai_core::listing::SortBy;
    use folderai_core::search::{Kept, Options, Search};
    use folderai_core::PathKey;

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("root");
    tree(&root);
    let (index, _saved) = ready(&[&root]);
    let options = Options { shown: Shown::ALL, subfolders: true, contents: false };
    let found = |text: &str| {
        let s = Search::start(1, &[PathKey(root.clone())], text, options, Some(&index)).unwrap();
        let end = Instant::now() + LONG;
        while s.summary().running {
            assert!(Instant::now() < end);
            std::thread::sleep(Duration::from_millis(5));
        }
        let mut names: Vec<_> = s.listing(SortBy::Name, false).page(0, 100, None).into_iter().map(|r| r.name).collect();
        names.sort();
        names
    };
    assert_eq!(found("*.txt !<one|four>"), ["top.txt", "two.TXT"]);
    assert_eq!(found("<one|three> file:"), ["one.txt", "three.md"]);
    assert_eq!(found(r"deep\ case:TXT"), ["two.TXT"]);
    assert_eq!(found("folder: !other"), ["a", "b", "deep"]);

    let all = found("*.txt").len();
    let allow: folderai_core::search::Allow = std::sync::Arc::new(|path| !path.ends_with("top.txt"));
    let kept = Kept { index: Some(&index), texts: None };
    let s = Search::start_within(1, &[PathKey(root.clone())], "*.txt", options, kept, Some(allow), |_| Vec::new()).unwrap();
    let end = Instant::now() + LONG;
    while s.summary().running {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(s.summary().found, all - 1);
}

#[test]
fn search_uses_the_index_and_also_reads_unindexed_roots() {
    use folderai_core::listing::SortBy;
    use folderai_core::search::{Options, Search};
    use folderai_core::PathKey;

    let tmp = tempfile::tempdir().unwrap();
    let indexed = tmp.path().join("indexed");
    let other = tmp.path().join("other");
    fs::create_dir_all(indexed.join("excluded")).unwrap();
    fs::create_dir(&other).unwrap();
    fs::write(indexed.join("indexed-result.txt"), "").unwrap();
    fs::write(indexed.join("excluded").join("excluded-result.txt"), "").unwrap();
    fs::write(other.join("direct-result.txt"), "").unwrap();
    let index = Index::for_roots(tmp.path().join("saved"), vec![indexed.clone()]);
    index.set_exclude(Exclude::new(vec![], &["excluded".to_owned()]));
    index.set_enabled(true);
    let deadline = Instant::now() + LONG;
    while !index.covers(std::slice::from_ref(&indexed)) {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    let options = Options { shown: Shown::ALL, subfolders: true, contents: false };
    let search = Search::start(1, &[PathKey(indexed), PathKey(other)], "result.txt", options, Some(&index)).unwrap();
    while search.summary().running {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    let found: Vec<_> = search.listing(SortBy::Name, false).page(0, 10, None).into_iter().map(|row| row.name).collect();
    assert_eq!(found, ["direct-result.txt", "indexed-result.txt"]);
}

#[test]
fn excluded_folders_keep_their_name_but_not_their_contents() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    tree(root);
    for f in ["a/node_modules/pkg/index.js", "b/Node_Modules/x.js", "Other/keep/y.js"] {
        fs::create_dir_all(root.join(f).parent().unwrap()).unwrap();
        fs::write(root.join(f), "x").unwrap();
    }
    let saved = tempfile::tempdir().unwrap();
    let index = Index::for_roots(saved.path().to_path_buf(), vec![root.to_path_buf()]);
    let other = root.join("Other").join("keep").to_string_lossy().into_owned();
    index.set_exclude(Exclude::new(vec![], &["node_modules".into(), other, " ".into()]));
    index.set_enabled(true);
    eventually("ready", || index.status().drives[0].state == DriveState::Ready);

    assert_eq!(names(&index, &[root], true, ".js", root), Vec::<String>::new());
    assert_eq!(names(&index, &[root], true, "node_modules", root), ["a/node_modules", "b/Node_Modules"]);
    assert_eq!(names(&index, &[root], true, "keep", root), ["Other/keep"]);
    // Searching inside one is left to the disk.
    assert!(!index.covers(&[root.join("a/node_modules")]));
    assert!(!index.covers(&[root.join("Other/keep")]));
    assert!(index.covers(&[root.join("a")]));

    // Changes inside are not taken in; the folders themselves are.
    fs::write(root.join("a/node_modules/new.js"), "x").unwrap();
    fs::create_dir_all(root.join("b/fresh/node_modules")).unwrap();
    fs::write(root.join("b/fresh/node_modules/z.js"), "x").unwrap();
    fs::write(root.join("b/fresh/seen.js"), "x").unwrap();
    eventually("the new folder", || names(&index, &[root], true, "seen", root) == ["b/fresh/seen.js"]);
    assert_eq!(names(&index, &[root], true, ".js", root), ["b/fresh/seen.js"]);
    assert_eq!(names(&index, &[root], true, "node_modules", root).len(), 3);

    // Taking a rule away reads the folder again.
    index.set_exclude(Exclude::new(vec![], &[]));
    index.set_enabled(true);
    eventually("contents", || names(&index, &[root], true, "index.js", root) == ["a/node_modules/pkg/index.js"]);
}

#[test]
fn a_left_out_root_is_not_indexed() {
    let (one, two) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    tree(one.path());
    tree(two.path());
    let saved = tempfile::tempdir().unwrap();
    let roots = vec![one.path().to_path_buf(), two.path().to_path_buf()];
    let index = Index::for_roots(saved.path().to_path_buf(), roots);
    index.set_exclude(Exclude::new(vec![two.path().to_path_buf()], &[]));
    index.set_enabled(true);
    eventually("ready", || index.status().drives.iter().any(|d| d.state == DriveState::Ready));
    let states: Vec<DriveState> = index.status().drives.iter().map(|d| d.state).collect();
    assert_eq!(states, [DriveState::Ready, DriveState::Off]);
    assert!(index.skips(two.path()) && !index.skips(one.path()));
    assert!(!index.covers(&[two.path().to_path_buf()]));
    index.set_enabled(false);
    assert!(!index.skips(two.path()));
}

#[test]
fn a_ready_root_is_recorded_once_a_day() {
    use folderai_core::trend::{self, Recorder, TrendStore};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    tree(root);
    fs::write(root.join("a/deep/big.bin"), vec![0u8; 4_000]).unwrap();
    let (index, _saved) = ready(&[root]);
    let (all, rules) = index.totals(root, trend::DEPTH).unwrap();
    assert_eq!((all[0].size, all[0].files), (4_005, 6));
    let a = all.iter().position(|f| f.name == "a").unwrap();
    assert_eq!(all[a].size, 4_002);
    assert!(index.totals(&root.join("a"), trend::DEPTH).is_none(), "only roots are totaled");

    // Not inside the root, where it would be indexed too.
    let kept = tempfile::tempdir().unwrap();
    let store = Arc::new(TrendStore::new(kept.path().to_path_buf()));
    let recorder = Recorder::start(Arc::clone(&store), &index, false);
    let noon = 1_765_000_000_000;
    assert_eq!(recorder.record_due(&index, noon), [root.to_path_buf()]);
    assert!(recorder.record_due(&index, noon + 60_000).is_empty(), "once a day");
    let heads = store.list(root);
    assert_eq!(heads.len(), 1);
    assert_eq!((heads[0].indexed, heads[0].rules), (4_005, rules));
    assert!(heads[0].total.is_some() && heads[0].free.is_some());
    assert_eq!(recorder.record_due(&index, noon + 86_400_000).len(), 1, "and again the next day");
    assert_eq!(store.list(root).len(), 2);
    recorder.clear().unwrap();
    assert!(store.list(root).is_empty());
}
