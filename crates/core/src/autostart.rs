//! Where items run when someone signs in.

use crate::{paths, platform};
use std::path::{Path, PathBuf};

/// The folders whose items run at sign-in, as they are named and as they
/// really are.
pub struct Autostart(Vec<PathBuf>);

impl Autostart {
    pub fn find() -> Self {
        Self::of(platform::autostart_folders())
    }

    pub(crate) fn of(folders: Vec<PathBuf>) -> Self {
        Self(folders.into_iter().flat_map(|f| paths::resolved(&f).into_iter().chain([f])).collect())
    }

    /// Whether an item at `target`, or what it holds, would run at sign-in.
    /// The folders it goes into need not exist yet.
    pub fn holds(&self, target: &Path) -> bool {
        let starts = |t: &Path| self.0.iter().any(|a| paths::is_within(t, a) || paths::is_within(a, t));
        let real = || target.ancestors().skip(1).find_map(|dir| Some(paths::rebase(target, dir, &paths::resolved(dir)?)));
        starts(target) || real().is_some_and(|real| starts(&real))
    }
}
