//! Branch list and the closed set of hardened branch writes.
//!
//! The only git writes Made performs are the three here: switch, create
//! (optionally from a remote-tracking branch, with its upstream) and safe
//! delete. Each is a fixed template of [`BRANCH_WRITE_ARGUMENTS`] followed by
//! the branch name after a separator git cannot read as an option, run by the
//! same hardened runner as the reads with hooks, submodule recursion,
//! editors and credential prompts disabled and with git's normal locks.
use std::{
    ffi::OsString,
    path::Path,
    time::{Duration, Instant},
};

use crate::{
    git::{is_read_only_git_args, GitCommand, GitOutput, GitRunError, GitRunner, Run},
    sanitize::sanitize_display,
};

/// Longest git message kept, in characters.
pub const MAX_MESSAGE_CHARS: usize = 1024;

/// Wall-clock bound for a write on a runner that sets no deadline.
const DEFAULT_WRITE_DEADLINE: Duration = Duration::from_secs(60);

/// Wall-clock bound for the branch-list read on a runner that sets no
/// deadline.
const DEFAULT_READ_DEADLINE: Duration = Duration::from_secs(30);

/// Output kept from a write, per stream. A write that prints more is not
/// killed halfway; the rest is discarded.
const WRITE_OUTPUT_LIMIT: u64 = 64 * 1024;

/// Why a switch was refused because of repository-defined file filters.
pub const FILE_FILTERS_MESSAGE: &str = "This repository defines its own file filters, so Made will not switch branches here. You can switch in the terminal.";

const SWITCH_ARGS: &[&str] = &[
    "switch",
    "--quiet",
    "--no-guess",
    "--no-recurse-submodules",
    "--end-of-options",
];
const CREATE_ARGS: &[&str] = &[
    "switch",
    "--quiet",
    "--no-recurse-submodules",
    "--no-track",
    "--create",
];
const CREATE_TRACKING_ARGS: &[&str] = &[
    "switch",
    "--quiet",
    "--no-recurse-submodules",
    "--track",
    "--create",
];
const DELETE_ARGS: &[&str] = &["branch", "-d", "--end-of-options"];

/// The complete set of git writes: no other write argument vector is run.
pub const BRANCH_WRITE_ARGUMENTS: &[&[&str]] =
    &[SWITCH_ARGS, CREATE_ARGS, CREATE_TRACKING_ARGS, DELETE_ARGS];

/// Whether `args` is one of the fixed branch write templates.
pub fn is_branch_write_args(args: &[&str]) -> bool {
    BRANCH_WRITE_ARGUMENTS.contains(&args)
}

/// One local branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalBranch {
    /// Branch name without `refs/heads/`.
    pub name: String,
    /// Full ref of its upstream, such as `refs/remotes/origin/main`.
    pub upstream: Option<String>,
}

/// One remote-tracking branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteBranch {
    /// Remote name.
    pub remote: String,
    /// Branch name on that remote.
    pub name: String,
}

/// The repository's branches as already known; nothing is fetched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchList {
    /// The checked-out branch; `None` on a detached HEAD.
    pub current: Option<String>,
    /// Local branches, the current one first and the rest by name.
    pub locals: Vec<LocalBranch>,
    /// Remote-tracking branches by `remote/name`, without a remote's
    /// symbolic `HEAD`.
    pub remotes: Vec<RemoteBranch>,
}

/// Outcome of a branch-list read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BranchListRead {
    /// Git answered.
    Ready(BranchList),
    /// The read failed or git could not run.
    Unavailable {
        /// Why.
        reason: String,
    },
}

/// One branch write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BranchWrite {
    /// Switch to the existing local branch `name`.
    Switch {
        /// Local branch name.
        name: String,
    },
    /// Act on the remote-tracking branch `{remote}/{name}`: create the local
    /// branch `name` tracking it and switch, switch to the local branch that
    /// already tracks it, or refuse.
    SwitchRemote {
        /// Remote name.
        remote: String,
        /// Branch name on the remote.
        name: String,
    },
    /// Create `name` at the current commit and switch to it.
    Create {
        /// New branch name.
        name: String,
    },
    /// Delete the local branch `name` only when git considers it merged.
    Delete {
        /// Local branch name.
        name: String,
    },
}

/// Outcome of a branch write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BranchOutcome {
    /// Git did it.
    Done,
    /// Nothing to do: the branch is already checked out.
    Unchanged,
    /// Git refused; its message, sanitized and bounded.
    Refused {
        /// Git's message or Made's exact refusal text.
        message: String,
    },
    /// The repository defines its own file filters; see
    /// [`FILE_FILTERS_MESSAGE`]. Nothing was written.
    FileFilters,
    /// The name was refused before anything was written.
    Invalid {
        /// Why.
        reason: String,
    },
    /// Git could not run or did not finish in time; read the branches again.
    Unavailable {
        /// Why.
        reason: String,
    },
}

impl GitRunner {
    /// Read the branch list of the repository at `directory`: local heads
    /// with their upstream, the remote-tracking branches the repository
    /// already knows (a remote's symbolic `HEAD` excluded) and the current
    /// branch. Two fixed reads of the closed read set under the hardening of
    /// every read; nothing is fetched.
    pub fn read_branches(&self, directory: &Path) -> BranchListRead {
        let limits = self.limits();
        let deadline = Some(Instant::now() + limits.deadline.unwrap_or(DEFAULT_READ_DEADLINE));
        let cap = Some(
            limits
                .max_output_bytes
                .unwrap_or(crate::protocol::MAX_GIT_BYTES),
        );
        let list = match self.read_fixed(GitCommand::BranchList, directory, deadline, cap) {
            Ok(output) => output,
            Err(error) => return unavailable_list(&error),
        };
        let current = match self.read_fixed(GitCommand::BranchCurrent, directory, deadline, cap) {
            Ok(output) => Some(String::from_utf8_lossy(&output.stdout).trim().to_owned())
                .filter(|name| !name.is_empty()),
            // `symbolic-ref -q` exits 1, quietly, on a detached HEAD.
            Err(GitRunError::Failed {
                code: Some(1),
                stderr,
            }) if stderr.is_empty() => None,
            Err(error) => return unavailable_list(&error),
        };
        let remotes = match self.read_fixed(GitCommand::RemoteList, directory, deadline, cap) {
            Ok(output) => output,
            Err(error) => return unavailable_list(&error),
        };
        let remote_names: Vec<&str> = std::str::from_utf8(&remotes.stdout)
            .unwrap_or_default()
            .lines()
            .filter(|name| !name.is_empty())
            .collect();
        BranchListRead::Ready(parse_branches(&list.stdout, current, &remote_names))
    }

    fn read_fixed(
        &self,
        command: GitCommand,
        directory: &Path,
        deadline: Option<Instant>,
        cap: Option<u64>,
    ) -> Result<GitOutput, GitRunError> {
        if !is_read_only_git_args(command.args()) {
            return Err(GitRunError::Rejected);
        }
        let run = Run::read(command.args(), &[], cap);
        self.spawn(&run, &[], directory, false, deadline)
    }

    /// Run one branch write in the repository at `directory`.
    ///
    /// A switch, and the creation of a branch from a remote-tracking branch
    /// (which includes a switch), first read the filter-driver scopes and are
    /// refused with [`BranchOutcome::FileFilters`], before anything is
    /// created, when the repository defines a driver, when git cannot report
    /// scopes and any driver is configured, or when the read fails: a driver
    /// is never neutralized for a switch because that would write unfiltered
    /// content. Creating a branch at the current commit changes no file and
    /// deleting a branch checks nothing out, so neither is gated.
    ///
    /// Git's own refusals (a dirty tree, a branch in another worktree, a
    /// branch that is not fully merged, an invalid or existing name) are
    /// returned as [`BranchOutcome::Refused`]; nothing is forced, stashed or
    /// retried. A switch that needs an object a partial clone lacks cannot
    /// fetch it; git reports the error but exits successfully, and that is
    /// also [`BranchOutcome::Refused`] with git's message, so callers read the
    /// branches again rather than assume the tree is unchanged.
    pub fn write_branch(&self, directory: &Path, write: &BranchWrite) -> BranchOutcome {
        let deadline = Instant::now() + self.limits().deadline.unwrap_or(DEFAULT_WRITE_DEADLINE);
        match write {
            BranchWrite::Switch { name } => {
                if let Err(reason) = check_name(name) {
                    return BranchOutcome::Invalid { reason };
                }
                self.switch_to(directory, name, deadline)
            }
            BranchWrite::Create { name } => {
                if let Err(reason) = check_name(name) {
                    return BranchOutcome::Invalid { reason };
                }
                self.run_write(CREATE_ARGS, vec![name.into()], directory, deadline)
            }
            BranchWrite::Delete { name } => {
                if let Err(reason) = check_name(name) {
                    return BranchOutcome::Invalid { reason };
                }
                self.run_write(DELETE_ARGS, vec![name.into()], directory, deadline)
            }
            BranchWrite::SwitchRemote { remote, name } => {
                for part in [remote, name] {
                    if let Err(reason) = check_name(part) {
                        return BranchOutcome::Invalid { reason };
                    }
                }
                self.switch_to_remote(directory, remote, name, deadline)
            }
        }
    }

    fn switch_to(&self, directory: &Path, name: &str, deadline: Instant) -> BranchOutcome {
        if let Err(outcome) = self.allow_switch(directory, deadline) {
            return outcome;
        }
        self.run_write(SWITCH_ARGS, vec![name.into()], directory, deadline)
    }

    /// `{remote}/{name}`: switch to the local branch that tracks it, create
    /// that branch tracking it, or refuse. Creating and switching is one git
    /// command that creates nothing when the checkout is refused, so a
    /// refusal leaves no new branch.
    fn switch_to_remote(
        &self,
        directory: &Path,
        remote: &str,
        name: &str,
        deadline: Instant,
    ) -> BranchOutcome {
        let list = match self.read_branches(directory) {
            BranchListRead::Ready(list) => list,
            BranchListRead::Unavailable { reason } => return BranchOutcome::Unavailable { reason },
        };
        if !list
            .remotes
            .iter()
            .any(|branch| branch.remote == remote && branch.name == name)
        {
            return BranchOutcome::Invalid {
                reason: bounded(&format!("{remote}/{name} is not a known remote branch.")),
            };
        }
        let upstream = format!("refs/remotes/{remote}/{name}");
        match list.locals.iter().find(|branch| branch.name == name) {
            Some(local) if local.upstream.as_deref() == Some(upstream.as_str()) => {
                if list.current.as_deref() == Some(name) {
                    BranchOutcome::Unchanged
                } else {
                    self.switch_to(directory, name, deadline)
                }
            }
            Some(_) => BranchOutcome::Refused {
                message: bounded(&format!(
                    "A local branch named {name} already exists and does not track {remote}/{name}."
                )),
            },
            None => {
                if let Err(outcome) = self.allow_switch(directory, deadline) {
                    return outcome;
                }
                self.run_write(
                    CREATE_TRACKING_ARGS,
                    vec![name.into(), "--end-of-options".into(), upstream.into()],
                    directory,
                    deadline,
                )
            }
        }
    }

    /// Whether a switch may run: no filter driver is controlled by the
    /// repository. See [`Self::write_branch`].
    fn allow_switch(&self, directory: &Path, deadline: Instant) -> Result<(), BranchOutcome> {
        match self.repository_filter_drivers(directory, false, Some(deadline)) {
            Ok(drivers) if drivers.is_empty() => Ok(()),
            Err(GitRunError::Spawn(error)) => Err(BranchOutcome::Unavailable {
                reason: bounded(&format!("could not start git: {error}")),
            }),
            Err(GitRunError::Deadline) => Err(timed_out()),
            Ok(_) | Err(_) => Err(BranchOutcome::FileFilters),
        }
    }

    fn run_write(
        &self,
        template: &'static [&'static str],
        operands: Vec<OsString>,
        directory: &Path,
        deadline: Instant,
    ) -> BranchOutcome {
        if !is_branch_write_args(template) {
            return BranchOutcome::Unavailable {
                reason: GitRunError::Rejected.to_string(),
            };
        }
        let run = Run {
            args: template,
            operands: &operands,
            write: true,
            max_output_bytes: Some(
                self.limits()
                    .max_output_bytes
                    .map_or(WRITE_OUTPUT_LIMIT, |cap| cap.min(WRITE_OUTPUT_LIMIT)),
            ),
            truncate_output: true,
            exit_one_is_output: false,
            literal_pathspecs: false,
        };
        match self.spawn(&run, &[], directory, false, Some(deadline)) {
            // Git exits 0 for a switch that could not read an object of a
            // partial clone (lazy fetching is off), but says so on stderr.
            Ok(output) if reports_failure(&output.stderr) => BranchOutcome::Refused {
                message: bounded(&output.stderr),
            },
            Ok(_) => BranchOutcome::Done,
            Err(GitRunError::Failed { stderr, .. }) => BranchOutcome::Refused {
                message: if stderr.is_empty() {
                    "Git refused the operation.".to_owned()
                } else {
                    bounded(&stderr)
                },
            },
            Err(GitRunError::Deadline) => timed_out(),
            Err(error) => BranchOutcome::Unavailable {
                reason: bounded(&error.to_string()),
            },
        }
    }
}

/// Whether git reported an error or a fatal condition on a run that exited 0.
fn reports_failure(stderr: &str) -> bool {
    stderr
        .lines()
        .any(|line| line.starts_with("error:") || line.starts_with("fatal:"))
}

fn timed_out() -> BranchOutcome {
    BranchOutcome::Unavailable {
        reason: "Git did not finish in time; the branch state is unknown until it is read again."
            .to_owned(),
    }
}

fn unavailable_list(error: &GitRunError) -> BranchListRead {
    BranchListRead::Unavailable {
        reason: bounded(&error.to_string()),
    }
}

/// Git's text for display: whitespace collapsed, controls removed, bounded.
fn bounded(text: &str) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    sanitize_display(&collapsed, MAX_MESSAGE_CHARS)
}

/// A name Made will hand to git: non-empty, not an option and without
/// control characters. Git decides everything else (`bad..name`, an existing
/// branch), and writes nothing when it refuses.
fn check_name(name: &str) -> Result<(), String> {
    if name.trim().is_empty() {
        Err("Enter a branch name.".to_owned())
    } else if name.starts_with('-') {
        Err("A branch name cannot start with a dash.".to_owned())
    } else if name.chars().any(char::is_control) {
        Err("A branch name cannot contain control characters.".to_owned())
    } else {
        Ok(())
    }
}

/// Parse `for-each-ref` records (`refname NUL symref NUL upstream`). A record
/// that is not UTF-8 is skipped, so a name shown is exactly the name acted on.
///
/// A remote-tracking ref belongs to the longest configured remote name that
/// prefixes it; a ref under no configured remote is left out.
fn parse_branches(output: &[u8], current: Option<String>, remote_names: &[&str]) -> BranchList {
    let mut locals = Vec::new();
    let mut remotes = Vec::new();
    for record in output.split(|byte| *byte == b'\n') {
        let Ok(record) = std::str::from_utf8(record) else {
            continue;
        };
        let mut fields = record.split('\0');
        let (Some(refname), Some(symref), Some(upstream)) =
            (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        if let Some(name) = refname.strip_prefix("refs/heads/") {
            if !name.is_empty() {
                locals.push(LocalBranch {
                    name: name.to_owned(),
                    upstream: Some(upstream.to_owned()).filter(|upstream| !upstream.is_empty()),
                });
            }
        } else if let Some(rest) = refname.strip_prefix("refs/remotes/") {
            // A remote's `HEAD` is a symbolic ref to its default branch.
            if !symref.is_empty() {
                continue;
            }
            let owner = remote_names
                .iter()
                .filter_map(|remote| {
                    let name = rest.strip_prefix(remote)?.strip_prefix('/')?;
                    (!name.is_empty()).then_some((*remote, name))
                })
                .max_by_key(|(remote, _)| remote.len());
            if let Some((remote, name)) = owner {
                remotes.push(RemoteBranch {
                    remote: remote.to_owned(),
                    name: name.to_owned(),
                });
            }
        }
    }
    // A branch with no commit has no ref yet; it is still the current one.
    if let Some(name) = &current {
        if !locals.iter().any(|branch| &branch.name == name) {
            locals.push(LocalBranch {
                name: name.clone(),
                upstream: None,
            });
        }
    }
    locals.sort_by(|a, b| a.name.cmp(&b.name));
    if let Some(name) = &current {
        if let Some(at) = locals.iter().position(|branch| &branch.name == name) {
            let branch = locals.remove(at);
            locals.insert(0, branch);
        }
    }
    remotes.sort_by(|a, b| (&a.remote, &a.name).cmp(&(&b.remote, &b.name)));
    BranchList {
        current,
        locals,
        remotes,
    }
}
