//! The one worktree write Made performs: removing a linked worktree.
//!
//! It is the fixed vector of [`WORKTREE_REMOVE_ARGUMENTS`] followed by the path
//! of a worktree the repository itself lists, never its main one, run by the
//! same hardened runner as the branch writes with hooks, submodule recursion
//! and editors disabled. It never forces: git refuses a worktree that is locked,
//! holds a submodule, or has modified or untracked files. Git does not count
//! ignored files, and removes them with the worktree. The branch that was
//! checked out stays. Made creates, moves, locks and prunes no worktree.
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    time::Instant,
};

use serde::{Deserialize, Serialize};

use crate::{
    git::{
        driver_overrides, parse_worktree_records, GitCommand, GitRunError, GitRunner, Run, Template,
    },
    git_branch::{
        bounded, quitting, WriteControl, DEFAULT_READ_DEADLINE, DEFAULT_WRITE_DEADLINE,
        HOOKS_MESSAGE, MAX_MESSAGE_CHARS, WRITE_OUTPUT_LIMIT,
    },
};

// The path is absolute, so it never reads as an option.
/// The fixed arguments of the removal. No other worktree write is run.
pub const WORKTREE_REMOVE_ARGUMENTS: &[&str] = &["worktree", "remove"];

/// Why git refused a worktree with work in it, in words that do not suggest
/// forcing it.
pub const WORKTREE_DIRTY_MESSAGE: &str =
    "This worktree has modified or untracked files. Commit or discard them first.";

/// What removing a worktree came to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum WorktreeRemoval {
    /// Git removed it.
    Removed,
    /// Git, or Made, refused; nothing was removed unless git says so.
    Refused {
        /// Why, sanitized and bounded.
        message: String,
    },
    /// Git could not run or its result is not known; read the list again.
    Unavailable {
        /// Why, sanitized and bounded.
        reason: String,
    },
}

impl WorktreeRemoval {
    /// What to tell the user, when it was not removed.
    pub fn message(&self) -> Option<&str> {
        match self {
            Self::Removed => None,
            Self::Refused { message } => Some(message),
            Self::Unavailable { reason } => Some(reason),
        }
    }

    /// Whether its text is within the bound every message keeps.
    pub(crate) fn is_bounded(&self) -> bool {
        self.message()
            .is_none_or(|text| text.chars().count() <= MAX_MESSAGE_CHARS)
    }
}

fn refused(message: &str) -> WorktreeRemoval {
    WorktreeRemoval::Refused {
        message: message.to_owned(),
    }
}

fn unavailable(error: &GitRunError) -> WorktreeRemoval {
    WorktreeRemoval::Unavailable {
        reason: bounded(&match error {
            GitRunError::Spawn(error) => format!("could not start git: {error}"),
            GitRunError::Deadline => "Git did not finish in time; nothing was removed.".to_owned(),
            error => error.to_string(),
        }),
    }
}

/// Whether two spellings of an absolute path name the same place without
/// asking the filesystem, which cannot answer for a folder that is gone. On
/// Windows git writes `C:/x/y` where the system writes `C:\x\y` or
/// `\\?\C:\x\y`, and letter case does not matter there. Elsewhere only
/// the filesystem decides.
fn spelled_alike(a: &Path, b: &Path, windows: bool) -> bool {
    if !windows {
        return false;
    }
    let plain = |path: &Path| {
        let text = path.to_string_lossy().replace('\\', "/");
        let text = text.strip_prefix("//?/").unwrap_or(&text);
        text.trim_end_matches('/').to_lowercase()
    };
    plain(a) == plain(b)
}

impl GitRunner {
    /// Remove the linked worktree at `worktree` from the repository of the
    /// working tree at `directory`, which must be another one.
    ///
    /// `worktree` must be a path the repository lists, and not its first, main
    /// one. Git checks what is in it with a status of its own; the filter
    /// drivers the repository controls are disabled for it as for every status
    /// Made reads, which can only make a file look changed.
    pub fn remove_linked_worktree(
        &self,
        directory: &Path,
        worktree: &Path,
        control: &WriteControl<'_>,
    ) -> WorktreeRemoval {
        let deadline = Instant::now() + self.limits().deadline.unwrap_or(DEFAULT_READ_DEADLINE);
        let listed = match self.read_fixed(
            GitCommand::WorktreeList,
            directory,
            Some(deadline),
            Some(
                self.limits()
                    .max_output_bytes
                    .unwrap_or(crate::protocol::MAX_GIT_BYTES),
            ),
            control.abort,
        ) {
            Ok(output) => output.stdout,
            Err(error) => return unavailable(&error),
        };
        // A path that is not UTF-8 would not be listed as it is.
        let Ok(listed) = std::str::from_utf8(&listed) else {
            return refused("This repository's worktree paths cannot be read exactly.");
        };
        let windows =
            made_platform::PlatformFamily::current() == made_platform::PlatformFamily::Windows;
        let same = |path: &Path| {
            path == worktree
                || spelled_alike(path, worktree, windows)
                || matches!(
                    (std::fs::canonicalize(path), std::fs::canonicalize(worktree)),
                    (Ok(a), Ok(b)) if a == b
                )
        };
        let target: PathBuf = match parse_worktree_records(listed)
            .iter()
            .position(|(entry, _)| same(&entry.path))
        {
            None => return refused("This worktree is not in the repository's list any more."),
            Some(0) => return refused("The main worktree cannot be deleted."),
            Some(at) => parse_worktree_records(listed)[at].0.path.clone(),
        };
        if !target.is_absolute() {
            return refused("This worktree's path is not absolute.");
        }
        let mut overrides = match self.hook_overrides(directory, Some(deadline), control.abort) {
            Ok(overrides) => overrides,
            Err(error @ (GitRunError::Aborted | GitRunError::Spawn(_) | GitRunError::Deadline)) => {
                return unavailable(&error)
            }
            Err(_) => return refused(HOOKS_MESSAGE),
        };
        // A worktree can have configuration of its own.
        for place in [directory, target.as_path()] {
            if !place.is_dir() {
                continue;
            }
            match self.repository_filter_drivers(place, false, Some(deadline), control.abort) {
                Ok(drivers) => overrides.extend(driver_overrides(drivers)),
                Err(
                    error @ (GitRunError::Aborted | GitRunError::Spawn(_) | GitRunError::Deadline),
                ) => return unavailable(&error),
                Err(error) => {
                    return WorktreeRemoval::Refused {
                        message: bounded(&error.to_string()),
                    }
                }
            }
        }
        if quitting(control) {
            return unavailable(&GitRunError::Aborted);
        }
        let deadline = Instant::now()
            + control
                .soft_deadline
                .or(self.limits().deadline)
                .unwrap_or(DEFAULT_WRITE_DEADLINE);
        let operands = [OsString::from(target)];
        let run = Run {
            template: Template::RemoveWorktree,
            operands: &operands,
            max_output_bytes: Some(WRITE_OUTPUT_LIMIT),
            truncate_output: true,
            exit_one_is_output: false,
            exit_usage_is_output: false,
            any_exit_is_output: false,
            stdin: None,
            literal_pathspecs: false,
            on_deadline: control.on_pending,
            abort: control.abort,
        };
        match self.spawn(&run, &overrides, directory, false, Some(deadline)) {
            Ok(_) => WorktreeRemoval::Removed,
            Err(GitRunError::Failed { stderr, .. })
                if stderr.contains("contains modified or untracked files") =>
            {
                refused(WORKTREE_DIRTY_MESSAGE)
            }
            Err(GitRunError::Failed { stderr, .. }) => WorktreeRemoval::Refused {
                message: if stderr.is_empty() {
                    "Git refused to delete this worktree.".to_owned()
                } else {
                    bounded(&stderr)
                },
            },
            Err(error) => WorktreeRemoval::Unavailable {
                reason: bounded(&error.to_string()),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::spelled_alike;
    use std::path::Path;

    #[test]
    fn git_and_windows_spellings_of_one_path_are_alike_only_on_windows() {
        let git = Path::new("C:/Users/me/made-wt/fix");
        for system in [
            r"C:\Users\me\made-wt\fix",
            r"\\?\C:\Users\Me\made-wt\fix",
            r"c:\users\me\made-wt\fix\",
        ] {
            assert!(spelled_alike(git, Path::new(system), true), "{system}");
            assert!(!spelled_alike(git, Path::new(system), false), "{system}");
        }
        let other = Path::new(r"C:\Users\me\made-wt\fixed");
        assert!(!spelled_alike(git, other, true));
        assert!(!spelled_alike(
            Path::new("/srv/a"),
            Path::new("/srv/b"),
            true
        ));
    }
}
