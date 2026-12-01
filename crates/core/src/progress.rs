//! How far a long operation is, and a way to stop it.

use crate::{lock, Code, Result};
use serde::Serialize;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

#[derive(Clone, Debug, Default, Serialize)]
pub struct Status {
    /// Finished and total items, as the user selected them.
    pub done: usize,
    pub items: usize,
    /// Copied and total bytes. The total is missing while it is being counted
    /// and when nothing has to be copied.
    pub copied: u64,
    pub bytes: Option<u64>,
    /// Name of the file or folder being worked on.
    pub current: String,
}

#[derive(Default)]
pub struct Progress {
    status: Mutex<Status>,
    cancelled: AtomicBool,
}

impl Progress {
    pub fn status(&self) -> Status {
        lock(&self.status).clone()
    }

    /// What is already finished stays as it is.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    pub(crate) fn check(&self) -> Result<()> {
        if self.is_cancelled() { Err(Code::Cancelled.into()) } else { Ok(()) }
    }

    pub(crate) fn start(&self, items: usize) {
        lock(&self.status).items = items;
    }

    pub(crate) fn expect(&self, bytes: u64) {
        lock(&self.status).bytes = Some(bytes);
    }

    pub(crate) fn working_on(&self, path: &Path) {
        lock(&self.status).current = crate::paths::display_name(path);
    }

    pub(crate) fn copied(&self, bytes: u64) {
        lock(&self.status).copied += bytes;
    }

    pub(crate) fn item_done(&self) {
        lock(&self.status).done += 1;
    }
}
