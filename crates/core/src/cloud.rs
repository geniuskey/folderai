//! Files of a sync provider such as OneDrive or Dropbox, which Windows' Cloud
//! Files API can keep on this device or leave only in the cloud. Neither
//! changes what a file holds, so neither is put in the undo history.

use crate::ops::Report;
use crate::progress::Progress;
use crate::scan::{kind_of, Kind};
use crate::{paths, platform, Code, Error, PathKey};
use std::path::{Path, PathBuf};

/// Pins the items, everything in folders included, then downloads what is
/// only in the cloud.
pub fn keep(items: &[PathKey], progress: &Progress) -> Report {
    run(items, true, progress)
}

/// Unpins the items and leaves only their names on this device.
pub fn free(items: &[PathKey], progress: &Progress) -> Report {
    run(items, false, progress)
}

fn run(items: &[PathKey], pin: bool, progress: &Progress) -> Report {
    let mut report = Report::default();
    let mut files = Vec::new();
    progress.start(items.len());
    for item in items {
        if progress.is_cancelled() {
            report.cancelled = true;
            return report;
        }
        progress.working_on(&item.0);
        // Pin attributes mean nothing elsewhere, and would only clutter it.
        if platform::is_synced(&item.0) {
            mark(&item.0, pin, &mut files, &mut report, progress);
            report.done += 1;
        } else {
            report.fail(&item.0, Error::new(Code::NotSynced, item.0.display().to_string()));
        }
        progress.item_done();
    }
    progress.expect(files.iter().map(|(_, size)| size).sum());
    for (file, size) in files {
        if progress.is_cancelled() {
            report.cancelled = true;
            break;
        }
        progress.working_on(&file);
        let moved = if pin { platform::hydrate(&file) } else { platform::dehydrate(&file) };
        if let Err(e) = moved {
            report.fail(&file, e.into());
        }
        progress.copied(size);
    }
    report
}

/// Sets the pin state on `path` and below it, and lists the files whose
/// contents have to come down or go away. Links are not followed, and a
/// folder still only in the cloud is not listed to free it: that would
/// download its listing.
fn mark(path: &Path, pin: bool, files: &mut Vec<(PathBuf, u64)>, report: &mut Report, progress: &Progress) {
    if progress.is_cancelled() {
        return;
    }
    let meta = match std::fs::symlink_metadata(paths::io(path)) {
        Ok(m) => m,
        Err(e) => return report.fail(path, e.into()),
    };
    let kind = kind_of(meta.file_type());
    if kind == Kind::Link {
        return;
    }
    if let Err(e) = platform::set_pinned(path, pin) {
        return report.fail(path, e.into());
    }
    if kind == Kind::File {
        if platform::is_present(&meta) != pin {
            files.push((path.to_path_buf(), meta.len()));
        }
        return;
    }
    if !pin && platform::needs_recall(&meta) {
        return;
    }
    match std::fs::read_dir(paths::io(path)) {
        Ok(entries) => {
            for entry in entries {
                match entry {
                    Ok(entry) => mark(&path.join(entry.file_name()), pin, files, report, progress),
                    Err(e) => report.fail(path, e.into()),
                }
            }
        }
        Err(e) => report.fail(path, e.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leaves_items_outside_a_sync_provider_alone() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        std::fs::write(&file, "a").unwrap();
        let before = std::fs::metadata(&file).unwrap();
        for report in [keep(&[PathKey(file.clone())], &Progress::default()), free(&[PathKey(file.clone())], &Progress::default())] {
            assert_eq!(report.done, 0);
            assert_eq!(report.failures.len(), 1);
            assert_eq!(report.failures[0].error.code, Code::NotSynced);
        }
        let after = std::fs::metadata(&file).unwrap();
        assert_eq!(platform::cloud(&after, false), platform::cloud(&before, false));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "a");
    }

    #[test]
    fn stops_when_cancelled() {
        let dir = tempfile::tempdir().unwrap();
        let progress = Progress::default();
        progress.cancel();
        let report = keep(&[PathKey(dir.path().to_path_buf())], &progress);
        assert!(report.cancelled);
        assert!(report.failures.is_empty());
    }
}
