//! Files outside the workspace opened read-only with the user's consent.
//!
//! Known folders of the supported agent TUIs open directly; any other folder
//! is asked about once and the answer is remembered in [`crate::tab_mode`] for
//! this Made session. Nothing here writes or persists.

use std::path::{Path, PathBuf};

use made_platform::{host_platform, Environment, Platform};
use made_remote::protocol::RemotePath;

use crate::rendered_view::DocMode;
use crate::tab_mode::TabModes;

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

/// Whether the user declined the folder of an existing local file. That holds
/// for every way to the file, also below a folder that was allowed later. The
/// folders of the agents are not asked about: a refusal above them leaves them.
pub(crate) fn declined_local(answers: &TabModes, path: &Path) -> bool {
    canonical_folder(path).is_some_and(|folder| {
        answers.outside_local(&folder) == Some(false) && !under_any(&folder, &local_tui_roots())
    })
}

/// The same for a file of the server of `answers`, whose agents have
/// `tui_roots`.
pub(crate) fn declined_remote(
    answers: &TabModes,
    tui_roots: &[RemotePath],
    path: &RemotePath,
) -> bool {
    !tui_roots.iter().any(|root| path.is_within(root))
        && remote_parent(path)
            .is_some_and(|folder| answers.outside_remote(folder.as_bytes()) == Some(false))
}

/// What the user is answering about an outside-workspace path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum OutsidePending {
    LocalOpen {
        path: PathBuf,
        folder: PathBuf,
        line: Option<u32>,
        anchor: Option<String>,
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
    pub(crate) fn local(
        path: &Path,
        folder: &Path,
        line: Option<u32>,
        anchor: Option<String>,
    ) -> Self {
        Self {
            path: path.display().to_string(),
            folder: folder.display().to_string(),
            server: None,
            pending: OutsidePending::LocalOpen {
                path: path.to_path_buf(),
                folder: folder.to_path_buf(),
                line,
                anchor,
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

/// Where the link `target`, as written in the server's `document`, points when
/// `root` owns the document. `None` when it can name no file.
pub(crate) fn remote_link_target(
    root: &RemotePath,
    document: &RemotePath,
    target: &[u8],
) -> Option<RemotePath> {
    let folder = remote_parent(document)?;
    let base = if target.starts_with(b"/") {
        root
    } else {
        &folder
    };
    let mut parts: Vec<&[u8]> = base
        .as_bytes()
        .split(|byte| *byte == b'/')
        .filter(|part| !part.is_empty())
        .collect();
    let mut names_file = false;
    for part in target.split(|byte| *byte == b'/') {
        names_file = !matches!(part, b"" | b"." | b"..");
        match part {
            b"" | b"." => {}
            b".." => {
                parts.pop()?;
            }
            name => parts.push(name),
        }
    }
    if !names_file {
        return None;
    }
    let mut path = Vec::new();
    for part in parts {
        path.push(b'/');
        path.extend_from_slice(part);
    }
    RemotePath::new(path).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_remote_link_names_a_file_beside_its_document_or_under_the_root() {
        let path = |text: &str| RemotePath::new(text.as_bytes().to_vec()).unwrap();
        let (root, document) = (path("/w/repo"), path("/w/repo/docs/a.md"));
        let target = |raw: &str| remote_link_target(&root, &document, raw.as_bytes());
        assert_eq!(target("../../b.md"), Some(path("/w/b.md")));
        assert_eq!(target("./c.md"), Some(path("/w/repo/docs/c.md")));
        assert_eq!(target("/../d.md"), Some(path("/w/d.md")));
        for no_file in ["../..", "../../x/", ".", "../../../../../x"] {
            assert_eq!(target(no_file), None, "{no_file}");
        }
    }
}
