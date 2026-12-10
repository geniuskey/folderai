//! Copy a directory tree into an existing destination, keeping completed files.
use crate::{
    ops::FileState, paths, platform, progress::Progress, storage_usage, Code, Error, PathKey,
    Result,
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs::{self, Metadata};
use std::io::Read;
use std::path::{Path, PathBuf};

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    copied: usize,
    reused: usize,
    failed: usize,
    cancelled: bool,
    problems: Vec<Problem>,
}

#[derive(Serialize)]
struct Problem {
    source: PathKey,
    destination: PathKey,
    error: Error,
}

impl Report {
    fn fail(&mut self, source: PathBuf, dest: PathBuf, error: Error) {
        self.failed += 1;
        if self.problems.len() < 200 {
            self.problems.push(Problem {
                source: PathKey(source),
                destination: PathKey(dest),
                error,
            });
        }
    }
}

#[derive(Clone, Copy)]
enum Outcome {
    Copied,
    Reused,
    Directory,
}

fn item(path: &Path) -> Result<Metadata> {
    let metadata = fs::symlink_metadata(paths::io(path))?;
    if metadata.is_symlink() || storage_usage::is_directory_link(path, &metadata)? {
        return Err(Code::LinkUnsupported.into());
    }
    if platform::needs_recall(&metadata) {
        return Err(Code::Offline.into());
    }
    Ok(metadata)
}

fn hash(reader: &mut impl Read, buffer: &mut [u8], progress: &Progress) -> Result<[u8; 32]> {
    let mut state = Sha256::new();
    loop {
        progress.check()?;
        let length = reader.read(buffer)?;
        if length == 0 {
            return Ok(state.finalize().into());
        }
        state.update(&buffer[..length]);
    }
}

fn copy_one(
    source: &Path,
    target: &Path,
    verify: bool,
    buffer: &mut [u8],
    progress: &Progress,
) -> Result<Outcome> {
    let metadata = item(source)?;
    let dest = match item(target) {
        Ok(meta) => Some(meta),
        Err(error) if error.code == Code::NotFound => None,
        Err(error) => return Err(error),
    };
    if metadata.is_dir() {
        match dest {
            Some(meta) if meta.is_dir() => {}
            Some(_) => return Err(Code::AlreadyExists.into()),
            None => fs::create_dir(paths::io(target))?,
        }
        return Ok(Outcome::Directory);
    }
    if !metadata.is_file() {
        return Err(Code::Unsupported.into());
    }
    let source_state = FileState::read(source)?;
    progress.working_on(source);
    if let Some(dest) = dest {
        if !dest.is_file() || dest.len() != metadata.len() {
            return Err(Code::Changed.into());
        }
        let dest_state = FileState::read(target)?;
        let matches = if !verify
            && metadata.modified().is_ok()
            && metadata.modified().ok() == dest.modified().ok()
        {
            true
        } else {
            hash(&mut platform::open_present(source)?, buffer, progress)?
                == hash(&mut platform::open_present(target)?, buffer, progress)?
        };
        if !matches
            || FileState::read(source)? != source_state
            || FileState::read(target)? != dest_state
        {
            return Err(Code::Changed.into());
        }
        return Ok(Outcome::Reused);
    }
    let parent = target.parent().ok_or(Code::InvalidPath)?;
    let temp = tempfile::Builder::new()
        .prefix(&format!(".folderai-{}-copy-", std::process::id()))
        .suffix(".partial")
        .tempdir_in(paths::io(parent))?;
    let staged = temp.path().join("copy");
    let copied = platform::copy_file(&paths::io(source), &paths::io(&staged), progress);
    progress.check()?;
    copied?;
    if verify
        && hash(&mut platform::open_present(source)?, buffer, progress)?
            != hash(&mut platform::open_present(&staged)?, buffer, progress)?
    {
        return Err(Code::Changed.into());
    }
    progress.check()?;
    if fs::metadata(paths::io(&staged))?.len() != metadata.len()
        || FileState::read(source)? != source_state
    {
        return Err(Code::Changed.into());
    }
    platform::rename_noreplace(&paths::io(&staged), &paths::io(target))?;
    Ok(Outcome::Copied)
}

pub fn run(
    sources: Vec<PathKey>,
    destination: &Path,
    verify: bool,
    progress: &Progress,
) -> Result<Report> {
    if !item(destination)?.is_dir() {
        return Err(Code::NotADirectory.into());
    }
    let dest = fs::canonicalize(paths::io(destination))?;
    let mut selected = HashSet::new();
    let mut report = Report::default();
    let mut stack = Vec::with_capacity(sources.len());
    for PathKey(source) in sources {
        let name = source.file_name().ok_or(Code::InvalidPath)?;
        let target = destination.join(name);
        let resolved = match item(&source)
            .and_then(|_| fs::canonicalize(paths::io(&source)).map_err(Into::into))
        {
            Ok(path) => path,
            Err(error) => {
                report.fail(source, target, error);
                continue;
            }
        };
        if !selected.insert(resolved.clone()) {
            continue;
        }
        if paths::is_within(&dest, &resolved) || paths::is_within(&dest.join(name), &resolved) {
            report.fail(source, target, Code::IntoItself.into());
            continue;
        }
        stack.push((source, target));
    }
    let mut buffer = vec![0; 1 << 20];
    while let Some((source, target)) = stack.pop() {
        if progress.is_cancelled() {
            report.cancelled = true;
            break;
        }
        // A destination directory can be replaced while a job is in flight.
        let result = target
            .parent()
            .ok_or_else(|| Code::InvalidPath.into())
            .and_then(|parent| {
                if !item(parent)?.is_dir()
                    || !paths::is_within(&fs::canonicalize(paths::io(parent))?, &dest)
                {
                    return Err(Code::OutOfScope.into());
                }
                copy_one(&source, &target, verify, &mut buffer, progress)
            });
        match result {
            Ok(Outcome::Copied) => {
                report.copied += 1;
                progress.item_done();
            }
            Ok(Outcome::Reused) => {
                report.reused += 1;
                progress.item_done();
            }
            Ok(Outcome::Directory) => match fs::read_dir(paths::io(&source)) {
                Ok(entries) => {
                    for entry in entries {
                        if progress.is_cancelled() {
                            break;
                        }
                        match entry {
                            Ok(entry) => stack.push((
                                source.join(entry.file_name()),
                                target.join(entry.file_name()),
                            )),
                            Err(error) => report.fail(source.clone(), target.clone(), error.into()),
                        }
                    }
                }
                Err(error) => report.fail(source, target, error.into()),
            },
            Err(error) if error.code == Code::Cancelled => {
                report.cancelled = true;
                break;
            }
            Err(error) => report.fail(source, target, error),
        }
    }
    report.cancelled |= progress.is_cancelled();
    Ok(report)
}
