//! Change notifications, and that they keep nobody from moving folders.
#![cfg(windows)]

use folderai_core::watch::Watcher;
use folderai_core::{ops, paths};
use std::ffi::OsString;
use std::fs;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

const LONG: Duration = Duration::from_secs(20);
/// Well above the time a report takes.
const QUIET: Duration = Duration::from_millis(2500);

type Reports = Receiver<Vec<PathBuf>>;
type Step<'a> = &'a dyn Fn();

fn watcher() -> (Watcher, Reports) {
    let (tx, rx) = channel();
    (Watcher::new(move |paths| drop(tx.send(paths))), rx)
}

fn settle(reports: &Reports) {
    while reports.recv_timeout(QUIET).is_ok() {}
}

fn expect(reports: &Reports, dir: &Path, what: &str) {
    let end = Instant::now() + LONG;
    while let Ok(paths) = reports.recv_timeout(end.saturating_duration_since(Instant::now())) {
        if paths.iter().any(|p| p.as_os_str() == dir.as_os_str()) {
            return;
        }
    }
    panic!("not reported: {what}");
}

fn cmd(line: &str, dir: &Path) {
    let out = Command::new("cmd").args(["/c", line]).current_dir(dir).output().unwrap();
    let ok = out.status.success() && out.stderr.is_empty();
    assert!(ok, "{line}: {}", String::from_utf8_lossy(&out.stderr));
}

#[test]
fn changes_by_any_program_are_reported() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("보는 폴더");
    fs::create_dir(&dir).unwrap();
    let (watcher, reports) = watcher();
    watcher.set(vec![dir.clone()]);
    settle(&reports);
    let (a, b) = (dir.join("a"), dir.join("b"));
    let steps: [(&str, Step); 8] = [
        ("create", &|| fs::write(&a, "x").unwrap()),
        ("write", &|| fs::write(&a, "longer").unwrap()),
        ("rename", &|| fs::rename(&a, &b).unwrap()),
        ("delete", &|| fs::remove_file(&b).unwrap()),
        ("create elsewhere", &|| cmd("echo x>a", &dir)),
        ("write elsewhere", &|| cmd("echo longer>>a", &dir)),
        ("rename elsewhere", &|| cmd("ren a b", &dir)),
        ("delete elsewhere", &|| cmd("del b", &dir)),
    ];
    for (what, change) in steps {
        change();
        expect(&reports, &dir, what);
        settle(&reports);
    }
    fs::write(&a, "x").unwrap();
    settle(&reports);
    // Listing the folder in response must not cause another report.
    for entry in fs::read_dir(&dir).unwrap() {
        entry.unwrap().metadata().unwrap();
    }
    assert!(reports.recv_timeout(QUIET).is_err());
}

#[test]
fn bursts_are_thinned_out_but_not_held_back() {
    let dir = tempfile::tempdir().unwrap();
    let (watcher, reports) = watcher();
    watcher.set(vec![dir.path().into()]);
    settle(&reports);
    let start = Instant::now();
    let mut during = 0;
    while start.elapsed() < Duration::from_secs(2) || (during < 2 && start.elapsed() < LONG) {
        fs::write(dir.path().join("busy"), "x").unwrap();
        during += reports.try_iter().count();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(during >= 2, "{during}");
    assert!(during as u128 <= start.elapsed().as_millis() / 250, "{during} in {:?}", start.elapsed());
    settle(&reports);

    let (one, two) = (dir.path().join("1"), dir.path().join("2"));
    fs::write(&one, "").unwrap();
    std::thread::sleep(Duration::from_millis(50));
    fs::write(&two, "").unwrap();
    let mut seen = false;
    while reports.recv_timeout(QUIET).is_ok() {
        seen = two.exists();
    }
    assert!(seen);
}

#[test]
fn only_the_current_folders_are_reported() {
    let tmp = tempfile::tempdir().unwrap();
    // Neither valid Unicode nor a name that Win32 would leave alone.
    let odd = tmp.path().join(OsString::from_wide(&[0x41, 0xd800, 0x2e]));
    let odd_io = paths::io(&odd);
    let (plain, missing) = (tmp.path().join("plain"), tmp.path().join("missing"));
    fs::create_dir(&odd_io).unwrap();
    fs::create_dir(&plain).unwrap();
    let (watcher, reports) = watcher();
    let start = Instant::now();
    watcher.set(vec![odd.clone(), plain.clone(), missing.clone(), r"\\folderai.invalid\share".into()]);
    assert!(start.elapsed() < Duration::from_secs(1));
    assert!(reports.recv_timeout(QUIET).is_err());
    fs::write(odd_io.join("x"), "").unwrap();
    expect(&reports, &odd, "a change in an oddly named folder");
    fs::create_dir(&missing).unwrap();
    expect(&reports, &missing, "a folder that appears");

    watcher.set(vec![odd.clone()]);
    settle(&reports);
    fs::write(plain.join("x"), "").unwrap();
    assert!(reports.recv_timeout(QUIET).is_err());
    fs::write(odd_io.join("y"), "").unwrap();
    expect(&reports, &odd, "a change in the folder that was kept");

    watcher.set(vec![plain.clone()]);
    settle(&reports);
    fs::write(odd_io.join("z"), "").unwrap();
    assert!(reports.recv_timeout(QUIET).is_err());
    fs::write(plain.join("y"), "").unwrap();
    expect(&reports, &plain, "a change in a folder watched again");
    drop(watcher);
    fs::remove_dir_all(odd_io).unwrap();
}

#[test]
fn watched_folders_and_their_parents_can_be_moved_and_deleted() {
    let tmp = tempfile::tempdir().unwrap();
    let (top, moved) = (tmp.path().join("top"), tmp.path().join("moved"));
    let dir = top.join("middle").join("watched");
    fs::create_dir_all(&dir).unwrap();
    // A busy listener and a second watcher must not get in the way either.
    let (tx, reports) = channel();
    let slow = Watcher::new(move |paths| {
        let _ = tx.send(paths);
        std::thread::sleep(Duration::from_millis(500));
    });
    let (other, _other_reports) = watcher();
    slow.set(vec![dir.clone()]);
    other.set(vec![dir.clone(), top.clone()]);
    settle(&reports);

    let renames: [(&str, Step, Step); 3] = [
        ("std", &|| fs::rename(&top, &moved).unwrap(), &|| fs::rename(&moved, &top).unwrap()),
        ("cmd", &|| cmd("ren top moved", tmp.path()), &|| cmd("ren moved top", tmp.path())),
        ("app", &|| drop(ops::rename(&top, "moved").unwrap()), &|| drop(ops::rename(&moved, "top").unwrap())),
    ];
    for (by, there, back) in renames {
        there();
        expect(&reports, &dir, &format!("parent renamed by {by}"));
        settle(&reports);
        back();
        expect(&reports, &dir, &format!("parent renamed back by {by}"));
        settle(&reports);
    }

    fs::rename(&dir, dir.with_file_name("gone")).unwrap();
    expect(&reports, &dir, "renamed");
    settle(&reports);
    fs::create_dir(&dir).unwrap();
    expect(&reports, &dir, "created again");
    settle(&reports);
    fs::remove_dir(&dir).unwrap();
    assert!(!dir.exists());
    expect(&reports, &dir, "deleted");
    settle(&reports);
    fs::create_dir(&dir).unwrap();
    expect(&reports, &dir, "created once more");
    settle(&reports);
    cmd("rd /s /q top", tmp.path());
    assert!(!top.exists());
    expect(&reports, &dir, "parent deleted");
}

#[test]
fn dropping_returns_at_once_and_ends_all_threads() {
    let dir = tempfile::tempdir().unwrap();
    for wait in [0, 1, 500] {
        let (watcher, reports) = watcher();
        watcher.set(vec![dir.path().into(), r"C:\".into(), dir.path().join("missing")]);
        std::thread::sleep(Duration::from_millis(wait));
        let start = Instant::now();
        drop(watcher);
        assert!(start.elapsed() < Duration::from_secs(5));
        let end = Instant::now() + LONG;
        let last = loop {
            if let Err(e) = reports.recv_timeout(end.saturating_duration_since(Instant::now())) {
                break e;
            }
        };
        // The callback is freed once no thread can call it.
        assert_eq!(last, RecvTimeoutError::Disconnected);
    }
}
