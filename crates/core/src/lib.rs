//! FolderAI core: paths, listings, scans, file operations and what is
//! exchanged with the local model. Nothing here depends on the UI.

pub mod agent;
pub mod archive;
pub mod edit;
pub mod ai;
pub mod error;
pub mod history;
pub mod icon;
#[cfg_attr(not(windows), allow(dead_code))]
mod icon_source;
#[cfg_attr(not(windows), allow(dead_code))]
pub mod launch;
pub mod listing;
pub mod ops;
pub mod paths;
pub mod platform;
pub mod preview;
pub mod progress;
pub mod scan;
pub mod search;
pub mod settings;
pub mod shell_menu;
pub mod transfer;
pub mod update;
#[cfg_attr(not(windows), allow(dead_code))]
mod virtual_files;
pub mod watch;

pub use error::{Code, Error, Result};
pub use paths::PathKey;

use std::sync::{Mutex, MutexGuard, PoisonError};

/// Locks a mutex; a panic elsewhere must not take file browsing down with it.
pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}
