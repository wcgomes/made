//! The four sync operations on the current branch: fetch, fast-forward-only
//! pull, push and publish, and the deletion of a branch on a remote, which the
//! branch list asks for. They are the only git processes Made runs that may
//! contact a remote, and they run through the same hardened runner as every
//! other git process ([`crate::git`]). Unlike reads and other writes they use
//! the repository's configuration as git in a terminal would (its SSH command,
//! credential helpers, proxies, transports and filters), and keep:
//!
//! - the write hardening: no hooks, no editors, git's normal locks;
//! - no prompt anywhere: no askpass program, no terminal prompt, and git runs
//!   without a controlling terminal, so SSH cannot ask either;
//! - no pruning, no maintenance, no submodules, explicit refspecs that write
//!   only the remote's remote-tracking branches, no tags pushed, never forced;
//! - remote and branch names from configuration validated and passed after
//!   `--end-of-options`;
//! - git's message bounded, sanitized and stripped of URL user information.
//!
//! A started operation is never killed for taking long, except when its caller
//! gives it a bound ([`SyncControl::kill_after`]), as automatic fetch does.
use std::{
    ffi::{OsStr, OsString},
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};

use crate::{
    git::{GitCommand, GitOutput, GitRunError, GitRunner, Run, Template},
    git_branch::{bounded, DEFAULT_READ_DEADLINE, WRITE_OUTPUT_LIMIT},
};

/// How long an automatic fetch may run before it is stopped.
pub const AUTOMATIC_FETCH_BOUND: Duration = Duration::from_secs(120);

/// Why a pull that found the branch diverged changed nothing.
pub const DIVERGED_MESSAGE: &str =
    "The branch has diverged from its upstream. Integrate the changes in the terminal.";

// The branch and remote settings a sync operation is planned from, and the
// SSH command and variant git would use (see [`batch_ssh_command`]),
// NUL-terminated (`key LF value NUL`, or `key NUL` without a value). Reading
// configuration runs no program.
const SETTINGS_ARGS: &[&str] = &[
    "config",
    "--null",
    "--get-regexp",
    r"^(branch\.|remote\.|core\.sshcommand$|ssh\.variant$)",
];
// The full name of the current branch; exits 1, quietly, on a detached HEAD.
// The short name would be `heads/<branch>` when a tag has the same name.
const HEAD_ARGS: &[&str] = &["symbolic-ref", "-q", "HEAD"];
// Followed by the remote and the explicit refspecs. `--refmap=` keeps the
// configured refspecs from mapping what is fetched anywhere else.
// `--no-write-fetch-head`: nothing reads `FETCH_HEAD` (pull merges
// `@{upstream}`), and writing it would wake an explorer watching the root
// after every fetch that brings nothing.
const FETCH_ARGS: &[&str] = &[
    "fetch",
    "--no-write-fetch-head",
    "--no-prune",
    "--no-prune-tags",
    "--no-auto-maintenance",
    "--recurse-submodules=no",
    "--refmap=",
    "--end-of-options",
];
const MERGE_ARGS: &[&str] = &[
    "merge",
    "--ff-only",
    "--no-autostash",
    "--no-verify-signatures",
    "--no-edit",
    "--end-of-options",
    "@{upstream}",
];
// Followed by the remote and one `refs/heads/<branch>:refs/heads/<branch>`, or
// `:refs/heads/<branch>` to delete it there.
const PUSH_ARGS: &[&str] = &[
    "push",
    "--no-follow-tags",
    "--recurse-submodules=no",
    "--no-verify",
    "--no-signed",
    "--end-of-options",
];
const PUBLISH_ARGS: &[&str] = &[
    "push",
    "--no-follow-tags",
    "--recurse-submodules=no",
    "--no-verify",
    "--no-signed",
    "--set-upstream",
    "--end-of-options",
];

/// The complete set of argument vectors a sync operation runs.
pub const SYNC_ARGUMENTS: &[&[&str]] = &[
    SETTINGS_ARGS,
    HEAD_ARGS,
    FETCH_ARGS,
    MERGE_ARGS,
    PUSH_ARGS,
    PUBLISH_ARGS,
];

/// The processes of a sync operation as a type: the runner starts only a
/// [`Template`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SyncTemplate {
    /// The configuration read that plans the operation.
    Settings,
    /// The full name of the current branch.
    Head,
    /// Fetch one remote with explicit refspecs.
    Fetch,
    /// Fast-forward the current branch to its upstream.
    Merge,
    /// Push the current branch to its upstream branch, or delete a branch.
    Push,
    /// Push the current branch and set its upstream.
    Publish,
}

impl SyncTemplate {
    /// The fixed argument vector.
    pub(crate) const fn args(self) -> &'static [&'static str] {
        match self {
            Self::Settings => SETTINGS_ARGS,
            Self::Head => HEAD_ARGS,
            Self::Fetch => FETCH_ARGS,
            Self::Merge => MERGE_ARGS,
            Self::Push => PUSH_ARGS,
            Self::Publish => PUBLISH_ARGS,
        }
    }

    /// Everything but the two reads writes.
    pub(crate) const fn is_write(self) -> bool {
        !matches!(self, Self::Settings | Self::Head)
    }
}

/// One sync operation on the current branch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum SyncOp {
    /// Fetch the sync remote into its remote-tracking branches.
    Fetch,
    /// Fetch the upstream's remote, then fast-forward to the upstream.
    Pull,
    /// Push the current branch to its upstream branch.
    Push,
    /// Push the current branch to a branch of the same name on `remote`, which
    /// must be the sync remote, and make that the upstream.
    Publish {
        /// The sync remote, as the caller saw it.
        remote: String,
    },
}

/// What the runner is asked to do with a remote.
#[derive(Clone, Copy)]
enum Job<'a> {
    Op(&'a SyncOp),
    /// Delete the branch `name` on `remote`; any branch, whatever is checked
    /// out.
    DeleteBranch {
        remote: &'a str,
        name: &'a str,
    },
}

/// Outcome of a sync operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum SyncOutcome {
    /// Git did it.
    Done,
    /// Refused before any network or write process ran.
    Refused(SyncRefusal),
    /// Git failed, or the operation ended without its result.
    Failed {
        /// What kind of failure, for backoff and the credentials line.
        kind: SyncFailureKind,
        /// Git's message or Made's reason, sanitized and bounded, without
        /// URL user information.
        message: String,
    },
}

/// What kind of failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SyncFailureKind {
    /// A credential, passphrase or host-key failure: git or ssh would have
    /// had to ask.
    Credential,
    /// The remote could not be reached, or an automatic fetch passed its
    /// bound and was stopped.
    Network,
    /// The remote rejected a push.
    Rejected,
    /// The branch and its upstream have diverged; nothing was merged.
    Diverged,
    /// Local changes would be overwritten by the fast-forward.
    LocalChanges,
    /// Anything else.
    Other,
}

/// Why an operation was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SyncRefusal {
    /// The hooks defined in configuration could not be disabled.
    Hooks,
    /// The repository has no remote.
    NoRemote,
    /// Several remotes and none is `origin`.
    AmbiguousRemote,
    /// A branch, remote or upstream branch name from configuration is not
    /// valid: empty, starting with `-`, or with whitespace or controls.
    InvalidName,
    /// The branch's `branch.<name>.remote` is not a configured remote (a URL,
    /// `.`).
    ForeignUpstream,
    /// HEAD is detached, or a pull or push on a branch without upstream.
    NoUpstream,
    /// A push or publish to a remote configured as a mirror.
    Mirror,
    /// A publish to another remote than the sync remote.
    NotSyncRemote,
}

/// How a sync operation is supervised.
#[derive(Default)]
pub struct SyncControl<'a> {
    /// Stop the operation, killing git's process group, once it has run this
    /// long. `None` (every manual operation) never stops it for its duration.
    pub kill_after: Option<Duration>,
    /// Set when the application shuts down: a running git is killed.
    pub abort: Option<&'a AtomicBool>,
}

/// The branch and remote settings of the repository, in the order git read
/// them: `(key, value)`, the key as git prints it (section and variable
/// lowercased), `None` for a key written without `=` (a boolean true).
pub(crate) struct Settings(Vec<(String, Option<String>)>);

impl Settings {
    /// Parse the output of [`SETTINGS_ARGS`]; `None` when it is not that.
    pub(crate) fn parse(output: &[u8]) -> Option<Self> {
        if output.is_empty() {
            return Some(Self(Vec::new()));
        }
        let text = std::str::from_utf8(output.strip_suffix(b"\0")?).ok()?;
        text.split('\0')
            .map(|record| {
                let (key, value) = match record.split_once('\n') {
                    Some((key, value)) => (key, Some(value.to_owned())),
                    None => (record, None),
                };
                (!key.is_empty() && key.contains('.') && !key.chars().any(char::is_control))
                    .then(|| (key.to_owned(), value))
            })
            .collect::<Option<_>>()
            .map(Self)
    }

    fn values<'a, 'k>(
        &'a self,
        key: &'k str,
    ) -> impl Iterator<Item = Option<&'a str>> + use<'a, 'k> {
        self.0
            .iter()
            .filter(move |(name, _)| name == key)
            .map(|(_, value)| value.as_deref())
    }

    fn last(&self, key: &str) -> Option<&str> {
        self.values(key).last().flatten()
    }

    /// The first value of `key`, as git reads `branch.<name>.merge`.
    fn first(&self, key: &str) -> Option<&str> {
        self.values(key).next().flatten()
    }

    fn is_true(&self, key: &str) -> bool {
        match self.values(key).last() {
            Some(None) => true,
            Some(Some(value)) => matches!(
                value.to_ascii_lowercase().as_str(),
                "true" | "yes" | "on" | "1"
            ),
            None => false,
        }
    }

    /// `-c` settings for an operation on `remote`: a remote that fetches
    /// every tag fetches none (git takes the last `tagOpt`).
    fn overrides(&self, remote: &str) -> Vec<String> {
        let tag_option = format!("remote.{remote}.tagopt");
        if self
            .values(&tag_option)
            .any(|value| value == Some("--tags"))
        {
            vec![format!("{tag_option}=--no-tags")]
        } else {
            Vec::new()
        }
    }
}

/// The SSH command git would run, as `GIT_SSH_COMMAND`, followed by
/// `-o BatchMode=yes`: `inherited_command` (`GIT_SSH_COMMAND`), else
/// `inherited_program` (`GIT_SSH`, quoted for the shell), else
/// `core.sshCommand` from any scope, the repository's included, else `ssh`.
/// `None` when the SSH variant (`inherited_variant`, i.e. `GIT_SSH_VARIANT`,
/// else `ssh.variant`, else told by the program's name as git does) is PuTTY's
/// or `simple`, which take no `-o` option: the command is then left as git
/// chooses it.
///
/// Applied on Windows only, where git runs with a hidden console
/// (`CREATE_NO_WINDOW`) on which OpenSSH could otherwise wait for an answer
/// nobody can give; elsewhere git has no controlling terminal at all.
fn batch_ssh_command(
    inherited_command: Option<&OsStr>,
    inherited_program: Option<&OsStr>,
    inherited_variant: Option<&OsStr>,
    settings: &Settings,
) -> Option<OsString> {
    let (command, program): (OsString, OsString) =
        if let Some(command) = non_empty(inherited_command) {
            (
                command.to_owned(),
                first_word(&command.to_string_lossy()).into(),
            )
        } else if let Some(program) = non_empty(inherited_program) {
            let quoted = format!("'{}'", program.to_string_lossy().replace('\'', r"'\''"));
            (quoted.into(), program.to_owned())
        } else {
            let command = settings
                .last("core.sshcommand")
                .filter(|command| !command.trim().is_empty())
                .unwrap_or("ssh");
            (command.into(), first_word(command).into())
        };
    let variant = non_empty(inherited_variant)
        .map(|variant| variant.to_string_lossy().into_owned())
        .or_else(|| settings.last("ssh.variant").map(str::to_owned))
        .map(|variant| variant.to_ascii_lowercase());
    let takes_options = match variant.as_deref() {
        Some("plink" | "putty" | "tortoiseplink" | "simple") => false,
        Some("ssh") => true,
        // `auto` or unset: git tells PuTTY's programs by their name.
        _ => {
            let program = program.to_string_lossy();
            let name = program
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or_default()
                .to_ascii_lowercase();
            let name = name.strip_suffix(".exe").unwrap_or(&name);
            !matches!(name, "plink" | "tortoiseplink")
        }
    };
    takes_options.then(|| {
        let mut command = command;
        command.push(" -o BatchMode=yes");
        command
    })
}

fn non_empty(value: Option<&OsStr>) -> Option<&OsStr> {
    value.filter(|value| !value.is_empty())
}

/// The program of a shell command: its first word, unquoted when quoted.
fn first_word(command: &str) -> &str {
    let command = command.trim_start();
    match command.chars().next() {
        Some(quote @ ('"' | '\'')) => command[1..].split(quote).next(),
        _ => command.split_whitespace().next(),
    }
    .unwrap_or_default()
}

/// What an operation will run.
#[derive(Debug, PartialEq, Eq)]
struct Plan {
    /// The remote contacted.
    remote: String,
    /// What a fetch fetches (pull included).
    refspecs: Vec<String>,
    /// What a push or publish pushes.
    push: Option<String>,
}

/// A branch or upstream branch name Made passes to git: non-empty, not an
/// option, without whitespace, control characters or `:` (which would split
/// a refspec). The count read and the planner both judge names by it.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && !name
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == ':')
}

/// A remote name Made passes to git: a [`valid_name`] without `=`, which
/// would end the key of `-c remote.<name>.tagOpt=--no-tags`.
pub fn valid_remote_name(name: &str) -> bool {
    valid_name(name) && !name.contains('=')
}

/// What git configuration says about the upstream of the current branch and
/// the sync remote. The count read and the planner both take it from here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Tracking {
    /// `branch.<name>.remote` when it names no configured remote.
    pub(crate) foreign: Option<String>,
    /// The configured upstream: its remote, a configured one, and git's first
    /// `branch.<name>.merge` value, as written.
    pub(crate) upstream: Option<(String, String)>,
    /// The upstream's remote; without an upstream `origin`, else the only
    /// remote; `None` with a foreign upstream, no remote, or several remotes
    /// and none named `origin`. Every remote counts, names Made refuses to
    /// pass to git included.
    pub(crate) sync_remote: Option<String>,
}

/// [`Tracking`] of `branch` (`None` while HEAD is detached) in a repository
/// with `remotes` and `settings`.
pub(crate) fn tracking(branch: Option<&str>, remotes: &[String], settings: &Settings) -> Tracking {
    let known = |name: &str| remotes.iter().any(|remote| remote == name);
    let configured = branch.and_then(|branch| settings.last(&format!("branch.{branch}.remote")));
    let foreign = configured
        .filter(|remote| !known(remote))
        .map(str::to_owned);
    let upstream = configured
        .filter(|remote| known(remote))
        .and_then(|remote| {
            let branch = branch?;
            let merge = settings.first(&format!("branch.{branch}.merge"))?;
            Some((remote.to_owned(), merge.to_owned()))
        });
    let sync_remote = if foreign.is_some() {
        None
    } else if let Some((remote, _)) = &upstream {
        Some(remote.clone())
    } else if known("origin") {
        Some("origin".to_owned())
    } else if let [only] = remotes {
        Some(only.clone())
    } else {
        None
    };
    Tracking {
        foreign,
        upstream,
        sync_remote,
    }
}

/// Plan `op` on `branch` (`None` when HEAD is detached) of a repository with
/// `remotes`.
fn plan(
    op: &SyncOp,
    branch: Option<&str>,
    remotes: &[String],
    settings: &Settings,
) -> Result<Plan, SyncRefusal> {
    let branch = branch.ok_or(SyncRefusal::NoUpstream)?;
    if !valid_name(branch) {
        return Err(SyncRefusal::InvalidName);
    }
    let tracking = tracking(Some(branch), remotes, settings);
    // A `branch.<name>.remote` that is not a configured remote (a URL, `.`)
    // is a foreign upstream: no sync.
    if tracking.foreign.is_some() {
        return Err(SyncRefusal::ForeignUpstream);
    }
    let sync_remote = match tracking.sync_remote.as_deref() {
        Some(remote) if valid_remote_name(remote) => remote,
        Some(_) => return Err(SyncRefusal::InvalidName),
        None if remotes.is_empty() => return Err(SyncRefusal::NoRemote),
        None => return Err(SyncRefusal::AmbiguousRemote),
    };
    let upstream_branch = || {
        let (remote, merge) = tracking.upstream.as_ref().ok_or(SyncRefusal::NoUpstream)?;
        merge
            .strip_prefix("refs/heads/")
            .filter(|name| valid_name(name))
            .map(|name| (remote.as_str(), name))
            .ok_or(SyncRefusal::InvalidName)
    };
    let (remote, push) = match op {
        SyncOp::Fetch => (sync_remote, None),
        SyncOp::Pull => (upstream_branch()?.0, None),
        SyncOp::Push => {
            let (remote, name) = upstream_branch()?;
            (
                remote,
                Some(format!("refs/heads/{branch}:refs/heads/{name}")),
            )
        }
        SyncOp::Publish { remote } => {
            if remote != sync_remote {
                return Err(SyncRefusal::NotSyncRemote);
            }
            (
                sync_remote,
                Some(format!("refs/heads/{branch}:refs/heads/{branch}")),
            )
        }
    };
    if push.is_some() && settings.is_true(&format!("remote.{remote}.mirror")) {
        return Err(SyncRefusal::Mirror);
    }
    Ok(Plan {
        remote: remote.to_owned(),
        refspecs: fetch_refspecs(settings, remote),
        push,
    })
}

/// Whether the remote-tracking branch `name` of `remote` stands for the branch
/// of the same name there and nothing else: a refspec may rename what it
/// fetches, fetch what is no branch, or write where another one does. Every
/// configured refspec counts, also those a sync does not use.
fn tracks_same_name(settings: &Settings, remote: &str, name: &str) -> bool {
    let tracking = format!("refs/remotes/{remote}/{name}");
    let branch = format!("refs/heads/{name}");
    let configured: Vec<&str> = settings
        .values(&format!("remote.{remote}.fetch"))
        .flatten()
        .collect();
    let default = format!("+refs/heads/*:refs/remotes/{remote}/*");
    let refspecs = if configured.is_empty() {
        vec![default.as_str()]
    } else {
        configured
    };
    let mut sources = refspecs.into_iter().filter_map(|refspec| {
        let (source, destination) = refspec.trim_start_matches('+').split_once(':')?;
        let Some((before, after)) = destination.split_once('*') else {
            return (destination == tracking).then(|| source.to_owned());
        };
        let matched = tracking.strip_prefix(before)?.strip_suffix(after)?;
        Some(source.replacen('*', matched, 1))
    });
    sources.next().is_some_and(|source| source == branch) && sources.all(|source| source == branch)
}

/// Plan the deletion of the branch `name` on `remote`.
fn plan_delete(
    remote: &str,
    name: &str,
    remotes: &[String],
    settings: &Settings,
) -> Result<Plan, SyncRefusal> {
    if !valid_remote_name(remote) || !valid_name(name) {
        return Err(SyncRefusal::InvalidName);
    }
    if !remotes.iter().any(|known| known == remote) {
        return Err(SyncRefusal::NoRemote);
    }
    if settings.is_true(&format!("remote.{remote}.mirror")) {
        return Err(SyncRefusal::Mirror);
    }
    // The user confirmed this name, so it must be the branch's name there.
    if !tracks_same_name(settings, remote, name) {
        return Err(SyncRefusal::ForeignUpstream);
    }
    Ok(Plan {
        remote: remote.to_owned(),
        refspecs: Vec::new(),
        push: Some(format!(":refs/heads/{name}")),
    })
}

/// The configured fetch refspecs of `remote` that write under
/// `refs/remotes/<remote>/`, else the default one.
fn fetch_refspecs(settings: &Settings, remote: &str) -> Vec<String> {
    let tracking = format!("refs/remotes/{remote}/");
    let configured: Vec<String> = settings
        .values(&format!("remote.{remote}.fetch"))
        .flatten()
        .filter(|refspec| {
            refspec
                .split_once(':')
                .is_some_and(|(source, destination)| {
                    !source.starts_with('^')
                        && destination.starts_with(&tracking)
                        && destination.len() > tracking.len()
                        && !refspec.chars().any(|c| c.is_whitespace() || c.is_control())
                })
        })
        .map(str::to_owned)
        .collect();
    if configured.is_empty() {
        vec![format!("+refs/heads/*:refs/remotes/{remote}/*")]
    } else {
        configured
    }
}

/// `text` with the user information of every URL removed: `scheme://user:
/// password@host` becomes `scheme://host`.
pub(crate) fn strip_url_userinfo(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("://") {
        let (head, tail) = rest.split_at(at + 3);
        out.push_str(head);
        let end = tail
            .find(|c: char| {
                c.is_whitespace() || matches!(c, '/' | '\'' | '"' | '<' | '>' | '?' | '#' | '`')
            })
            .unwrap_or(tail.len());
        let authority = &tail[..end];
        match authority.rfind('@') {
            Some(user_end) => out.push_str(&authority[user_end + 1..]),
            None => out.push_str(authority),
        }
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}

/// Git's message for display.
fn shown(stderr: &str) -> String {
    let message = bounded(&strip_url_userinfo(stderr));
    if message.is_empty() {
        "Git could not complete the operation.".to_owned()
    } else {
        message
    }
}

const CREDENTIAL_PATTERNS: &[&str] = &[
    "Authentication failed",
    "could not read Username",
    "could not read Password",
    "unable to get password from user",
    "Permission denied (publickey",
    "Host key verification failed",
    "terminal prompts disabled",
    "can't open /dev/tty",
    "read_passphrase",
];
const NETWORK_PATTERNS: &[&str] = &[
    "Could not resolve host",
    "Could not resolve hostname",
    "Connection refused",
    "Connection timed out",
    "Operation timed out",
    "Connection reset",
    "Network is unreachable",
    "unable to connect",
    "Failed to connect",
];

/// The outcome of a git process that failed with `stderr`.
fn classify(stderr: &str) -> SyncOutcome {
    let has = |patterns: &[&str]| patterns.iter().any(|pattern| stderr.contains(pattern));
    let kind = if has(CREDENTIAL_PATTERNS) {
        SyncFailureKind::Credential
    } else if stderr.contains("Not possible to fast-forward") {
        return SyncOutcome::Failed {
            kind: SyncFailureKind::Diverged,
            message: DIVERGED_MESSAGE.to_owned(),
        };
    } else if stderr.contains("would be overwritten by merge") {
        SyncFailureKind::LocalChanges
    } else if has(&["[rejected]", "[remote rejected]"]) {
        SyncFailureKind::Rejected
    } else if has(NETWORK_PATTERNS) {
        SyncFailureKind::Network
    } else {
        SyncFailureKind::Other
    };
    SyncOutcome::Failed {
        kind,
        message: shown(stderr),
    }
}

fn other(message: impl Into<String>) -> SyncOutcome {
    SyncOutcome::Failed {
        kind: SyncFailureKind::Other,
        message: message.into(),
    }
}

fn closing() -> SyncOutcome {
    other("Made is closing; the repository state is unknown until it is read again.")
}

fn stopped() -> SyncOutcome {
    SyncOutcome::Failed {
        kind: SyncFailureKind::Network,
        message: "Git did not finish in time and was stopped.".to_owned(),
    }
}

/// The outcome of a git process of the operation that did not succeed.
fn failure(error: GitRunError) -> SyncOutcome {
    match error {
        GitRunError::Failed { stderr, .. } => classify(&stderr),
        GitRunError::Deadline => stopped(),
        GitRunError::Aborted => closing(),
        GitRunError::Spawn(error) => other(bounded(&format!("could not start git: {error}"))),
        error => other(shown(&error.to_string())),
    }
}

impl GitRunner {
    /// Run one sync operation in the repository at `directory`, under
    /// `control`. In order, each step ending the operation when it fails, with
    /// nothing written:
    ///
    /// 1. the branch and remote settings, the remotes and the current branch
    ///    are read;
    /// 2. the remote and the refspecs are planned, and names from
    ///    configuration validated (the refusals of [`SyncRefusal`]);
    /// 3. the repository's configured hooks are disabled
    ///    ([`SyncRefusal::Hooks`]);
    /// 4. git fetches or pushes; a pull then fast-forwards, and a diverged
    ///    branch fails with [`DIVERGED_MESSAGE`], its fetch kept.
    pub fn sync(&self, directory: &Path, op: &SyncOp, control: &SyncControl<'_>) -> SyncOutcome {
        self.run_job(directory, Job::Op(op), control, None)
    }

    /// Delete the branch `name` on `remote`, in the steps of [`Self::sync`].
    /// Git then drops the remote-tracking branch too, also when the branch was
    /// already gone there. Never stopped for its duration: `pending` is a time
    /// and what to call once when git still runs then.
    pub(crate) fn delete_remote_branch(
        &self,
        directory: &Path,
        (remote, name): (&str, &str),
        abort: Option<&AtomicBool>,
        pending: Option<(Duration, &dyn Fn())>,
    ) -> SyncOutcome {
        let control = SyncControl {
            kill_after: None,
            abort,
        };
        self.run_job(
            directory,
            Job::DeleteBranch { remote, name },
            &control,
            pending,
        )
    }

    fn run_job(
        &self,
        directory: &Path,
        job: Job<'_>,
        control: &SyncControl<'_>,
        pending: Option<(Duration, &dyn Fn())>,
    ) -> SyncOutcome {
        let bound = control.kill_after.map(|limit| Instant::now() + limit);
        let read_deadline = {
            let read = Instant::now() + self.limits().deadline.unwrap_or(DEFAULT_READ_DEADLINE);
            Some(bound.map_or(read, |bound| bound.min(read)))
        };
        let quitting = || {
            control
                .abort
                .is_some_and(|abort| abort.load(Ordering::SeqCst))
        };
        let cap = Some(
            self.limits()
                .max_output_bytes
                .unwrap_or(crate::protocol::MAX_GIT_BYTES),
        );
        let read = |template: Template| {
            let run = Run {
                template,
                abort: control.abort,
                ..Run::read(GitCommand::RemoteList, &[], cap)
            };
            match self.spawn(&run, &[], directory, false, read_deadline) {
                Ok(output) => Ok(output.stdout),
                // `git config --get-regexp` and `symbolic-ref -q` exit 1,
                // quietly, when there is nothing to say.
                Err(GitRunError::Failed {
                    code: Some(1),
                    stderr,
                }) if stderr.is_empty() => Ok(Vec::new()),
                Err(error) => Err(error),
            }
        };

        let settings = match read(Template::Sync(SyncTemplate::Settings)) {
            Ok(output) => match Settings::parse(&output) {
                Some(settings) => settings,
                None => return other("Git's configuration could not be read."),
            },
            Err(error) => return failure(error),
        };
        let remotes: Vec<String> = match read(Template::Read(GitCommand::RemoteList)) {
            Ok(output) => String::from_utf8_lossy(&output)
                .lines()
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
                .collect(),
            Err(error) => return failure(error),
        };
        // Only a branch under `refs/heads/` is a current branch.
        let branch = match read(Template::Sync(SyncTemplate::Head)) {
            Ok(output) => String::from_utf8_lossy(&output)
                .trim()
                .strip_prefix("refs/heads/")
                .map(str::to_owned),
            Err(error) => return failure(error),
        };
        let plan = match job {
            Job::Op(op) => plan(op, branch.as_deref(), &remotes, &settings),
            Job::DeleteBranch { remote, name } => plan_delete(remote, name, &remotes, &settings),
        };
        let plan = match plan {
            Ok(plan) => plan,
            Err(refusal) => return SyncOutcome::Refused(refusal),
        };
        let mut overrides = match self.hook_overrides(directory, read_deadline, control.abort) {
            Ok(hooks) => hooks,
            Err(error @ (GitRunError::Aborted | GitRunError::Spawn(_) | GitRunError::Deadline)) => {
                return failure(error)
            }
            Err(_) => return SyncOutcome::Refused(SyncRefusal::Hooks),
        };
        overrides.extend(settings.overrides(&plan.remote));
        let ssh_command =
            if made_platform::PlatformFamily::current() == made_platform::PlatformFamily::Windows {
                let inherited = std::env::var_os;
                batch_ssh_command(
                    inherited("GIT_SSH_COMMAND").as_deref(),
                    inherited("GIT_SSH").as_deref(),
                    inherited("GIT_SSH_VARIANT").as_deref(),
                    &settings,
                )
            } else {
                None
            };
        let env: Vec<(&str, &OsStr)> = ssh_command
            .iter()
            .map(|command| ("GIT_SSH_COMMAND", command.as_os_str()))
            .collect();
        if quitting() {
            return closing();
        }
        let deadline = bound.or(pending.map(|(after, _)| Instant::now() + after));
        let write = |template: SyncTemplate, operands: &[OsString]| -> Result<GitOutput, _> {
            let run = Run {
                template: Template::Sync(template),
                operands,
                max_output_bytes: Some(
                    cap.map_or(WRITE_OUTPUT_LIMIT, |cap| cap.min(WRITE_OUTPUT_LIMIT)),
                ),
                truncate_output: true,
                abort: control.abort,
                on_deadline: pending.map(|(_, call)| call),
                ..Run::read(GitCommand::RemoteList, &[], None)
            };
            self.spawn_with_env(&run, &overrides, &env, directory, false, deadline)
        };
        let remote = OsString::from(&plan.remote);
        let result = match (job, &plan.push) {
            (Job::Op(SyncOp::Publish { .. }), Some(refspec)) => {
                write(SyncTemplate::Publish, &[remote, refspec.into()])
            }
            (_, Some(refspec)) => write(SyncTemplate::Push, &[remote, refspec.into()]),
            _ => {
                let mut operands = vec![remote];
                operands.extend(plan.refspecs.iter().map(OsString::from));
                write(SyncTemplate::Fetch, &operands).and_then(|output| {
                    if !matches!(job, Job::Op(SyncOp::Pull)) {
                        return Ok(output);
                    }
                    if quitting() {
                        return Err(GitRunError::Aborted);
                    }
                    write(SyncTemplate::Merge, &[])
                })
            }
        };
        match result {
            Ok(_) => SyncOutcome::Done,
            Err(error) => failure(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries(list: &[(&str, Option<&str>)]) -> Settings {
        Settings(
            list.iter()
                .map(|(key, value)| ((*key).to_owned(), value.map(str::to_owned)))
                .collect(),
        )
    }

    #[test]
    fn settings_parse_exactly_or_not_at_all() {
        let parsed = Settings::parse(
            b"branch.main.remote\norigin\0remote.origin.mirror\0remote.origin.url\n\0",
        )
        .unwrap();
        assert_eq!(
            parsed.0,
            [
                ("branch.main.remote".to_owned(), Some("origin".to_owned())),
                ("remote.origin.mirror".to_owned(), None),
                ("remote.origin.url".to_owned(), Some(String::new())),
            ]
        );
        assert!(parsed.is_true("remote.origin.mirror"));
        assert!(Settings::parse(b"").unwrap().0.is_empty());
        for malformed in [
            &b"garbage"[..],
            b"branch.main.remote\norigin",
            b"nodot\nv\0",
            b"\nv\0",
            b"remote.\x07x\nv\0",
            b"remote.x\n\xff\0",
        ] {
            assert!(Settings::parse(malformed).is_none(), "{malformed:?}");
        }
    }

    #[test]
    fn the_windows_ssh_command_is_the_one_git_would_run_in_batch_mode() {
        let os = |value: &str| OsString::from(value);
        let batch = |command: &str| Some(os(&format!("{command} -o BatchMode=yes")));
        let none = entries(&[]);
        assert_eq!(batch_ssh_command(None, None, None, &none), batch("ssh"));
        // The repository's value is used as is, the last one winning.
        let configured = entries(&[
            ("core.sshcommand", Some("ssh -i ~/.ssh/global")),
            ("core.sshcommand", Some("ssh -F repo_config")),
        ]);
        assert_eq!(
            batch_ssh_command(None, None, None, &configured),
            batch("ssh -F repo_config")
        );
        let global = entries(&[("core.sshcommand", Some("ssh -i ~/.ssh/global"))]);
        assert_eq!(
            batch_ssh_command(None, None, None, &global),
            batch("ssh -i ~/.ssh/global")
        );
        // The inherited command wins over configuration, then the program.
        assert_eq!(
            batch_ssh_command(
                Some(&os("ssh -v")),
                Some(&os("C:/ssh.exe")),
                None,
                &configured
            ),
            batch("ssh -v")
        );
        assert_eq!(
            batch_ssh_command(
                None,
                Some(&os("C:/Program Files/it's/ssh.exe")),
                None,
                &configured
            ),
            batch(r"'C:/Program Files/it'\''s/ssh.exe'")
        );
        assert_eq!(
            batch_ssh_command(Some(&os("")), None, None, &none),
            batch("ssh")
        );
        // PuTTY's programs and the simple variant take no `-o`.
        for (command, variant) in [
            ("plink -batch", None),
            ("\"C:\\Program Files\\PuTTY\\plink.exe\"", None),
            ("C:\\TortoiseGit\\TortoisePlink.exe", Some("auto")),
            ("my-ssh", Some("putty")),
            ("my-ssh", Some("simple")),
        ] {
            let mut list = vec![("core.sshcommand", Some(command))];
            if let Some(variant) = variant {
                list.push(("ssh.variant", Some(variant)));
            }
            assert_eq!(
                batch_ssh_command(None, None, None, &entries(&list)),
                None,
                "{command} {variant:?}"
            );
        }
        assert_eq!(
            batch_ssh_command(None, Some(&os("C:/PuTTY/plink.exe")), None, &none),
            None
        );
        assert_eq!(
            batch_ssh_command(Some(&os("my-ssh")), None, Some(&os("plink")), &none),
            None
        );
        // An explicit `ssh` variant keeps the option whatever the name.
        let named = entries(&[
            ("core.sshcommand", Some("plink")),
            ("ssh.variant", Some("ssh")),
        ]);
        assert_eq!(batch_ssh_command(None, None, None, &named), batch("plink"));
    }

    #[test]
    fn a_remote_fetching_every_tag_fetches_none() {
        let settings = entries(&[
            ("remote.origin.tagopt", Some("--tags")),
            ("remote.other.tagopt", Some("--tags")),
        ]);
        assert_eq!(
            settings.overrides("origin"),
            ["remote.origin.tagopt=--no-tags"]
        );
        let settings = entries(&[("remote.origin.tagopt", Some("--no-tags"))]);
        assert!(settings.overrides("origin").is_empty());
        assert!(entries(&[]).overrides("origin").is_empty());
    }

    #[test]
    fn plans_pick_the_sync_remote_and_validate_names() {
        let remotes = |names: &[&str]| names.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>();
        let tracking = entries(&[
            ("branch.main.remote", Some("fork")),
            ("branch.main.merge", Some("refs/heads/trunk")),
            (
                "remote.fork.fetch",
                Some("+refs/heads/*:refs/remotes/fork/*"),
            ),
            ("remote.fork.fetch", Some("+refs/heads/*:refs/heads/*")),
            ("remote.fork.fetch", Some("^refs/heads/skip")),
            ("remote.fork.fetch", Some("+refs/tags/*:refs/tags/*")),
        ]);
        let all = remotes(&["origin", "fork"]);
        assert_eq!(
            plan(&SyncOp::Fetch, Some("main"), &all, &tracking),
            Ok(Plan {
                remote: "fork".into(),
                refspecs: vec!["+refs/heads/*:refs/remotes/fork/*".into()],
                push: None,
            })
        );
        assert_eq!(
            plan(&SyncOp::Push, Some("main"), &all, &tracking)
                .unwrap()
                .push,
            Some("refs/heads/main:refs/heads/trunk".into())
        );
        assert_eq!(
            plan(
                &SyncOp::Publish {
                    remote: "origin".into()
                },
                Some("main"),
                &all,
                &tracking
            ),
            Err(SyncRefusal::NotSyncRemote)
        );
        // Default refspec when none writes under the remote's tracking refs.
        let bare = entries(&[]);
        assert_eq!(
            plan(&SyncOp::Fetch, Some("main"), &all, &bare)
                .unwrap()
                .refspecs,
            ["+refs/heads/*:refs/remotes/origin/*"]
        );
        assert_eq!(
            plan(&SyncOp::Fetch, Some("main"), &remotes(&["a", "b"]), &bare),
            Err(SyncRefusal::AmbiguousRemote)
        );
        assert_eq!(
            plan(&SyncOp::Fetch, Some("main"), &[], &bare),
            Err(SyncRefusal::NoRemote)
        );
        assert_eq!(
            plan(&SyncOp::Fetch, Some("main"), &remotes(&["-x"]), &bare),
            Err(SyncRefusal::InvalidName)
        );
        assert_eq!(
            plan(&SyncOp::Fetch, None, &all, &bare),
            Err(SyncRefusal::NoUpstream)
        );
        assert_eq!(
            plan(&SyncOp::Push, Some("main"), &all, &bare),
            Err(SyncRefusal::NoUpstream)
        );
        assert_eq!(
            plan(&SyncOp::Fetch, Some("-b"), &all, &bare),
            Err(SyncRefusal::InvalidName)
        );
        for (key, value, refusal) in [
            (
                "branch.main.remote",
                "https://h.example/x.git",
                SyncRefusal::ForeignUpstream,
            ),
            (
                "branch.main.remote",
                "--upload-pack=evil",
                SyncRefusal::ForeignUpstream,
            ),
            ("branch.main.remote", ".", SyncRefusal::ForeignUpstream),
        ] {
            let settings = entries(&[(key, Some(value))]);
            for op in [SyncOp::Fetch, SyncOp::Pull, SyncOp::Push] {
                assert_eq!(
                    plan(&op, Some("main"), &all, &settings),
                    Err(refusal),
                    "{value} {op:?}"
                );
            }
        }
        for merge in ["refs/heads/a b", "refs/heads/main:refs/heads/evil"] {
            let settings = entries(&[
                ("branch.main.remote", Some("origin")),
                ("branch.main.merge", Some(merge)),
            ]);
            assert_eq!(
                plan(&SyncOp::Push, Some("main"), &all, &settings),
                Err(SyncRefusal::InvalidName),
                "{merge}"
            );
        }
        // `=` is fine in a branch and its upstream branch.
        let equals = entries(&[
            ("branch.release=1.remote", Some("origin")),
            ("branch.release=1.merge", Some("refs/heads/release=1")),
        ]);
        assert_eq!(
            plan(&SyncOp::Push, Some("release=1"), &all, &equals)
                .unwrap()
                .push,
            Some("refs/heads/release=1:refs/heads/release=1".into())
        );
        // `=` would end the key of `-c remote.<name>.tagopt=--no-tags`.
        for remote in ["a=b", "a:b"] {
            assert_eq!(
                plan(&SyncOp::Fetch, Some("main"), &remotes(&[remote]), &bare),
                Err(SyncRefusal::InvalidName),
                "{remote}"
            );
        }
        // git's first `branch.<name>.merge` is the upstream branch.
        let merges = entries(&[
            ("branch.main.remote", Some("origin")),
            ("branch.main.merge", Some("refs/heads/first")),
            ("branch.main.merge", Some("refs/heads/second")),
        ]);
        assert_eq!(
            plan(&SyncOp::Push, Some("main"), &all, &merges)
                .unwrap()
                .push,
            Some("refs/heads/main:refs/heads/first".into())
        );
        // A remote without `merge` is no upstream: the sync remote is origin.
        let unmerged = entries(&[("branch.main.remote", Some("fork"))]);
        assert_eq!(
            plan(&SyncOp::Fetch, Some("main"), &all, &unmerged)
                .unwrap()
                .remote,
            "origin"
        );
        assert_eq!(
            plan(&SyncOp::Pull, Some("main"), &all, &unmerged),
            Err(SyncRefusal::NoUpstream)
        );
        // Every remote counts: `a` and `-x` are two, and none is origin.
        assert_eq!(
            plan(&SyncOp::Fetch, Some("main"), &remotes(&["a", "-x"]), &bare),
            Err(SyncRefusal::AmbiguousRemote)
        );
        let mirror = entries(&[
            ("branch.main.remote", Some("origin")),
            ("branch.main.merge", Some("refs/heads/main")),
            ("remote.origin.mirror", None),
        ]);
        assert_eq!(
            plan(&SyncOp::Push, Some("main"), &all, &mirror),
            Err(SyncRefusal::Mirror)
        );
        assert!(plan(&SyncOp::Pull, Some("main"), &all, &mirror).is_ok());
    }

    #[test]
    fn a_deletion_needs_the_name_the_branch_has_on_the_remote() {
        let remotes = ["origin".to_owned()];
        let push = |refspecs: &[&str], name: &str| {
            let list: Vec<_> = refspecs
                .iter()
                .map(|refspec| ("remote.origin.fetch", Some(*refspec)))
                .collect();
            plan_delete("origin", name, &remotes, &entries(&list)).map(|plan| plan.push.unwrap())
        };
        let usual = "+refs/heads/*:refs/remotes/origin/*";
        assert_eq!(push(&[], "a/b"), Ok(":refs/heads/a/b".into()));
        assert_eq!(push(&[usual], "a/b"), Ok(":refs/heads/a/b".into()));
        let team = "+refs/heads/team/*:refs/remotes/origin/*";
        let one = "refs/heads/main:refs/remotes/origin/trunk";
        let nested = "+refs/heads/*:refs/remotes/*";
        let elsewhere = "+refs/heads/*:refs/mirror/*";
        let pulls = "+refs/pull/*/head:refs/remotes/origin/pr/*";
        assert_eq!(push(&[usual, pulls], "x"), Ok(":refs/heads/x".into()));
        for (refspecs, name) in [
            (&[pulls][..], "pr/7"),
            (&[usual, pulls], "pr/7"),
            (&[usual, team], "fix"),
            (&[one], "other"),
            (&[one], "trunk"),
            (&[team], "fix"),
            (&[nested], "fix"),
            (&[usual, nested], "fix"),
            (&[elsewhere], "fix"),
        ] {
            assert_eq!(
                push(refspecs, name),
                Err(SyncRefusal::ForeignUpstream),
                "{refspecs:?} {name}"
            );
        }
        let plan = |remote: &str, name: &str| plan_delete(remote, name, &remotes, &entries(&[]));
        assert_eq!(plan("other", "x"), Err(SyncRefusal::NoRemote));
        assert_eq!(plan("-o", "x"), Err(SyncRefusal::InvalidName));
        assert_eq!(plan("origin", "a b"), Err(SyncRefusal::InvalidName));
        let mirror = entries(&[("remote.origin.mirror", None)]);
        assert_eq!(
            plan_delete("origin", "x", &remotes, &mirror),
            Err(SyncRefusal::Mirror)
        );
    }

    #[test]
    fn url_user_information_is_removed() {
        assert_eq!(
            strip_url_userinfo(
                "fatal: unable to access 'https://made:sesame@h.example:8443/x.git/': no; ssh://git@h/y and http://h/z@w"
            ),
            "fatal: unable to access 'https://h.example:8443/x.git/': no; ssh://h/y and http://h/z@w"
        );
        assert_eq!(strip_url_userinfo("no url here"), "no url here");
        assert_eq!(strip_url_userinfo("x://a@b@c"), "x://c");
    }

    #[test]
    fn failures_are_classified_from_gits_message() {
        let kind = |stderr: &str| match classify(stderr) {
            SyncOutcome::Failed { kind, .. } => Some(kind),
            _ => None,
        };
        assert_eq!(
            kind("fatal: transport 'file' not allowed"),
            Some(SyncFailureKind::Other)
        );
        for credential in [
            "fatal: Authentication failed for 'https://h/'",
            "fatal: could not read Username for 'https://h': terminal prompts disabled",
            "git@h: Permission denied (publickey).\nfatal: Could not read from remote repository.",
            "Host key verification failed.\nfatal: Could not read from remote repository.",
            "read_passphrase: can't open /dev/tty: Device not configured\ngit@h: Permission denied",
            "ssh_askpass: exec(/usr/X11R6/bin/ssh-askpass): No such file\nread_passphrase: can't open /dev/tty",
        ] {
            assert_eq!(
                kind(credential),
                Some(SyncFailureKind::Credential),
                "{credential}"
            );
        }
        assert_eq!(
            classify("fatal: Not possible to fast-forward, aborting."),
            SyncOutcome::Failed {
                kind: SyncFailureKind::Diverged,
                message: DIVERGED_MESSAGE.into()
            }
        );
        assert_eq!(
            kind("error: Your local changes to the following files would be overwritten by merge:"),
            Some(SyncFailureKind::LocalChanges)
        );
        assert_eq!(
            kind(" ! [rejected]        main -> main (fetch first)"),
            Some(SyncFailureKind::Rejected)
        );
        assert_eq!(
            kind("fatal: unable to access 'https://h/': Could not resolve host: h"),
            Some(SyncFailureKind::Network)
        );
        assert_eq!(kind("fatal: something else"), Some(SyncFailureKind::Other));
        assert_eq!(
            classify("fatal: repository 'https://u:p@h/x' not found"),
            SyncOutcome::Failed {
                kind: SyncFailureKind::Other,
                message: "fatal: repository 'https://h/x' not found".into()
            }
        );
    }
}
