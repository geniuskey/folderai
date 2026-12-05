//! The Microsoft Store edition: the same exe, run from an MSIX package. The
//! Store updates it, and the package's startup task starts it at sign-in.

use folderai_core::Result;
use std::sync::OnceLock;

/// Whether the app runs from a package, which makes it the Store edition.
pub fn is_packaged() -> bool {
    static PACKAGED: OnceLock<bool> = OnceLock::new();
    *PACKAGED.get_or_init(imp::has_identity)
}

/// Whether Windows started the app at sign-in, through the startup task.
pub fn started_at_login() -> bool {
    is_packaged() && imp::started_at_login()
}

/// Whether the startup task is on. None if it could not be read.
pub fn starts_at_login() -> Option<bool> {
    imp::starts_at_login()
}

/// Turns the startup task on or off. Fails if the user turned it off in
/// Windows' own settings, or a policy decides it, as only Windows can change
/// it then.
pub fn run_at_login(on: bool) -> Result<()> {
    imp::run_at_login(on)
}

#[cfg(windows)]
mod imp {
    use ::windows::core::HSTRING;
    use ::windows::ApplicationModel::Activation::ActivationKind;
    use ::windows::ApplicationModel::{AppInstance, StartupTask, StartupTaskState};
    use ::windows::Win32::Foundation::APPMODEL_ERROR_NO_PACKAGE;
    use ::windows::Win32::Storage::Packaging::Appx::GetCurrentPackageFullName;
    use folderai_core::{Code, Error, Result};

    /// Declared in the package manifest.
    const STARTUP_TASK: &str = "FolderAIStartup";

    pub fn has_identity() -> bool {
        let mut len = 0;
        let found = unsafe { GetCurrentPackageFullName(&mut len, None) };
        found != APPMODEL_ERROR_NO_PACKAGE
    }

    pub fn started_at_login() -> bool {
        AppInstance::GetActivatedEventArgs().and_then(|args| args.Kind()).is_ok_and(|kind| kind == ActivationKind::StartupTask)
    }

    fn task() -> ::windows::core::Result<StartupTask> {
        StartupTask::GetAsync(&HSTRING::from(STARTUP_TASK))?.join()
    }

    pub(super) fn is_on(state: StartupTaskState) -> bool {
        matches!(state, StartupTaskState::Enabled | StartupTaskState::EnabledByPolicy)
    }

    pub fn starts_at_login() -> Option<bool> {
        task().and_then(|task| task.State()).ok().map(is_on)
    }

    pub fn run_at_login(on: bool) -> Result<()> {
        let failed = |e: ::windows::core::Error| Error::new(Code::Io, e.message());
        let task = task().map_err(failed)?;
        let state = if on {
            task.RequestEnableAsync().and_then(|op| op.join()).map_err(failed)?
        } else {
            task.Disable().and_then(|()| task.State()).map_err(failed)?
        };
        if is_on(state) == on { Ok(()) } else { Err(Code::StartupBlocked.into()) }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use ::windows::ApplicationModel::StartupTaskState as State;

    #[test]
    fn a_plain_process_is_not_packaged() {
        assert!(!super::is_packaged());
        assert!(!super::started_at_login());
    }

    #[test]
    fn only_enabled_states_count_as_on() {
        let on = [State::Disabled, State::DisabledByUser, State::Enabled, State::DisabledByPolicy, State::EnabledByPolicy].map(super::imp::is_on);
        assert_eq!(on, [false, false, true, false, true]);
    }
}

#[cfg(not(windows))]
mod imp {
    use folderai_core::{Code, Result};

    pub fn has_identity() -> bool {
        false
    }

    pub fn started_at_login() -> bool {
        false
    }

    pub fn starts_at_login() -> Option<bool> {
        None
    }

    pub fn run_at_login(_on: bool) -> Result<()> {
        Err(Code::Unsupported.into())
    }
}
