//! Behavior that only real NTFS and the real Recycle Bin can confirm.
#![cfg(windows)]

use folderai_core::history::{self, History};
use folderai_core::icon::{self, Icon};
use folderai_core::listing::{Listing, Mark, Shown, SizeCell, SortBy};
use folderai_core::ops::{self, Mode, OnConflict};
use folderai_core::progress::Progress;
use folderai_core::scan::{Coverage, Issue, Kind, Scan, ROOT};
use folderai_core::search::{Options, Search, SearchSummary};
use folderai_core::{paths, platform, Code, PathKey};
use std::fs;
use std::os::windows::fs::{FileTimesExt, MetadataExt, OpenOptionsExt};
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

const PLAIN: Shown = Shown { hidden: false, system: false };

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
    let r = ops::run_paste(ops::plan_paste(&[key(&dir)], &out, Mode::Copy).unwrap(), OnConflict::Skip, &Progress::default());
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
    let r = ops::run_trash(ops::plan_trash(&[key(&link)]), &Progress::default());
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
    let l = Listing::open(tmp.path(), Shown::ALL, SortBy::Name, false, None).unwrap();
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
    let l = Listing::open(&dir, PLAIN, SortBy::Name, false, None).unwrap();
    let row = l.page(0, 10, None).remove(0);
    assert_eq!(row.path.0, dir.join("끝 🏁.bin"));

    ops::create_folder(&dir, "새 폴더").unwrap();
    ops::rename(&row.path.0, "이름 변경.bin").unwrap();
    let moved = dir.join("이름 변경.bin");
    let dest = dir.join("새 폴더");
    for (mode, on) in [(Mode::Copy, OnConflict::Skip), (Mode::Move, OnConflict::Replace)] {
        let r = ops::run_paste(ops::plan_paste(&[key(&moved)], &dest, mode).unwrap(), on, &Progress::default());
        assert_eq!((r.done, r.failures.len()), (1, 0), "{r:?}");
    }
    assert!(!paths::io(&moved).exists());
    assert_eq!(fs::metadata(paths::io(&dest.join("이름 변경.bin"))).unwrap().len(), 1234);

    // The Recycle Bin may refuse paths this long, but must not lose data.
    let target = dest.join("이름 변경.bin");
    let r = ops::run_trash(ops::plan_trash(&[key(&target)]), &Progress::default());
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
    let l = Listing::open(tmp.path(), Shown::ALL, SortBy::Name, false, None).unwrap();
    let path = l.page(0, 1, None).remove(0).path;
    assert_eq!(PathKey::decode(&path.encode()).unwrap().0, odd);
    assert_eq!(Listing::open(&path.0, Shown::ALL, SortBy::Name, false, None).unwrap().len(), 1);
    // The shell would resolve this name to a different item: "끝점".
    fs::create_dir(tmp.path().join("끝점")).unwrap();
    let r = ops::run_trash(ops::plan_trash(&[path]), &Progress::default());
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
    let r = ops::run_trash(ops::plan_trash(&[key(&file)]), &Progress::default());
    assert_eq!((r.done, r.failures.len()), (1, 0), "{r:?}");
    assert!(!file.exists());
    let script = "[Console]::OutputEncoding=[Text.Encoding]::UTF8;\
        (New-Object -ComObject Shell.Application).NameSpace(10).Items()|%{$_.ExtendedProperty('System.ItemNameDisplay');$_.Name}";
    let out = Command::new("powershell").args(["-NoProfile", "-Command", script]).output().unwrap();
    let listed = String::from_utf8_lossy(&out.stdout);
    let stem = name.trim_end_matches(".txt");
    assert!(listed.contains(stem), "not in the Recycle Bin: {listed}");
}

/// The `$I…` files of recycled items that were somewhere inside `tmp`. Also
/// checks that the Recycle Bin lists exactly those items.
fn in_bin(tmp: &Path) -> Vec<PathBuf> {
    let name = tmp.file_name().unwrap().to_str().unwrap();
    let wide: Vec<u8> = format!("\\{name}\\").encode_utf16().flat_map(u16::to_le_bytes).collect();
    let bin = tmp.ancestors().last().unwrap().join("$Recycle.Bin");
    let mut records = vec![];
    // Other users' folders cannot be read.
    for user in fs::read_dir(bin).unwrap().filter_map(|user| fs::read_dir(user.unwrap().path()).ok()) {
        for path in user.map(|e| e.unwrap().path()) {
            let ours = || fs::read(&path).is_ok_and(|data| data.windows(wide.len()).any(|w| w == wide));
            if path.file_name().unwrap().to_string_lossy().starts_with("$I") && ours() {
                records.push(path);
            }
        }
    }
    let script = "(New-Object -ComObject Shell.Application).NameSpace(10).Items()|\
        %{[Uri]::EscapeDataString($_.Path+'|'+$_.ExtendedProperty('System.Recycle.DeletedFrom')+'\\')}";
    let out = Command::new("powershell").args(["-NoProfile", "-Command", script]).output().unwrap();
    let out = String::from_utf8(out.stdout).unwrap();
    let mut listed: Vec<&str> = out.lines().filter(|l| l.contains(&format!("%5C{name}%5C"))).collect();
    for record in &records {
        let content = content_of(record).file_name().unwrap().to_str().unwrap().replace('$', "%24");
        let len = listed.len();
        listed.retain(|l| !l.contains(&format!("%5C{content}%7C")));
        assert_eq!(listed.len() + 1, len, "{record:?} must be listed once: {listed:?}");
    }
    assert!(listed.is_empty(), "ghosts in the Recycle Bin: {listed:?}");
    records
}

fn content_of(record: &Path) -> PathBuf {
    record.with_file_name(record.file_name().unwrap().to_str().unwrap().replacen("$I", "$R", 1))
}

/// Attributes, and times of creation and last change.
fn state(path: &Path) -> (u32, u64, u64) {
    let m = fs::symlink_metadata(paths::io(path)).unwrap();
    (m.file_attributes(), m.creation_time(), m.last_write_time())
}

/// Gives the item itself, not what it links to, recognizable times.
fn age(path: &Path, days: u64) {
    let time = |days| std::time::UNIX_EPOCH + std::time::Duration::from_secs(days * 86400);
    let item = fs::OpenOptions::new()
        .access_mode(0x100) // FILE_WRITE_ATTRIBUTES
        .custom_flags(0x0220_0000) // backup semantics, open reparse point
        .open(paths::io(path))
        .unwrap();
    item.set_times(fs::FileTimes::new().set_created(time(days)).set_modified(time(days + 1))).unwrap();
}

#[test]
fn restoring_brings_everything_back() {
    let tmp = tempfile::tempdir().unwrap();
    let at = |name: &str| tmp.path().join(name);
    let target = at("target");
    fs::create_dir(&target).unwrap();
    fs::write(target.join("precious"), "data").unwrap();

    let long = format!("{}.txt", "긴".repeat(120));
    let files = ["한글 🏁👨‍👩‍👧.txt", "no extension", ".dot", "a.b.c", "$R.txt", &long];
    for name in files {
        fs::write(at(name), name).unwrap();
    }
    fs::write(at("a.b.c:stream"), "alternate").unwrap();
    for (i, name) in files.iter().enumerate() {
        age(&at(name), 1000 + i as u64);
    }
    // Moving a file would set its archive attribute.
    run("attrib", &["-a", at("a.b.c").to_str().unwrap()]);
    run("attrib", &["-a", "+r", "+h", "+s", at(".dot").to_str().unwrap()]);

    let (dir, link) = (at("폴더 📁.d"), at("링크"));
    let (sub, inner, inner_link) = (dir.join("하위"), dir.join("하위").join("x"), dir.join("링크"));
    fs::create_dir_all(&sub).unwrap();
    fs::create_dir(at("빈 폴더")).unwrap();
    fs::write(&inner, "inner").unwrap();
    for link in [&link, &inner_link] {
        run("cmd", &["/c", "mklink", "/J", link.to_str().unwrap(), target.to_str().unwrap()]);
    }
    for (i, path) in [&link, &inner_link, &inner, &sub, &dir, &target].into_iter().enumerate() {
        age(path, 2000 + i as u64);
    }
    run("attrib", &["+r", dir.to_str().unwrap()]);
    let others = || [&inner_link, &inner, &sub, &target].map(|path| state(path));
    let others_before = others();
    let targets = || [&link, &inner_link].map(|link| fs::read_link(link).unwrap());
    let targets_before = targets();

    for name in files.iter().copied().chain(["빈 폴더", "폴더 📁.d", "링크"]) {
        let path = at(name);
        let before = state(&path);
        let item = platform::recycle(&path).unwrap();
        assert!(fs::symlink_metadata(&path).is_err());
        assert_eq!(in_bin(tmp.path()).len(), 1, "{name}");
        platform::restore(&item, &path).unwrap();
        assert_eq!(state(&path), before, "{name}");
        assert!(in_bin(tmp.path()).is_empty(), "{name}");
        assert_eq!(platform::restore(&item, &at("again")).unwrap_err().code, Code::NotFound);
    }
    assert_eq!(others(), others_before);
    for name in files {
        assert_eq!(fs::read_to_string(at(name)).unwrap(), name);
    }
    assert_eq!(fs::read_to_string(at("a.b.c:stream")).unwrap(), "alternate");
    assert_eq!(fs::read_to_string(&inner).unwrap(), "inner");
    assert_eq!(targets(), targets_before);
    assert_eq!(fs::read_to_string(target.join("precious")).unwrap(), "data");
    for name in [".dot", "폴더 📁.d"] {
        run("attrib", &["-r", "-h", "-s", at(name).to_str().unwrap()]);
    }
}

#[test]
fn restoring_brings_permissions_back() {
    let tmp = tempfile::tempdir().unwrap();
    let at = |name: &str| tmp.path().join(name);
    let icacls = |path: &Path, args: &[&str]| run("icacls", &[&[path.to_str().unwrap()], args].concat());
    // S-1-5-32-546 is Guests, S-1-5-32-545 Users and S-1-3-4 the owner.
    icacls(tmp.path(), &["/grant", "*S-1-5-32-546:(OI)(CI)(RX)"]);
    for dir in ["dir", "target"] {
        fs::create_dir_all(at(dir).join("sub")).unwrap();
        fs::write(at(dir).join("sub").join("x"), "x").unwrap();
    }
    for name in ["inherited", "own", "protected"] {
        fs::write(at(name), name).unwrap();
    }
    icacls(&at("own"), &["/grant", "*S-1-5-32-545:(R)"]);
    icacls(&at("protected"), &["/inheritance:r", "/grant", "*S-1-3-4:(F)"]);
    icacls(&at("dir").join("sub"), &["/grant", "*S-1-5-32-545:(OI)(CI)(R)"]);
    icacls(&at("target"), &["/inheritance:d", "/grant", "*S-1-5-32-545:(OI)(CI)(R)"]);
    for link in ["link", r"dir\link"] {
        run("cmd", &["/c", "mklink", "/J", at(link).to_str().unwrap(), at("target").to_str().unwrap()]);
    }
    let permissions = || {
        let list = |name, about_link: &[&str]| {
            let out = Command::new("icacls").arg(at(name)).args(about_link).output().unwrap();
            assert!(out.status.success());
            // Without the summary, which icacls sometimes gives in English.
            String::from_utf8_lossy(&out.stdout).split("\n\n").next().unwrap().to_owned()
        };
        let items = ["inherited", "own", "protected", "dir", r"dir\sub", r"dir\sub\x"].map(|name| list(name, &[]));
        let links = ["link", r"dir\link"].map(|name| list(name, &["/L"]));
        (items, links, ["target", r"target\sub", r"target\sub\x"].map(|name| list(name, &[])))
    };
    let before = permissions();
    for name in ["inherited", "own", "protected", "dir", "link"] {
        let item = platform::recycle(&at(name)).unwrap();
        platform::restore(&item, &at(name)).unwrap();
        assert_eq!(permissions(), before, "{name}");
    }
    assert!(in_bin(tmp.path()).is_empty());
}

#[test]
fn items_with_the_same_path_are_told_apart() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("같은 이름.txt");
    let recycle = |text, days| {
        fs::write(&path, text).unwrap();
        age(&path, days);
        let before = state(&path);
        (platform::recycle(&path).unwrap(), text, before)
    };
    let all = [recycle("same size 1", 1000), recycle("same size 2", 2000), recycle("same size 3", 3000)];
    fs::create_dir(&path).unwrap();
    let folder = platform::recycle(&path).unwrap();
    for (i, (item, text, before)) in all.iter().enumerate() {
        assert_eq!(in_bin(tmp.path()).len(), 4 - i);
        platform::restore(item, &path).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), *text);
        // Windows would give it the creation time of the last file here.
        assert_eq!(state(&path), *before);
        fs::rename(&path, tmp.path().join(text)).unwrap();
    }
    platform::restore(&folder, &path).unwrap();
    assert!(path.is_dir() && in_bin(tmp.path()).is_empty());
}

#[test]
fn a_failed_restore_changes_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let at = |name: &str| tmp.path().join(name);
    fs::create_dir(at("target")).unwrap();
    fs::write(at("target").join("precious"), "data").unwrap();
    let parent = at("부모");
    fs::create_dir(&parent).unwrap();
    for dir in [false, true] {
        let path = parent.join("항목");
        if dir {
            fs::create_dir(&path).unwrap();
            fs::write(path.join("x"), "recycled").unwrap();
        } else {
            fs::write(&path, "recycled").unwrap();
        }
        let item = platform::recycle(&path).unwrap();
        let record = in_bin(tmp.path()).remove(0);
        let content = content_of(&record);
        let data = if dir { content.join("x") } else { content.clone() };
        let error = || platform::restore(&item, &path).unwrap_err().code;
        let check = || {
            assert_eq!(fs::read_to_string(&data).unwrap(), "recycled");
            assert_eq!(in_bin(tmp.path()), std::slice::from_ref(&record));
        };
        let fails = |code| {
            assert_eq!(error(), code);
            check();
        };

        fs::write(&path, "newer").unwrap();
        fails(Code::AlreadyExists);
        assert_eq!(fs::read_to_string(&path).unwrap(), "newer");
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        fails(Code::AlreadyExists);
        assert_eq!(fs::read_dir(&path).unwrap().count(), 0);
        fs::remove_dir(&path).unwrap();
        run("cmd", &["/c", "mklink", "/J", path.to_str().unwrap(), at("target").to_str().unwrap()]);
        fails(Code::AlreadyExists);
        assert!(fs::read_link(&path).is_ok());
        assert_eq!(fs::read_dir(at("target")).unwrap().count(), 1);
        fs::remove_dir(&path).unwrap();

        fs::rename(&parent, at("다른 부모")).unwrap();
        fails(Code::NotFound);
        assert!(!parent.exists());
        fs::rename(at("다른 부모"), &parent).unwrap();

        let hold = |path: &Path| fs::OpenOptions::new().read(true).share_mode(1).open(path).unwrap();
        for (used, code) in [(&record, Code::InUse), (&data, if dir { Code::AccessDenied } else { Code::InUse })] {
            let held = hold(used);
            assert_eq!(error(), code);
            // The shell cannot list an entry that is in use.
            drop(held);
            check();
        }

        // Parts of the entry are missing, or belong to another one.
        let gone = || assert_eq!(error(), Code::NotFound);
        fs::rename(&content, at("content")).unwrap();
        gone();
        fs::write(&content, "other").unwrap();
        gone();
        assert_eq!(fs::read_to_string(&content).unwrap(), "other");
        fs::remove_file(&content).unwrap();
        fs::rename(&record, at("record")).unwrap();
        gone();
        fs::rename(at("content"), &content).unwrap();
        gone();
        let mut other = fs::read(at("record")).unwrap();
        other[16] ^= 1; // the time of deletion
        fs::write(&record, &other).unwrap();
        gone();
        assert_eq!(fs::read(&record).unwrap(), other);
        fs::remove_file(&record).unwrap();
        fs::rename(at("record"), &record).unwrap();

        // It may also go where the shell could not put it.
        let mut far = at("깊은 곳");
        (0..10).for_each(|_| far.push("깊은 폴더".repeat(8)));
        fs::create_dir_all(paths::io(&far)).unwrap();
        platform::restore(&item, &far.join("끝.")).unwrap();
        assert!(paths::io(&far.join("끝.")).exists() && in_bin(tmp.path()).is_empty());
        fs::remove_dir_all(paths::io(&at("깊은 곳"))).unwrap();
    }
}

#[test]
fn file_in_use_is_reported_and_kept() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("열린 파일.txt");
    fs::write(&file, "busy").unwrap();
    let held = fs::OpenOptions::new().read(true).share_mode(1).open(&file).unwrap();
    let r = ops::run_trash(ops::plan_trash(&[key(&file)]), &Progress::default());
    assert_eq!((r.done, r.failures.len()), (0, 1), "{r:?}");
    assert_eq!(ops::rename(&file, "x.txt").unwrap_err().code, Code::InUse);
    drop(held);
    assert_eq!(fs::read_to_string(&file).unwrap(), "busy");
}

/// Checks the BMP and returns its BGRA pixels, top row first.
fn pixels(icon: &Icon, size: u32) -> Vec<[u8; 4]> {
    let bmp = icon::load(icon, size).unwrap_or_else(|| panic!("no icon for {icon:?}"));
    let at = |i: usize| u32::from_le_bytes(bmp[i..i + 4].try_into().unwrap());
    assert_eq!(&bmp[..2], b"BM");
    // A V5 header, which macOS' ImageIO needs.
    assert_eq!((at(2) as usize, at(10), at(14)), (bmp.len(), 138, 124));
    assert_eq!((at(18), at(22), at(26)), (size, size, 1 | 32 << 16), "{icon:?}");
    assert_eq!(at(66), 0xff00_0000, "alpha mask");
    let all: Vec<[u8; 4]> = bmp[138..].as_chunks::<4>().0.to_vec();
    assert_eq!(all.len(), (size * size) as usize);
    all.chunks_exact(size as usize).rev().flatten().copied().collect()
}

#[test]
fn icons_have_the_requested_size_and_alpha() {
    let exe = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("explorer.exe");
    let icons = [
        Icon::Folder,
        Icon::File("txt".into()),
        Icon::File(String::new()),
        Icon::File("exe".into()),
        Icon::File("lnk".into()),
        Icon::Pc,
        Icon::Path(key(Path::new(r"C:\"))),
        Icon::Path(key(&exe)),
    ];
    for icon in &icons {
        for size in [16, 20, 48, 256] {
            let all = pixels(icon, size);
            assert!(all.iter().any(|p| p[3] == 0), "{icon:?} {size} has no transparent pixel");
            assert!(all.iter().any(|p| p[3] == 255), "{icon:?} {size} has no opaque pixel");
        }
    }
}

#[test]
fn plain_files_and_folders_have_no_overlay() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("plain.txt");
    fs::write(&file, "x").unwrap();
    let (asks, asked) = std::sync::mpsc::channel();
    let server = std::thread::spawn(move || platform::Overlays::serve(asked));
    for path in [file, tmp.path().to_path_buf()] {
        let (tell, told) = std::sync::mpsc::channel();
        asks.send((path.clone(), Box::new(move |icon| tell.send(icon).unwrap()) as Box<dyn FnOnce(_) + Send>)).unwrap();
        assert_eq!(told.recv().unwrap(), None, "{path:?}");
    }
    drop(asks);
    server.join().unwrap();
    // Only a helper process asks the handlers.
    assert!(icon::load(&Icon::Overlay(key(tmp.path())), 16).is_none());
}

#[test]
fn folder_icon_is_yellow_and_upright() {
    let all = pixels(&Icon::Folder, 256);
    let opaque = || all.iter().filter(|p| p[3] == 255);
    let sum = |channel: usize| opaque().map(|p| u32::from(p[channel])).sum::<u32>();
    assert!(sum(2) > sum(0), "red {} blue {}", sum(2), sum(0));
    // Only the tab reaches the top edge, while the bottom edge is full width.
    let rows: Vec<usize> =
        all.chunks(256).map(|r| r.iter().filter(|p| p[3] > 0).count()).filter(|n| *n > 0).collect();
    let (top, bottom) = (rows[..8].iter().sum::<usize>(), rows[rows.len() - 8..].iter().sum::<usize>());
    assert!(top < bottom, "top {top} bottom {bottom}");
}

#[test]
fn icons_are_not_taken_from_a_similarly_named_item() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("a.ico"), RED_ICON.concat()).unwrap();
    assert!(is_red(&tmp.path().join("a.ico")));
    for missing in ["a.ico.", "a.ico ", "b.ico"] {
        assert!(no_icon(&tmp.path().join(missing)), "{missing:?}");
    }
}

/// A 1x1 opaque red icon: header, entry, DIB header, pixel, mask.
const RED_ICON: [&[u8]; 5] = [
    &[0, 0, 1, 0, 1, 0],
    &[1, 1, 0, 0, 1, 0, 32, 0, 48, 0, 0, 0, 22, 0, 0, 0],
    &[40, 0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 1, 0, 32, 0, 0, 0, 0, 0, 8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
    &[0, 0, 255, 255],
    &[0, 0, 0, 0],
];

/// Reserved, so it never exists. The tests only ever write it into files.
const SHARE: &str = r"\\folderai-test.invalid\x";

fn no_icon(path: &Path) -> bool {
    icon::load(&Icon::Path(key(path)), 16).is_none()
}

fn is_red(path: &Path) -> bool {
    pixels(&Icon::Path(key(path)), 16).iter().all(|p| *p == [0, 0, 255, 255])
}

#[derive(Default)]
struct Link<'a> {
    target: &'a str,
    icon: &'a str,
    env_target: &'a str,
    env_icon: &'a str,
    share: bool,
    to_folder: bool,
}

impl Link<'_> {
    /// Built by hand, as the shell might look for the target.
    fn write(&self, path: &Path) {
        let wide = |s: &str| s.encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<u8>>();
        let mut out = vec![0x4c, 0, 0, 0, 1, 0x14, 2, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46];
        let flags: u32 = 0x2 | 0x40 | 0x80;
        out.extend(flags.to_le_bytes());
        out.extend(if self.to_folder { 0x10u32 } else { 0x80 }.to_le_bytes());
        out.resize(76, 0);
        let target = [wide(self.target), vec![0; 2]].concat();
        let len = 0x24 + target.len() as u32 + 2;
        let kind = if self.share { 2 } else { 1 };
        for v in [len, 0x24, kind, 0, 0, 0, 0, 0x24, len - 2] {
            out.extend(v.to_le_bytes());
        }
        out.extend(target);
        out.extend([0; 2]);
        out.extend((self.icon.encode_utf16().count() as u16).to_le_bytes());
        out.extend(wide(self.icon));
        for (signature, text) in [(0xa000_0001u32, self.env_target), (0xa000_0007, self.env_icon)] {
            if !text.is_empty() {
                let mut block = [788u32.to_le_bytes(), signature.to_le_bytes()].concat();
                block.resize(268, 0);
                block.extend(wide(text));
                block.resize(788, 0);
                out.extend(block);
            }
        }
        out.extend([0; 4]);
        fs::write(path, out).unwrap();
    }
}

#[test]
fn shortcuts_never_lead_off_this_computer() {
    let tmp = tempfile::tempdir().unwrap();
    let at = |name: &str| tmp.path().join(name);
    let (red, lnk) = (at("빨강.ico"), at("a.lnk"));
    fs::write(&red, RED_ICON.concat()).unwrap();
    fs::write(at("b.lnk"), "x").unwrap();
    fs::write(at("b.url"), "x").unwrap();
    fs::write(at("c.txt"), "x").unwrap();
    let red = red.to_str().unwrap();
    let (txt, link, url) = (at("c.txt"), at("b.lnk"), at("b.url"));
    let (txt, link, url) = (txt.to_str().unwrap(), link.to_str().unwrap(), url.to_str().unwrap());
    let folder = tmp.path().to_str().unwrap();
    let base = || Link { target: txt, ..Link::default() };

    for good in [
        Link { target: red, ..base() },
        Link { icon: red, ..base() },
        Link { icon: red, to_folder: true, target: folder, ..base() },
        Link { env_icon: red, ..base() },
        Link { env_target: red, ..base() },
    ] {
        good.write(&lnk);
        assert!(is_red(&lnk));
    }
    base().write(&lnk);
    assert_eq!(pixels(&Icon::Path(key(&lnk)), 16), pixels(&Icon::File("txt".into()), 16));
    Link { target: folder, to_folder: true, ..base() }.write(&lnk);
    assert_eq!(pixels(&Icon::Path(key(&lnk)), 16), pixels(&Icon::Folder, 16));

    let junction = at("j");
    run("cmd", &["/c", "mklink", "/J", junction.to_str().unwrap(), folder]);
    let through_link = junction.join("빨강.ico");
    let far: Vec<String> = [
        format!(r"{SHARE}\a.ico"),
        "//folderai-test.invalid/x/a.ico".into(),
        r"\\?\UNC\folderai-test.invalid\x\a.ico".into(),
        r"\\folderai-test.invalid@SSL\DavWWWRoot\a.ico".into(),
        "http://folderai-test.invalid/a.ico".into(),
        "file://folderai-test.invalid/a.ico".into(),
        "%FOLDERAI_UNSET%\\a.ico".into(),
        "a.ico".into(),
        link.into(),
        url.into(),
        through_link.to_str().unwrap().into(),
    ]
    .into();
    for far in &far {
        for bad in [
            Link { target: far, ..base() },
            Link { target: far, icon: red, ..base() },
            Link { icon: far, ..base() },
            Link { env_target: far, icon: red, ..base() },
            Link { env_icon: far, icon: red, ..base() },
            Link { env_icon: red, icon: far, ..base() },
        ] {
            bad.write(&lnk);
            assert!(no_icon(&lnk), "{far}");
        }
    }
    Link { share: true, icon: red, ..base() }.write(&lnk);
    assert!(no_icon(&lnk));
    Link { target: "", icon: red, ..base() }.write(&lnk);
    assert!(no_icon(&lnk), "a target only the shell understands");
}

#[test]
fn shortcuts_made_by_windows_are_understood() {
    let tmp = tempfile::tempdir().unwrap();
    let (red, lnk) = (tmp.path().join("빨강.ico"), tmp.path().join("a.lnk"));
    fs::write(&red, RED_ICON.concat()).unwrap();
    let exe = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("explorer.exe");
    platform::create_shortcut(&exe, &lnk).unwrap();
    // WScript.Shell would be simpler, but it cannot write Korean names everywhere.
    let script = format!(
        "$l=(New-Object -ComObject Shell.Application).Namespace('{}').ParseName('a.lnk').GetLink;         $l.SetIconLocation('{}',0);$l.Save()",
        tmp.path().display(),
        red.display()
    );
    run("powershell", &["-NoProfile", "-Command", &script]);
    assert!(is_red(&lnk));
}

#[test]
fn folder_icons_never_lead_off_this_computer() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("폴더");
    let ini = dir.join("desktop.ini");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("a.ico"), RED_ICON.concat()).unwrap();
    let write = |lines: &str| fs::write(&ini, format!("[.ShellClassInfo]\r\n{lines}\r\n")).unwrap();
    write("IconResource=a.ico,0");
    assert!(no_icon(&dir), "the folder is not marked");
    run("attrib", &["+r", dir.to_str().unwrap()]);
    assert!(is_red(&dir));
    write("IconFile=a.ico\r\nIconIndex=0");
    assert!(is_red(&dir));
    write(r"IconResource=%SystemRoot%\system32\imageres.dll,-183");
    let all = pixels(&Icon::Path(key(&dir)), 48);
    assert!(all.iter().any(|p| p[3] == 0) && all.iter().any(|p| p[3] == 255));

    for far in [
        &format!(r"{SHARE}\a.ico"),
        "//folderai-test.invalid/x/a.ico",
        r"\\?\UNC\folderai-test.invalid\x\a.ico",
        r"\\folderai-test.invalid@SSL\DavWWWRoot\a.ico",
        "http://folderai-test.invalid/a.ico",
        r"..\a.ico",
        "a.lnk",
    ] {
        for lines in [
            format!("IconResource={far},0"),
            format!("IconFile={far}\r\nIconIndex=0"),
            format!("IconResource=a.ico,0\r\nIconFile={far}"),
        ] {
            write(&lines);
            assert!(no_icon(&dir), "{lines}");
        }
    }
    write("IconResource=a.ico,0\r\nCLSID={20D04FE0-3AEA-1069-A2D8-08002B30309D}");
    assert!(no_icon(&dir));

    // The same good item, reached through a link.
    write("IconResource=a.ico,0");
    let link = tmp.path().join("link");
    run("cmd", &["/c", "mklink", "/J", link.to_str().unwrap(), tmp.path().to_str().unwrap()]);
    assert!(is_red(&dir) && no_icon(&link.join("폴더")) && no_icon(&link.join("폴더").join("a.ico")));
    let l = Listing::open(&link.join("폴더"), Shown::ALL, SortBy::Name, false, None).unwrap();
    assert!(l.page(0, 10, None).iter().all(|r| !r.own_icon));

    // Creating a symbolic link does not look for its target, but it needs a
    // privilege that developers may lack.
    let share = tmp.path().join("share");
    if std::os::windows::fs::symlink_dir(SHARE, &share).is_ok() {
        write(&format!("IconResource={}\\a.ico,0", share.display()));
        assert!(no_icon(&dir) && no_icon(&share.join("a.ico")));
        fs::remove_file(&ini).unwrap();
        std::os::windows::fs::symlink_file(format!(r"{SHARE}\desktop.ini"), &ini).unwrap();
        assert!(no_icon(&dir));
    } else {
        println!("symbolic links are not allowed here");
    }
    run("attrib", &["-r", dir.to_str().unwrap()]);
}

#[test]
fn items_on_a_server_have_no_icon_of_their_own() {
    for path in [SHARE, r"\\folderai-test.invalid\x\a.exe", r"\\?\UNC\folderai-test.invalid\x\a.exe"] {
        assert!(no_icon(Path::new(path)) && !platform::is_local(Path::new(path)), "{path}");
    }
}

#[test]
fn only_marked_folders_may_have_their_own_icon() {
    let tmp = tempfile::tempdir().unwrap();
    for (name, flag) in [("a", "-r"), ("b", "+r"), ("c", "+s")] {
        let dir = tmp.path().join(name);
        fs::create_dir(&dir).unwrap();
        run("attrib", &[flag, dir.to_str().unwrap()]);
    }
    let link = tmp.path().join("d");
    run("cmd", &["/c", "mklink", "/J", link.to_str().unwrap(), tmp.path().join("b").to_str().unwrap()]);
    let l = Listing::open(tmp.path(), Shown::ALL, SortBy::Name, false, None).unwrap();
    let own: Vec<bool> = l.page(0, 10, None).iter().map(|r| r.own_icon).collect();
    run("attrib", &["-r", tmp.path().join("b").to_str().unwrap()]);
    assert_eq!(own, [false, true, true, false]);
}

#[test]
fn system_colors_and_folders_are_found() {
    let accent = platform::accent().unwrap();
    for color in [accent.light, accent.dark] {
        assert!(color.len() == 7 && u32::from_str_radix(&color[1..], 16).is_ok(), "{color}");
    }
    let folders = platform::known_folders();
    let names: Vec<&str> = folders.iter().map(|f| f.0).collect();
    assert_eq!(names, ["profile", "desktop", "downloads", "documents", "pictures", "music", "videos"]);
    assert_eq!(Some(&folders[0].1), platform::home().as_ref());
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
    let r = ops::run_trash(ops::plan_trash(&[key(&file), key(&dir)]), &Progress::default());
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
    let r = ops::run_paste(plan, OnConflict::Skip, &Progress::default());
    assert_eq!((r.done, r.failures.len()), (1, 0), "{r:?}");
    assert_eq!(fs::read_to_string(other.join("옮길 폴더").join("x")).unwrap(), "payload");
    assert!(!src.exists());
}

/// The admin share has no Recycle Bin, as a USB drive or another computer's share.
#[test]
#[ignore = "needs the admin share \\\\localhost\\C$"]
fn moving_off_a_drive_without_recycle_bin_deletes_only_once_confirmed() {
    let tmp = tempfile::tempdir().unwrap();
    let local = tmp.path().to_str().unwrap();
    let share = PathBuf::from(format!(r"\\localhost\{}${}", &local[..1], &local[2..]));
    let dest = tmp.path().join("dest");
    fs::create_dir(&dest).unwrap();
    for (name, confirmed) in [("그대로", false), ("옮김", true)] {
        let src = share.join(name);
        fs::create_dir_all(src.join("안")).unwrap();
        fs::write(src.join("안").join("x.jpg"), "photo").unwrap();
        let mut plan = ops::plan_paste(&[key(&src)], &dest, Mode::Move).unwrap();
        assert!(plan.recycles_sources && plan.deletes_sources, "the user must be told first");
        plan.delete_confirmed = confirmed;
        let r = ops::run_paste(plan, OnConflict::Skip, &Progress::default());
        assert_eq!(fs::read_to_string(dest.join(name).join("안").join("x.jpg")).unwrap(), "photo");
        assert_eq!(src.exists(), !confirmed, "{r:?}");
        if confirmed {
            assert!(r.failures.is_empty() && r.chains.is_empty(), "{r:?}");
        } else {
            assert_eq!(r.failures[0].error.code, Code::SourceKept);
        }
    }
}

#[test]
#[ignore = "needs the admin share \\\\localhost\\C$"]
fn a_file_replaced_by_one_moved_off_a_drive_without_recycle_bin_comes_back_on_undo() {
    let tmp = tempfile::tempdir().unwrap();
    let local = tmp.path().to_str().unwrap();
    let share = PathBuf::from(format!(r"\\localhost\{}${}", &local[..1], &local[2..]));
    let (src, dest) = (share.join("src").join("메모.txt"), tmp.path().join("dest"));
    let target = dest.join("메모.txt");
    fs::create_dir_all(src.parent().unwrap()).unwrap();
    fs::create_dir(&dest).unwrap();
    fs::write(&src, "moved").unwrap();
    fs::write(&target, "replaced").unwrap();
    let mut plan = ops::plan_paste(&[key(&src)], &dest, Mode::Move).unwrap();
    assert!(plan.deletes_sources);
    plan.delete_confirmed = true;
    let mut r = ops::run_paste(plan, OnConflict::Replace, &Progress::default());
    assert!(r.failures.is_empty() && !src.exists(), "{r:?}");
    assert_eq!(fs::read_to_string(&target).unwrap(), "moved");
    let mut history = History::default();
    history.record(1, history::Kind::Move, &mut r);
    let preview = history.preview(false).unwrap();
    assert_eq!(preview.recycles, [key(&target)]);
    let (undone, outcome) = history::reverse(history.take(preview.id, false).unwrap(), &Progress::default());
    assert!(undone.failures.is_empty(), "{undone:?}");
    assert_eq!(fs::read_to_string(&target).unwrap(), "replaced");
    history.put(false, outcome, || 2);
    let preview = history.preview(true).unwrap();
    let (redone, _) = history::reverse(history.take(preview.id, true).unwrap(), &Progress::default());
    assert!(redone.failures.is_empty(), "{redone:?}");
    assert_eq!(fs::read_to_string(&target).unwrap(), "moved");
}

#[test]
fn deletions_copies_and_new_folders_can_be_undone_and_redone() {
    let tmp = tempfile::tempdir().unwrap();
    let (file, dest) = (tmp.path().join("실행 취소 📄.txt"), tmp.path().join("dest"));
    fs::write(&file, "content").unwrap();
    fs::create_dir(&dest).unwrap();
    let copy = dest.join("실행 취소 📄.txt");
    let mut history = History::default();
    let mut ids = 1..;
    let mut step = |history: &mut History, redo: bool, recycles: &[&Path]| {
        let preview = history.preview(redo).unwrap();
        assert_eq!(preview.recycles, recycles.iter().map(|p| key(p)).collect::<Vec<_>>());
        let (report, outcome) = history::reverse(history.take(preview.id, redo).unwrap(), &Progress::default());
        assert!(report.failures.is_empty() && report.done == 1, "{report:?}");
        history.put(redo, outcome, || 100 + ids.next().unwrap());
    };

    let plan = ops::plan_trash(&[key(&file)]);
    history.record(1, history::Kind::Trash, &mut ops::run_trash(plan, &Progress::default()));
    assert!(!file.exists());
    step(&mut history, false, &[]);
    assert_eq!(fs::read_to_string(&file).unwrap(), "content");
    step(&mut history, true, &[&file]);
    assert!(!file.exists());
    step(&mut history, false, &[]);

    let plan = ops::plan_paste(&[key(&file)], &dest, Mode::Copy).unwrap();
    let mut report = ops::run_paste(plan, OnConflict::Skip, &Progress::default());
    history.record(2, history::Kind::Copy, &mut report);
    step(&mut history, false, &[&copy]);
    assert!(!copy.exists() && file.exists());
    step(&mut history, true, &[]);
    assert_eq!(fs::read_to_string(&copy).unwrap(), "content");

    history.record(3, history::Kind::Create, &mut ops::create_folder(&dest, "새 폴더").unwrap());
    step(&mut history, false, &[&dest.join("새 폴더")]);
    step(&mut history, true, &[]);
    assert!(dest.join("새 폴더").is_dir());
}

#[test]
fn protected_files_need_both_settings() {
    let tmp = tempfile::tempdir().unwrap();
    for (name, flags) in [("h", &["+h"][..]), ("hs", &["+h", "+s"]), ("plain", &[]), ("s", &["+s"])] {
        let file = tmp.path().join(name);
        fs::write(&file, "").unwrap();
        run("attrib", &[flags, &[file.to_str().unwrap()]].concat());
    }
    let names = |hidden, system| {
        let l = Listing::open(tmp.path(), Shown { hidden, system }, SortBy::Name, false, None).unwrap();
        l.page(0, 10, None).into_iter().map(|r| r.name).collect::<Vec<_>>()
    };
    assert_eq!(names(false, false), ["plain", "s"]);
    assert_eq!(names(false, true), ["plain", "s"]);
    assert_eq!(names(true, false), ["h", "plain", "s"]);
    assert_eq!(names(true, true), ["h", "hs", "plain", "s"]);
}

#[test]
fn compressed_items_are_marked() {
    let tmp = tempfile::tempdir().unwrap();
    let path = |name: &str| tmp.path().join(name).to_str().unwrap().to_owned();
    for name in ["a", "b"] {
        fs::write(path(name), "x").unwrap();
    }
    run("compact", &["/c", &path("b")]);
    let l = Listing::open(tmp.path(), PLAIN, SortBy::Name, false, None).unwrap();
    let rows = l.page(0, 10, None);
    let marks: Vec<_> = rows.iter().map(|r| r.mark).collect();
    assert_eq!(marks, [None, Some(Mark::Compressed)]);
    assert_eq!(serde_json::to_value(&rows[1]).unwrap()["mark"], "compressed");
    assert!(rows.iter().all(|r| r.location.is_none()));
}

#[test]
fn only_drives_without_a_medium_are_empty() {
    for drive in platform::drives() {
        println!("{drive:?}");
        assert!(!drive.empty || (drive.total.is_none() && fs::read_dir(&drive.path.0).is_err()));
    }
    let system = std::env::var("SystemDrive").unwrap() + r"\";
    let drives = platform::drives();
    assert!(drives.iter().any(|d| d.path.0 == Path::new(&system) && !d.empty && d.total.is_some()));
}

fn search(root: &Path, text: &str, options: Options) -> (SearchSummary, Vec<PathBuf>) {
    let s = Search::start(1, &[key(root)], text, options, None).unwrap();
    while s.summary().running {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let l = s.listing(SortBy::Name, false);
    (s.summary(), l.page(0, 100, None).into_iter().map(|r| r.path.0).collect())
}

#[test]
fn searches_stay_in_visible_readable_folders() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = |name: &str| tmp.path().join(name);
    for name in ["a", "denied", "hidden", "system"] {
        fs::create_dir(dir(name)).unwrap();
        fs::write(dir(name).join(format!("x {name}")), "").unwrap();
    }
    let link = dir("a").join("x link");
    run("cmd", &["/c", "mklink", "/J", link.to_str().unwrap(), tmp.path().to_str().unwrap()]);
    run("attrib", &["+h", dir("hidden").to_str().unwrap()]);
    run("attrib", &["+h", "+s", dir("system").to_str().unwrap()]);
    run("icacls", &[dir("denied").to_str().unwrap(), "/deny", "*S-1-1-0:(RD)"]);
    let found = |hidden, system| {
        let options = Options { shown: Shown { hidden, system }, subfolders: true, contents: true };
        let (sum, found) = search(tmp.path(), "x", options);
        assert_eq!((sum.found, sum.denied), (found.len(), 1));
        found
    };
    let results = [found(false, false), found(true, false), found(true, true)];
    let through_link = search(&link, "x a", Options { shown: PLAIN, subfolders: true, contents: false });
    run("icacls", &[dir("denied").to_str().unwrap(), "/remove:d", "*S-1-1-0"]);
    let file = |name: &str| dir(name).join(format!("x {name}"));
    // A link to a folder is listed as a folder.
    assert_eq!(results[0], [link.clone(), file("a")]);
    assert_eq!(results[1], [link.clone(), file("a"), file("hidden")]);
    assert_eq!(results[2], [link.clone(), file("a"), file("hidden"), file("system")]);
    assert_eq!(through_link.1, [link.join("a").join("x a")]);
}

#[test]
fn searches_handle_long_and_odd_paths() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("100%").join("끝점.").join("가".repeat(150)).join("나".repeat(150));
    fs::create_dir_all(paths::io(&dir)).unwrap();
    fs::write(paths::io(&dir.join("note.")), "내용").unwrap();
    let options = Options { shown: PLAIN, subfolders: true, contents: true };
    let below = search(tmp.path(), "내용 note", options).1;
    let direct = search(&dir, "내용", Options { subfolders: false, ..options }).1;
    let by_name = search(&dir, "내용", Options { contents: false, ..options }).1;
    fs::remove_dir_all(paths::io(tmp.path())).unwrap();
    assert_eq!(below, [dir.join("note.")]);
    assert_eq!(direct, below);
    assert!(by_name.is_empty());
}

#[test]
fn a_replaced_image_can_be_undone_and_redone() {
    let tmp = tempfile::tempdir().unwrap();
    let photo = tmp.path().join("편집 사진.png");
    fs::write(&photo, "original").unwrap();
    let m = fs::metadata(&photo).unwrap();
    let modified = m.modified().unwrap().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64;
    let mut report = folderai_core::edit::replace(&photo, b"edited", m.len(), modified).unwrap();
    assert_eq!(fs::read(&photo).unwrap(), b"edited");
    assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 1);
    let mut history = History::default();
    history.record(1, history::Kind::Edit, &mut report);
    let preview = history.preview(false).unwrap();
    assert_eq!(preview.recycles, [key(&photo)]);
    let (report, outcome) = history::reverse(history.take(preview.id, false).unwrap(), &Progress::default());
    assert!(report.failures.is_empty(), "{report:?}");
    assert_eq!(fs::read(&photo).unwrap(), b"original");
    history.put(false, outcome, || 2);
    let preview = history.preview(true).unwrap();
    let (report, _) = history::reverse(history.take(preview.id, true).unwrap(), &Progress::default());
    assert!(report.failures.is_empty(), "{report:?}");
    assert_eq!(fs::read(&photo).unwrap(), b"edited");
}

/// What `reg query` prints for a value, or `None` if it is not there.
fn reg_value(key: &str, value: &str) -> Option<String> {
    let mut args = vec!["query", key];
    if value.is_empty() {
        args.push("/ve");
    } else {
        args.extend(["/v", value]);
    }
    let out = Command::new("reg").args(&args).output().unwrap();
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

#[test]
fn win_e_is_taken_and_given_back_but_never_someone_elses() {
    const KEY: &str = r"HKCU\Software\Classes\CLSID\{52205fd8-5dfb-447d-801a-d0b52f2e83e1}";
    let command = format!(r"{KEY}\shell\opennewwindow\command");
    // Leave the machine as found, whatever happens below.
    let had = reg_value(&command, "").is_some();
    assert!(!had, "this runner already has a Win+E command");

    platform::take_explorer(Some(r#""C:\Apps\FolderAI\folderai.exe""#)).unwrap();
    assert!(reg_value(&command, "").unwrap().contains(r"C:\Apps\FolderAI\folderai.exe"));
    let delegate = reg_value(&command, "DelegateExecute").unwrap();
    assert!(delegate.contains("DelegateExecute") && delegate.contains("REG_SZ"));
    assert!(reg_value(&command, "FolderAI").is_some());

    platform::take_explorer(None).unwrap();
    assert!(reg_value(&command, "").is_none());
    assert!(reg_value(KEY, "").is_none(), "empty keys go too");
    // Giving back twice is fine.
    platform::take_explorer(None).unwrap();

    // Another program's command, without the mark, stays.
    run("reg", &["add", &command, "/ve", "/d", "other.exe", "/f"]);
    platform::take_explorer(None).unwrap();
    assert!(reg_value(&command, "").unwrap().contains("other.exe"));
    run("reg", &["delete", KEY, "/f"]);
}
