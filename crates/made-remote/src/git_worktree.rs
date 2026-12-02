//! The two worktree writes Made performs: removing a linked worktree, and
//! adding one with a new branch.
//!
//! The removal is the fixed vector of [`WORKTREE_REMOVE_ARGUMENTS`] followed by the path
//! of a worktree the repository itself lists, never its main one, run by the
//! same hardened runner as the branch writes with hooks, submodule recursion
//! and editors disabled. It never forces: git refuses a worktree that is locked,
//! holds a submodule, or has modified or untracked files. Git does not count
//! ignored files, and removes them with the worktree. The branch that was
//! checked out stays.
//!
//! The addition is the fixed vector of [`WORKTREE_ADD_ARGUMENTS`] followed by
//! a validated branch name, a path the runner derives itself from the
//! repository's main worktree ([`new_worktree_path`]) and the full ref of a
//! branch the repository lists. It creates the branch with no upstream, never
//! forces and never fetches. Made moves, locks and prunes no worktree.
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
        bounded, check_name, quitting, BranchListRead, BranchOutcome, WriteControl,
        DEFAULT_READ_DEADLINE, DEFAULT_WRITE_DEADLINE, HOOKS_MESSAGE, MAX_MESSAGE_CHARS,
        WRITE_OUTPUT_LIMIT,
    },
};

// The path is absolute, so it never reads as an option.
/// The fixed arguments of the removal. No other worktree write is run.
pub const WORKTREE_REMOVE_ARGUMENTS: &[&str] = &["worktree", "remove"];

// `-b` takes the next operand as the branch name, which never starts with a
// dash; the path is absolute and the start point a full ref.
/// The fixed arguments of the addition. No other worktree write is run.
pub const WORKTREE_ADD_ARGUMENTS: &[&str] = &[
    "worktree",
    "add",
    "--quiet",
    "--no-track",
    "--no-guess-remote",
    "-b",
];

/// Why an addition was refused because the repository defines its own file
/// filters, which a checkout would run.
pub const WORKTREE_FILTERS_MESSAGE: &str = "This repository defines its own file filters, so Made will not create a worktree here. You can create it in the terminal.";

/// Why an addition was refused for a repository whose first worktree is bare.
pub const WORKTREE_NO_MAIN_MESSAGE: &str = "This repository has no main worktree folder.";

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

/// Whether two worktree paths name the same place as spelled, on Windows
/// also across git's `C:/x` and the system's `C:\x` or `\\?\C:\x`.
pub fn same_worktree_path(a: &Path, b: &Path) -> bool {
    a == b
        || spelled_alike(
            a,
            b,
            made_platform::PlatformFamily::current() == made_platform::PlatformFamily::Windows,
        )
}

/// The branch a new worktree starts from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum WorktreeBase {
    /// A local branch.
    Local {
        /// Branch name without `refs/heads/`.
        name: String,
    },
    /// A remote-tracking branch `{remote}/{name}`.
    Remote {
        /// Remote name.
        remote: String,
        /// Branch name on the remote.
        name: String,
    },
}

impl WorktreeBase {
    /// The full ref git is given.
    fn full_ref(&self) -> String {
        match self {
            Self::Local { name } => format!("refs/heads/{name}"),
            Self::Remote { remote, name } => format!("refs/remotes/{remote}/{name}"),
        }
    }

    /// Whether `list` has this branch.
    fn listed_in(&self, list: &crate::git_branch::BranchList) -> bool {
        match self {
            Self::Local { name } => list.locals.iter().any(|branch| &branch.name == name),
            Self::Remote { remote, name } => list
                .remotes
                .iter()
                .any(|branch| &branch.remote == remote && &branch.name == name),
        }
    }

    /// Whether every name fits in a message bound.
    pub(crate) fn is_bounded(&self) -> bool {
        match self {
            Self::Local { name } => name.len() <= MAX_MESSAGE_CHARS,
            Self::Remote { remote, name } => {
                remote.len() <= MAX_MESSAGE_CHARS && name.len() <= MAX_MESSAGE_CHARS
            }
        }
    }
}

/// What adding a worktree came to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum WorktreeAddition {
    /// Git created it at `path`.
    Added {
        /// Where, as the runner derived it.
        path: PathBuf,
    },
    /// Git, or Made, refused; nothing was created.
    Refused {
        /// Why, sanitized and bounded.
        message: String,
    },
    /// The name was refused before git ran.
    Invalid {
        /// Why.
        reason: String,
    },
    /// Git could not run or its result is not known; read the list again.
    Unavailable {
        /// Why, sanitized and bounded.
        reason: String,
    },
}

impl WorktreeAddition {
    /// What to tell the user, when it was not added.
    pub fn message(&self) -> Option<&str> {
        match self {
            Self::Added { .. } => None,
            Self::Refused { message } => Some(message),
            Self::Invalid { reason } | Self::Unavailable { reason } => Some(reason),
        }
    }

    /// Whether its text is within the bound every message keeps, and its
    /// path within the bound of a path on the wire.
    pub(crate) fn is_bounded(&self) -> bool {
        match self {
            Self::Added { path } => path.as_os_str().len() <= crate::protocol::MAX_PATH_BYTES,
            _ => self
                .message()
                .is_none_or(|text| text.chars().count() <= MAX_MESSAGE_CHARS),
        }
    }
}

/// The folder name of a new worktree for branch `name`: every `/` becomes
/// `-`. `None` when that would name no folder of its own.
fn worktree_folder(name: &str) -> Option<String> {
    let folder = name.replace('/', "-");
    (!folder.is_empty() && folder != "." && folder != ".." && !folder.contains('\\'))
        .then_some(folder)
}

/// Whether Made hands `name` to git as the branch of a new worktree: a name
/// [`check_name`] accepts whose folder ([`new_worktree_path`]) is a folder of
/// its own. Git decides the rest.
pub fn check_worktree_name(name: &str) -> Result<(), String> {
    check_name(name)?;
    if worktree_folder(name).is_none() {
        return Err("This name does not make a folder name.".to_owned());
    }
    Ok(())
}

/// Where a new worktree for branch `name` goes, beside the repository's main
/// worktree at `main`: `<parent>/worktrees/<main folder name>/<name with each
/// "/" as "-">`. `None` when `main` has no parent or name, or the name makes
/// no folder of its own.
pub fn new_worktree_path(main: &Path, name: &str) -> Option<PathBuf> {
    let folder = worktree_folder(name)?;
    let parent = main.parent()?;
    let project = main.file_name()?;
    Some(parent.join("worktrees").join(project).join(folder))
}

fn added_unavailable(error: &GitRunError) -> WorktreeAddition {
    WorktreeAddition::Unavailable {
        reason: bounded(&match error {
            GitRunError::Spawn(error) => format!("could not start git: {error}"),
            GitRunError::Deadline => {
                "Git did not finish in time; read the worktrees again to see what was created."
                    .to_owned()
            }
            error => error.to_string(),
        }),
    }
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

impl GitRunner {
    /// Add a worktree with the new branch `name` at `base` to the repository
    /// of the working tree at `directory`.
    ///
    /// The path is derived from the main worktree the repository lists
    /// ([`new_worktree_path`]) and `base` must be one of the branches it
    /// lists, so a caller names neither a folder nor a revision. Because it
    /// checks files out, it is refused as a branch switch is when the
    /// repository defines its own filter drivers; hooks are disabled as for
    /// every write. Git's refusals (an existing branch, a folder that is not
    /// empty, an invalid name) leave nothing created.
    pub fn add_worktree(
        &self,
        directory: &Path,
        name: &str,
        base: &WorktreeBase,
        control: &WriteControl<'_>,
    ) -> WorktreeAddition {
        if let Err(reason) = check_worktree_name(name) {
            return WorktreeAddition::Invalid { reason };
        }
        let parts: Vec<&str> = match base {
            WorktreeBase::Local { name } => vec![name],
            WorktreeBase::Remote { remote, name } => vec![remote, name],
        };
        for part in parts {
            if let Err(reason) = check_name(part) {
                return WorktreeAddition::Invalid { reason };
            }
        }
        if quitting(control) {
            return added_unavailable(&GitRunError::Aborted);
        }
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
            Err(error) => return added_unavailable(&error),
        };
        let Ok(listed) = std::str::from_utf8(&listed) else {
            return refused_addition("This repository's worktree paths cannot be read exactly.");
        };
        let records = parse_worktree_records(listed);
        let main = match records.first() {
            Some((_, true)) => return refused_addition(WORKTREE_NO_MAIN_MESSAGE),
            Some((entry, false)) if entry.path.is_absolute() => entry.path.clone(),
            _ => return refused_addition("This repository's main worktree cannot be read."),
        };
        let Some(path) = new_worktree_path(&main, name) else {
            return refused_addition("A worktree folder cannot be placed beside this repository.");
        };
        // Git creates the branch before it looks at the folder, and keeps it
        // when the folder is refused, so the folder, a worktree registered
        // there and the branch are all checked first.
        let windows =
            made_platform::PlatformFamily::current() == made_platform::PlatformFamily::Windows;
        if records
            .iter()
            .any(|(entry, _)| entry.path == path || spelled_alike(&entry.path, &path, windows))
        {
            return WorktreeAddition::Refused {
                message: bounded(&format!(
                    "A worktree is already registered at {}.",
                    path.display()
                )),
            };
        }
        if std::fs::symlink_metadata(&path).is_ok() {
            return WorktreeAddition::Refused {
                message: bounded(&format!("Something already exists at {}.", path.display())),
            };
        }
        match self.read_branches_abortable(directory, control.abort) {
            BranchListRead::Ready(list) if list.locals.iter().any(|branch| branch.name == name) => {
                return WorktreeAddition::Refused {
                    message: bounded(&format!("A branch named {name} already exists.")),
                }
            }
            BranchListRead::Ready(list) if base.listed_in(&list) => {}
            BranchListRead::Ready(_) => {
                return WorktreeAddition::Invalid {
                    reason: "The chosen branch is not in this repository any more.".to_owned(),
                }
            }
            BranchListRead::Unavailable { reason } => {
                return WorktreeAddition::Unavailable { reason }
            }
        }
        match self.allow_switch(directory, deadline, control) {
            Ok(()) => {}
            Err(BranchOutcome::FileFilters) => return refused_addition(WORKTREE_FILTERS_MESSAGE),
            Err(outcome) => {
                return WorktreeAddition::Unavailable {
                    reason: outcome_reason(&outcome),
                }
            }
        }
        let overrides = match self.hook_overrides(directory, Some(deadline), control.abort) {
            Ok(overrides) => overrides,
            Err(error @ (GitRunError::Aborted | GitRunError::Spawn(_) | GitRunError::Deadline)) => {
                return added_unavailable(&error)
            }
            Err(_) => return refused_addition(HOOKS_MESSAGE),
        };
        if quitting(control) {
            return added_unavailable(&GitRunError::Aborted);
        }
        // The parent folders are made here, not by git, so a folder that
        // cannot be made refuses before git creates the branch. Those made
        // here are removed again, while empty, when git refuses.
        let made: Vec<PathBuf> = path
            .ancestors()
            .skip(1)
            .take_while(|folder| std::fs::symlink_metadata(folder).is_err())
            .map(Path::to_path_buf)
            .collect();
        if let Some(parent) = path.parent() {
            if let Err(error) = std::fs::create_dir_all(parent) {
                remove_empty(&made);
                return WorktreeAddition::Refused {
                    message: bounded(&format!(
                        "The folder {} cannot be created: {error}.",
                        parent.display()
                    )),
                };
            }
        }
        let deadline = Instant::now()
            + control
                .soft_deadline
                .or(self.limits().deadline)
                .unwrap_or(DEFAULT_WRITE_DEADLINE);
        let operands = [
            OsString::from(name),
            OsString::from(&path),
            OsString::from(base.full_ref()),
        ];
        let run = Run {
            template: Template::AddWorktree,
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
            Ok(_) => WorktreeAddition::Added { path },
            Err(GitRunError::Failed { stderr, .. }) => {
                remove_empty(&made);
                WorktreeAddition::Refused {
                    message: if stderr.is_empty() {
                        "Git refused to create this worktree.".to_owned()
                    } else {
                        bounded(&stderr)
                    },
                }
            }
            Err(error) => added_unavailable(&error),
        }
    }
}

/// Remove, deepest first, the folders this addition made, only while empty.
fn remove_empty(made: &[PathBuf]) {
    for folder in made {
        if std::fs::remove_dir(folder).is_err() {
            break;
        }
    }
}

fn refused_addition(message: &str) -> WorktreeAddition {
    WorktreeAddition::Refused {
        message: message.to_owned(),
    }
}

/// The reason a branch-write gate gave for not going on.
fn outcome_reason(outcome: &BranchOutcome) -> String {
    match outcome {
        BranchOutcome::Refused { message } | BranchOutcome::DoneWithWarning { message } => {
            message.clone()
        }
        BranchOutcome::Invalid { reason } | BranchOutcome::Unavailable { reason } => reason.clone(),
        BranchOutcome::FileFilters => WORKTREE_FILTERS_MESSAGE.to_owned(),
        BranchOutcome::Done | BranchOutcome::Unchanged => {
            "Git did not say whether the worktree was created.".to_owned()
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
