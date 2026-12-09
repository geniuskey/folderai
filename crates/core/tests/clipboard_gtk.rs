//! The clipboard, as GNOME's Files and other programs see it.
#![cfg(all(unix, not(target_os = "macos")))]

use folderai_core::ops::Mode;
use folderai_core::{transfer, PathKey};
use std::fs;
use std::io::Write;
use std::process::{Command, Stdio};

fn xclip(target: &str) -> String {
    let out = Command::new("xclip").args(["-selection", "clipboard", "-o", "-t", target]).output().unwrap();
    String::from_utf8(out.stdout).unwrap()
}

fn xclip_set(target: &str, text: &str) {
    let mut set = Command::new("xclip").args(["-selection", "clipboard", "-i", "-t", target]).stdin(Stdio::piped()).spawn().unwrap();
    set.stdin.take().unwrap().write_all(text.as_bytes()).unwrap();
    set.wait().unwrap();
}

/// The clipboard is GTK's, so its loop runs here while another thread asks.
#[test]
#[ignore = "needs a display, and replaces what is on the clipboard"]
fn the_clipboard_is_shared_with_files() {
    gtk::init().unwrap();
    let main = gtk::glib::MainLoop::new(None, false);
    let asks = std::thread::spawn({
        let main = main.clone();
        move || {
            let result = std::panic::catch_unwind(asks);
            main.quit();
            result
        }
    });
    main.run();
    if let Err(panic) = asks.join().unwrap() {
        std::panic::resume_unwind(panic);
    }
}

fn asks() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("문서 📄.txt");
    fs::write(&file, "x").unwrap();
    let uri = url::Url::from_file_path(&file).unwrap().to_string();
    let files = [PathKey(file.clone())];
    for (mode, verb) in [(Mode::Copy, "copy"), (Mode::Move, "cut")] {
        transfer::write_clipboard(0, &files, mode).unwrap();
        assert_eq!(xclip("x-special/gnome-copied-files"), format!("{verb}\n{uri}"));
        assert_eq!(xclip("text/uri-list").trim(), uri);
        assert_eq!(xclip("UTF8_STRING"), file.to_str().unwrap());
        let clip = transfer::read_clipboard().unwrap().unwrap();
        assert_eq!((clip.mode, clip.paths), (mode, files.to_vec()));
    }
    assert_eq!(xclip("application/x-kde-cutselection"), "1");
    transfer::clear_clipboard(0, &[PathKey(tmp.path().into())]).unwrap();
    assert!(transfer::read_clipboard().unwrap().is_some(), "other files were cleared");
    transfer::clear_clipboard(0, &files).unwrap();
    assert!(transfer::read_clipboard().unwrap().is_none());

    // What other programs put there.
    xclip_set("x-special/gnome-copied-files", &format!("cut\n{uri}\n"));
    let clip = transfer::read_clipboard().unwrap().unwrap();
    assert_eq!((clip.mode, clip.paths), (Mode::Move, files.to_vec()));
    xclip_set("text/uri-list", &format!("{uri}\r\n"));
    let clip = transfer::read_clipboard().unwrap().unwrap();
    assert_eq!((clip.mode, clip.paths), (Mode::Copy, files.to_vec()));
    xclip_set("UTF8_STRING", "text");
    assert!(transfer::read_clipboard().unwrap().is_none());
}
