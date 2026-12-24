//! FolderAI core: paths, listings, scans, file operations and what is
//! exchanged with the AI model. Nothing here depends on the UI.

pub mod actions;
pub mod agent;
pub mod archive;
pub mod autostart;
pub mod cleanup;
pub mod cloud;
pub mod complete;
pub mod contents;
pub mod data_preview;
pub mod details;
pub mod diagnose;
pub mod dupes;
pub mod edit;
pub mod text_edit;
pub mod ai;
pub mod error;
pub mod folder_sync;
pub mod fulltext;
pub mod git;
mod hint;
pub mod history;
pub mod icon;
pub mod image_info;
#[cfg_attr(not(windows), allow(dead_code))]
mod icon_source;
mod hwp;
pub mod index;
#[cfg_attr(not(windows), allow(dead_code))]
pub mod launch;
pub mod listing;
pub mod mcp;
pub mod network;
pub mod nlsearch;
pub mod ocr;
pub mod ops;
pub mod paths;
pub mod platform;
pub mod preview;
pub mod sqlite_preview;
pub mod progress;
pub mod project_usage;
pub mod query;
pub mod recent;
pub mod resume_copy;
pub mod rules;
pub mod scan;
pub mod scan_cache;
pub mod scan_diff;
pub mod scan_live;
pub mod search;
pub mod semantic;
pub mod settings;
pub mod shell_menu;
pub mod shell_new;
pub mod similar;
pub mod storage_usage;
pub mod tags;
mod text;
pub mod thumbs;
pub mod transfer;
pub mod trend;
pub mod update;
#[cfg_attr(not(windows), allow(dead_code))]
mod virtual_files;
pub mod vision;
pub mod watch;

pub use error::{Code, Error, Result};
pub use paths::PathKey;

use std::sync::{Mutex, MutexGuard, PoisonError};

/// Locks a mutex; a panic elsewhere must not take file browsing down with it.
pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}
