use folderai_core::scan::{Baseline, Coverage, Kind, Refresh, Scan, Snapshot, ROOT};
use folderai_core::scan_diff::Change;
use folderai_core::scan_live;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn write(path: &Path, size: usize) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, vec![7u8; size]).unwrap();
}

fn scan(root: &Path) -> Arc<Scan> {
    let s = Scan::create(1, root.to_path_buf()).unwrap();
    s.run(&|_| {});
    s
}

/// Every item by its path below the root, in any order.
fn flat(snap: &Snapshot) -> BTreeMap<PathBuf, (Kind, u64, u64, bool)> {
    let mut out = BTreeMap::new();
    let mut stack = vec![(0usize, PathBuf::new())];
    while let Some((at, path)) = stack.pop() {
        let n = &snap.nodes[at];
        out.insert(path.clone(), (n.kind, n.size, n.files, n.incomplete));
        for c in snap.children(at) {
            stack.push((c, path.join(&snap.nodes[c].name)));
        }
    }
    out
}

fn sample(root: &Path) {
    write(&root.join("a/a1.bin"), 100);
    write(&root.join("a/deep/d1.bin"), 1_000);
    write(&root.join("a/deep/deeper/d2.bin"), 2_000);
    write(&root.join("b/b1.bin"), 300);
    write(&root.join("c/c1.bin"), 50);
    write(&root.join("top.bin"), 7);
}

#[test]
fn changed_folders_are_read_again_in_place() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("root");
    sample(&root);
    let s = scan(&root);
    let deep = s.locate(&root.join("a/deep")).unwrap();
    let kept = s.locate(&root.join("b/b1.bin")).unwrap();
    assert_eq!(s.summary().size, 3_457);

    write(&root.join("a/deep/deeper/d3.bin"), 4_000);
    write(&root.join("a/deep/d1.bin"), 10);
    fs::remove_dir_all(root.join("c")).unwrap();
    write(&root.join("new/inner/n1.bin"), 500);
    fs::rename(root.join("b"), root.join("b2")).unwrap();
    let changed = [
        "a/deep/deeper/d3.bin",
        "a/deep/d1.bin",
        "c",
        "new/inner/n1.bin",
        "new/inner",
        "new",
        "b",
        "b2",
    ];
    let dirs = changed.iter().filter_map(|c| root.join(c).parent().map(Path::to_path_buf)).collect();
    scan_live::apply(&s, false, dirs);

    let fresh = scan(&root);
    assert_eq!(flat(&s.export(0)), flat(&fresh.export(0)));
    let (got, want) = (s.summary(), fresh.summary());
    assert_eq!((got.size, got.files, got.dirs), (want.size, want.files, want.dirs));
    assert_eq!(got.size, 100 + 10 + 2_000 + 4_000 + 300 + 7 + 500);
    assert!(got.freshness.version >= 1);
    // Items that are still there keep their ids.
    assert_eq!(s.locate(&root.join("a/deep")), Some(deep));
    assert_eq!(s.node(deep).unwrap().view.size, 6_010);
    assert_ne!(s.locate(&root.join("b2/b1.bin")), Some(kept));
    assert!(s.locate(&root.join("c")).is_none());
    assert_eq!(s.node(ROOT).unwrap().view.coverage, Coverage::Complete);
}

#[test]
fn a_shallow_refresh_keeps_folder_totals_and_a_deep_one_does_not() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("root");
    sample(&root);
    let s = scan(&root);
    // A change that was not reported is not noticed by a shallow refresh.
    write(&root.join("a/a2.bin"), 900);
    write(&root.join("top2.bin"), 3);
    assert_eq!(s.refresh(&root, false), Refresh::Done);
    assert_eq!(s.summary().size, 3_460);
    assert_eq!(s.refresh(&root, true), Refresh::Done);
    assert_eq!(s.summary().size, 4_360);
    assert_eq!(s.refresh(&root.join("gone"), false), Refresh::Missing);
    s.cancel();
    assert_eq!(s.refresh(&root, true), Refresh::Stopped);
}

/// Gives `to` the creation time of `from`, as a folder made in the same clock
/// tick, or copied with its times, has.
fn same_birth(from: &Path, to: &Path) {
    #[cfg(windows)]
    {
        use std::os::windows::fs::{FileTimesExt, OpenOptionsExt};
        let born = fs::metadata(from).unwrap().created().unwrap();
        let dir = fs::OpenOptions::new()
            .access_mode(0x100) // FILE_WRITE_ATTRIBUTES
            .custom_flags(0x0200_0000) // backup semantics
            .open(to)
            .unwrap();
        dir.set_times(fs::FileTimes::new().set_created(born)).unwrap();
    }
    #[cfg(not(windows))]
    let _ = (from, to);
}

/// A folder that takes the name of another is read in full, even though its
/// contents raise no changes of their own.
#[test]
fn a_folder_moved_in_under_a_known_name_is_read_in_full() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("root");
    write(&root.join("a/old.bin"), 100);
    write(&root.join("a/inner/o.bin"), 10);
    write(&root.join("keep/k.bin"), 1);
    let s = scan(&root);
    let keep = s.locate(&root.join("keep")).unwrap();

    write(&root.join("staged/new.bin"), 5_000);
    write(&root.join("staged/inner/n.bin"), 20);
    same_birth(&root.join("a"), &root.join("staged"));
    fs::rename(root.join("a"), root.join("a_old")).unwrap();
    fs::rename(root.join("staged"), root.join("a")).unwrap();
    scan_live::apply(&s, false, vec![root.clone()]);
    assert_eq!(flat(&s.export(0)), flat(&scan(&root).export(0)));
    assert_eq!(s.node(s.locate(&root.join("a")).unwrap()).unwrap().view.size, 5_020);
    assert_eq!(s.locate(&root.join("keep")), Some(keep));

    // Gone, then replaced by a folder from outside.
    fs::remove_dir_all(root.join("a_old")).unwrap();
    write(&tmp.path().join("outside/x.bin"), 70);
    same_birth(&root.join("a"), &tmp.path().join("outside"));
    fs::rename(tmp.path().join("outside"), root.join("a_old")).unwrap();
    scan_live::apply(&s, false, vec![root.clone()]);
    assert_eq!(flat(&s.export(0)), flat(&scan(&root).export(0)));
    assert_eq!(s.summary().size, 5_020 + 70 + 1);
}

/// Changes may be reported under 8.3 short names.
#[cfg(windows)]
#[test]
fn changes_reported_under_short_names_are_found() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("root");
    write(&root.join("Longfoldername/inner/x.bin"), 10);
    write(&root.join("other/y.bin"), 1);
    let short = root.join("LONGFO~1");
    if !short.join("inner").is_dir() {
        eprintln!("skipped: no 8.3 names on this volume");
        return;
    }
    let s = scan(&root);
    let inner = s.locate(&root.join("Longfoldername/inner")).unwrap();
    assert_eq!(s.locate(&short.join("inner")), Some(inner));
    assert_eq!(s.locate(&short.join("missing")), None);

    write(&root.join("Longfoldername/inner/z.bin"), 500);
    scan_live::apply(&s, false, vec![short.join("inner")]);
    assert_eq!(s.node(inner).unwrap().view.size, 510);
    assert_eq!(s.summary().size, 511);
}

#[test]
fn restored_results_are_updated_and_compared() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("root");
    sample(&root);
    let old = scan(&root).export(1_000);

    write(&root.join("a/deep/big.bin"), 10_000);
    fs::remove_file(root.join("top.bin")).unwrap();
    write(&root.join("added/x.bin"), 40);
    write(&root.join("b/b1.bin"), 100);

    let s = Scan::restore(5, &old).unwrap();
    assert_eq!(s.summary().freshness.cached, Some(1_000));
    let deep = s.locate(&root.join("a/deep")).unwrap();
    assert_eq!(s.refresh(&root, true), Refresh::Done);
    s.mark_current();
    assert_eq!(s.summary().freshness.cached, None);
    assert_eq!(s.locate(&root.join("a/deep")), Some(deep));
    assert_eq!(flat(&s.export(0)), flat(&scan(&root).export(0)));

    s.set_baseline(Some(Baseline::Scan(Arc::new(old))));
    let at_root = s.compare(ROOT).unwrap();
    let rows: Vec<_> = at_root.rows.iter().map(|r| (r.name.as_str(), r.change, r.delta)).collect();
    assert_eq!(
        rows,
        [("a", Change::Grew, 10_000), ("b", Change::Shrank, -200), ("added", Change::Added, 40), ("top.bin", Change::Removed, -7)]
    );
    assert_eq!((at_root.before, at_root.after), (Some(3_457), 3_457 + 10_000 - 200 + 40 - 7));
    assert_eq!(at_root.rows[0].id, s.locate(&root.join("a")));
    let inside = s.compare(deep).unwrap();
    assert_eq!(inside.rows.len(), 1);
    assert_eq!(inside.rows[0].name, "big.bin");
    let added = s.compare(s.locate(&root.join("added")).unwrap()).unwrap();
    assert_eq!((added.before, added.rows[0].change), (None, Change::Added));
}

#[test]
fn snapshots_find_items_by_name() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("root");
    sample(&root);
    let snap = scan(&root).export(0);
    assert!(snap.is_valid());
    let names = [OsString::from("a"), OsString::from("deep")];
    let parts: Vec<_> = names.iter().map(|n| n.as_os_str()).collect();
    assert_eq!(snap.nodes[snap.find(&parts).unwrap()].size, 3_000);
    let mut broken = snap.clone();
    broken.nodes[1].below = 1_000;
    assert!(!broken.is_valid());
}

/// The watcher reports changes anywhere below the root, and does not keep the
/// folders above it from being renamed.
#[cfg(windows)]
#[test]
fn changes_below_a_folder_are_reported() {
    use folderai_core::watch::{TreeChange, TreeWatcher};
    use std::sync::mpsc::channel;
    use std::time::{Duration, Instant};

    let tmp = tempfile::tempdir().unwrap();
    let parent = tmp.path().join("parent");
    let root = parent.join("root");
    sample(&root);
    let (tx, rx) = channel();
    let tx = std::sync::Mutex::new(tx);
    let watcher = TreeWatcher::new(&root, move |c| drop(tx.lock().unwrap().send(c))).expect("fixed drive");
    std::thread::sleep(Duration::from_millis(200));

    let wait_for = |want: &dyn Fn(&TreeChange) -> bool| {
        let end = Instant::now() + Duration::from_secs(10);
        while let Ok(c) = rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
            if want(&c) {
                return true;
            }
        }
        false
    };
    let target = root.join("a/deep/deeper/new.bin");
    write(&target, 5);
    assert!(wait_for(&|c| matches!(c, TreeChange::Paths(p) if p.contains(&target))));
    write(&root.join("top3.bin"), 5);
    // A change right in the folder keeps the handle open.
    assert!(wait_for(&|c| {
        assert_ne!(*c, TreeChange::Overflow);
        matches!(c, TreeChange::Paths(p) if p.contains(&root.join("top3.bin")))
    }));

    // Renaming the folder above waits for the handle to close, then succeeds.
    let moved = tmp.path().join("moved");
    let start = Instant::now();
    fs::rename(&parent, &moved).unwrap();
    assert!(start.elapsed() < Duration::from_secs(5));
    fs::rename(&moved, &parent).unwrap();
    assert!(wait_for(&|c| *c == TreeChange::Overflow));
    let again = root.join("b/again.bin");
    write(&again, 5);
    assert!(wait_for(&|c| matches!(c, TreeChange::Paths(p) if p.contains(&again))));
    drop(watcher);
}

#[test]
fn results_are_compared_with_a_daily_record() {
    use folderai_core::nlsearch::Day;
    use folderai_core::trend::{Folder, Sample};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("root");
    write(&root.join("big/a.bin"), 900);
    write(&root.join("big/inner/b.bin"), 100);
    write(&root.join("small/c.bin"), 30);
    write(&root.join("new/d.bin"), 50);
    write(&root.join("top.bin"), 20);
    let s = scan(&root);

    let folder = |parent: u32, name: &str, size: u64, partial: bool| Folder { parent, name: name.into(), size, files: 1, partial, ended: false };
    // Recorded from the drive above: "root" held 600, "Big" 500 (spelled otherwise then), and "gone" 40.
    let sample = Sample {
        root: tmp.path().to_path_buf(),
        day: Day::parse("2026-12-01").unwrap(),
        saved_ms: 7,
        total: None,
        free: None,
        rules: 0,
        folders: vec![
            folder(0, "", 600, true),
            folder(0, "root", 600, true),
            folder(1, if cfg!(windows) { "Big" } else { "big" }, 500, false),
            folder(1, "gone", 40, false),
        ],
    };
    s.set_baseline(Some(Baseline::Trend(Arc::new(sample))));
    let c = s.compare(ROOT).unwrap();
    assert!(c.coarse && c.partial);
    assert_eq!((c.before, c.after, c.saved_ms), (Some(600), 1_100, 7));
    let rows: Vec<_> = c.rows.iter().map(|r| (r.name.as_str(), r.rest, r.change, r.delta)).collect();
    // big 500 → 1000; gone went; the rest was 60 and is now small + new + top.bin = 100.
    assert_eq!(rows, [("big", false, Change::Grew, 500), ("", true, Change::Grew, 40), ("gone", false, Change::Removed, -40)]
        .map(|(n, r, c, d)| (if cfg!(windows) && n == "big" { "Big" } else { n }, r, c, d)));
    assert_eq!(c.rows[0].id, s.locate(&root.join("big")));

    // Inside a folder the record does not hold, it says which one is nearest.
    let inner = s.compare(s.locate(&root.join("big/inner")).unwrap()).unwrap();
    assert_eq!(inner.before, None);
    assert!(inner.rows.is_empty());
    assert_eq!(inner.recorded.as_deref().map(Path::new), Some(tmp.path().join(if cfg!(windows) { "root/Big" } else { "root/big" }).as_path()));
}
