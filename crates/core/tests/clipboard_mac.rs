//! The clipboard, as Finder and other programs see it.
#![cfg(target_os = "macos")]

use folderai_core::ops::Mode;
use folderai_core::{transfer, PathKey};
use std::fs;
use std::process::Command;

fn osascript(script: &str) -> String {
    let out = Command::new("osascript").args(["-e", script]).output().unwrap();
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

fn tmp_dir(file: &std::path::Path) -> &str {
    file.parent().unwrap().to_str().unwrap()
}

#[test]
#[ignore = "replaces what is on the clipboard"]
fn the_clipboard_is_shared_with_finder() {
    let tmp = tempfile::tempdir().unwrap();
    let file = fs::canonicalize(tmp.path()).unwrap().join("문서 📄.txt");
    fs::write(&file, "x").unwrap();
    let files = [PathKey(file.clone())];
    for mode in [Mode::Copy, Mode::Move] {
        transfer::write_clipboard(0, &files, mode).unwrap();
        // AppleScript decomposes Hangul, so this only checks that it is the same file.
        let seen = osascript("POSIX path of (the clipboard as «class furl»)");
        assert!(fs::metadata(&seen).is_ok() && seen.starts_with(tmp_dir(&file)), "{seen}");
        let clip = transfer::read_clipboard().unwrap().unwrap();
        assert_eq!((clip.mode, clip.paths), (mode, files.to_vec()));
    }
    transfer::clear_clipboard(0, &[PathKey(tmp.path().into())]).unwrap();
    assert!(transfer::read_clipboard().unwrap().is_some(), "other files were cleared");
    transfer::clear_clipboard(0, &files).unwrap();
    assert!(transfer::read_clipboard().unwrap().is_none());

    // Files another program copied are only ever copied.
    transfer::write_clipboard(0, &files, Mode::Move).unwrap();
    osascript(&format!("set the clipboard to (POSIX file \"{}\")", file.display()));
    let clip = transfer::read_clipboard().unwrap().unwrap();
    assert_eq!((clip.mode, clip.paths), (Mode::Copy, files.to_vec()));
    osascript("set the clipboard to \"text\"");
    assert!(transfer::read_clipboard().unwrap().is_none());
}
