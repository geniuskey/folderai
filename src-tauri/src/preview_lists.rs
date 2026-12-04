//! What the preview pane lists: the items in a folder, and the entries in a
//! ZIP file, which can be extracted to hand on like any other files.

use super::{pool, Opened, Shared};
use folderai_core::archive::entries::{self, Contents};
use folderai_core::listing::{Listing, SortBy};
use folderai_core::ops::Report;
use folderai_core::{lock, paths, platform, PathKey, Result};
use std::sync::Arc;
use tauri::{State, WebviewWindow};

/// Like `list_open`, with folders first. Nothing for a folder that only lists
/// its items once a sync provider has fetched them.
#[tauri::command]
pub async fn preview_folder(app: State<'_, Shared>, window: WebviewWindow, path: PathKey) -> Result<Option<Opened>> {
    pool(app, move |app| {
        if platform::needs_recall(&std::fs::metadata(paths::io(&path.0))?) {
            return Ok(None);
        }
        let shown = lock(&app.settings).shown();
        let listing = Listing::open(&path.0, shown, SortBy::Name, false, None)?;
        let opened = Opened { listing: app.id(), total: listing.len(), groups: vec![] };
        lock(&app.listings).insert(opened.listing, Arc::new(listing));
        app.own(opened.listing, &window);
        Ok(Some(opened))
    })
    .await
}

#[tauri::command]
pub async fn archive_list(app: State<'_, Shared>, path: PathKey) -> Result<Contents> {
    pool(app, move |_| entries::list(&path.0)).await
}

/// Extracts entries to a private folder as job `job`. The report's `created`
/// are the extracted items, one for each of `entries`.
#[tauri::command]
pub async fn archive_stage(app: State<'_, Shared>, job: u64, path: PathKey, entries: Vec<String>) -> Result<Report> {
    pool(app, move |app| app.job(job, |progress| entries::stage(&path.0, &entries, progress))).await
}
