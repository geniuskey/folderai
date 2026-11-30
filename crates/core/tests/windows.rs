//! Behavior that only real NTFS and the real Recycle Bin can confirm.
#![cfg(windows)]

use folderai_core::listing::{Listing, SizeCell, SortBy};
use folderai_core::ops::{self, Mode, OnConflict};
use folderai_core::scan::{Coverage, Issue, Kind, Scan, ROOT};
use folderai_core::{paths, Code, PathKey};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

fn run(program: &str, args: &[&str]) {
    let out = Command::new(program).args(args).output().unwrap();
    assert!(out.status.success(), "{program} {args:?}: {}", String::from_utf8_lossy(&out.stdout));
}

fn scan(root: &Path) -> Arc<Scan> {
    let s = Scan::create(1, root.to_path_buf()).unwrap();
    s.run(&|_| {});
    s
}

fn key(p: &Path) -> PathKey {
    PathKey(p.to_path_buf())
}

#[test]
fn junction_cycle_is_skipped() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("하위");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("x"), [0; 100]).unwrap();
    let link = dir.join("loop");
    run("cmd", &["/c", "mklink", "/J", link.to_str().unwrap(), tmp.path().to_str().unwrap()]);
    let s = scan(tmp.path());
    let sum = s.summary();
    assert_eq!((sum.size, sum.files, sum.dirs), (100, 1, 1));
    assert!(sum.partial);
    assert_eq!(sum.issues[&Issue::Link], 1);
    let node = s.node(s.locate(&link).unwrap()).unwrap().view;
    assert_eq!((node.kind, node.coverage), (Kind::Link, Coverage::Skipped));

    // A junction cannot smuggle a folder into itself either.
    let plan = ops::plan_paste(&[key(&dir)], &link.join("하위"), Mode::Copy).unwrap();
    assert_eq!(plan.rejected[0].error.code, Code::IntoItself);
    // Copying reports the junction and does not follow it.
    let out = tmp.path().join("out");
    fs::create_dir(&out).unwrap();
    let r = ops::run_paste(ops::plan_paste(&[key(&dir)], &out, Mode::Copy).unwrap(), OnConflict::Skip);
    assert_eq!(r.failures.len(), 1);
    assert_eq!(r.failures[0].error.code, Code::LinkUnsupported);
    assert!(out.join("하위").join("x").exists() && !out.join("하위").join("loop").exists());
}

#[test]
fn recycling_a_junction_leaves_its_target() {
    let tmp = tempfile::tempdir().unwrap();
    let (target, link) = (tmp.path().join("target"), tmp.path().join("link"));
    fs::create_dir(&target).unwrap();
    fs::write(target.join("precious"), "data").unwrap();
    run("cmd", &["/c", "mklink", "/J", link.to_str().unwrap(), target.to_str().unwrap()]);
    let r = ops::run_trash(ops::plan_trash(&[key(&link)]));
    println!("recycling a junction: {r:?}");
    assert_eq!(fs::read_to_string(target.join("precious")).unwrap(), "data");
}

#[test]
fn denied_folder_is_not_shown_as_zero() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("비공개");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("x"), [0; 100]).unwrap();
    fs::write(tmp.path().join("y"), [0; 10]).unwrap();
    let path = dir.to_str().unwrap();
    // S-1-1-0 is Everyone in any display language; RD is "list folder".
    run("icacls", &[path, "/deny", "*S-1-1-0:(RD)"]);
    let s = scan(tmp.path());
    let l = Listing::open(tmp.path(), true, SortBy::Name, false, None).unwrap();
    let row = l.page(0, 1, Some(&s)).remove(0);
    run("icacls", &[path, "/remove:d", "*S-1-1-0"]);
    let sum = s.summary();
    assert_eq!((sum.size, sum.partial), (10, true));
    assert_eq!(sum.issues[&Issue::Denied], 1);
    assert_eq!(row.size, SizeCell::Denied);
}

#[test]
fn long_paths_work_everywhere() {
    let tmp = tempfile::tempdir().unwrap();
    let mut dir: PathBuf = tmp.path().to_path_buf();
    for i in 0..12 {
        dir.push(format!("긴 경로 폴더 이름 {i:02} {}", "가".repeat(30)));
    }
    assert!(dir.as_os_str().len() > 400);
    fs::create_dir_all(paths::io(&dir)).unwrap();
    fs::write(paths::io(&dir.join("끝 🏁.bin")), [0; 1234]).unwrap();

    let s = scan(tmp.path());
    assert_eq!((s.summary().size, s.summary().dirs, s.summary().partial), (1234, 12, false));
    let l = Listing::open(&dir, false, SortBy::Name, false, None).unwrap();
    let row = l.page(0, 10, None).remove(0);
    assert_eq!(row.path.0, dir.join("끝 🏁.bin"));

    ops::create_folder(&dir, "새 폴더").unwrap();
    ops::rename(&row.path.0, "이름 변경.bin").unwrap();
    let moved = dir.join("이름 변경.bin");
    let dest = dir.join("새 폴더");
    for (mode, on) in [(Mode::Copy, OnConflict::Skip), (Mode::Move, OnConflict::Replace)] {
        let r = ops::run_paste(ops::plan_paste(&[key(&moved)], &dest, mode).unwrap(), on);
        assert_eq!((r.done, r.failures.len()), (1, 0), "{r:?}");
    }
    assert!(!paths::io(&moved).exists());
    assert_eq!(fs::metadata(paths::io(&dest.join("이름 변경.bin"))).unwrap().len(), 1234);

    // The Recycle Bin may refuse paths this long, but must not lose data.
    let target = dest.join("이름 변경.bin");
    let r = ops::run_trash(ops::plan_trash(&[key(&target)]));
    println!("recycling a long path: {r:?}");
    assert_eq!(r.done == 1, !paths::io(&target).exists());
    fs::remove_dir_all(paths::io(tmp.path())).unwrap();
}

#[test]
fn trailing_dot_names_survive() {
    let tmp = tempfile::tempdir().unwrap();
    let odd = tmp.path().join("끝점.");
    fs::create_dir(paths::io(&odd)).unwrap();
    fs::write(paths::io(&odd.join("x")), [0; 7]).unwrap();
    assert_eq!(scan(tmp.path()).summary().size, 7);
    let l = Listing::open(tmp.path(), true, SortBy::Name, false, None).unwrap();
    let path = l.page(0, 1, None).remove(0).path;
    assert_eq!(PathKey::decode(&path.encode()).unwrap().0, odd);
    assert_eq!(Listing::open(&path.0, true, SortBy::Name, false, None).unwrap().len(), 1);
    // The shell would resolve this name to a different item: "끝점".
    fs::create_dir(tmp.path().join("끝점")).unwrap();
    let r = ops::run_trash(ops::plan_trash(&[path]));
    println!("recycling a trailing-dot name: {r:?}");
    assert!(tmp.path().join("끝점").exists(), "a similarly named folder was recycled");
    fs::remove_dir_all(paths::io(tmp.path())).unwrap();
}

#[test]
fn hard_links_count_once_per_path() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("a"), [0; 50]).unwrap();
    fs::hard_link(tmp.path().join("a"), tmp.path().join("b")).unwrap();
    assert_eq!(scan(tmp.path()).node(ROOT).unwrap().view.size, 100);
}

#[test]
fn recycled_items_are_in_the_recycle_bin() {
    let tmp = tempfile::tempdir().unwrap();
    let name = format!("휴지통 테스트 {}.txt", std::process::id());
    let file = tmp.path().join(&name);
    fs::write(&file, "recoverable").unwrap();
    let r = ops::run_trash(ops::plan_trash(&[key(&file)]));
    assert_eq!((r.done, r.failures.len()), (1, 0), "{r:?}");
    assert!(!file.exists());
    let script = "[Console]::OutputEncoding=[Text.Encoding]::UTF8;\
        (New-Object -ComObject Shell.Application).NameSpace(10).Items()|%{$_.ExtendedProperty('System.ItemNameDisplay');$_.Name}";
    let out = Command::new("powershell").args(["-NoProfile", "-Command", script]).output().unwrap();
    let listed = String::from_utf8_lossy(&out.stdout);
    let stem = name.trim_end_matches(".txt");
    assert!(listed.contains(stem), "not in the Recycle Bin: {listed}");
}

#[test]
fn file_in_use_is_reported_and_kept() {
    use std::os::windows::fs::OpenOptionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("열린 파일.txt");
    fs::write(&file, "busy").unwrap();
    let held = fs::OpenOptions::new().read(true).share_mode(1).open(&file).unwrap();
    let r = ops::run_trash(ops::plan_trash(&[key(&file)]));
    assert_eq!((r.done, r.failures.len()), (0, 1), "{r:?}");
    assert_eq!(ops::rename(&file, "x.txt").unwrap_err().code, Code::InUse);
    drop(held);
    assert_eq!(fs::read_to_string(&file).unwrap(), "busy");
}

/// CI sets the NoRecycleFiles policy first; see windows.yml.
#[test]
#[ignore = "needs the Recycle Bin disabled"]
fn disabled_recycle_bin_never_deletes() {
    let tmp = tempfile::tempdir().unwrap();
    let (file, dir) = (tmp.path().join("보존.txt"), tmp.path().join("폴더"));
    fs::write(&file, "keep me").unwrap();
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("inner"), "keep me too").unwrap();
    let r = ops::run_trash(ops::plan_trash(&[key(&file), key(&dir)]));
    println!("{r:?}");
    assert_eq!(r.done, 0);
    assert!(r.failures.iter().all(|f| f.error.code == Code::RecycleUnavailable));
    assert_eq!(fs::read_to_string(&file).unwrap(), "keep me");
    assert_eq!(fs::read_to_string(dir.join("inner")).unwrap(), "keep me too");
}

/// CI mounts a second volume and passes its path.
#[test]
#[ignore = "needs FOLDERAI_OTHER_VOLUME"]
fn move_across_volumes_recycles_the_source() {
    let other = PathBuf::from(std::env::var_os("FOLDERAI_OTHER_VOLUME").unwrap());
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("옮길 폴더");
    fs::create_dir(&src).unwrap();
    fs::write(src.join("x"), "payload").unwrap();
    let plan = ops::plan_paste(&[key(&src)], &other, Mode::Move).unwrap();
    assert!(plan.recycles_sources, "the user must be told first");
    let r = ops::run_paste(plan, OnConflict::Skip);
    assert_eq!((r.done, r.failures.len()), (1, 0), "{r:?}");
    assert_eq!(fs::read_to_string(other.join("옮길 폴더").join("x")).unwrap(), "payload");
    assert!(!src.exists());
}
