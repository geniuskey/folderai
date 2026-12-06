use folderai_core::scan::{Chart, Coverage, Issue, Kind, Presence, Scan, Status, MAX_PAGE, ROOT};
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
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

/// Every folder must equal the sum of its children, at any time.
fn assert_sums(s: &Scan) {
    let mut stack = vec![ROOT];
    while let Some(id) = stack.pop() {
        let (mut size, mut files, mut offset) = (0, 0, 0);
        loop {
            let page = s.children(id, offset, MAX_PAGE).unwrap();
            for row in &page.rows {
                size += row.size;
                files += row.files;
                if row.kind == Kind::Dir {
                    stack.push(row.id);
                }
            }
            offset += page.rows.len();
            if page.rows.is_empty() || offset >= page.total {
                break;
            }
        }
        let node = s.node(id).unwrap().view;
        assert_eq!((node.size, node.files), (size, files), "{}", node.name);
    }
}

/// Slices must mirror the tree: same sizes, nested inside their parent.
fn assert_chart(s: &Scan, c: &Chart) {
    let total = c.focus.size as f64;
    for a in &c.arcs {
        assert!((a.end - a.start - a.size as f64 / total).abs() < 1e-9);
        match a.id {
            Some(id) => assert_eq!(s.node(id).unwrap().view.size, a.size),
            None => {
                let rest = s.children(a.parent, a.offset, MAX_PAGE).unwrap();
                assert_eq!(rest.rows.iter().map(|r| r.size).sum::<u64>(), a.size);
                assert_eq!(rest.rows.len(), a.count);
            }
        }
        if a.depth > 1 {
            let p = c.arcs.iter().find(|p| p.id == Some(a.parent)).unwrap();
            assert_eq!(p.depth + 1, a.depth);
            assert!(a.start >= p.start - 1e-9 && a.end <= p.end + 1e-9);
        }
    }
    let ring1: u64 = c.arcs.iter().filter(|a| a.depth == 1).map(|a| a.size).sum();
    assert_eq!(ring1, c.focus.size);
}

#[test]
fn known_sizes_match_in_tree_and_chart() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("합성 폴더 🧪");
    write(&root.join("문서/보고서 📄.txt"), 3000);
    write(&root.join("문서/깊은 폴더/a b.bin"), 5000);
    write(&root.join("사진/1.jpg"), 2000);
    write(&root.join("zero.txt"), 0);
    fs::create_dir(root.join("빈 폴더")).unwrap();
    for i in 0..30 {
        write(&root.join(format!("작은/{i}.txt")), 1);
    }
    let s = scan(&root);
    let sum = s.summary();
    assert_eq!((sum.status, sum.size, sum.files, sum.dirs), (Status::Done, 10_030, 34, 5));
    assert!(!sum.partial && sum.issues.is_empty());
    // All of it is on this device, and that is known.
    assert_eq!(sum.cloud, Some(0));
    assert_sums(&s);

    let rows = s.children(ROOT, 0, 10).unwrap().rows;
    let got: Vec<_> = rows.iter().map(|r| (r.name.as_str(), r.size)).collect();
    assert_eq!(got[..3], [("문서", 8000), ("사진", 2000), ("작은", 30)]);
    assert!((rows[0].share - 8000.0 / 10_030.0).abs() < 1e-12);
    let empty = rows.iter().find(|r| r.name == "빈 폴더").unwrap();
    assert_eq!((empty.size, empty.coverage, empty.children), (0, Coverage::Complete, 0));
    let zero = rows.iter().find(|r| r.name == "zero.txt").unwrap();
    assert_eq!((zero.size, zero.files, zero.kind), (0, 1, Kind::File));

    let chart = s.chart(ROOT, 5, 0.005).unwrap();
    assert!(chart.arcs.iter().any(|a| a.id.is_none()), "small items are combined");
    assert_chart(&s, &chart);

    // Entering a subfolder reuses the same result.
    let deep = root.join("문서").join("깊은 폴더").join("a b.bin");
    let id = s.locate(&deep).unwrap();
    let node = s.node(id).unwrap();
    assert_eq!((node.path.0.as_path(), node.ancestors.len()), (deep.as_path(), 3));
    assert_eq!(node.ranks, [0, 0, 0]);
    assert_chart(&s, &s.chart(s.locate(&root.join("문서")).unwrap(), 5, 0.005).unwrap());
    assert!(s.locate(tmp.path()).is_none() && s.locate(&root.join("없음")).is_none());
}

#[test]
fn empty_root_has_an_empty_chart() {
    let tmp = tempfile::tempdir().unwrap();
    let s = scan(tmp.path());
    assert!(s.chart(ROOT, 5, 0.005).unwrap().arcs.is_empty());
    assert_eq!(s.summary().size, 0);
    assert!(s.children(99, 0, 1).is_err());
    assert!(Scan::create(2, tmp.path().join("missing")).is_err());
}

#[test]
fn folder_deleted_mid_scan_is_recorded_as_partial() {
    let tmp = tempfile::tempdir().unwrap();
    write(&tmp.path().join("keep/a"), 100);
    write(&tmp.path().join("gone/b"), 900);
    let s = Scan::create(1, tmp.path().to_path_buf()).unwrap();
    s.run(&|p| {
        if p.ends_with("gone") {
            fs::remove_dir_all(p).unwrap();
        }
    });
    let sum = s.summary();
    assert_eq!((sum.status, sum.size, sum.partial), (Status::Done, 100, true));
    assert_eq!(sum.issues[&Issue::Vanished], 1);
    assert_sums(&s);
    let gone = s.locate(&tmp.path().join("gone")).unwrap();
    assert_eq!(s.presence(gone).unwrap(), Presence::Missing);
}

#[test]
fn cancelled_scan_is_frozen_and_consistent() {
    let tmp = tempfile::tempdir().unwrap();
    for i in 0..50 {
        write(&tmp.path().join(format!("d{i}/f")), 10);
    }
    let s = Scan::create(1, tmp.path().to_path_buf()).unwrap();
    let seen = AtomicBool::new(false);
    s.run(&|p| {
        if p != tmp.path() && !seen.swap(true, Ordering::SeqCst) {
            s.cancel();
        }
    });
    let sum = s.summary();
    assert_eq!(sum.status, Status::Cancelled);
    assert!(sum.partial && sum.size < 500, "{}", sum.size);
    assert_eq!(s.node(ROOT).unwrap().view.coverage, Coverage::Partial);
    assert_sums(&s);
}

#[test]
fn totals_stay_consistent_while_running() {
    let tmp = tempfile::tempdir().unwrap();
    for i in 0..40 {
        for j in 0..5 {
            write(&tmp.path().join(format!("d{i}/e{j}/f")), i * j);
        }
    }
    let s = Scan::create(1, tmp.path().to_path_buf()).unwrap();
    let checks = std::sync::atomic::AtomicUsize::new(0);
    s.run(&|_| {
        // Lock-free between calls, so compare a single atomic snapshot.
        let chart = s.chart(ROOT, 1, 0.005).unwrap();
        let ring: u64 = chart.arcs.iter().map(|a| a.size).sum();
        assert_eq!(ring, chart.focus.size);
        checks.fetch_add(1, Ordering::SeqCst);
    });
    assert_eq!(checks.load(Ordering::SeqCst), 241);
    assert_sums(&s);
}

#[test]
fn changes_mark_overlapping_scans_stale() {
    let tmp = tempfile::tempdir().unwrap();
    write(&tmp.path().join("a/x"), 1);
    write(&tmp.path().join("b/x"), 1);
    let real = |p: &str| fs::canonicalize(tmp.path().join(p)).unwrap();
    let a = scan(&tmp.path().join("a"));
    a.invalidate(&[real("b")]);
    assert!(!a.summary().stale);
    a.invalidate(&[real("a")]);
    assert!(a.summary().stale);
}

#[test]
fn presence_notices_edits_and_moves() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("f.bin");
    write(&file, 10);
    let s = scan(tmp.path());
    let id = s.locate(&file).unwrap();
    assert_eq!(s.presence(id).unwrap(), Presence::Present);
    write(&file, 11);
    assert_eq!(s.presence(id).unwrap(), Presence::Changed);
    fs::rename(&file, tmp.path().join("moved")).unwrap();
    assert_eq!(s.presence(id).unwrap(), Presence::Missing);
}

#[test]
fn combined_size_counts_nested_items_once() {
    let tmp = tempfile::tempdir().unwrap();
    write(&tmp.path().join("a/x"), 70);
    write(&tmp.path().join("y"), 5);
    let s = scan(tmp.path());
    let id = |p: &str| s.locate(&tmp.path().join(p)).unwrap();
    assert_eq!(s.combined_size(&[id("a"), id("a/x"), id("y"), 9999]), 75);
}

#[cfg(unix)]
#[test]
fn links_are_skipped_and_recorded() {
    let tmp = tempfile::tempdir().unwrap();
    write(&tmp.path().join("a/x"), 10);
    std::os::unix::fs::symlink(tmp.path(), tmp.path().join("a/loop")).unwrap();
    let s = scan(tmp.path());
    let sum = s.summary();
    assert_eq!((sum.size, sum.partial, sum.issues[&Issue::Link]), (10, true, 1));
}
