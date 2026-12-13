use serde::Serialize;
use std::io;

/// Stable codes; the UI owns the Korean and English wording.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Code {
    NotFound,
    AccessDenied,
    AlreadyExists,
    InvalidName,
    InvalidPath,
    NotADirectory,
    InUse,
    DiskFull,
    RecycleUnavailable,
    IntoItself,
    LinkUnsupported,
    SourceKept,
    Changed,
    Cancelled,
    Expired,
    OutOfScope,
    Protected,
    Overlap,
    Dependent,
    TooMany,
    TooLarge,
    Encrypted,
    Unsupported,
    Offline,
    OpenFailed,
    ExtensionStopped,
    AiDisabled,
    SemanticOff,
    AiEndpoint,
    AiHeader,
    AiConnection,
    AiResponse,
    Update,
    StartupBlocked,
    WebClient,
    CredentialConflict,
    Gvfs,
    NotSynced,
    Unread,
    Io,
}

#[derive(Clone, Debug, Serialize)]
pub struct Error {
    pub code: Code,
    pub detail: String,
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub fn new(code: Code, detail: impl Into<String>) -> Self {
        Self { code, detail: detail.into() }
    }
}

impl From<Code> for Error {
    fn from(code: Code) -> Self {
        Self::new(code, "")
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}: {}", self.code, self.detail)
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        let code = match e.kind() {
            io::ErrorKind::NotFound => Code::NotFound,
            io::ErrorKind::PermissionDenied => Code::AccessDenied,
            io::ErrorKind::AlreadyExists => Code::AlreadyExists,
            io::ErrorKind::NotADirectory => Code::NotADirectory,
            io::ErrorKind::StorageFull => Code::DiskFull,
            io::ErrorKind::InvalidFilename => Code::InvalidName,
            _ if cfg!(windows) && matches!(e.raw_os_error(), Some(32 | 33)) => Code::InUse,
            _ => Code::Io,
        };
        Self::new(code, e.to_string())
    }
}
