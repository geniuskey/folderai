//! How far a long operation is, and a way to stop it.

use crate::{lock, paths::PathKey, Code, Result};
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
    /// What the assistant has done so far.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub trail: Vec<Event>,
    /// What the assistant is saying right now, as far as it has come.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub writing: String,
    /// The assistant's to-do list.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub plan: Vec<PlanStep>,
    /// Changes wait for the user to decide.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub pending: bool,
}

/// Something the assistant did during a request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Event {
    Say { text: String },
    Look(Look),
    /// Changes that the user decided on. `batch` counts them from 0, and
    /// `moved` has the folders that went elsewhere.
    Changes { batch: usize, steps: usize, done: usize, failed: usize, declined: bool, moved: Vec<(PathKey, PathKey)> },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PlanStep {
    pub step: String,
    pub done: bool,
}

/// One look around by the assistant. An empty target is the open folder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Look {
    pub action: &'static str,
    pub target: String,
    pub found: Option<usize>,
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

    /// As `status`, with only the events after the first `seen`: the trail
    /// only ever grows, so those who follow it need not take it all again.
    pub fn status_from(&self, seen: usize) -> Status {
        let status = lock(&self.status);
        Status {
            trail: status.trail.get(seen..).unwrap_or_default().to_vec(),
            writing: status.writing.clone(),
            plan: status.plan.clone(),
            current: status.current.clone(),
            ..*status
        }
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

    pub(crate) fn happened(&self, event: Event) {
        let mut status = lock(&self.status);
        status.writing.clear();
        status.trail.push(event);
    }

    pub(crate) fn writing(&self, text: String) {
        lock(&self.status).writing = text;
    }

    pub(crate) fn planned(&self, plan: &[PlanStep]) {
        lock(&self.status).plan = plan.to_vec();
    }

    /// Marks that the user is being waited for, or no longer.
    pub fn waiting(&self, pending: bool) {
        lock(&self.status).pending = pending;
    }

    pub(crate) fn copied(&self, bytes: u64) {
        lock(&self.status).copied += bytes;
    }

    pub(crate) fn item_done(&self) {
        lock(&self.status).done += 1;
    }
}
