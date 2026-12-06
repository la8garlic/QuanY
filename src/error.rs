//! One error type for the whole crate.
//!
//! Before this module every layer re-exported `files::Result` — a boxed trait object — and the
//! only way to recognise a domain failure was to string-match its `Display` text or to
//! `downcast_ref` back into a concrete type. Both are fragile: a reworded message silently
//! changes behaviour, and a boxed error cannot be matched at all. The variants below name the
//! failures the editor actually branches on, while [`Error::Message`] keeps every other
//! third-party error passing through unchanged.
//!
//! The rendered text of the variants that the frontend inspects is deliberately unchanged:
//! `ui/tabs.ts` detects a version conflict by looking for `"Document version conflict"`, and the
//! external-change message is shown verbatim in the save dialog.
use std::{error::Error as StdError, fmt, io, path::PathBuf};

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug)]
pub enum Error {
    /// A staged patch was expressed against a document version that is no longer current.
    VersionConflict { current: u64, base: u64 },
    /// The caller tried to write through a viewport that is open read-only.
    ReadOnly,
    /// The linked file changed, vanished or was replaced behind the editor's back.
    ExternalChange { path: PathBuf, missing: bool },
    /// A requested window, document, snapshot or snippet does not exist.
    NotFound(String),
    /// The caller supplied something this build cannot accept.
    Validation(String),
    /// Filesystem work failed.
    Io(io::Error),
    /// The library database rejected a statement.
    Db(rusqlite::Error),
    /// Everything else, rendered as-is so no third-party error is ever swallowed.
    Message(String),
}

impl Error {
    pub fn message(message: impl Into<String>) -> Self {
        Self::Message(message.into())
    }

    pub fn validation(message: impl Into<String>) -> Self {
        Self::Validation(message.into())
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::NotFound(message.into())
    }

    pub fn version_conflict(current: u64, base: u64) -> Self {
        Self::VersionConflict { current, base }
    }

    pub fn external_change(path: impl Into<PathBuf>, missing: bool) -> Self {
        Self::ExternalChange {
            path: path.into(),
            missing,
        }
    }

    /// True when the linked file changed on disk, which the save path treats as recoverable:
    /// the editor keeps its recovery copy and reports a conflict instead of failing outright.
    pub fn is_external_change(&self) -> bool {
        matches!(self, Self::ExternalChange { .. })
    }

    /// The Windows error code behind an IO failure, used to retry a file that is momentarily
    /// locked by another process (sharing violation / lock violation).
    pub fn raw_os_error(&self) -> Option<i32> {
        match self {
            Self::Io(error) => error.raw_os_error(),
            _ => None,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::VersionConflict { current, base } => write!(
                f,
                "文档版本冲突 / Document version conflict: base={base}, current={current}"
            ),
            Self::ReadOnly => f.write_str("Cannot edit a read-only tab"),
            // Wording kept byte-identical to the message the editor showed before this module
            // existed; the frontend displays it as-is.
            Self::ExternalChange { .. } => f.write_str(crate::language::tr(
                "磁盘上的原文件已变化，恢复稿已保留。",
                "The original file on disk changed. Your recovery copy is kept.",
            )),
            Self::NotFound(message) | Self::Validation(message) | Self::Message(message) => {
                f.write_str(message)
            }
            Self::Io(error) => error.fmt(f),
            Self::Db(error) => error.fmt(f),
        }
    }
}

impl StdError for Error {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Db(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<rusqlite::Error> for Error {
    fn from(error: rusqlite::Error) -> Self {
        Self::Db(error)
    }
}

impl From<String> for Error {
    fn from(message: String) -> Self {
        Self::Message(message)
    }
}

impl From<&str> for Error {
    fn from(message: &str) -> Self {
        Self::Message(message.to_owned())
    }
}

impl From<Box<dyn StdError + Send + Sync>> for Error {
    fn from(error: Box<dyn StdError + Send + Sync>) -> Self {
        Self::Message(error.to_string())
    }
}

/// Third-party errors the crate forwards but never branches on. Each keeps its own `Display`
/// text, so a user-facing message such as a Tauri shortcut rejection still names the plugin.
macro_rules! forwarded {
    ($($ty:ty),* $(,)?) => {$(
        impl From<$ty> for Error {
            fn from(error: $ty) -> Self {
                Self::Message(error.to_string())
            }
        }
    )*};
}

forwarded!(
    serde_json::Error,
    rusqlite::types::FromSqlError,
    tempfile::PersistError,
    std::string::FromUtf16Error,
    notify::Error,
    regex::Error,
    tauri::Error,
    tauri_plugin_global_shortcut::Error,
    tokio::task::JoinError,
    tokio::sync::mpsc::error::SendError<std::result::Result<(), String>>,
    tokio::sync::mpsc::error::TryRecvError,
    winsafe::co::ERROR,
);

impl From<Error> for String {
    fn from(error: Error) -> Self {
        error.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The frontend retries a save by looking for this text, so the variant must keep it.
    #[test]
    fn a_version_conflict_still_names_itself_for_the_frontend() {
        let error = Error::version_conflict(7, 3);
        assert!(error.to_string().contains("Document version conflict"));
        assert!(matches!(
            error,
            Error::VersionConflict {
                current: 7,
                base: 3
            }
        ));
    }

    #[test]
    fn external_changes_are_recognisable_without_string_matching() {
        let error = Error::external_change(r"C:\notes\a.txt", true);
        assert!(error.is_external_change());
        assert!(!Error::message("other").is_external_change());
        assert!(matches!(error, Error::ExternalChange { missing: true, .. }));
    }

    #[test]
    fn string_and_io_errors_keep_their_own_wording() {
        assert_eq!(Error::from("plain failure").to_string(), "plain failure");
        assert_eq!(
            Error::from("owned failure".to_owned()).to_string(),
            "owned failure"
        );
        let locked = Error::from(io::Error::from_raw_os_error(33));
        assert_eq!(locked.raw_os_error(), Some(33));
        assert!(matches!(locked, Error::Io(_)));
        // An IO error also answers through the standard error trait.
        assert!(std::error::Error::source(&locked).is_some());
    }

    #[test]
    fn database_failures_stay_matchable() {
        let error = Error::from(rusqlite::Error::QueryReturnedNoRows);
        assert!(matches!(error, Error::Db(_)));
        assert!(std::error::Error::source(&error).is_some());
    }

    #[test]
    fn converting_into_a_string_never_loses_the_message() {
        let message: String = Error::validation("bad input").into();
        assert_eq!(message, "bad input");
    }
}
