//! Folderai core: paths, listings, scans, file operations and the read-only
//! data handed to the local model. Nothing here depends on the UI.

pub mod ai;
pub mod error;
pub mod listing;
pub mod ops;
pub mod paths;
pub mod platform;
pub mod scan;
pub mod settings;

pub use error::{Code, Error, Result};
pub use paths::PathKey;

use std::sync::{Mutex, MutexGuard, PoisonError};

/// Locks a mutex; a panic elsewhere must not take file browsing down with it.
pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}
