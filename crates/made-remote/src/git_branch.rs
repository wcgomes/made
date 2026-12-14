//! Branch list and the closed set of hardened branch writes.
//!
//! The branch writes Made performs are those here (the discard writes live
//! in [`crate::git_discard`]): switch, create
//! (optionally from a remote-tracking branch, with its upstream), delete, safe
//! or forced, and the deletion of a branch on its remote, which is a network
//! operation and runs as one ([`crate::git_sync`]). Each of the others is a
//! fixed template of [`BRANCH_WRITE_ARGUMENTS`] followed by
//! a branch name validated not to start with a dash, run by the same hardened
//! runner as the reads with hooks (those of the hooks directory and those
//! defined in configuration), submodule recursion, editors and credential
//! prompts disabled and with git's normal locks. A started write is never
//! killed for taking long: see [`WriteControl`].
use std::{
    ffi::OsString,
    path::Path,
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};

use crate::{
    git::{reports_error, GitCommand, GitOutput, GitRunError, GitRunner, Run, Template},
    git_sync::{SyncOutcome, SyncRefusal},
    sanitize::sanitize_display,
};

/// Longest git message kept, in characters.
pub const MAX_MESSAGE_CHARS: usize = 1024;

/// How long a write runs before it is reported as still running, on a runner
/// that sets no deadline and a call that sets no soft deadline.
pub(crate) const DEFAULT_WRITE_DEADLINE: Duration = Duration::from_secs(60);

/// Wall-clock bound for the branch-list read on a runner that sets no
/// deadline.
pub(crate) const DEFAULT_READ_DEADLINE: Duration = Duration::from_secs(30);

/// Output kept from a write, per stream. A write that prints more is not
/// killed halfway; the rest is discarded.
pub(crate) const WRITE_OUTPUT_LIMIT: u64 = 64 * 1024;

/// Why a switch was refused because of repository-defined file filters.
pub const FILE_FILTERS_MESSAGE: &str = "This repository defines its own file filters, so Made will not switch branches here. You can switch in the terminal.";

// `git switch` of git 2.24 to 2.43 does not take `--end-of-options`, so the
// switch templates end where the name begins; names are validated not to start
// with a dash and the start point of a tracking create is a full
// `refs/remotes/...` ref.
const SWITCH_ARGS: &[&str] = &["switch", "--quiet", "--no-guess", "--no-recurse-submodules"];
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
const FORCE_DELETE_ARGS: &[&str] = &["branch", "-D", "--end-of-options"];

/// The complete set of local branch writes: no other argument vector is run.
pub const BRANCH_WRITE_ARGUMENTS: &[&[&str]] = &[
    SWITCH_ARGS,
    CREATE_ARGS,
    CREATE_TRACKING_ARGS,
    DELETE_ARGS,
    FORCE_DELETE_ARGS,
];

/// The branch writes as a type: the runner starts only a [`Template`], so the
/// closed set is enforced by the type and not by comparing argument text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BranchTemplate {
    /// Switch to an existing local branch.
    Switch,
    /// Create a branch at the current commit and switch to it.
    Create,
    /// Create a branch tracking a remote-tracking branch and switch to it.
    CreateTracking,
    /// Delete a merged local branch.
    Delete,
    /// Delete a local branch, merged or not.
    ForceDelete,
}

impl BranchTemplate {
    /// The fixed argument vector.
    pub(crate) const fn args(self) -> &'static [&'static str] {
        match self {
            Self::Switch => SWITCH_ARGS,
            Self::Create => CREATE_ARGS,
            Self::CreateTracking => CREATE_TRACKING_ARGS,
            Self::Delete => DELETE_ARGS,
            Self::ForceDelete => FORCE_DELETE_ARGS,
        }
    }
}

/// Whether `args` is one of the fixed branch write templates.
pub fn is_branch_write_args(args: &[&str]) -> bool {
    BRANCH_WRITE_ARGUMENTS.contains(&args)
}

/// One local branch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalBranch {
    /// Branch name without `refs/heads/`.
    pub name: String,
    /// Full ref of its upstream, such as `refs/remotes/origin/main`.
    pub upstream: Option<String>,
}

/// One remote-tracking branch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteBranch {
    /// Remote name.
    pub remote: String,
    /// Branch name on that remote.
    pub name: String,
}

/// The repository's branches as already known; nothing is fetched.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
    /// Delete the local branch `name` although git does not consider it
    /// merged, once the user confirmed that after a refused [`Self::Delete`].
    ForceDelete {
        /// Local branch name.
        name: String,
    },
    /// Delete the branch `name` on `remote`, and its remote-tracking branch.
    DeleteRemote {
        /// Remote name.
        remote: String,
        /// Branch name on the remote.
        name: String,
    },
}

impl BranchWrite {
    /// Whether only a helper that says so can run it
    /// ([`crate::protocol::Capabilities::git_branch_delete`]).
    pub const fn needs_branch_delete(&self) -> bool {
        matches!(self, Self::ForceDelete { .. } | Self::DeleteRemote { .. })
    }
}

impl BranchOutcome {
    /// Whether git refused a [`BranchWrite::Delete`] because the branch is not
    /// merged. Git runs in the C locale, so its words are these.
    pub fn is_not_merged(&self) -> bool {
        matches!(self, Self::Refused { message } if message.contains("is not fully merged"))
    }
}

/// Outcome of a branch write.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum BranchOutcome {
    /// Git did it.
    Done,
    /// Git did it but reported errors on the way, as it does for a switch that
    /// could not read an object of a partial clone; its message.
    DoneWithWarning {
        /// Git's message, sanitized and bounded.
        message: String,
    },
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

/// How a branch write is supervised.
#[derive(Default)]
pub struct WriteControl<'a> {
    /// How long a write may run before it is reported as still running;
    /// `None` uses the runner's deadline, else one minute.
    pub soft_deadline: Option<Duration>,
    /// Called once, on the writing thread, when the soft deadline passes
    /// while git is still running.
    pub on_pending: Option<&'a dyn Fn()>,
    /// Set when the application shuts down: the whole process group of a
    /// running write is then killed.
    pub abort: Option<&'a std::sync::atomic::AtomicBool>,
}

impl GitRunner {
    /// Read the branch list of the repository at `directory`: local heads
    /// with their upstream, the remote-tracking branches the repository
    /// already knows (a remote's symbolic `HEAD` excluded) and the current
    /// branch. Two fixed reads of the closed read set under the hardening of
    /// every read; nothing is fetched.
    pub fn read_branches(&self, directory: &Path) -> BranchListRead {
        self.read_branches_abortable(directory, None)
    }

    pub(crate) fn read_branches_abortable(
        &self,
        directory: &Path,
        abort: Option<&AtomicBool>,
    ) -> BranchListRead {
        let limits = self.limits();
        let deadline = Some(Instant::now() + limits.deadline.unwrap_or(DEFAULT_READ_DEADLINE));
        let cap = Some(
            limits
                .max_output_bytes
                .unwrap_or(crate::protocol::MAX_GIT_BYTES),
        );
        let list = match self.read_fixed(GitCommand::BranchList, directory, deadline, cap, abort) {
            Ok(output) => output,
            Err(error) => return unavailable_list(&error),
        };
        let current =
            match self.read_fixed(GitCommand::BranchCurrent, directory, deadline, cap, abort) {
                Ok(output) => Some(String::from_utf8_lossy(&output.stdout).trim().to_owned())
                    .filter(|name| !name.is_empty()),
                // `symbolic-ref -q` exits 1, quietly, on a detached HEAD.
                Err(GitRunError::Failed {
                    code: Some(1),
                    stderr,
                }) if stderr.is_empty() => None,
                Err(error) => return unavailable_list(&error),
            };
        let remotes = match self.read_fixed(GitCommand::RemoteList, directory, deadline, cap, abort)
        {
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

    pub(crate) fn read_fixed(
        &self,
        command: GitCommand,
        directory: &Path,
        deadline: Option<Instant>,
        cap: Option<u64>,
        abort: Option<&AtomicBool>,
    ) -> Result<GitOutput, GitRunError> {
        let run = Run {
            abort,
            ..Run::read(command, &[], cap)
        };
        self.spawn(&run, &[], directory, false, deadline)
    }

    /// The checked-out branch, `None` when detached or unreadable.
    fn current_branch(&self, directory: &Path) -> Option<String> {
        let deadline = Some(Instant::now() + DEFAULT_READ_DEADLINE);
        let cap = Some(crate::protocol::MAX_GIT_BYTES);
        self.read_fixed(GitCommand::BranchCurrent, directory, deadline, cap, None)
            .ok()
            .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
            .filter(|name| !name.is_empty())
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
    /// Every write first reads the hooks defined in configuration and
    /// disables each of them; when that read fails, or a hook name cannot be
    /// disabled exactly, the write is refused and nothing runs.
    ///
    /// Git's own refusals (a dirty tree, a branch in another worktree, a
    /// branch that is not fully merged, an invalid or existing name) are
    /// returned as [`BranchOutcome::Refused`]; nothing but a
    /// [`BranchWrite::ForceDelete`] is forced, and nothing is stashed or
    /// retried. A switch that needs an object a partial clone lacks cannot
    /// fetch it; git reports the error but exits successfully. When HEAD then
    /// is the requested branch the outcome is
    /// [`BranchOutcome::DoneWithWarning`] with git's message, else
    /// [`BranchOutcome::Refused`]; callers read the branches again either way.
    pub fn write_branch(&self, directory: &Path, write: &BranchWrite) -> BranchOutcome {
        self.write_branch_with(directory, write, &WriteControl::default())
    }

    /// [`Self::write_branch`] under `control`. A write that is still running
    /// when its soft deadline passes is never killed: `control.on_pending` is
    /// called once and the result is returned when git finishes. Only
    /// `control.abort` ends it early, killing git's whole process group.
    pub fn write_branch_with(
        &self,
        directory: &Path,
        write: &BranchWrite,
        control: &WriteControl<'_>,
    ) -> BranchOutcome {
        // The reads that precede a write (scopes, hooks, branches) are killed at
        // the runner's deadline; the soft deadline only governs the write.
        let deadline = Instant::now() + self.limits().deadline.unwrap_or(DEFAULT_READ_DEADLINE);
        if quitting(control) {
            return closing();
        }
        match write {
            BranchWrite::Switch { name } => {
                if let Err(reason) = check_name(name) {
                    return BranchOutcome::Invalid { reason };
                }
                self.switch_to(directory, name, deadline, control)
            }
            BranchWrite::Create { name } => {
                if let Err(reason) = check_name(name) {
                    return BranchOutcome::Invalid { reason };
                }
                self.run_write(
                    BranchTemplate::Create,
                    vec![name.into()],
                    Some(name),
                    directory,
                    deadline,
                    control,
                )
            }
            BranchWrite::Delete { name } | BranchWrite::ForceDelete { name } => {
                if let Err(reason) = check_name(name) {
                    return BranchOutcome::Invalid { reason };
                }
                self.run_write(
                    if matches!(write, BranchWrite::ForceDelete { .. }) {
                        BranchTemplate::ForceDelete
                    } else {
                        BranchTemplate::Delete
                    },
                    vec![name.into()],
                    None,
                    directory,
                    deadline,
                    control,
                )
            }
            BranchWrite::SwitchRemote { remote, name } => {
                for part in [remote, name] {
                    if let Err(reason) = check_name(part) {
                        return BranchOutcome::Invalid { reason };
                    }
                }
                self.switch_to_remote(directory, remote, name, deadline, control)
            }
            BranchWrite::DeleteRemote { remote, name } => {
                for part in [remote, name] {
                    if let Err(reason) = check_name(part) {
                        return BranchOutcome::Invalid { reason };
                    }
                }
                let after = control
                    .soft_deadline
                    .or(self.limits().deadline)
                    .unwrap_or(DEFAULT_WRITE_DEADLINE);
                let pending = control.on_pending.map(|call| (after, call));
                let deleted =
                    self.delete_remote_branch(directory, (remote, name), control.abort, pending);
                match deleted {
                    SyncOutcome::Done => BranchOutcome::Done,
                    SyncOutcome::Failed { message, .. } => BranchOutcome::Refused { message },
                    SyncOutcome::Refused(refusal) => BranchOutcome::Refused {
                        message: match refusal {
                            SyncRefusal::Hooks => HOOKS_MESSAGE.to_owned(),
                            SyncRefusal::Mirror => bounded(&format!(
                                "{remote} is a mirror. Delete the branch in the terminal."
                            )),
                            SyncRefusal::NoRemote => {
                                bounded(&format!("This repository has no remote named {remote}."))
                            }
                            SyncRefusal::ForeignUpstream => bounded(&format!(
                                "{remote}/{name} does not stand for one branch of {remote}. Delete it in the terminal."
                            )),
                            _ => bounded(&format!(
                                "Made does not pass the name {remote}/{name} to git."
                            )),
                        },
                    },
                }
            }
        }
    }

    fn switch_to(
        &self,
        directory: &Path,
        name: &str,
        deadline: Instant,
        control: &WriteControl<'_>,
    ) -> BranchOutcome {
        if let Err(outcome) = self.allow_switch(directory, deadline, control) {
            return outcome;
        }
        self.run_write(
            BranchTemplate::Switch,
            vec![name.into()],
            Some(name),
            directory,
            deadline,
            control,
        )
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
        control: &WriteControl<'_>,
    ) -> BranchOutcome {
        let list = match self.read_branches_abortable(directory, control.abort) {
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
                    self.switch_to(directory, name, deadline, control)
                }
            }
            Some(_) => BranchOutcome::Refused {
                message: bounded(&format!(
                    "A local branch named {name} already exists and does not track {remote}/{name}."
                )),
            },
            None => {
                if let Err(outcome) = self.allow_switch(directory, deadline, control) {
                    return outcome;
                }
                self.run_write(
                    BranchTemplate::CreateTracking,
                    vec![name.into(), upstream.into()],
                    Some(name),
                    directory,
                    deadline,
                    control,
                )
            }
        }
    }

    /// Whether a switch may run: no filter driver is controlled by the
    /// repository. See [`Self::write_branch`].
    pub(crate) fn allow_switch(
        &self,
        directory: &Path,
        deadline: Instant,
        control: &WriteControl<'_>,
    ) -> Result<(), BranchOutcome> {
        match self.repository_filter_drivers(directory, false, Some(deadline), control.abort) {
            Ok(drivers) if drivers.is_empty() => Ok(()),
            Err(GitRunError::Aborted) => Err(closing()),
            Err(GitRunError::Spawn(error)) => Err(BranchOutcome::Unavailable {
                reason: bounded(&format!("could not start git: {error}")),
            }),
            Err(GitRunError::Deadline) => Err(timed_out()),
            Ok(_) | Err(_) => Err(BranchOutcome::FileFilters),
        }
    }

    /// `-c` settings that disable every configuration-defined hook, or the
    /// refusal of the write when they cannot be established.
    fn disabled_hooks(
        &self,
        directory: &Path,
        deadline: Instant,
        control: &WriteControl<'_>,
    ) -> Result<Vec<String>, BranchOutcome> {
        match self.hook_overrides(directory, Some(deadline), control.abort) {
            Ok(overrides) => Ok(overrides),
            Err(GitRunError::Aborted) => Err(closing()),
            Err(GitRunError::Spawn(error)) => Err(BranchOutcome::Unavailable {
                reason: bounded(&format!("could not start git: {error}")),
            }),
            Err(GitRunError::Deadline) => Err(timed_out()),
            Err(_) => Err(BranchOutcome::Refused {
                message: HOOKS_MESSAGE.to_owned(),
            }),
        }
    }

    /// Run `template` with `operands`; `expect_head` is the branch HEAD must
    /// be on afterwards for a write that changes it.
    fn run_write(
        &self,
        template: BranchTemplate,
        operands: Vec<OsString>,
        expect_head: Option<&str>,
        directory: &Path,
        deadline: Instant,
        control: &WriteControl<'_>,
    ) -> BranchOutcome {
        let hooks = match self.disabled_hooks(directory, deadline, control) {
            Ok(hooks) => hooks,
            Err(outcome) => return outcome,
        };
        // Quitting during the reads above: never start a write that would be
        // killed at once.
        if quitting(control) {
            return closing();
        }
        // The soft deadline counts from here: the reads above are bounded
        // separately and killed at theirs.
        let deadline = Instant::now()
            + control
                .soft_deadline
                .or(self.limits().deadline)
                .unwrap_or(DEFAULT_WRITE_DEADLINE);
        let run = Run {
            template: Template::Write(template),
            operands: &operands,
            max_output_bytes: Some(
                self.limits()
                    .max_output_bytes
                    .map_or(WRITE_OUTPUT_LIMIT, |cap| cap.min(WRITE_OUTPUT_LIMIT)),
            ),
            truncate_output: true,
            exit_one_is_output: false,
            exit_usage_is_output: false,
            any_exit_is_output: false,
            stdin: None,
            literal_pathspecs: false,
            on_deadline: control.on_pending,
            abort: control.abort,
        };
        match self.spawn(&run, &hooks, directory, false, Some(deadline)) {
            // Git exits 0 for a switch that could not read an object of a
            // partial clone (lazy fetching is off) but says so on stderr, and
            // may still have moved HEAD.
            Ok(output) if reports_error(&output.stderr) => {
                let message = bounded(&output.stderr);
                match expect_head {
                    Some(name) if self.current_branch(directory).as_deref() == Some(name) => {
                        BranchOutcome::DoneWithWarning { message }
                    }
                    _ => BranchOutcome::Refused { message },
                }
            }
            Ok(output) if output.incomplete => BranchOutcome::DoneWithWarning {
                message: "Git finished, but its output was incomplete.".to_owned(),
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

/// Why a write was refused because configured hooks could not be disabled.
pub(crate) const HOOKS_MESSAGE: &str = "Made could not make sure that the hooks this repository configures stay disabled, so it changed nothing. You can run the operation in the terminal.";

/// Whether the application is quitting.
pub(crate) fn quitting(control: &WriteControl<'_>) -> bool {
    control
        .abort
        .is_some_and(|abort| abort.load(std::sync::atomic::Ordering::SeqCst))
}

fn closing() -> BranchOutcome {
    BranchOutcome::Unavailable {
        reason: "Made is closing; the branch state is unknown until it is read again.".to_owned(),
    }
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
pub(crate) fn bounded(text: &str) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    sanitize_display(&collapsed, MAX_MESSAGE_CHARS)
}

/// A name Made will hand to git: non-empty, not an option, not revision
/// syntax and without control characters. Git decides everything else (`bad..name`, an existing
/// branch), and writes nothing when it refuses.
pub(crate) fn check_name(name: &str) -> Result<(), String> {
    if name.trim().is_empty() {
        Err("Enter a branch name.".to_owned())
    } else if name.starts_with('-') {
        Err("A branch name cannot start with a dash.".to_owned())
    } else if name == "@" || name.contains("@{") {
        // Revision syntax: `@{-1}` would switch to the previous branch.
        Err("A branch name cannot be @ or contain @{.".to_owned())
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
