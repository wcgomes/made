//! Files outside the workspace opened read-only with the user's consent.
//!
//! Known folders of the supported agent TUIs open directly; any other folder
//! is asked about once and the answer is remembered in [`crate::tab_mode`] for
//! this Made session. Nothing here writes or persists.

use std::path::{Path, PathBuf};

use made_platform::{host_platform, Environment, Platform};
use made_remote::protocol::RemotePath;

use crate::rendered_view::DocMode;

/// The root folders of the supported agent TUIs on this machine.
pub(crate) fn local_tui_roots() -> Vec<PathBuf> {
    let Ok(home) = host_platform().home_dir() else {
        return Vec::new();
    };
    made_platform::tui_data_roots(&home, &Environment::current())
}

/// Whether a canonical path is under one of `roots`.
pub(crate) fn under_any(path: &Path, roots: &[PathBuf]) -> bool {
    roots.iter().any(|root| path.starts_with(root))
}

/// Canonical folder to remember for an existing local path: the parent of a
/// file, or the folder itself.
pub(crate) fn canonical_folder(path: &Path) -> Option<PathBuf> {
    let canonical = std::fs::canonicalize(path).ok()?;
    if canonical.is_dir() {
        return Some(canonical);
    }
    canonical.parent().map(Path::to_path_buf)
}

/// What the user is answering about an outside-workspace path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum OutsidePending {
    LocalOpen {
        path: PathBuf,
        folder: PathBuf,
        line: Option<u32>,
    },
    RemoteOpen {
        path: RemotePath,
        folder: RemotePath,
        mode: DocMode,
        line: Option<u32>,
        anchor: Option<String>,
    },
}

/// One outside-workspace question waiting for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OutsidePrompt {
    pub path: String,
    pub folder: String,
    /// The server the folder is on, for a tab over SSH.
    pub server: Option<String>,
    pub pending: OutsidePending,
}

impl OutsidePrompt {
    pub(crate) fn local(path: &Path, folder: &Path, line: Option<u32>) -> Self {
        Self {
            path: path.display().to_string(),
            folder: folder.display().to_string(),
            server: None,
            pending: OutsidePending::LocalOpen {
                path: path.to_path_buf(),
                folder: folder.to_path_buf(),
                line,
            },
        }
    }

    pub(crate) fn remote(
        path: &RemotePath,
        folder: &RemotePath,
        mode: DocMode,
        line: Option<u32>,
        anchor: Option<String>,
    ) -> Self {
        let show = |path: &RemotePath| String::from_utf8_lossy(path.as_bytes()).into_owned();
        Self {
            path: show(path),
            folder: show(folder),
            server: None,
            pending: OutsidePending::RemoteOpen {
                path: path.clone(),
                folder: folder.clone(),
                mode,
                line,
                anchor,
            },
        }
    }
}

/// The parent folder of a remote POSIX path.
pub(crate) fn remote_parent(path: &RemotePath) -> Option<RemotePath> {
    let bytes = path.as_bytes();
    let cut = bytes.iter().rposition(|byte| *byte == b'/')?;
    RemotePath::new(if cut == 0 {
        b"/".to_vec()
    } else {
        bytes[..cut].to_vec()
    })
    .ok()
}
