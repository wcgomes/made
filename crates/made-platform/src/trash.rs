//! Operating-system trash for explorer deletes (explorer-editing-and-git-actions,
//! C2).
//!
//! [`move_to_trash`] moves one file, folder or symlink to the platform trash
//! (the macOS Trash, the Windows Recycle Bin, or the freedesktop.org trash, home
//! or per-volume) from where the user can restore it. It never deletes
//! permanently: when the trash is unavailable for the entry's location the call
//! fails and the entry is left exactly where it was.
//!
//! The backend is the `trash` crate with its pure-Rust freedesktop
//! implementation, so Linux needs no desktop library at runtime. On macOS the
//! `NSFileManager` call is used instead of asking the Finder through
//! `osascript`, which needs no Automation permission.

use std::error::Error;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Why an entry was not moved to the trash. In every case nothing was removed.
#[derive(Debug)]
pub enum TrashError {
    /// The path is not an absolute path to an entry that has a name.
    InvalidPath {
        /// Path that was requested.
        path: PathBuf,
    },
    /// The entry does not exist (any more).
    NotFound {
        /// Path that was requested.
        path: PathBuf,
    },
    /// The platform has no usable trash for this location, or refused the move.
    Unavailable {
        /// Path that was requested.
        path: PathBuf,
        /// Reason reported by the platform.
        reason: String,
    },
}

impl fmt::Display for TrashError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidPath { path } => {
                write!(f, "{} is not an absolute path to an entry", path.display())
            }
            Self::NotFound { path } => write!(f, "{} no longer exists", path.display()),
            Self::Unavailable { path, reason } => write!(
                f,
                "the trash is unavailable for {} ({reason}); nothing was removed",
                path.display()
            ),
        }
    }
}

impl Error for TrashError {}

/// Moves `path` to the operating-system trash.
///
/// A symlink is trashed as the link itself and its target is left alone.
///
/// # Errors
///
/// Returns [`TrashError`] when the path is not an absolute path to an existing
/// entry or when the platform cannot trash it; nothing is removed then.
pub fn move_to_trash(path: &Path) -> Result<(), TrashError> {
    if !path.is_absolute() || path.file_name().is_none() {
        return Err(TrashError::InvalidPath {
            path: path.to_path_buf(),
        });
    }
    // `symlink_metadata` so that a dangling or outside-pointing symlink is the
    // entry being trashed, never its target.
    if let Err(error) = fs::symlink_metadata(path) {
        return Err(if error.kind() == io::ErrorKind::NotFound {
            TrashError::NotFound {
                path: path.to_path_buf(),
            }
        } else {
            unavailable(path, &error.to_string())
        });
    }
    context()
        .delete(path)
        .map_err(|error| unavailable(path, &describe(&error)))
}

fn unavailable(path: &Path, reason: &str) -> TrashError {
    TrashError::Unavailable {
        path: path.to_path_buf(),
        reason: reason.to_owned(),
    }
}

/// The backend with the macOS method chosen: `NSFileManager` needs no
/// Automation permission and no `osascript`, unlike asking the Finder.
fn context() -> trash::TrashContext {
    #[cfg(target_os = "macos")]
    {
        use trash::macos::{DeleteMethod, TrashContextExtMacos};
        let mut context = trash::TrashContext::default();
        context.set_delete_method(DeleteMethod::NsFileManager);
        context
    }
    #[cfg(not(target_os = "macos"))]
    {
        trash::TrashContext::default()
    }
}

fn describe(error: &trash::Error) -> String {
    match error {
        trash::Error::Unknown { description } | trash::Error::Os { description, .. } => {
            description.clone()
        }
        #[cfg(all(
            unix,
            not(target_os = "macos"),
            not(target_os = "ios"),
            not(target_os = "android")
        ))]
        trash::Error::FileSystem { path, source } => {
            format!("{source}: {}", path.display())
        }
        other => format!("{other:?}"),
    }
}
