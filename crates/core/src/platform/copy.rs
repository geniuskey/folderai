//! Copying a file outside Windows, with its progress shown and a way to stop
//! in the middle, as Windows' own copy has. A stopped copy leaves no part
//! of the file behind.

use crate::progress::Progress;
use std::io;
use std::path::Path;

fn stopped(to: &Path) -> io::Error {
    let _ = std::fs::remove_file(to);
    io::ErrorKind::Interrupted.into()
}

/// `copyfile`, as `std::fs::copy` uses it: a clone on APFS, else the data,
/// with the dates, permissions and extended attributes.
#[cfg(target_os = "macos")]
pub(crate) fn copy_file(from: &Path, to: &Path, progress: &Progress) -> io::Result<()> {
    use std::ffi::{c_char, c_int, c_void, CString};
    use std::os::unix::ffi::OsStrExt;

    struct Context<'a> {
        progress: &'a Progress,
        reported: u64,
    }

    extern "C" fn status(
        what: c_int,
        stage: c_int,
        state: libc::copyfile_state_t,
        _: *const c_char,
        _: *const c_char,
        context: *mut c_void,
    ) -> c_int {
        // SAFETY: the pointer is to the Context below, which outlives the copy.
        let context = unsafe { &mut *context.cast::<Context>() };
        if what == libc::COPYFILE_COPY_DATA && stage == libc::COPYFILE_PROGRESS {
            let mut copied: libc::off_t = 0;
            unsafe { libc::copyfile_state_get(state, libc::COPYFILE_STATE_COPIED as u32, (&raw mut copied).cast()) };
            let now = copied.max(0) as u64;
            context.progress.copied(now.saturating_sub(context.reported));
            context.reported = context.reported.max(now);
        }
        if context.progress.is_cancelled() { libc::COPYFILE_QUIT } else { libc::COPYFILE_CONTINUE }
    }

    let name = |p: &Path| CString::new(p.as_os_str().as_bytes()).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput));
    let (source, target) = (name(from)?, name(to)?);
    let mut context = Context { progress, reported: 0 };
    let flags = libc::COPYFILE_METADATA | libc::COPYFILE_DATA | libc::COPYFILE_CLONE;
    let done = unsafe {
        let state = libc::copyfile_state_alloc();
        let callback: extern "C" fn(c_int, c_int, libc::copyfile_state_t, *const c_char, *const c_char, *mut c_void) -> c_int = status;
        libc::copyfile_state_set(state, libc::COPYFILE_STATE_STATUS_CB as u32, (callback as *const ()).cast());
        libc::copyfile_state_set(state, libc::COPYFILE_STATE_STATUS_CTX as u32, (&raw mut context).cast());
        let rc = libc::copyfile(source.as_ptr(), target.as_ptr(), state, flags);
        let error = io::Error::last_os_error();
        libc::copyfile_state_free(state);
        if rc == 0 { Ok(()) } else { Err(error) }
    };
    if progress.is_cancelled() {
        return Err(stopped(to));
    }
    done?;
    // A clone reports no progress of its own.
    let len = std::fs::metadata(to)?.len();
    progress.copied(len.saturating_sub(context.reported));
    Ok(())
}

/// In parts, so that it can stop between them; the permissions follow, as
/// with `std::fs::copy`.
#[cfg(not(target_os = "macos"))]
pub(crate) fn copy_file(from: &Path, to: &Path, progress: &Progress) -> io::Result<()> {
    use std::io::{Read, Write};
    let mut source = std::fs::File::open(from)?;
    let permissions = source.metadata()?.permissions();
    let mut target = std::fs::File::create(to)?;
    let mut buffer = vec![0; 1 << 20];
    loop {
        if progress.is_cancelled() {
            drop(target);
            return Err(stopped(to));
        }
        let n = match source.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        target.write_all(&buffer[..n])?;
        progress.copied(n as u64);
    }
    target.set_permissions(permissions)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_whole_copy_counts_every_byte() {
        let tmp = tempfile::tempdir().unwrap();
        let (from, to) = (tmp.path().join("a"), tmp.path().join("b"));
        std::fs::write(&from, vec![5; 3 << 20]).unwrap();
        let progress = Progress::default();
        copy_file(&from, &to, &progress).unwrap();
        assert_eq!(std::fs::read(&to).unwrap(), std::fs::read(&from).unwrap());
        assert_eq!(progress.status().copied, 3 << 20);
    }

    #[test]
    fn a_stopped_copy_leaves_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let (from, to) = (tmp.path().join("a"), tmp.path().join("b"));
        std::fs::write(&from, vec![5; 1 << 20]).unwrap();
        let progress = Progress::default();
        progress.cancel();
        let e = copy_file(&from, &to, &progress).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::Interrupted);
        assert!(!to.exists());
    }
}
