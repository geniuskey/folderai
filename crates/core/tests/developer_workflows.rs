use folderai_core::{
    data_preview, git, progress::Progress, project_usage, resume_copy, scan::Scan, storage_usage,
    PathKey,
};
use parquet::{
    data_type::Int32Type, file::writer::SerializedFileWriter, schema::parser::parse_message_type,
};
use serde_json::{json, to_value};
use std::{fs, process::Command, sync::Arc};

#[test]
fn structured_samples_keep_csv_quotes_and_expose_parquet_schema_and_count() {
    let root = tempfile::tempdir().unwrap();
    let csv = root.path().join("data.csv");
    fs::write(
        &csv,
        "hello,number\r\n\"one, two\",42\r\n\"multi\nline\",43\r\n",
    )
    .unwrap();
    let progress = Progress::default();
    let result = to_value(data_preview::sample(&csv, None, &progress).unwrap()).unwrap();
    assert_eq!(
        result["rows"],
        json!([["one, two", "42"], ["multi\nline", "43"]])
    );
    assert_eq!(result["encoding"], "UTF-8");
    assert_eq!(data_preview::count_rows(&csv, &progress).unwrap(), 2);
    // "名前,値" in Shift_JIS, read as the user chose.
    let sjis = root.path().join("sjis.csv");
    fs::write(&sjis, b"a,b\r\n\x96\xbc\x91\x4f,\x92\x6c\r\n").unwrap();
    let chosen = to_value(data_preview::sample(&sjis, Some("shift_jis"), &progress).unwrap()).unwrap();
    assert_eq!((&chosen["rows"], &chosen["encoding"]), (&json!([["名前", "値"]]), &json!("Shift_JIS")));
    let past_buffer = format!("column\n\"{}\nnext\"\nend", "x".repeat(100_000));
    fs::write(&csv, past_buffer).unwrap();
    assert_eq!(data_preview::count_rows(&csv, &progress).unwrap(), 2);

    let parquet = root.path().join("data.parquet");
    let mut writer = SerializedFileWriter::new(
        fs::File::create(&parquet).unwrap(),
        Arc::new(parse_message_type("message schema { REQUIRED INT32 value; }").unwrap()),
        Default::default(),
    )
    .unwrap();
    let mut group = writer.next_row_group().unwrap();
    let mut column = group.next_column().unwrap().unwrap();
    column
        .typed::<Int32Type>()
        .write_batch(&(0..60).collect::<Vec<_>>(), None, None)
        .unwrap();
    column.close().unwrap();
    group.close().unwrap();
    writer.close().unwrap();
    let sample = to_value(data_preview::sample(&parquet, None, &progress).unwrap()).unwrap();
    assert_eq!(sample["columns"], json!(["value"]));
    assert_eq!(sample["types"], json!(["INT32"]));
    assert_eq!(sample["rows"].as_array().unwrap().len(), 50);
    assert_eq!(sample["totalRows"], 60);
}

#[test]
fn log_search_reaches_beyond_preview_and_reports_real_line_numbers() {
    let root = tempfile::tempdir().unwrap();
    let log = root.path().join("service.log");
    let old = "first line\n".repeat(100_000);
    fs::write(&log, format!("{old}error: 마지막\n")).unwrap();
    assert!(data_preview::tail(&log)
        .unwrap()
        .ends_with("error: 마지막\n"));
    let result = data_preview::search_log(&log, "마지막", &Progress::default()).unwrap();
    assert_eq!(
        to_value(result).unwrap()["lines"],
        json!([[100001, "error: 마지막"]])
    );
    let utf16: Vec<_> = std::iter::once(0xfeff)
        .chain(format!("{old}error: 마지막\n").encode_utf16())
        .flat_map(u16::to_le_bytes)
        .collect();
    fs::write(&log, utf16).unwrap();
    assert!(data_preview::tail(&log)
        .unwrap()
        .ends_with("error: 마지막\n"));
    let result = data_preview::search_log(&log, "마지막", &Progress::default()).unwrap();
    assert_eq!(
        to_value(result).unwrap()["lines"],
        json!([[100001, "error: 마지막"]])
    );
}

#[test]
fn a_live_hard_link_keeps_its_allocation_until_all_names_are_selected() {
    let root = tempfile::tempdir().unwrap();
    let a = root.path().join("a.bin");
    let b = root.path().join("b.bin");
    fs::write(&a, vec![9; 8192]).unwrap();
    fs::hard_link(&a, &b).unwrap();
    let selected =
        to_value(storage_usage::measure(vec![PathKey(a)], &Progress::default()).unwrap()).unwrap();
    assert_eq!(selected["reclaimable"], 0);
    assert!(selected["allocated"].as_u64().unwrap() > 0);
    let both = to_value(
        storage_usage::measure(
            vec![PathKey(root.path().into()), PathKey(b)],
            &Progress::default(),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(both["logical"], 16384);
    assert_eq!(both["allocated"], selected["allocated"]);
    assert_eq!(both["reclaimable"], both["allocated"]);
}

#[test]
fn project_comparison_applies_current_rules_to_both_scans() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path();
    fs::create_dir_all(project.join("src").join("dist")).unwrap();
    fs::write(project.join("src").join("code.rs"), [1; 12]).unwrap();
    fs::write(project.join("src").join("dist").join("build.bin"), [1; 24]).unwrap();
    let scan = || {
        let scan = Scan::create(1, project.into()).unwrap();
        scan.run(&|_| {});
        scan.export(1)
    };
    let baseline = scan();
    fs::write(project.join("src").join("dist").join("build.bin"), [1; 96]).unwrap();
    let rules = ["src,*.rs", "", "dist", "*.parquet", "results"].map(str::to_owned);
    let result = to_value(
        project_usage::report(&scan(), Some(&baseline), &rules, &Progress::default()).unwrap(),
    )
    .unwrap();
    assert_eq!(result["before"], json!([12, 0, 24, 0, 0, 0]));
    assert_eq!(result["totals"], json!([12, 0, 96, 0, 0, 0]));
}

#[test]
fn resuming_copy_reuses_matches_and_leaves_conflicts_untouched() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("source");
    let dest = root.path().join("dest");
    fs::create_dir(&source).unwrap();
    fs::create_dir(&dest).unwrap();
    fs::write(source.join("file.txt"), "one").unwrap();
    let run = || {
        to_value(
            resume_copy::run(
                vec![PathKey(source.clone())],
                &dest,
                true,
                &Progress::default(),
            )
            .unwrap(),
        )
        .unwrap()
    };
    assert_eq!(run()["copied"], 1);
    assert_eq!(run()["reused"], 1);
    fs::write(source.join("file.txt"), "two").unwrap();
    assert_eq!(run()["failed"], 1);
    assert_eq!(
        fs::read_to_string(dest.join("source").join("file.txt")).unwrap(),
        "one"
    );
}

#[test]
fn git_diff_distinguishes_index_and_worktree_for_a_literal_path() {
    if Command::new("git").arg("--version").output().is_err() {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let invoke = |args: &[&str]| {
        let result = Command::new("git")
            .current_dir(root.path())
            .args(args)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    };
    invoke(&["init", "-q"]);
    fs::create_dir(root.path().join("src")).unwrap();
    let path = root.path().join("src").join("a[b].txt");
    fs::write(&path, "staged\n").unwrap();
    invoke(&["--literal-pathspecs", "add", "src/a[b].txt"]);
    fs::write(&path, "unstaged\n").unwrap();
    let result = to_value(git::Repos::default().diff(&path).unwrap()).unwrap();
    assert_eq!(result["path"], "src/a[b].txt");
    assert!(result["staged"].as_str().unwrap().contains("+staged"));
    assert!(result["unstaged"].as_str().unwrap().contains("+unstaged"));
}
