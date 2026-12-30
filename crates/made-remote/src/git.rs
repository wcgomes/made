//! Shared Git observer: the closed read-only command set and the hardened
//! runner. The only writes are the fixed branch operations of
//! [`crate::git_branch`], the fixed discard operations of
//! [`crate::git_discard`], the worktree operations of [`crate::git_worktree`]
//! and the sync operations of [`crate::git_sync`], the only processes allowed
//! a transport, all run by the same runner; there is no arbitrary argv entry
//! point.
use made_platform::{ChildPipe, PipedChild};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::{OsStr, OsString},
    fmt, fs,
    io::{self, Read},
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    sync::{atomic::AtomicBool, Mutex, OnceLock, PoisonError},
    thread,
    time::{Duration, Instant},
};

const SHOW_TOPLEVEL_ARGS: &[&str] = &["rev-parse", "--show-toplevel"];
const BRANCH_ARGS: &[&str] = &["rev-parse", "--abbrev-ref", "HEAD"];
const GIT_DIR_ARGS: &[&str] = &["rev-parse", "--git-dir"];
const COMMON_DIR_ARGS: &[&str] = &["rev-parse", "--git-common-dir"];
const WORKTREE_LIST_ARGS: &[&str] = &["worktree", "list", "--porcelain"];
const COMMIT_ID_ARGS: &[&str] = &["rev-parse", "--short=8", "HEAD"];
const COMMIT_SUBJECT_ARGS: &[&str] = &["log", "-1", "--format=%s"];
const STATUS_ARGS: &[&str] = &[
    "status",
    "--porcelain=v1",
    "-z",
    "--untracked-files=all",
    "--ignore-submodules=dirty",
    "--",
    ".",
];
// Change diffs. Each template ends where the file operands begin (after `--`),
// so an operand can never be read as an option. The common switches pin the
// output shape against user and repository configuration: no external diff
// and no textconv conversion, no color, fixed `a/` and `b/` prefixes, three
// context lines, and the same `--ignore-submodules=dirty` as status so a
// submodule worktree is never entered; a submodule change shows as its two
// commit ids.
const DIFF_STAGED_ARGS: &[&str] = &[
    "diff",
    "--cached",
    "-M",
    "--no-ext-diff",
    "--no-textconv",
    "--no-color",
    "--src-prefix=a/",
    "--dst-prefix=b/",
    "--unified=3",
    "--ignore-submodules=dirty",
    "--submodule=short",
    "--",
];
const DIFF_WORKING_TREE_ARGS: &[&str] = &[
    "diff",
    "--no-ext-diff",
    "--no-textconv",
    "--no-color",
    "--src-prefix=a/",
    "--dst-prefix=b/",
    "--unified=3",
    "--ignore-submodules=dirty",
    "--submodule=short",
    "--",
];
const DIFF_UNTRACKED_ARGS: &[&str] = &[
    "diff",
    "--no-index",
    "--no-ext-diff",
    "--no-textconv",
    "--no-color",
    "--src-prefix=a/",
    "--dst-prefix=b/",
    "--unified=3",
    "--ignore-submodules=dirty",
    "--submodule=short",
    "--",
    "/dev/null",
];
// One file as a commit changed it, and one file on disk against a commit. The
// commits (full object ids or the empty tree, never text of a user) follow the
// template as operands, then `--` and the literal file path.
const DIFF_COMMITS_ARGS: &[&str] = &[
    "diff",
    "-M",
    "--no-ext-diff",
    "--no-textconv",
    "--no-color",
    "--src-prefix=a/",
    "--dst-prefix=b/",
    "--unified=3",
    "--ignore-submodules=dirty",
    "--submodule=short",
];
const DIFF_COMMIT_WORKING_TREE_ARGS: &[&str] = &[
    "diff",
    "--no-ext-diff",
    "--no-textconv",
    "--no-color",
    "--src-prefix=a/",
    "--dst-prefix=b/",
    "--unified=3",
    "--ignore-submodules=dirty",
    "--submodule=short",
];
// Commit list: everything reachable from `HEAD`, the branches, the
// remote-tracking branches and the tags already in the repository; nothing is
// fetched. `HEAD` of a branch without commits is ignored. The reference
// patterns beat `log.excludeDecoration`. A record is six NUL-terminated
// fields. `--max-count=<n>` and `--` follow.
const COMMIT_LOG_ARGS: &[&str] = &[
    "log",
    "-z",
    "--topo-order",
    "--encoding=UTF-8",
    "--no-show-signature",
    "--no-color",
    "--decorate=full",
    "--decorate-refs=refs/heads/",
    "--decorate-refs=refs/remotes/",
    "--decorate-refs=refs/tags/",
    "--format=%H%x00%P%x00%an%x00%ai%x00%D%x00%s",
    "--ignore-missing",
    "HEAD",
    "--branches",
    "--remotes",
    "--tags",
];
// Every reference and `HEAD` with its object id. Exits 1 when there is none.
const REFERENCES_ARGS: &[&str] = &["show-ref", "--head"];
// The files that differ between two trees, as raw NUL-terminated records with
// renames found. Plumbing: user interface settings do not apply. The two trees
// and `--` follow.
const COMMIT_FILES_ARGS: &[&str] = &[
    "diff-tree",
    "-r",
    "-z",
    "-M",
    "--raw",
    "--no-ext-diff",
    "--ignore-submodules=dirty",
];
// The current folder relative to the top level, ending in `/`; empty there.
const PATH_PREFIX_ARGS: &[&str] = &["rev-parse", "--show-prefix"];
// Branch list: local heads and remote-tracking refs with the symbolic target
// of a symbolic ref (a remote's `HEAD`) and each branch's upstream. Reads only
// refs already in the repository; nothing is fetched. A record is
// `refname NUL symref NUL upstream`, one per line.
const BRANCH_LIST_ARGS: &[&str] = &[
    "for-each-ref",
    "--format=%(refname)%00%(symref)%00%(upstream)",
    "refs/heads/",
    "refs/remotes/",
];
// The checked-out branch, also on a branch with no commit yet. Exits 1 on a
// detached HEAD.
const BRANCH_CURRENT_ARGS: &[&str] = &["symbolic-ref", "--short", "-q", "HEAD"];
// One local branch's upstream, as `refname NUL upstream NUL track`: the short
// upstream name (empty without one) and `ahead N, behind M` or `gone` (empty
// when level). The branch operand `refs/heads/<name>` follows. It compares
// references already in the repository; nothing is fetched.
const SYNC_COUNTS_ARGS: &[&str] = &[
    "for-each-ref",
    "--format=%(refname)%00%(upstream:short)%00%(upstream:track,nobracket)",
];
// The configured remote names, one per line. Lists configuration only; it
// contacts no remote. Needed to split `refs/remotes/<remote>/<branch>` exactly,
// because a remote name may contain `/`.
const REMOTE_LIST_ARGS: &[&str] = &["remote"];
// The names of configuration-defined hooks (`hook.<name>.command`, git 2.54 and
// later). Reading configuration runs no program.
const HOOK_CONFIG_ARGS: &[&str] = &["config", "--name-only", "--get-regexp", r"^hook\."];
// Recoverability of a deletion. The first lists every tracked path under the
// operand with git's flags: the tag (`H` cached, `h` assume-unchanged, `S`
// skip-worktree, `M` unmerged, ...), the mode (`160000` is a submodule) and
// the stage (non-zero is a conflict). The second lists every path under the
// operand that is modified, staged, conflicted, untracked or ignored; for a
// tracked, unmodified entry it prints nothing. Both only read; neither refreshes
// the index.
const RECOVER_FILES_ARGS: &[&str] = &["ls-files", "-v", "-s", "-z", "--"];
const RECOVER_STATUS_ARGS: &[&str] = &[
    "status",
    "--porcelain=v1",
    "-z",
    "--untracked-files=all",
    "--ignored=matching",
    "--ignore-submodules=dirty",
    "--",
];
// The superproject's working tree when the current one is a submodule's, and
// nothing when it is not. Reads only.
const SUPERPROJECT_ARGS: &[&str] = &["rev-parse", "--show-superproject-working-tree"];
// The repository's object format (`sha1` or `sha256`), which picks the empty
// tree of an unborn unstage. Git before 2.29 does not know the option and
// prints it back as an argument with exit status 0. Reads only.
const OBJECT_FORMAT_ARGS: &[&str] = &["rev-parse", "--show-object-format"];
// Usage text of `restore`, which lists `--pathspec-from-file` when git has it
// (git 2.25 and later). Prints usage and exits 129 without touching the
// repository. Reads only.
const RESTORE_USAGE_ARGS: &[&str] = &["restore", "-h"];
// Whether objects are present, and of which type and size, one name per line on
// standard input. Prints no content, applies no conversion and fetches nothing.
const OBJECT_CHECK_ARGS: &[&str] = &["cat-file", "--batch-check"];
// The raw content of one file object, whose validated id follows: read only to
// tell whether it can be read, its output is not used.
const OBJECT_CONTENT_ARGS: &[&str] = &["cat-file", "blob"];
const FILTER_DRIVERS_UNSCOPED_ARGS: &[&str] = &[
    "config",
    "--name-only",
    "--get-regexp",
    r"^filter\..*\.(clean|process|smudge|required)$",
];
const FILTER_DRIVERS_ARGS: &[&str] = &[
    "config",
    "--show-scope",
    "--name-only",
    "--get-regexp",
    r"^filter\..*\.(clean|process|smudge|required)$",
];

/// Configuration forced on every read so repository or inherited settings
/// cannot make a read execute a program or leave this working tree.
///
/// - `core.fsmonitor=false`: no repository-chosen fsmonitor hook runs.
/// - `log.showSignature=false`: the subject read never runs `gpg.program`.
/// - `protocol.allow=never` and every `protocol.<name>.allow=never`: a
///   partial clone's lazy fetch cannot start a transport, so neither
///   `core.sshCommand` nor `remote.<name>.uploadpack` runs. Together with
///   `GIT_NO_LAZY_FETCH=1` (git 2.45 and later) no fetch is attempted.
///
/// Command-line `-c` wins over every configuration file. Status also passes
/// `--ignore-submodules=dirty`, which beats `submodule.<name>.ignore`, so it
/// never enters a submodule worktree, and status disables every filter
/// driver the repository's own configuration defines (see
/// [`GitCommand::FilterDrivers`]).
const HARDENED_CONFIG: &[&str] = &[
    "core.fsmonitor=false",
    "log.showSignature=false",
    "protocol.allow=never",
    "protocol.file.allow=never",
    "protocol.git.allow=never",
    "protocol.ssh.allow=never",
    "protocol.http.allow=never",
    "protocol.https.allow=never",
    "protocol.ftp.allow=never",
    "protocol.ftps.allow=never",
    "protocol.ext.allow=never",
    "protocol.fd.allow=never",
    // A bare repository found inside a working tree (an embedded `*.git`
    // folder) is not used unless it is named explicitly. Git before 2.38 does
    // not know it: see [`bare_repository_above`].
    "safe.bareRepository=explicit",
];

/// Inherited variables that would redirect a read to another repository,
/// index or object store, or inject configuration or an external program.
/// `GIT_CONFIG_KEY_<n>`/`GIT_CONFIG_VALUE_<n>` are removed by prefix.
const SCRUBBED_ENV: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_COMMON_DIR",
    "GIT_NAMESPACE",
    "GIT_CONFIG",
    "GIT_CONFIG_PARAMETERS",
    "GIT_CONFIG_COUNT",
    "GIT_CONFIG_GLOBAL",
    "GIT_CONFIG_SYSTEM",
    "GIT_CONFIG_NOSYSTEM",
    "GIT_EXTERNAL_DIFF",
    "GIT_DIFF_OPTS",
    "GIT_EXEC_PATH",
    "GIT_ATTR_SOURCE",
    // Replacement refs, and discovery limits that would stop git from finding
    // the repository the read or write is aimed at.
    "GIT_REPLACE_REF_BASE",
    "GIT_CEILING_DIRECTORIES",
    "GIT_DISCOVERY_ACROSS_FILESYSTEM",
    // Diff pathspecs are literal; a global pathspec mode would contradict that.
    "GIT_GLOB_PATHSPECS",
    "GIT_NOGLOB_PATHSPECS",
    "GIT_ICASE_PATHSPECS",
];
/// `GIT_TRACE`, `GIT_TRACE2*`, `GIT_TRACE_*` write to files or descriptors the
/// environment names; `GIT_REDIRECT_*` replaces the standard handles of Git for
/// Windows, on which the path and object lists of a discard travel.
const SCRUBBED_ENV_PREFIXES: &[&str] = &[
    "GIT_CONFIG_KEY_",
    "GIT_CONFIG_VALUE_",
    "GIT_TRACE",
    "GIT_REDIRECT_",
];

/// The value of `GIT_ALLOW_PROTOCOL` of every process: one transport name that
/// does not exist and that no repository can predict, so git refuses every
/// transport, including one the repository's own configuration allows. Letters
/// and digits only (a `:` would separate names), 128 bits from the operating
/// system, new at each start. An empty value would allow a transport whose name
/// is empty, and a fixed one a transport the repository names like it.
fn allowed_protocol() -> Result<&'static str, GitRunError> {
    static NAME: OnceLock<String> = OnceLock::new();
    if let Some(name) = NAME.get() {
        return Ok(name);
    }
    let mut random = [0_u8; 16];
    getrandom::fill(&mut random)
        .map_err(|error| GitRunError::Spawn(io::Error::other(error.to_string())))?;
    let name = random.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(NAME.get_or_init(|| name))
}

/// Added to [`HARDENED_CONFIG`] for a write.
///
/// - `core.hooksPath` pointing at the null device
///   ([`made_platform::NULL_DEVICE`]): git looks for every hook
///   (`post-checkout`, `reference-transaction`, ...) below that path, finds
///   none, and ignores the repository's own hooks directory.
/// - `submodule.recurse=false`: a switch never fetches or checks out a
///   submodule.
pub(crate) const WRITE_CONFIG: &[&str] = &["submodule.recurse=false"];

/// Added to [`HARDENED_CONFIG`] for every process of a discard, reads included:
/// git refuses names that NTFS or HFS+ would read as its own files, whatever
/// the repository configures, because either filesystem may be behind the
/// working tree on any platform.
const DISCARD_CONFIG: &[&str] = &["core.protectNTFS=true", "core.protectHFS=true"];

/// Added after [`WRITE_CONFIG`] for every write of a sync operation: no
/// askpass program from any scope (git asks `core.askPass` before it looks at
/// `GIT_TERMINAL_PROMPT`), no interactive credential helper, and no
/// maintenance or garbage collection, in the foreground or detached.
const SYNC_CONFIG: &[&str] = &[
    "core.askPass=",
    "credential.interactive=false",
    "maintenance.auto=false",
    "gc.auto=0",
    "gc.autoDetach=false",
];

/// Where a program that always fails is found, for `SSH_ASKPASS` of a sync
/// operation; on a host with neither, `SSH_ASKPASS` stays unset.
const FAILING_PROGRAMS: &[&str] = &["/usr/bin/false", "/bin/false"];

/// Inherited variables a write of a sync operation must not honor, besides
/// [`SCRUBBED_ENV`] (which removes every `GIT_TRACE*`): askpass programs, and
/// curl's verbose output, which writes `Authorization` headers to stderr. The
/// user's SSH, proxy and TLS variables apply as in a terminal.
const SYNC_SCRUBBED_ENV: &[&str] = &["GIT_ASKPASS", "SSH_ASKPASS", "GIT_CURL_VERBOSE"];

/// How long the pipes of git may stay open after git exited before what is
/// left of its process group is killed.
const PIPE_GRACE: Duration = Duration::from_millis(200);

/// How much one pass takes from one pipe before git's exit, the abort and the
/// deadline are looked at again: whoever fills the pipe faster than it is read
/// would otherwise hide them.
const PASS_BYTES: usize = 1024 * 1024;

/// How long to wait for the pipes after git exited before giving up on them.
const PIPE_ABANDON: Duration = Duration::from_secs(2);

/// Inherited variables a write must not honor: credential prompts, remote
/// shell commands and editors (transports are disallowed, so no credential
/// is ever needed).
const WRITE_SCRUBBED_ENV: &[&str] = &[
    "GIT_ASKPASS",
    "SSH_ASKPASS",
    "GIT_SSH",
    "GIT_SSH_COMMAND",
    "GIT_PROXY_COMMAND",
];

/// Environment variable that overrides the git executable in Made's local app.
///
/// Intended for packaged builds and tests. An empty value falls back to `git`
/// on `PATH`. The shared observer and the remote companion never read it; only
/// the app compatibility wrapper applies this override.
pub const GIT_PROGRAM_ENV: &str = "MADE_GIT_BIN";

/// Whether Made moves, locks, merges or prunes worktrees. Always false: the
/// only worktree writes are [`crate::git_worktree`]'s removal and addition,
/// each on an explicit user action.
pub const WORKTREE_MANAGEMENT_AVAILABLE: bool = false;

/// Section title for unmerged paths. Empty sections are omitted.
pub const GROUP_MERGE: &str = "Merge Changes";
/// Section title for index changes.
pub const GROUP_STAGED: &str = "Staged Changes";
/// Section title for worktree changes that are not staged.
pub const GROUP_CHANGES: &str = "Changes";
/// Section title for untracked paths.
pub const GROUP_UNTRACKED: &str = "Untracked";

/// Complete read-only git argument allowlist.
pub const READ_ONLY_GIT_ARGUMENTS: &[&[&str]] = &[
    SHOW_TOPLEVEL_ARGS,
    BRANCH_ARGS,
    GIT_DIR_ARGS,
    COMMON_DIR_ARGS,
    WORKTREE_LIST_ARGS,
    COMMIT_ID_ARGS,
    COMMIT_SUBJECT_ARGS,
    STATUS_ARGS,
    FILTER_DRIVERS_ARGS,
    FILTER_DRIVERS_UNSCOPED_ARGS,
    DIFF_STAGED_ARGS,
    DIFF_WORKING_TREE_ARGS,
    DIFF_UNTRACKED_ARGS,
    BRANCH_LIST_ARGS,
    BRANCH_CURRENT_ARGS,
    SYNC_COUNTS_ARGS,
    REMOTE_LIST_ARGS,
    HOOK_CONFIG_ARGS,
    RECOVER_FILES_ARGS,
    RECOVER_STATUS_ARGS,
    SUPERPROJECT_ARGS,
    OBJECT_FORMAT_ARGS,
    RESTORE_USAGE_ARGS,
    OBJECT_CHECK_ARGS,
    OBJECT_CONTENT_ARGS,
    DIFF_COMMITS_ARGS,
    DIFF_COMMIT_WORKING_TREE_ARGS,
    COMMIT_LOG_ARGS,
    REFERENCES_ARGS,
    COMMIT_FILES_ARGS,
    PATH_PREFIX_ARGS,
];

/// Read-only git command surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GitCommand {
    /// `rev-parse --show-toplevel`
    ShowToplevel,
    /// `rev-parse --abbrev-ref HEAD`
    Branch,
    /// `rev-parse --git-dir`
    GitDir,
    /// `rev-parse --git-common-dir`
    CommonDir,
    /// `worktree list --porcelain`
    WorktreeList,
    /// `rev-parse --short=8 HEAD`
    ///
    /// Git may return more than 8 characters when a shorter id is ambiguous.
    /// The header displays the first 8 and keeps the full abbreviation for hover.
    CommitId,
    /// `log -1 --format=%s`
    CommitSubject,
    /// `status --porcelain=v1 -z --untracked-files=all
    /// --ignore-submodules=dirty -- .`
    ///
    /// `all` lists every untracked file. `normal` would collapse a new
    /// directory to one entry, so those files would never get a file dot.
    /// Ignored paths stay omitted. A submodule shows when its commit
    /// changed; its worktree is never entered. The runner reads
    /// [`Self::FilterDrivers`] first and disables every driver that any
    /// repository-controlled scope defines.
    Status,
    /// `config --show-scope --name-only --get-regexp
    /// '^filter\..*\.(clean|process|smudge|required)$'`: the configured
    /// filter driver keys with their scope (git 2.26 and later). Reading
    /// configuration runs no program.
    FilterDrivers,
    /// `config --name-only --get-regexp
    /// '^filter\..*\.(clean|process|smudge|required)$'`: the same keys
    /// without scope, read only when git predates `--show-scope`. Every
    /// driver it names is disabled.
    FilterDriversUnscoped,
    /// `diff --cached -M ... --`: the staged version against the last
    /// commit. Run through [`GitRunner::read_diff`], which appends the file
    /// operands after the trailing `--`.
    DiffStaged,
    /// `diff ... --`: the working-tree file against the staged version.
    /// Its working-tree comparison follows the filter-driver rules of
    /// [`Self::Status`].
    DiffWorkingTree,
    /// `diff --no-index ... -- /dev/null`: an untracked file as entirely
    /// added. Follows the same filter-driver rules.
    DiffUntracked,
    /// `for-each-ref --format=... refs/heads/ refs/remotes/`: the branch
    /// list. Run through [`GitRunner::read_branches`].
    BranchList,
    /// `symbolic-ref --short -q HEAD`: the current branch name.
    BranchCurrent,
    /// `for-each-ref --format=... refs/heads/<branch>`: the upstream of one
    /// local branch and its ahead and behind counts. Run through
    /// [`GitRunner::read_sync`], which appends the branch operand.
    SyncCounts,
    /// `remote`: the configured remote names.
    RemoteList,
    /// `config --name-only --get-regexp '^hook\.'`: the names of hooks defined
    /// in configuration, each disabled by a branch write.
    HookConfig,
    /// `ls-files -v -s -z --`: the tracked paths under an operand with their
    /// flags, mode and stage. Run through [`GitRunner::recoverability`].
    RecoverFiles,
    /// `status --porcelain=v1 -z --untracked-files=all --ignored=matching
    /// --ignore-submodules=dirty --`: everything under an operand that is not
    /// tracked and unmodified. Follows the filter-driver rules of
    /// [`Self::Status`].
    RecoverStatus,
    /// `rev-parse --show-superproject-working-tree`: the superproject of a
    /// submodule's working tree, empty outside a submodule.
    SuperprojectRoot,
    /// `rev-parse --show-object-format`: `sha1` or `sha256`; a git before
    /// 2.29 echoes the option back. Reads only.
    ObjectFormat,
    /// `restore -h`: the usage text, probed for `--pathspec-from-file`. It
    /// exits 129 and changes nothing.
    RestoreUsage,
    /// `cat-file --batch-check`: the type of each object named on standard
    /// input, or that it is missing.
    ObjectCheck,
    /// `cat-file blob`: the raw content of the one file object whose validated
    /// id follows.
    ObjectContent,
    /// `diff -M ...`: one file between two commits. Run through
    /// [`GitRunner::read_diff`], which appends the commit ids, `--` and the
    /// file.
    DiffCommits,
    /// `diff ...`: the working-tree file against one commit, appended with `--`
    /// and the file by [`GitRunner::read_diff`].
    /// Follows the filter-driver rules of [`Self::Status`].
    DiffCommitWorkingTree,
    /// `log -z --topo-order ... HEAD --branches --remotes --tags`: the commit
    /// list. Run through [`GitRunner::read_history`].
    CommitLog,
    /// `show-ref --head`: every reference with its object id.
    References,
    /// `diff-tree -r -z -M --raw`: the files a commit changed. Run through
    /// [`GitRunner::read_history`].
    CommitFiles,
    /// `rev-parse --show-prefix`: the folder relative to the top level.
    PathPrefix,
}

impl GitCommand {
    /// Every command the module can run.
    pub const ALL: [Self; 31] = [
        Self::ShowToplevel,
        Self::Branch,
        Self::GitDir,
        Self::CommonDir,
        Self::WorktreeList,
        Self::CommitId,
        Self::CommitSubject,
        Self::Status,
        Self::FilterDrivers,
        Self::FilterDriversUnscoped,
        Self::DiffStaged,
        Self::DiffWorkingTree,
        Self::DiffUntracked,
        Self::BranchList,
        Self::BranchCurrent,
        Self::SyncCounts,
        Self::RemoteList,
        Self::HookConfig,
        Self::RecoverFiles,
        Self::RecoverStatus,
        Self::SuperprojectRoot,
        Self::ObjectFormat,
        Self::RestoreUsage,
        Self::ObjectCheck,
        Self::ObjectContent,
        Self::DiffCommits,
        Self::DiffCommitWorkingTree,
        Self::CommitLog,
        Self::References,
        Self::CommitFiles,
        Self::PathPrefix,
    ];

    /// Fixed argument vector for this command.
    pub const fn args(self) -> &'static [&'static str] {
        match self {
            Self::ShowToplevel => SHOW_TOPLEVEL_ARGS,
            Self::Branch => BRANCH_ARGS,
            Self::GitDir => GIT_DIR_ARGS,
            Self::CommonDir => COMMON_DIR_ARGS,
            Self::WorktreeList => WORKTREE_LIST_ARGS,
            Self::CommitId => COMMIT_ID_ARGS,
            Self::CommitSubject => COMMIT_SUBJECT_ARGS,
            Self::Status => STATUS_ARGS,
            Self::FilterDrivers => FILTER_DRIVERS_ARGS,
            Self::FilterDriversUnscoped => FILTER_DRIVERS_UNSCOPED_ARGS,
            Self::DiffStaged => DIFF_STAGED_ARGS,
            Self::DiffWorkingTree => DIFF_WORKING_TREE_ARGS,
            Self::DiffUntracked => DIFF_UNTRACKED_ARGS,
            Self::BranchList => BRANCH_LIST_ARGS,
            Self::BranchCurrent => BRANCH_CURRENT_ARGS,
            Self::SyncCounts => SYNC_COUNTS_ARGS,
            Self::RemoteList => REMOTE_LIST_ARGS,
            Self::HookConfig => HOOK_CONFIG_ARGS,
            Self::RecoverFiles => RECOVER_FILES_ARGS,
            Self::RecoverStatus => RECOVER_STATUS_ARGS,
            Self::SuperprojectRoot => SUPERPROJECT_ARGS,
            Self::ObjectFormat => OBJECT_FORMAT_ARGS,
            Self::RestoreUsage => RESTORE_USAGE_ARGS,
            Self::ObjectCheck => OBJECT_CHECK_ARGS,
            Self::ObjectContent => OBJECT_CONTENT_ARGS,
            Self::DiffCommits => DIFF_COMMITS_ARGS,
            Self::DiffCommitWorkingTree => DIFF_COMMIT_WORKING_TREE_ARGS,
            Self::CommitLog => COMMIT_LOG_ARGS,
            Self::References => REFERENCES_ARGS,
            Self::CommitFiles => COMMIT_FILES_ARGS,
            Self::PathPrefix => PATH_PREFIX_ARGS,
        }
    }

    /// Whether the command ends in `--` (or `-- /dev/null`) so that file
    /// operands can follow its fixed vector.
    pub const fn takes_operands(self) -> bool {
        matches!(
            self,
            Self::DiffStaged
                | Self::DiffWorkingTree
                | Self::DiffUntracked
                | Self::RecoverFiles
                | Self::RecoverStatus
        )
    }

    /// Whether the command compares working-tree files and therefore reads
    /// the filter-driver scopes first, like [`Self::Status`].
    pub(crate) const fn compares_working_tree(self) -> bool {
        matches!(
            self,
            Self::Status
                | Self::DiffWorkingTree
                | Self::DiffUntracked
                | Self::DiffCommitWorkingTree
                | Self::RecoverStatus
        )
    }

    /// Stable name for diagnostics.
    pub const fn label(self) -> &'static str {
        match self {
            Self::ShowToplevel => "show-toplevel",
            Self::Branch => "branch",
            Self::GitDir => "git-dir",
            Self::CommonDir => "common-dir",
            Self::WorktreeList => "worktree-list",
            Self::CommitId => "commit-id",
            Self::CommitSubject => "commit-subject",
            Self::Status => "status",
            Self::FilterDrivers => "filter-drivers",
            Self::FilterDriversUnscoped => "filter-drivers-unscoped",
            Self::DiffStaged => "diff-staged",
            Self::DiffWorkingTree => "diff-working-tree",
            Self::DiffUntracked => "diff-untracked",
            Self::BranchList => "branch-list",
            Self::BranchCurrent => "branch-current",
            Self::SyncCounts => "sync-counts",
            Self::RemoteList => "remote-list",
            Self::HookConfig => "hook-config",
            Self::RecoverFiles => "recover-files",
            Self::RecoverStatus => "recover-status",
            Self::SuperprojectRoot => "superproject-root",
            Self::ObjectFormat => "object-format",
            Self::RestoreUsage => "restore-usage",
            Self::ObjectCheck => "object-check",
            Self::ObjectContent => "object-content",
            Self::DiffCommits => "diff-commits",
            Self::DiffCommitWorkingTree => "diff-commit-working-tree",
            Self::CommitLog => "commit-log",
            Self::References => "references",
            Self::CommitFiles => "commit-files",
            Self::PathPrefix => "path-prefix",
        }
    }
}
impl From<crate::protocol::GitRead> for GitCommand {
    fn from(value: crate::protocol::GitRead) -> Self {
        use crate::protocol::GitRead as R;
        match value {
            R::ShowToplevel => Self::ShowToplevel,
            R::Branch => Self::Branch,
            R::GitDir => Self::GitDir,
            R::CommonDir => Self::CommonDir,
            R::WorktreeList => Self::WorktreeList,
            R::CommitId => Self::CommitId,
            R::CommitSubject => Self::CommitSubject,
            R::Status => Self::Status,
        }
    }
}
/// Whether an argument vector is one of the fixed read-only commands.
pub fn is_read_only_git_args(args: &[&str]) -> bool {
    READ_ONLY_GIT_ARGUMENTS.contains(&args)
}

/// Process execution limits for one Git command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GitLimits {
    /// Maximum wall-clock time for the whole command, or `None` to wait.
    pub deadline: Option<Duration>,
    /// Maximum bytes read from stdout and from stderr separately, or `None`.
    pub max_output_bytes: Option<u64>,
}

impl GitLimits {
    /// Remote companion limits: a nine-second deadline and the protocol's cap.
    pub const BOUNDED: Self = Self {
        deadline: Some(Duration::from_secs(9)),
        max_output_bytes: Some(crate::protocol::MAX_GIT_BYTES),
    };

    /// Local app compatibility limits: no deadline and no output cap.
    pub const UNBOUNDED: Self = Self {
        deadline: None,
        max_output_bytes: None,
    };
}

/// Failure to run or complete one fixed Git command.
#[derive(Debug)]
pub enum GitRunError {
    /// The process could not be started.
    Spawn(io::Error),
    /// Reading a pipe or waiting for the child failed.
    Io(io::Error),
    /// Git exited unsuccessfully.
    Failed {
        /// Exit code, or `None` when a signal terminated Git.
        code: Option<i32>,
        /// Trimmed stderr, preserving Git's diagnostic.
        stderr: String,
    },
    /// A stream exceeded [`GitLimits::max_output_bytes`].
    OutputLimit,
    /// The command exceeded [`GitLimits::deadline`].
    Deadline,
    /// The command is not one of the fixed read-only commands.
    Rejected,
    /// A configured filter driver could not be disabled, so status did not
    /// run.
    UnsafeFilter,
    /// A configured hook could not be disabled, so the write did not run.
    UnsafeHook,
    /// The application shut down while the command ran; its process group was
    /// killed.
    Aborted,
}

impl GitRunError {
    /// The closest [`io::ErrorKind`] for callers that classify failures.
    pub fn kind(&self) -> io::ErrorKind {
        match self {
            Self::Spawn(error) | Self::Io(error) => error.kind(),
            Self::Failed { .. }
            | Self::OutputLimit
            | Self::Rejected
            | Self::UnsafeFilter
            | Self::UnsafeHook
            | Self::Aborted => io::ErrorKind::Other,
            Self::Deadline => io::ErrorKind::TimedOut,
        }
    }

    /// Trimmed stderr captured from a failed Git process, when available.
    pub fn stderr(&self) -> &str {
        match self {
            Self::Failed { stderr, .. } => stderr,
            _ => "",
        }
    }

    /// Exit code captured from a failed Git process, when available.
    pub fn code(&self) -> Option<i32> {
        match self {
            Self::Failed { code, .. } => *code,
            _ => None,
        }
    }
}

impl fmt::Display for GitRunError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Spawn(error) => write!(formatter, "could not start git: {error}"),
            Self::Io(error) => error.fmt(formatter),
            Self::Failed {
                code: Some(code),
                stderr,
            } => write!(formatter, "git exited with {code}: {stderr}"),
            Self::Failed { code: None, stderr } => {
                write!(formatter, "git was terminated: {stderr}")
            }
            Self::OutputLimit => formatter.write_str("git output limit"),
            Self::Deadline => formatter.write_str("git read deadline"),
            Self::Rejected => formatter.write_str("git arguments are not read-only"),
            Self::UnsafeFilter => {
                formatter.write_str("a configured git filter driver cannot be disabled")
            }
            Self::UnsafeHook => formatter.write_str("a configured git hook cannot be disabled"),
            Self::Aborted => formatter.write_str("git was stopped because Made is closing"),
        }
    }
}

impl std::error::Error for GitRunError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) | Self::Spawn(error) => Some(error),
            _ => None,
        }
    }
}

impl From<GitRunError> for io::Error {
    fn from(error: GitRunError) -> Self {
        match error {
            GitRunError::Io(error) => error,
            other => io::Error::new(other.kind(), other),
        }
    }
}

impl From<io::Error> for GitRunError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// Metadata availability.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetadataStatus {
    /// Git answered every read command used by the indicator.
    Known,
    /// The directory is not a git repository or a read failed.
    Unknown,
    /// The git executable is missing or could not be started.
    Unavailable,
}
impl MetadataStatus {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Known => "known",
            Self::Unknown => "unknown",
            Self::Unavailable => "unavailable",
        }
    }
}
/// Best-effort read-only worktree metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeMetadata {
    /// Availability classification.
    pub status: MetadataStatus,
    /// Whether the path is inside a git worktree.
    pub is_worktree: bool,
    /// Canonical worktree top-level, when known.
    pub toplevel: Option<PathBuf>,
    /// Current branch, when attached.
    pub branch: Option<String>,
    /// Whether HEAD is detached.
    pub detached: bool,
    /// `rev-parse --short=8 HEAD` when detached. May be longer than 8 characters.
    pub commit_abbrev: Option<String>,
    /// Commit subject when detached. An empty string is a successful empty subject.
    pub commit_subject: Option<String>,
    /// Whether this directory is a linked worktree.
    pub is_linked_worktree: bool,
    /// Folder name of the worktree top-level. The REPOS header uses this, not the branch.
    pub directory_name: Option<String>,
    /// Branch-first label used by diagnostics. Not the REPOS worktree name.
    pub worktree_label: Option<String>,
    /// Git directory, normalized to an absolute path.
    pub git_dir: Option<PathBuf>,
    /// Common git directory shared by linked worktrees.
    pub common_dir: Option<PathBuf>,
    /// Number of entries in `git worktree list`.
    pub worktree_count: usize,
    /// Why metadata is unknown or unavailable.
    pub reason: Option<String>,
}

impl WorktreeMetadata {
    /// Metadata that could not be established.
    pub fn unknown(reason: impl Into<String>) -> Self {
        Self {
            status: MetadataStatus::Unknown,
            is_worktree: false,
            toplevel: None,
            branch: None,
            detached: false,
            commit_abbrev: None,
            commit_subject: None,
            is_linked_worktree: false,
            directory_name: None,
            worktree_label: None,
            git_dir: None,
            common_dir: None,
            worktree_count: 0,
            reason: Some(reason.into()),
        }
    }
    /// Metadata known to be unavailable because git cannot be run.
    pub fn unavailable(reason: impl Into<String>) -> Self {
        let mut value = Self::unknown(reason);
        value.status = MetadataStatus::Unavailable;
        value
    }

    /// Whether the metadata is fully known.
    pub const fn is_known(&self) -> bool {
        matches!(self.status, MetadataStatus::Known)
    }

    /// Header text for the explorer; never used as markup.
    pub fn header_label(&self) -> String {
        match self.status {
            MetadataStatus::Unavailable => "git unavailable".into(),
            MetadataStatus::Unknown => "unknown git metadata".into(),
            MetadataStatus::Known => {
                let kind = if self.is_linked_worktree {
                    "linked worktree"
                } else {
                    "worktree"
                };
                match &self.branch {
                    Some(branch) => format!("{kind} · {branch}"),
                    None if self.detached => format!("{kind} · detached HEAD"),
                    None => kind.into(),
                }
            }
        }
    }
}
/// Runs the fixed read-only git commands.
#[derive(Debug, Clone)]
pub struct GitRunner {
    program: OsString,
    limits: GitLimits,
    /// Where the lists of a discard are prepared; `None` when no app-owned
    /// directory can be determined.
    list_directory: Option<PathBuf>,
    /// Every process is one of a discard: see [`DISCARD_CONFIG`].
    discard: bool,
    /// Names are judged as Windows resolves them.
    windows_names: bool,
}

impl Default for GitRunner {
    fn default() -> Self {
        Self::from_env()
    }
}

impl GitRunner {
    /// Runner using `git` on `PATH` with the remote companion's bounds.
    pub fn new() -> Self {
        Self::from_env()
    }

    /// Resolve `git` on `PATH` only. `MADE_GIT_BIN` is not a program selector:
    /// an arbitrary path would bypass the closed allowlist by replacing the
    /// executable. The app compatibility wrapper applies the environment
    /// override; the companion never does. `with_program` remains available for
    /// an explicit test binary.
    pub fn from_env() -> Self {
        let resolved = made_platform::Environment::current()
            .get("PATH")
            .and_then(|path| {
                made_platform::find_executable_on_path(std::ffi::OsStr::new("git"), path)
            });
        Self::with_program(resolved.unwrap_or_else(|| PathBuf::from("git")))
    }

    /// Compatibility form of [`GitRunner::from_env`].
    ///
    /// The argument is ignored: unlike the app wrapper, the shared observer
    /// never treats an environment value as an executable override.
    pub fn from_env_value(program: Option<OsString>) -> Self {
        let _ = program;
        Self::from_env()
    }

    /// Runner with an explicit executable and the remote companion's bounds.
    pub fn with_program(program: impl Into<OsString>) -> Self {
        Self::with_limits(program, GitLimits::BOUNDED)
    }

    /// Runner with an explicit executable and explicit execution limits.
    pub fn with_limits(program: impl Into<OsString>, limits: GitLimits) -> Self {
        let program = program.into();
        Self {
            program: if program.is_empty() {
                "git".into()
            } else {
                program
            },
            limits,
            list_directory: default_list_directory()
                .inspect(|directory| remove_leftover_lists(directory)),
            discard: false,
            windows_names: made_platform::NAMES_RESOLVE_AS_ON_WINDOWS,
        }
    }

    /// The same runner for the processes of one discard.
    pub(crate) fn for_discard(&self) -> Self {
        Self {
            discard: true,
            ..self.clone()
        }
    }

    /// The same runner judging names as Windows resolves them, for tests.
    #[doc(hidden)]
    pub fn with_windows_names(self) -> Self {
        Self {
            windows_names: true,
            ..self
        }
    }

    /// Whether some name of `git_path` means something else on this host.
    pub(crate) fn misreads(&self, git_path: &[u8]) -> bool {
        self.windows_names
            && git_path
                .split(|byte| *byte == b'/')
                .any(made_platform::means_something_else_on_windows)
    }

    /// The same runner preparing the path and object lists of a discard in
    /// `directory`, which must be app-owned. Lists that an earlier process left
    /// there are removed.
    pub fn with_list_directory(mut self, directory: impl Into<PathBuf>) -> Self {
        let directory = directory.into();
        remove_leftover_lists(&directory);
        self.list_directory = Some(directory);
        self
    }

    /// `content`, complete, as the standard input of a git process: see
    /// [`made_platform::private_input_file`].
    pub(crate) fn list_input(&self, content: &[u8]) -> io::Result<fs::File> {
        let directory = self
            .list_directory
            .as_deref()
            .ok_or_else(|| io::Error::other("no app-owned directory is available"))?;
        made_platform::private_input_file(directory, content)
    }

    /// Configured git executable.
    pub fn program(&self) -> &OsStr {
        &self.program
    }

    /// Configured process execution limits.
    pub const fn limits(&self) -> GitLimits {
        self.limits
    }
    /// Run one fixed command and return stdout.
    ///
    /// The command is bounded by this runner's [`GitLimits`]. The remote
    /// companion uses the bounded defaults; the app compatibility wrapper uses
    /// [`GitLimits::UNBOUNDED`] to preserve local behavior.
    pub fn read_bytes(&self, command: GitCommand, directory: &Path) -> io::Result<Vec<u8>> {
        let status_cwd = matches!(command, GitCommand::Status);
        self.execute(command, directory, status_cwd)
            .map(|output| output.stdout)
            .map_err(io::Error::from)
    }

    /// Run one hardened read command with a caller-supplied wall-clock
    /// deadline, clamped to this runner's own deadline if shorter. Used by
    /// bounded multi-read operations (such as sibling worktree change counts)
    /// so a single slow git call cannot exceed the total budget.
    pub(crate) fn read_bytes_by(
        &self,
        command: GitCommand,
        directory: &Path,
        deadline: Instant,
    ) -> Result<Vec<u8>, GitRunError> {
        let use_current_dir = matches!(command, GitCommand::Status);
        let effective = match self.limits.deadline {
            Some(limit) => deadline.min(Instant::now() + limit),
            None => deadline,
        };
        if Instant::now() >= effective {
            return Err(GitRunError::Deadline);
        }
        let overrides = if command.compares_working_tree() {
            self.filter_overrides(directory, use_current_dir, Some(effective))?
        } else {
            Vec::new()
        };
        let run = Run::read(command, &[], self.limits.max_output_bytes);
        self.spawn(
            &run,
            &overrides,
            directory,
            use_current_dir,
            Some(effective),
        )
        .map(|output| output.stdout)
    }

    fn run(&self, command: GitCommand, directory: &Path) -> Result<String, GitRunError> {
        self.execute(command, directory, false)
            .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
    }

    fn execute(
        &self,
        command: GitCommand,
        directory: &Path,
        use_current_dir: bool,
    ) -> Result<GitOutput, GitRunError> {
        let deadline = self.limits.deadline.map(|limit| Instant::now() + limit);
        let overrides = if command.compares_working_tree() {
            self.filter_overrides(directory, use_current_dir, deadline)?
        } else {
            Vec::new()
        };
        let run = Run::read(command, &[], self.limits.max_output_bytes);
        self.spawn(&run, &overrides, directory, use_current_dir, deadline)
    }

    /// `-c` settings that disable every filter driver with a key from a
    /// scope the repository controls, read with [`GitCommand::FilterDrivers`]
    /// under the same deadline. Drivers defined only in the user's global or
    /// the system configuration (such as `git lfs install`) are trusted and
    /// kept; any key from `local`, `worktree`, `command` or another scope,
    /// includes pulled into those scopes too, disables the whole driver.
    ///
    /// A git before 2.26 rejects `--show-scope` as an unknown option; then
    /// [`GitCommand::FilterDriversUnscoped`] is read and every driver is
    /// disabled. Fails closed otherwise: any other failed read, an
    /// unparseable line, or a disabled driver name that `-c` cannot express
    /// exactly is an error and status does not run.
    pub(crate) fn filter_overrides(
        &self,
        directory: &Path,
        use_current_dir: bool,
        deadline: Option<Instant>,
    ) -> Result<Vec<String>, GitRunError> {
        Ok(driver_overrides(self.repository_filter_drivers(
            directory,
            use_current_dir,
            deadline,
            None,
        )?))
    }

    /// Names of the filter drivers a repository controls: those with a key
    /// from a scope other than `system` and `global`, or every configured
    /// driver on a git that cannot report scopes. See
    /// [`Self::filter_overrides`] for the failure rules, which apply here
    /// unchanged. Status and diff neutralize the drivers it names; a branch
    /// switch refuses when the set is not empty.
    pub(crate) fn repository_filter_drivers(
        &self,
        directory: &Path,
        use_current_dir: bool,
        deadline: Option<Instant>,
        abort: Option<&AtomicBool>,
    ) -> Result<BTreeSet<String>, GitRunError> {
        let read = |command: GitCommand| {
            let run = Run {
                abort,
                ..Run::read(command, &[], self.limits.max_output_bytes)
            };
            match self.spawn(&run, &[], directory, use_current_dir, deadline) {
                Ok(output) => Ok(output.stdout),
                // `git config --get-regexp` exits 1 when nothing matches.
                Err(GitRunError::Failed {
                    code: Some(1),
                    stderr,
                }) if stderr.is_empty() => Ok(Vec::new()),
                Err(error) => Err(error),
            }
        };
        let (scoped, keys) = match read(GitCommand::FilterDrivers) {
            Ok(keys) => (true, keys),
            Err(error) if rejects_show_scope(&error) => {
                (false, read(GitCommand::FilterDriversUnscoped)?)
            }
            Err(error) => return Err(error),
        };
        let keys = String::from_utf8(keys).map_err(|_| GitRunError::UnsafeFilter)?;
        let mut drivers = BTreeSet::new();
        for line in keys.lines() {
            let (scope, key) = if scoped {
                line.split_once('\t').ok_or(GitRunError::UnsafeFilter)?
            } else {
                ("", line)
            };
            let name = key
                .strip_prefix("filter.")
                .and_then(|rest| rest.rsplit_once('.'))
                .map(|(name, _)| name)
                .ok_or(GitRunError::UnsafeFilter)?;
            if scoped {
                if scope.is_empty() || !scope.bytes().all(|byte| byte.is_ascii_lowercase()) {
                    return Err(GitRunError::UnsafeFilter);
                }
                if matches!(scope, "system" | "global") {
                    continue;
                }
            }
            // `-c` splits at the first `=`; git config names hold no
            // newline, and control characters are refused outright.
            if name.is_empty() || name.contains('=') || name.chars().any(char::is_control) {
                return Err(GitRunError::UnsafeFilter);
            }
            drivers.insert(name.to_owned());
        }
        Ok(drivers)
    }

    /// `-c hook.<name>.enabled=false` for every hook defined in configuration
    /// (git 2.54 and later run `hook.<name>.command` for `hook.<name>.event`,
    /// which `core.hooksPath` does not cover), including those pulled in by an
    /// include. Fails closed: a read that fails or a name `-c` cannot express
    /// exactly is an error and the write does not run.
    pub(crate) fn hook_overrides(
        &self,
        directory: &Path,
        deadline: Option<Instant>,
        abort: Option<&AtomicBool>,
    ) -> Result<Vec<String>, GitRunError> {
        let run = Run {
            abort,
            ..Run::read(GitCommand::HookConfig, &[], self.limits.max_output_bytes)
        };
        let keys = match self.spawn(&run, &[], directory, false, deadline) {
            Ok(output) => output.stdout,
            // `git config --get-regexp` exits 1 when nothing matches.
            Err(GitRunError::Failed {
                code: Some(1),
                stderr,
            }) if stderr.is_empty() => Vec::new(),
            Err(error) => return Err(error),
        };
        let keys = String::from_utf8(keys).map_err(|_| GitRunError::UnsafeHook)?;
        let mut names = BTreeSet::new();
        for key in keys.lines() {
            let rest = key.strip_prefix("hook.").ok_or(GitRunError::UnsafeHook)?;
            // `hook.<name>.<variable>`; a key without a subsection (such as
            // `hook.jobs`) is a setting, not a hook.
            let Some((name, _)) = rest.rsplit_once('.') else {
                continue;
            };
            if name.is_empty() || name.contains('=') || name.chars().any(char::is_control) {
                return Err(GitRunError::UnsafeHook);
            }
            names.insert(name.to_owned());
        }
        Ok(names
            .into_iter()
            .map(|name| format!("hook.{name}.enabled=false"))
            .collect())
    }

    /// Start one git process for a typed template plus operands and collect
    /// its bounded output. The template is a [`Template`], so only a command
    /// of the closed read set, a branch write, a discard write or a process of
    /// a sync operation can run.
    ///
    /// Git runs in its own process group so that a deadline or an abort
    /// reaches the programs it started (filters, transports) too. A read is
    /// killed at its deadline, and so is a process of a sync operation, whose
    /// caller passes a deadline only for an automatic fetch. Any other write is not: at its deadline the run is reported through
    /// [`Run::on_deadline`] and git is waited for, and only [`Run::abort`]
    /// kills it.
    pub(crate) fn spawn(
        &self,
        run: &Run<'_>,
        overrides: &[String],
        directory: &Path,
        use_current_dir: bool,
        deadline: Option<Instant>,
    ) -> Result<GitOutput, GitRunError> {
        self.spawn_with_env(run, overrides, &[], directory, use_current_dir, deadline)
    }

    /// [`Self::spawn`] with `env` set in git's environment last, after the
    /// inherited variables are scrubbed: the `GIT_SSH_COMMAND` of a sync
    /// operation on Windows.
    pub(crate) fn spawn_with_env(
        &self,
        run: &Run<'_>,
        overrides: &[String],
        env: &[(&str, &OsStr)],
        directory: &Path,
        use_current_dir: bool,
        deadline: Option<Instant>,
    ) -> Result<GitOutput, GitRunError> {
        let write = run.template.is_write();
        let sync_write = write && matches!(run.template, Template::Sync(_));
        let killable =
            !write || (run.template.is_killed_at_deadline() && run.on_deadline.is_none());
        let mut deadline = deadline;
        if let Some(folder) = bare_repository_above(directory, &device) {
            // As git ends where it finds no repository it may use.
            return Err(GitRunError::Failed {
                code: Some(128),
                stderr: crate::git_branch::bounded(&format!(
                    "Made does not use bare repositories: {} is one.",
                    folder.display().to_string().trim_start_matches(r"\\?\")
                )),
            });
        }
        let mut process = Command::new(&self.program);
        // A write of a sync operation follows git's own transport policy and
        // the repository's (see [`crate::git_sync`]).
        for setting in HARDENED_CONFIG
            .iter()
            .filter(|setting| !(sync_write && setting.starts_with("protocol.")))
        {
            process.arg("-c").arg(setting);
        }
        if self.discard {
            for setting in DISCARD_CONFIG {
                process.arg("-c").arg(setting);
            }
        }
        if write {
            process
                .arg("-c")
                .arg(format!("core.hooksPath={}", made_platform::NULL_DEVICE));
            for setting in WRITE_CONFIG {
                process.arg("-c").arg(setting);
            }
        }
        if sync_write {
            for setting in SYNC_CONFIG {
                process.arg("-c").arg(setting);
            }
        }
        for setting in overrides {
            process.arg("-c").arg(setting);
        }
        for name in SCRUBBED_ENV {
            process.env_remove(name);
        }
        let write_scrubbed = if sync_write {
            SYNC_SCRUBBED_ENV
        } else if write {
            WRITE_SCRUBBED_ENV
        } else {
            &[]
        };
        for name in write_scrubbed {
            process.env_remove(name);
        }
        for (name, _) in std::env::vars_os() {
            // Names of variables differ by letter case only on some hosts.
            if name
                .to_str()
                .map(str::to_ascii_uppercase)
                .is_some_and(|name| {
                    SCRUBBED_ENV_PREFIXES
                        .iter()
                        .any(|prefix| name.starts_with(prefix))
                })
            {
                process.env_remove(name);
            }
        }
        process
            .arg("-C")
            .arg(directory)
            .args(run.template.args())
            .args(run.operands)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_PAGER", "cat")
            .env("LC_ALL", "C")
            .stdin(match run.stdin {
                Some(input) => Stdio::from(input.try_clone().map_err(GitRunError::Io)?),
                None => Stdio::null(),
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if !sync_write {
            // Every other process gets an unpredictable transport name that is
            // none, and no lazy fetch.
            let protocol = allowed_protocol()?;
            process
                .env("GIT_NO_LAZY_FETCH", "1")
                .env("GIT_ALLOW_PROTOCOL", protocol);
        }
        // Git leads its own process group so a kill reaches the programs it
        // started (filters, transports) too. A write of a sync operation
        // starts without a terminal to ask on (see `spawn_without_terminal`),
        // which also makes it lead a new group.
        if !sync_write {
            made_platform::own_process_group(&mut process);
        }
        // Made has no console: no git process, nor any program it starts,
        // opens a console window.
        made_platform::hide_console_window(&mut process);
        if write {
            // Writes take git's normal locks and never open an editor.
            process
                .env("GIT_OPTIONAL_LOCKS", "1")
                .env("GIT_EDITOR", ":")
                .env("GIT_SEQUENCE_EDITOR", ":");
        } else {
            process.env("GIT_OPTIONAL_LOCKS", "0");
        }
        if sync_write {
            // Neither ssh nor Git Credential Manager asks anything.
            process
                .env("SSH_ASKPASS_REQUIRE", "never")
                .env("GCM_INTERACTIVE", "never");
            // OpenSSH before 8.4 ignores `SSH_ASKPASS_REQUIRE` and, without a
            // terminal and with a display, runs an askpass program: this one
            // always fails.
            if let Some(fails) = FAILING_PROGRAMS
                .iter()
                .map(Path::new)
                .find(|program| program.is_file())
            {
                process.env("SSH_ASKPASS", fails);
            }
        }
        if run.literal_pathspecs {
            process.env("GIT_LITERAL_PATHSPECS", "1");
        }
        for (name, value) in env {
            process.env(name, value);
        }
        if use_current_dir {
            process.current_dir(directory);
        }
        // Git runs on threads that nothing waits for when Made ends.
        let spawning = made_platform::spawning().ok_or(GitRunError::Aborted)?;
        let child = if sync_write {
            PipedChild::spawn_without_terminal(&mut process)
        } else {
            PipedChild::spawn(&mut process)
        }
        .map_err(GitRunError::Spawn);
        drop(spawning);
        let mut started = StartedGit {
            child: child?,
            captures: Vec::with_capacity(2),
            write,
            abort: run.abort,
        };
        let StartedGit {
            child, captures, ..
        } = &mut started;
        let pipes = child.take_pipes().map_err(GitRunError::Io)?;
        for pipe in pipes {
            match pipe {
                Ok(pipe) => captures.push(Capture::new(Some(pipe))),
                // A started write is never killed for a stream error: that
                // stream is closed as empty and git is waited for.
                Err(_) if write => captures.push(Capture::new(None)),
                Err(error) => {
                    child.kill_and_group();
                    return Err(GitRunError::Io(error));
                }
            }
        }
        let pid = child.id();
        let mut status = None;
        let mut exited_at: Option<Instant> = None;
        let mut swept = false;
        let mut wait_failed = false;
        let aborted = || {
            run.abort
                .is_some_and(|abort| abort.load(std::sync::atomic::Ordering::SeqCst))
        };
        let result = 'run: loop {
            if aborted() {
                break Err(GitRunError::Aborted);
            }
            if status.is_none() {
                match child.try_wait() {
                    Ok(Some(value)) => {
                        status = Some(value);
                        exited_at = Some(Instant::now());
                    }
                    Ok(None) => {}
                    Err(error) => {
                        wait_failed = true;
                        break Err(GitRunError::Io(error));
                    }
                }
            }
            // Everything git wrote before it exited is in the pipes by now, so
            // what is read after the exit was seen is the whole output. No end
            // of file is awaited for that where it is not needed: any other
            // process holding a write end keeps one from coming. It can also
            // keep the pipe from ever being dry, so a pass ends after a fixed
            // amount and everything else is looked at between two of them.
            let mut progressed = false;
            let mut dry = true;
            for capture in captures.iter_mut() {
                match capture.read_available(run.max_output_bytes, run.truncate_output) {
                    Ok(read) => {
                        progressed |= read.progressed;
                        dry &= read.dry;
                    }
                    Err(error) if !write => break 'run Err(error),
                    // As above: closed as empty, and git is waited for.
                    Err(_) => capture.close_as_empty(),
                }
            }
            if let (Some(exit), Some(at)) = (status, exited_at) {
                let waited = at.elapsed();
                let complete = dry && captures.iter().all(Capture::settled);
                let ended = captures.iter().all(Capture::ended);
                // A descendant that inherited the pipes can keep them open
                // after git exited: sweep what is left of git's group. One of a
                // write has a moment to end by itself.
                let held = !ended && (waited >= PIPE_GRACE || (complete && !write));
                if held && !swept {
                    swept = true;
                    made_platform::kill_reaped_child_group(pid);
                }
                // Stop waiting for what is still held when even that does not
                // help (the holder left git's group, or never was in it).
                if complete && (ended || held) || waited >= PIPE_ABANDON {
                    if !complete && !write {
                        break Err(GitRunError::Io(io::Error::other(
                            "git's output did not close after it exited",
                        )));
                    }
                    let mut captured = captures.iter_mut().map(|c| std::mem::take(&mut c.bytes));
                    let stdout = captured.next().unwrap_or_default();
                    let mut stderr = String::from_utf8_lossy(&captured.next().unwrap_or_default())
                        .trim()
                        .to_owned();
                    if !complete {
                        stderr.push_str(" (output incomplete)");
                    }
                    break if exit.success()
                        || (run.exit_one_is_output && exit.code() == Some(1))
                        || (run.exit_usage_is_output && exit.code() == Some(129))
                        || run.any_exit_is_output
                    {
                        Ok(GitOutput {
                            stdout,
                            stderr,
                            incomplete: !complete,
                        })
                    } else {
                        Err(GitRunError::Failed {
                            code: exit.code(),
                            stderr,
                        })
                    };
                }
            }
            if deadline.is_some_and(|limit| Instant::now() >= limit) {
                if killable {
                    break Err(GitRunError::Deadline);
                }
                // A started write is never killed for taking long: say so
                // once, then wait for git.
                deadline = None;
                if let Some(on_deadline) = run.on_deadline {
                    on_deadline();
                }
            }
            if !progressed {
                let pipes: Vec<_> = captures.iter().filter_map(|c| c.pipe.as_ref()).collect();
                ChildPipe::wait_readable(&pipes, POLL_INTERVAL);
            }
        };
        // Signal git's process group only for a deadline, an abort or a read
        // that must stop, and only through the platform helpers, which never
        // signal Made's own group. Git that already exited was reaped, so only
        // what holds its pipes is swept. After a normal exit, whatever its
        // status, nothing more is signalled here: what was left of the group
        // and held a pipe has been swept above.
        let stop = match &result {
            Err(GitRunError::Aborted) => true,
            // Git could not be waited for: reap it through the platform helper
            // rather than leave it behind.
            Err(GitRunError::Io(_)) if wait_failed => true,
            Err(GitRunError::Deadline) => killable,
            Err(GitRunError::OutputLimit | GitRunError::Io(_)) => !write,
            _ => false,
        };
        if stop {
            if status.is_none() {
                child.kill_and_group();
            } else if !captures.iter().all(Capture::ended) {
                made_platform::kill_reaped_child_group(pid);
            }
        }
        result
    }

    /// Read metadata for `directory`.
    ///
    /// Missing directories, non-repositories, and partial read failures return
    /// `Unknown`; a spawn failure returns `Unavailable`. The function never
    /// returns an error and never panics.
    pub fn read_metadata(&self, directory: impl AsRef<Path>) -> WorktreeMetadata {
        let directory = directory.as_ref();
        let toplevel = match self.run(GitCommand::ShowToplevel, directory) {
            Ok(output) if !output.is_empty() => {
                let path = PathBuf::from(output);
                Some(fs::canonicalize(&path).unwrap_or(path))
            }
            Ok(_) => {
                return WorktreeMetadata::unknown(format!(
                    "git did not report a worktree root for {}",
                    directory.display()
                ))
            }
            Err(GitRunError::Spawn(error)) => {
                return WorktreeMetadata::unavailable(format!(
                    "could not run git ({}): {error}",
                    self.program.to_string_lossy()
                ))
            }
            Err(GitRunError::Failed { stderr, .. }) => {
                return WorktreeMetadata::unknown(if stderr.is_empty() {
                    "not a git repository".to_owned()
                } else {
                    format!("not a git repository or git failed: {stderr}")
                })
            }
            Err(error) => {
                return WorktreeMetadata::unknown(format!(
                    "not a git repository or git read failed: {error}"
                ))
            }
        };

        let mut unknown_reason: Option<String> = None;
        let branch_output = self.run(GitCommand::Branch, directory);
        let (branch, detached) = match branch_output {
            Ok(value) if value == "HEAD" => (None, true),
            Ok(value) if !value.is_empty() => (Some(value), false),
            Ok(_) => {
                unknown_reason.get_or_insert_with(|| "git did not report a branch".to_owned());
                (None, false)
            }
            // A branch with no commit yet has no `HEAD` to abbreviate: that
            // one failure, and no other, falls back to the symbolic ref, which
            // still names the branch.
            Err(error) if is_unborn_head(&error) => {
                match self.run(GitCommand::BranchCurrent, directory) {
                    Ok(name) if !name.is_empty() => (Some(name), false),
                    _ => {
                        unknown_reason
                            .get_or_insert_with(|| format!("branch read failed: {error}"));
                        (None, false)
                    }
                }
            }
            Err(error) => {
                unknown_reason.get_or_insert_with(|| format!("branch read failed: {error}"));
                (None, false)
            }
        };
        let (commit_abbrev, commit_subject) = if detached {
            let abbrev = self
                .run(GitCommand::CommitId, directory)
                .ok()
                .filter(|value| !value.is_empty());
            let subject = self.run(GitCommand::CommitSubject, directory).ok();
            (abbrev, subject)
        } else {
            (None, None)
        };

        let git_dir = self
            .run(GitCommand::GitDir, directory)
            .ok()
            .and_then(|value| normalize_git_path(directory, &value));
        let common_dir = self
            .run(GitCommand::CommonDir, directory)
            .ok()
            .and_then(|value| normalize_git_path(directory, &value));
        if git_dir.is_none() {
            unknown_reason.get_or_insert_with(|| "git directory was not reported".to_owned());
        }
        if common_dir.is_none() {
            unknown_reason
                .get_or_insert_with(|| "git common directory was not reported".to_owned());
        }

        let is_linked_worktree =
            matches!((&git_dir, &common_dir), (Some(git), Some(common)) if git != common);

        let worktrees = self
            .run(GitCommand::WorktreeList, directory)
            .map(|output| parse_worktree_list(&output))
            .unwrap_or_default();
        let worktree_count = worktrees.len();

        let matching = toplevel.as_ref().and_then(|toplevel| {
            worktrees
                .iter()
                .find(|entry| entry.path.as_ref() == Some(toplevel))
        });
        let directory_name = toplevel.as_ref().and_then(|path| {
            path.file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .filter(|name| !name.is_empty())
        });
        let worktree_label = matching
            .and_then(|entry| entry.branch.clone())
            .or_else(|| branch.clone())
            .or_else(|| directory_name.clone());

        let status = if unknown_reason.is_some() {
            MetadataStatus::Unknown
        } else {
            MetadataStatus::Known
        };

        WorktreeMetadata {
            status,
            is_worktree: true,
            toplevel,
            branch,
            detached,
            commit_abbrev,
            commit_subject,
            is_linked_worktree,
            directory_name,
            worktree_label,
            git_dir,
            common_dir,
            worktree_count,
            reason: unknown_reason,
        }
    }

    /// Read porcelain status for `directory`.
    ///
    /// `directory` is both the process cwd and git's `-C` path. The fixed
    /// pathspec is `.`, so a subdirectory explorer root does not list the rest
    /// of the repository. `toplevel`, when known, interprets porcelain paths,
    /// which are relative to the repository root. A spawn failure is
    /// [`GitStatusRead::Unavailable`]; a failed read is [`GitStatusRead::Failed`].
    /// Neither panics.
    pub fn read_status(&self, directory: &Path, toplevel: Option<&Path>) -> GitStatusRead {
        // Porcelain paths are relative to the repository root. Canonicalize
        // both sides so a symlink prefix (`/var` vs `/private/var`) cannot
        // drop every entry.
        let directory = fs::canonicalize(directory).unwrap_or_else(|_| directory.to_path_buf());
        let toplevel =
            toplevel.map(|path| fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf()));
        match self.execute(GitCommand::Status, &directory, true) {
            Ok(output) => GitStatusRead::Ready(group_status(
                &parse_porcelain_v1_z(&output.stdout),
                &directory,
                toplevel.as_deref(),
            )),
            Err(GitRunError::Spawn(error)) => GitStatusRead::Unavailable {
                reason: format!(
                    "could not run git ({}): {error}",
                    self.program.to_string_lossy()
                ),
            },
            Err(error) => GitStatusRead::Failed {
                reason: error.to_string(),
            },
        }
    }

    /// Read the sync counts of the repository at `directory`: the current
    /// branch, its upstream and ahead/behind counts, the remotes and the sync
    /// remote. Local only: every process is a hardened read, so no transport
    /// can start. `None` when any of the reads fails; the status it goes with
    /// does not depend on it.
    pub fn read_sync(&self, directory: &Path) -> Option<SyncInfo> {
        let directory = fs::canonicalize(directory).unwrap_or_else(|_| directory.to_path_buf());
        let deadline = self.limits.deadline.map(|limit| Instant::now() + limit);
        let read = |command: GitCommand, operands: &[OsString]| {
            let run = Run::read(command, operands, self.limits.max_output_bytes);
            self.spawn(&run, &[], &directory, false, deadline)
        };
        let quiet_one = |result: Result<GitOutput, GitRunError>| match result {
            Ok(output) => Some(output.stdout),
            // `symbolic-ref -q` exits 1, quietly, on a detached HEAD, and
            // `config --get-regexp` when nothing is set.
            Err(GitRunError::Failed {
                code: Some(1),
                stderr,
            }) if stderr.is_empty() => Some(Vec::new()),
            Err(_) => None,
        };
        let sync_read = |template| {
            let run = Run {
                template: Template::Sync(template),
                ..Run::read(GitCommand::RemoteList, &[], self.limits.max_output_bytes)
            };
            quiet_one(self.spawn(&run, &[], &directory, false, deadline))
        };
        // The full symbolic ref, as the planner reads it: the short name would
        // be `heads/<name>` when a tag has the same name.
        let branch = String::from_utf8_lossy(&sync_read(crate::git_sync::SyncTemplate::Head)?)
            .trim()
            .strip_prefix("refs/heads/")
            .map(str::to_owned);
        let settings =
            crate::git_sync::Settings::parse(&sync_read(crate::git_sync::SyncTemplate::Settings)?)?;
        let remotes = read(GitCommand::RemoteList, &[]).ok()?;
        let remotes: Vec<String> = String::from_utf8_lossy(&remotes.stdout)
            .lines()
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
            .collect();
        let counts = match &branch {
            Some(name) if crate::git_sync::valid_name(name) => {
                let pattern = OsString::from(format!("refs/heads/{name}"));
                String::from_utf8_lossy(&read(GitCommand::SyncCounts, &[pattern]).ok()?.stdout)
                    .into_owned()
            }
            Some(_) => return None,
            None => String::new(),
        };
        let tracking = crate::git_sync::tracking(branch.as_deref(), &remotes, &settings);
        Some(parse_sync(branch, &counts, tracking, remotes.len()))
    }
}

/// Combine the current branch, the [`GitCommand::SyncCounts`] output for it
/// (empty when it has no commit yet or `HEAD` is detached), what configuration
/// says about its upstream and sync remote, and the number of remotes into a
/// [`SyncInfo`].
fn parse_sync(
    branch: Option<String>,
    counts: &str,
    tracking: crate::git_sync::Tracking,
    remotes: usize,
) -> SyncInfo {
    let wanted = branch.as_ref().map(|name| format!("refs/heads/{name}"));
    let mut fields = counts
        .lines()
        .map(|line| line.split('\0').collect::<Vec<_>>())
        .find(|fields| fields.len() == 3 && Some(fields[0]) == wanted.as_deref())
        .unwrap_or_default()
        .into_iter()
        .skip(1);
    let (short, track) = (
        fields.next().unwrap_or_default(),
        fields.next().unwrap_or_default(),
    );
    let upstream = (tracking.upstream.is_some() && !short.is_empty()).then(|| short.to_owned());
    let present = upstream.is_some() && track != "gone";
    let (mut ahead, mut behind) = (0, 0);
    if present {
        for part in track.split(", ") {
            if let Some(number) = part.strip_prefix("ahead ") {
                ahead = number.parse().unwrap_or(0);
            } else if let Some(number) = part.strip_prefix("behind ") {
                behind = number.parse().unwrap_or(0);
            }
        }
    }
    SyncInfo {
        branch,
        upstream,
        upstream_present: present,
        foreign_upstream: tracking.foreign,
        ahead,
        behind,
        sync_remote: tracking.sync_remote,
        remote_count: u32::try_from(remotes).unwrap_or(u32::MAX),
    }
}

/// Whether `rev-parse --abbrev-ref HEAD` failed because the branch has no
/// commit yet: git exits 128 saying `HEAD` is an unknown revision. A timeout, a
/// spawn failure or any other failure is not that.
pub(crate) fn is_unborn_head(error: &GitRunError) -> bool {
    matches!(
        error,
        GitRunError::Failed { code: Some(128), stderr }
            if stderr.contains("ambiguous argument 'HEAD'") || stderr.contains("unknown revision")
    )
}

/// `-c` settings that disable the filter drivers `drivers`: no clean or
/// process command runs and a driver that was required is not.
pub(crate) fn driver_overrides(drivers: BTreeSet<String>) -> Vec<String> {
    drivers
        .into_iter()
        .flat_map(|name| {
            [
                format!("filter.{name}.clean="),
                format!("filter.{name}.process="),
                format!("filter.{name}.required=false"),
            ]
        })
        .collect()
}

/// Whether `git config` refused `--show-scope` as an unknown option, as
/// git before 2.26 does: a usage exit (129) naming that option. Every other
/// failure keeps status failed closed.
fn rejects_show_scope(error: &GitRunError) -> bool {
    matches!(
        error,
        GitRunError::Failed { code: Some(129), stderr }
            if stderr.contains("unknown option") && stderr.contains("show-scope")
    )
}

/// The closed set of commands a runner starts: a read of the read allowlist,
/// one of the branch writes, one of the discard writes, the removal or
/// addition of a linked worktree, or a process of a sync operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Template {
    /// A command of the read-only set.
    Read(GitCommand),
    /// One of the branch operations.
    Write(crate::git_branch::BranchTemplate),
    /// One of the discard operations: restore working-tree files or unstage.
    Discard(crate::git_discard::DiscardTemplate),
    /// The removal of a linked worktree.
    RemoveWorktree,
    /// The addition of a worktree with a new branch.
    AddWorktree,
    /// One process of a sync operation: its configuration read, the fetch,
    /// the fast-forward of a pull, a push or a publish.
    Sync(crate::git_sync::SyncTemplate),
}

impl Template {
    /// The fixed argument vector.
    pub(crate) const fn args(self) -> &'static [&'static str] {
        match self {
            Self::Read(command) => command.args(),
            Self::Write(template) => template.args(),
            Self::Discard(template) => template.args(),
            Self::RemoveWorktree => crate::git_worktree::WORKTREE_REMOVE_ARGUMENTS,
            Self::AddWorktree => crate::git_worktree::WORKTREE_ADD_ARGUMENTS,
            Self::Sync(template) => template.args(),
        }
    }

    /// A write: hooks, submodule recursion and editors are disabled and git's
    /// normal locks are taken.
    pub(crate) const fn is_write(self) -> bool {
        match self {
            Self::Write(_) | Self::Discard(_) | Self::RemoveWorktree | Self::AddWorktree => true,
            Self::Sync(template) => template.is_write(),
            Self::Read(_) => false,
        }
    }

    /// A process stopped at its deadline although it writes: a sync operation,
    /// whose caller passes a deadline only for an automatic fetch, or with a
    /// [`Run::on_deadline`], which then is called instead.
    const fn is_killed_at_deadline(self) -> bool {
        matches!(self, Self::Sync(_))
    }
}

/// One process invocation: a typed template, the operands that follow it and
/// how the process is bounded and supervised.
pub(crate) struct Run<'a> {
    /// The command; nothing outside [`Template`] can be run.
    pub(crate) template: Template,
    /// Operands appended after the template. Read templates that take
    /// operands end in `--`; write operands are validated names.
    pub(crate) operands: &'a [OsString],
    /// Maximum bytes kept from stdout and stderr separately.
    pub(crate) max_output_bytes: Option<u64>,
    /// Keep the first `max_output_bytes` and drain the rest instead of
    /// killing git, for a write that must not be interrupted half done.
    pub(crate) truncate_output: bool,
    /// Treat exit code 1 with output as success, as `diff --no-index` does
    /// when the files differ.
    pub(crate) exit_one_is_output: bool,
    /// Treat exit code 129 (usage) with output as success, as `-h` exits.
    pub(crate) exit_usage_is_output: bool,
    /// Treat every exit code as success: the caller judges the output itself.
    pub(crate) any_exit_is_output: bool,
    /// Git's standard input, a complete file ([`GitRunner::list_input`]) read
    /// from where it stands; `None` leaves it empty.
    pub(crate) stdin: Option<&'a fs::File>,
    /// Interpret operands as literal file names, never as pathspec patterns.
    pub(crate) literal_pathspecs: bool,
    /// Called once when a write passes its deadline while git still runs.
    pub(crate) on_deadline: Option<&'a dyn Fn()>,
    /// Set on shutdown: the process group is killed and the run ends.
    pub(crate) abort: Option<&'a AtomicBool>,
}

impl<'a> Run<'a> {
    /// A read-only invocation of `command` with `operands`.
    pub(crate) fn read(
        command: GitCommand,
        operands: &'a [OsString],
        max_output_bytes: Option<u64>,
    ) -> Self {
        Self {
            template: Template::Read(command),
            operands,
            max_output_bytes,
            truncate_output: false,
            exit_one_is_output: false,
            exit_usage_is_output: false,
            any_exit_is_output: false,
            stdin: None,
            literal_pathspecs: false,
            on_deadline: None,
            abort: None,
        }
    }
}

/// A git that was started. Dropped on the way out of [`GitRunner::spawn`], also
/// when the caller's callback panics: a write is waited for and never killed,
/// so nothing that outlives this value runs beside it; a read is stopped. The
/// output of a write is read until then: a closed pipe, or a full one, would
/// stop it as well.
struct StartedGit<'a> {
    child: PipedChild,
    captures: Vec<Capture>,
    write: bool,
    abort: Option<&'a AtomicBool>,
}

impl Drop for StartedGit<'_> {
    fn drop(&mut self) {
        // Every ordinary way out has reaped git already or killed it.
        while let Ok(None) = self.child.try_wait() {
            let quitting = self
                .abort
                .is_some_and(|abort| abort.load(std::sync::atomic::Ordering::SeqCst));
            if quitting || !self.write {
                self.child.kill_and_group();
                return;
            }
            for capture in &mut self.captures {
                let _ = capture.read_available(Some(0), true);
            }
            thread::sleep(Duration::from_millis(5));
        }
    }
}

/// The folder that git, looking for the repository of `directory`, would take
/// for one because it is a git directory itself: a bare repository, such as one
/// that another repository's working tree contains, whose configuration came
/// with that working tree. Made never uses one, whatever the version of git.
///
/// The walk is git's: at every folder a `.git` first, then the folder itself,
/// no further than the filesystem it starts on, as `device` tells them apart.
/// Git directories that git keeps for a working tree are not bare repositories,
/// and are told by their path as git tells them. What cannot be looked at is
/// left to git.
fn bare_repository_above(
    directory: &Path,
    device: &dyn Fn(&Path) -> Option<u64>,
) -> Option<PathBuf> {
    let directory = fs::canonicalize(directory).ok()?;
    let start = device(&directory);
    for folder in directory.ancestors() {
        if device(folder) != start {
            return None;
        }
        let inner = folder.join(".git");
        match fs::metadata(&inner) {
            // A file names the repository, or git ends at it.
            Ok(metadata) if metadata.is_file() => return None,
            Ok(metadata) if metadata.is_dir() && is_valid_git_directory(&inner) => return None,
            // Git passes over anything else.
            _ => {}
        }
        if is_kept_by_git(folder) {
            if is_valid_git_directory(folder) {
                return None;
            }
        } else if may_be_git_directory(folder) {
            return Some(folder.to_path_buf());
        }
    }
    None
}

/// The filesystem of `folder` where git tells filesystems apart, which is not
/// on Windows.
fn device(folder: &Path) -> Option<u64> {
    if made_platform::NAMES_RESOLVE_AS_ON_WINDOWS {
        return None;
    }
    made_platform::entry_state(folder)
        .ok()
        .map(|entry| entry.device)
}

/// Whether the git directory `folder` is the `.git` of a working tree, or what
/// git keeps in one for a linked worktree or a submodule.
fn is_kept_by_git(folder: &Path) -> bool {
    let names: Vec<_> = folder.iter().collect();
    names.last().is_some_and(|name| *name == ".git")
        || names
            .windows(3)
            .any(|names| names[0] == ".git" && (names[1] == "worktrees" || names[1] == "modules"))
}

/// What the `HEAD` of a folder is, as git reads it.
enum Head {
    /// A link, with what it names.
    Link(PathBuf),
    /// A file, with its first bytes.
    File(Vec<u8>),
}

fn read_head(folder: &Path) -> Option<Head> {
    let head = folder.join("HEAD");
    let metadata = fs::symlink_metadata(&head).ok()?;
    if metadata.is_symlink() {
        return fs::read_link(&head).ok().map(Head::Link);
    }
    let file = made_platform::open_regular_file_nofollow(&head, false).ok()?;
    let mut start = Vec::new();
    file.take(255).read_to_end(&mut start).ok()?;
    Some(Head::File(start))
}

/// White space as git's own character table has it.
const fn is_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | b'\r')
}

fn starts_with_object_id(bytes: &[u8]) -> bool {
    bytes.len() >= 40 && bytes[..40].iter().all(u8::is_ascii_hexdigit)
}

/// Whether git takes `folder`, a `.git` or one that git keeps in it, for a git
/// directory, exactly: where it does not, it goes on looking, and may find
/// another.
fn is_valid_git_directory(folder: &Path) -> bool {
    let names_a_commit = match read_head(folder) {
        Some(Head::Link(target)) => made_platform::os_str_to_bytes(target.as_os_str())
            .is_some_and(|target| target.starts_with(b"refs/")),
        Some(Head::File(start)) => {
            start.strip_prefix(b"ref:").is_some_and(|rest| {
                let spaces = rest.iter().take_while(|byte| is_space(**byte)).count();
                rest[spaces..].starts_with(b"refs/")
            }) || starts_with_object_id(&start)
        }
        None => false,
    };
    // Reached through the folder's own entry, which needs the right to search it.
    let searchable = |folder: PathBuf| fs::metadata(folder.join(".")).is_ok_and(|m| m.is_dir());
    names_a_commit
        && common_directory(folder).is_some_and(|common| {
            searchable(common.join("objects")) && searchable(common.join("refs"))
        })
}

/// Where the objects and refs of the git directory `folder` are.
fn common_directory(folder: &Path) -> Option<PathBuf> {
    let pointer = folder.join("commondir");
    if fs::symlink_metadata(&pointer).is_err() {
        return Some(folder.to_path_buf());
    }
    let mut named = Vec::new();
    made_platform::open_regular_nonblocking(&pointer)
        .ok()?
        .take(MAX_GIT_POINTER_BYTES)
        .read_to_end(&mut named)
        .ok()?;
    while named
        .last()
        .is_some_and(|byte| matches!(byte, b'\n' | b'\r'))
    {
        named.pop();
    }
    Some(folder.join(made_platform::os_string_from_bytes(&named)?))
}

/// Whether git could take `folder` itself for a git directory: anything that
/// looks like one is refused, also where git would not take it.
fn may_be_git_directory(folder: &Path) -> bool {
    let names_a_commit = match read_head(folder) {
        Some(Head::Link(_)) => true,
        Some(Head::File(start)) => start.starts_with(b"ref:") || starts_with_object_id(&start),
        None => false,
    };
    names_a_commit
        && (folder.join("commondir").exists()
            || (folder.join("objects").exists() && folder.join("refs").exists()))
}

/// The app-owned directory for the lists of a discard.
fn default_list_directory() -> Option<PathBuf> {
    static DIRECTORY: OnceLock<Option<PathBuf>> = OnceLock::new();
    DIRECTORY
        .get_or_init(|| {
            made_platform::AppPaths::resolve(&made_platform::PathsInputs::from_env(
                made_platform::PlatformFamily::current(),
            ))
            .ok()
            .map(|paths| paths.temp_dir.join("git-lists"))
        })
        .clone()
}

/// Remove, once per process and directory, the lists that a process which
/// ended abruptly left in `directory`.
fn remove_leftover_lists(directory: &Path) {
    static DONE: OnceLock<Mutex<BTreeSet<PathBuf>>> = OnceLock::new();
    let first = DONE
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(directory.to_path_buf());
    if first {
        made_platform::remove_leftover_private_inputs(directory);
    }
}

/// Whether git reported an error or a fatal condition on stderr, even on a
/// run that exited successfully.
pub(crate) fn reports_error(stderr: &str) -> bool {
    stderr
        .lines()
        .any(|line| line.starts_with("error:") || line.starts_with("fatal:"))
}

pub(crate) struct GitOutput {
    pub(crate) stdout: Vec<u8>,
    /// Trimmed stderr of a run that succeeded.
    pub(crate) stderr: String,
    /// A pipe stayed open after git exited and was given up on.
    pub(crate) incomplete: bool,
}

/// One output pipe of a Git child, read by the polling loop of
/// [`GitRunner::spawn`]. Once Git has exited and the pipe is read dry, the
/// output is complete without an end of file on Unix; see [`ChildPipe`].
struct Capture {
    /// `None` once the pipe failed and was closed.
    pipe: Option<ChildPipe>,
    bytes: Vec<u8>,
}

/// What one pass over a pipe did.
struct Drained {
    /// Whether anything was read.
    progressed: bool,
    /// Whether nothing is left to read now.
    dry: bool,
}

/// Why a pass over a pipe ended before the pipe was dry.
enum Interrupted {
    /// It took [`PASS_BYTES`]: the caller has something else to look at first.
    Full,
    Failed(GitRunError),
}

impl From<io::Error> for Interrupted {
    fn from(error: io::Error) -> Self {
        Self::Failed(error.into())
    }
}

impl Capture {
    fn new(pipe: Option<ChildPipe>) -> Self {
        Self {
            pipe,
            bytes: Vec::new(),
        }
    }

    /// Whether the output is complete once git has exited and the pipe is dry.
    fn settled(&self) -> bool {
        #[cfg(test)]
        if tests::awaits_the_end() {
            return self.ended();
        }
        self.pipe.as_ref().is_none_or(ChildPipe::settled)
    }

    /// Whether nothing holds the pipe any more.
    fn ended(&self) -> bool {
        self.pipe.as_ref().is_none_or(ChildPipe::ended)
    }

    fn close_as_empty(&mut self) {
        *self = Self::new(None);
    }

    /// Take what the pipe holds now, appending it to `bytes`, until it is dry
    /// or [`PASS_BYTES`] were taken. Past the output cap the first bytes are kept and
    /// the rest is read and dropped with `truncate`, for a write that must not
    /// be killed halfway for being chatty; without it the cap is an error.
    fn read_available(
        &mut self,
        max_output_bytes: Option<u64>,
        truncate: bool,
    ) -> Result<Drained, GitRunError> {
        let Some(pipe) = self.pipe.as_mut() else {
            return Ok(Drained {
                progressed: false,
                dry: true,
            });
        };
        let bytes = &mut self.bytes;
        let mut taken = 0;
        let read = pipe.read_available(|chunk| {
            #[cfg(test)]
            tests::after_chunk();
            taken += chunk.len();
            bytes.extend_from_slice(chunk);
            if let Some(limit) = max_output_bytes.filter(|limit| bytes.len() as u64 > *limit) {
                if !truncate {
                    return Err(Interrupted::Failed(GitRunError::OutputLimit));
                }
                bytes.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
            }
            if taken >= PASS_BYTES {
                return Err(Interrupted::Full);
            }
            Ok(())
        });
        match read {
            Ok(progressed) => Ok(Drained {
                progressed,
                dry: true,
            }),
            Err(Interrupted::Full) => Ok(Drained {
                progressed: true,
                dry: false,
            }),
            Err(Interrupted::Failed(error)) => Err(error),
        }
    }
}

/// How long the polling loop waits for output before looking at Git again.
const POLL_INTERVAL: Duration = Duration::from_millis(5);

/// Read metadata with the environment-configured runner.
pub fn read_metadata(directory: impl AsRef<Path>) -> WorktreeMetadata {
    GitRunner::from_env().read_metadata(directory)
}
fn normalize_git_path(directory: &Path, raw: &str) -> Option<PathBuf> {
    if raw.is_empty() {
        return None;
    }
    let p = PathBuf::from(raw);
    let p = if p.is_absolute() {
        p
    } else {
        directory.join(p)
    };
    Some(fs::canonicalize(&p).unwrap_or(p))
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PorcelainWorktree {
    path: Option<PathBuf>,
    branch: Option<String>,
}

/// Every record of the local metadata read, bare and empty paths included,
/// with each path canonicalized for comparison with the top level.
fn parse_worktree_list(text: &str) -> Vec<PorcelainWorktree> {
    parse_worktree_records(text)
        .into_iter()
        .map(|(entry, _)| PorcelainWorktree {
            path: Some(fs::canonicalize(&entry.path).unwrap_or(entry.path)),
            branch: entry.branch,
        })
        .collect()
}

/// One working tree from `git worktree list --porcelain`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeEntry {
    /// Working-tree path exactly as git reported it.
    pub path: PathBuf,
    /// Branch name without `refs/heads/`, when one is checked out.
    pub branch: Option<String>,
    /// Full `HEAD` commit id, when reported.
    pub head: Option<String>,
    /// Whether `HEAD` is detached.
    pub detached: bool,
    /// Whether git reports the directory as missing (`prunable`).
    pub missing: bool,
}

impl WorktreeEntry {
    /// Branch name, else the first 8 characters of a detached commit id.
    pub fn head_label(&self) -> Option<String> {
        self.branch.clone().or_else(|| {
            self.head
                .as_deref()
                .filter(|head| !head.is_empty())
                .map(|head| head.chars().take(8).collect())
        })
    }
}

/// Parse `git worktree list --porcelain` into working trees in repository
/// order (git lists the main worktree first). Pure: no path is resolved,
/// canonicalized or opened, so it is safe for remote output. Bare entries
/// have no working tree and are skipped.
pub fn parse_worktree_entries(text: &str) -> Vec<WorktreeEntry> {
    parse_worktree_records(text)
        .into_iter()
        .filter(|(entry, bare)| !bare && !entry.path.as_os_str().is_empty())
        .map(|(entry, _)| entry)
        .collect()
}

/// Whether the first `worktree` record, the repository's main one, is bare:
/// such a repository has no main worktree folder. Pure.
pub fn first_worktree_is_bare(text: &str) -> bool {
    parse_worktree_records(text)
        .first()
        .is_some_and(|(_, bare)| *bare)
}

/// Every `worktree` record in order, with whether it is bare. Pure.
pub(crate) fn parse_worktree_records(text: &str) -> Vec<(WorktreeEntry, bool)> {
    let mut entries = Vec::new();
    let mut current: Option<(WorktreeEntry, bool)> = None;
    for line in text.lines() {
        if let Some(path) = line.strip_prefix("worktree ") {
            entries.extend(current.take());
            current = Some((
                WorktreeEntry {
                    path: PathBuf::from(path),
                    branch: None,
                    head: None,
                    detached: false,
                    missing: false,
                },
                false,
            ));
            continue;
        }
        let Some((entry, bare)) = current.as_mut() else {
            continue;
        };
        if let Some(branch) = line.strip_prefix("branch ") {
            entry.branch = Some(
                branch
                    .strip_prefix("refs/heads/")
                    .unwrap_or(branch)
                    .to_owned(),
            );
        } else if let Some(head) = line.strip_prefix("HEAD ") {
            entry.head = Some(head.to_owned());
        } else if line == "detached" {
            entry.detached = true;
        } else if line == "bare" {
            *bare = true;
        } else if line == "prunable" || line.starts_with("prunable ") {
            entry.missing = true;
        }
    }
    entries.extend(current);
    entries
}

/// One change pill kind, in pill order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PillKind {
    /// Unmerged paths (`Merge Changes`).
    Conflicted,
    /// Index changes (`Staged Changes`).
    Staged,
    /// Unstaged changes to tracked paths (`Changes`).
    Modified,
    /// Untracked paths (`Untracked`).
    Untracked,
}

impl PillKind {
    /// Pill text after the count.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Conflicted => "conflicted",
            Self::Staged => "staged",
            Self::Modified => "modified",
            Self::Untracked => "untracked",
        }
    }
}

/// Whole-working-tree change counts with the `Grouped changes` classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChangeCounts {
    /// Rows of `Merge Changes`.
    pub conflicted: usize,
    /// Rows of `Staged Changes`.
    pub staged: usize,
    /// Rows of `Changes`.
    pub modified: usize,
    /// Rows of `Untracked`.
    pub untracked: usize,
}

impl ChangeCounts {
    /// Count the rows of each group of `snapshot`. Group it at the working
    /// tree's root to cover the whole working tree.
    pub fn from_snapshot(snapshot: &GitStatusSnapshot) -> Self {
        let mut counts = Self::default();
        for group in &snapshot.groups {
            let rows = group.rows.len();
            match group.title {
                GROUP_MERGE => counts.conflicted += rows,
                GROUP_STAGED => counts.staged += rows,
                GROUP_CHANGES => counts.modified += rows,
                GROUP_UNTRACKED => counts.untracked += rows,
                _ => {}
            }
        }
        counts
    }

    /// Count porcelain records over the whole working tree (no root filter).
    pub fn from_records(records: &[PorcelainRecord]) -> Self {
        let root = Path::new("/");
        Self::from_snapshot(&group_status(records, root, Some(root)))
    }

    /// Whether every count is zero.
    pub const fn is_clean(&self) -> bool {
        self.conflicted == 0 && self.staged == 0 && self.modified == 0 && self.untracked == 0
    }

    /// Nonzero counts in pill order.
    pub fn nonzero(&self) -> Vec<(PillKind, usize)> {
        [
            (PillKind::Conflicted, self.conflicted),
            (PillKind::Staged, self.staged),
            (PillKind::Modified, self.modified),
            (PillKind::Untracked, self.untracked),
        ]
        .into_iter()
        .filter(|(_, count)| *count > 0)
        .collect()
    }

    /// Pill texts (`N staged`) of the nonzero counts, in pill order.
    pub fn pill_labels(&self) -> Vec<String> {
        self.nonzero()
            .into_iter()
            .map(|(kind, count)| format!("{count} {}", kind.label()))
            .collect()
    }

    /// One tooltip and accessible name for the pills, `None` when clean.
    pub fn summary(&self) -> Option<String> {
        let labels = self.pill_labels();
        (!labels.is_empty()).then(|| format!("Changes: {}", labels.join(" · ")))
    }
}

/// Row letter of a copy. `C` is a conflict.
pub const COPY_LETTER: char = 'P';

/// Kind of change used by folder dots and row color.
///
/// Declaration order is the tooltip order for a mixed folder.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum ChangeKind {
    /// Untracked path or staged addition.
    New,
    /// Content or type change.
    Modified,
    /// Deletion.
    Deleted,
    /// Rename, or a git copy, told apart by the row letter.
    Renamed,
    /// Unmerged path.
    Conflict,
}

impl ChangeKind {
    /// Tooltip name. Never relies on color alone.
    pub const fn label(self) -> &'static str {
        match self {
            Self::New => "New",
            Self::Modified => "Modified",
            Self::Deleted => "Deleted",
            Self::Renamed => "Renamed",
            Self::Conflict => "Conflict",
        }
    }
}
/// One porcelain `-z` record, still relative to the repository root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PorcelainRecord {
    /// Index status (`X`).
    pub index: char,
    /// Worktree status (`Y`).
    pub worktree: char,
    /// Path without a trailing slash, byte for byte.
    pub path: Vec<u8>,
    /// Original path for a rename or copy, byte for byte.
    pub original: Option<Vec<u8>>,
    /// `true` when porcelain reported a directory (`path/`).
    pub is_directory: bool,
}

/// One row in a source-control group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitStatusRow {
    /// `U`, `A`, `M`, `D`, `R`, [`COPY_LETTER`] for a copy, or `C` for a
    /// conflict.
    pub letter: char,
    /// Semantic kind for color. The letter is the non-color cue.
    pub kind: ChangeKind,
    /// Absolute path under the explorer root: the row's identity, with the
    /// exact name git reported.
    pub path: PathBuf,
    /// Path relative to the explorer root, with the same exact name; shown
    /// through [`Self::display_name`].
    pub relative: PathBuf,
    /// Directory entries select only; they do not open a preview.
    pub is_directory: bool,
    /// Original path relative to the explorer root, when it is inside the root.
    pub original_relative: Option<PathBuf>,
}

impl GitStatusRow {
    /// Whether activating the row should open the read-only preview.
    pub const fn opens_preview(&self) -> bool {
        !self.is_directory
    }

    /// The relative path as text that is safe to show. Two rows may show the
    /// same text; only [`Self::exact_relative`] tells them apart.
    pub fn display_name(&self) -> String {
        crate::sanitize::sanitize_display(&self.relative.to_string_lossy(), usize::MAX)
    }

    /// The exact bytes of the relative path as git reported them, with `/`
    /// between components; `None` when this host's names cannot carry them, so
    /// that nothing may be done to the row by name.
    pub fn exact_relative(&self) -> Option<Vec<u8>> {
        exact_bytes(&self.relative)
    }

    /// [`Self::exact_relative`] of the previous path of a rename or copy.
    pub fn exact_original(&self) -> Option<Vec<u8>> {
        self.original_relative.as_deref().and_then(exact_bytes)
    }
}

/// The bytes git uses for `path`, or `None` for a name that stands in for one
/// the host cannot hold.
fn exact_bytes(path: &Path) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    for component in path.components() {
        let Component::Normal(part) = component else {
            return None;
        };
        // Where names are text, a name git reported in other bytes was decoded
        // with the replacement character.
        let part = made_platform::os_str_to_bytes(part)
            .filter(|part| made_platform::NAMES_ARE_BYTES || !holds_replacement(part))?;
        if !bytes.is_empty() {
            bytes.push(b'/');
        }
        bytes.extend_from_slice(&part);
    }
    Some(bytes)
}

fn holds_replacement(text: &[u8]) -> bool {
    text.windows(3).any(|three| three == "\u{fffd}".as_bytes())
}

/// One non-empty source-control section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitStatusGroup {
    /// Exact section title.
    pub title: &'static str,
    /// Rows in path order. A partially staged file may appear in two groups.
    pub rows: Vec<GitStatusRow>,
}

/// Kinds present in a folder, from the full status list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderMark {
    /// Unique kinds in tooltip order.
    pub kinds: Vec<ChangeKind>,
}

impl FolderMark {
    /// Two or more kinds share the neutral accent instead of one semantic color.
    pub fn is_mixed(&self) -> bool {
        self.kinds.len() > 1
    }

    /// The only kind, when the folder is not mixed.
    pub fn single(&self) -> Option<ChangeKind> {
        if self.kinds.len() == 1 {
            self.kinds.first().copied()
        } else {
            None
        }
    }

    /// Dot tooltip: one kind's name, or the kinds listed in order.
    pub fn tooltip(&self) -> String {
        self.kinds
            .iter()
            .map(|k| k.label())
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// Grouped status plus folder-dot marks keyed by absolute directory path.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GitStatusSnapshot {
    /// Non-empty groups, in Merge / Staged / Changes / Untracked order.
    pub groups: Vec<GitStatusGroup>,
    /// Ancestor folders that contain a change, including collapsed ones.
    pub folders: BTreeMap<PathBuf, FolderMark>,
    /// Branch, upstream and ahead/behind counts, read beside the status;
    /// `None` when that read failed or was not made.
    pub sync: Option<SyncInfo>,
}

/// What git configuration and the local references say about syncing the
/// current branch: nothing here contacts a remote.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct SyncInfo {
    /// The branch `HEAD` points to; `None` while it is detached.
    pub branch: Option<String>,
    /// The upstream's short name (`origin/main`) when one is configured.
    pub upstream: Option<String>,
    /// Whether the upstream reference exists in the repository.
    pub upstream_present: bool,
    /// `branch.<name>.remote` when it is not the name of a configured remote
    /// (a URL, for example): the branch then has no usable upstream.
    pub foreign_upstream: Option<String>,
    /// Commits of `HEAD` that the upstream lacks; raw, never capped.
    pub ahead: u32,
    /// Commits of the upstream that `HEAD` lacks; raw, never capped.
    pub behind: u32,
    /// The remote a sync operation uses: the upstream's remote, else
    /// `origin`, else the only remote, else none.
    pub sync_remote: Option<String>,
    /// How many remotes are configured.
    pub remote_count: u32,
}

/// Opens the record that carries [`SyncInfo`] at the start of a status read's
/// output. It is shaped as an ignored (`!!`) porcelain record, which the status
/// command here never prints (`--ignored` is not asked for) and every reader
/// of that output skips, so a client that does not know it sees no change.
const STATUS_SYNC_RECORD: &[u8] = b"!! made-sync:";
/// Most bytes of the JSON in that record; counts that do not fit are not sent.
pub const MAX_STATUS_SYNC_BYTES: usize = 8 * 1024;

/// `status` as the helper answers a status read: the sync counts first, when
/// there are some and they fit, then git's own output, unchanged.
pub fn status_with_sync(status: Vec<u8>, sync: Option<&SyncInfo>) -> Vec<u8> {
    let Some(json) = sync.and_then(|info| serde_json::to_vec(info).ok()) else {
        return status;
    };
    let length = STATUS_SYNC_RECORD.len() + json.len() + 1;
    if json.len() > MAX_STATUS_SYNC_BYTES
        || u64::try_from(length + status.len()).map_or(true, |n| n > crate::protocol::MAX_GIT_BYTES)
    {
        return status;
    }
    let mut bytes = Vec::with_capacity(length + status.len());
    bytes.extend_from_slice(STATUS_SYNC_RECORD);
    bytes.extend_from_slice(&json);
    bytes.push(0);
    bytes.extend_from_slice(&status);
    bytes
}

/// The counts a status read carries, from its first record only: a path git
/// printed can never start with `!!`, so nothing else is read as counts.
pub fn sync_of_status(output: &[u8]) -> Option<SyncInfo> {
    let record = output.split(|byte| *byte == 0).next()?;
    let json = record.strip_prefix(STATUS_SYNC_RECORD)?;
    if json.len() > MAX_STATUS_SYNC_BYTES {
        return None;
    }
    serde_json::from_slice(json).ok()
}

/// Outcome of one read-only status command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitStatusRead {
    /// Git answered. An empty snapshot is a clean tree, not a failure.
    Ready(GitStatusSnapshot),
    /// Git ran and failed, or the path could not be read.
    Failed {
        /// Failure detail, including stderr and exit code when available.
        reason: String,
    },
    /// The git executable is missing or could not be started.
    Unavailable {
        /// Spawn failure detail.
        reason: String,
    },
}
/// Parse `git status --porcelain=v1 -z` output.
///
/// Rename and copy records are `XY new\0old\0`. Ignored (`!!`) records are
/// dropped. A trailing slash marks a directory entry. Paths keep their exact
/// bytes, so names that differ only in bytes that are not valid text stay
/// separate records.
pub fn parse_porcelain_v1_z(output: impl AsRef<[u8]>) -> Vec<PorcelainRecord> {
    let mut records = Vec::new();
    let mut parts = output.as_ref().split(|byte| *byte == 0);
    while let Some(b) = parts.next() {
        if b.len() < 4 || b[2] != b' ' || !b[..2].is_ascii() {
            continue;
        }
        let index = char::from(b[0]);
        let worktree = char::from(b[1]);
        if index == '!' || worktree == '!' {
            continue;
        }
        let mut path = b[3..].to_vec();
        let original = if matches!(index, 'R' | 'C') || matches!(worktree, 'R' | 'C') {
            parts.next().filter(|s| !s.is_empty()).map(<[u8]>::to_vec)
        } else {
            None
        };
        let is_directory = path.ends_with(b"/");
        if is_directory {
            path.pop();
        }
        if path.is_empty() || path_escapes(&shown_path(&path)) {
            continue;
        }
        records.push(PorcelainRecord {
            index,
            worktree,
            path,
            original,
            is_directory,
        });
    }
    records
}
/// The path git named by `bytes`: exactly that name where the host's names can
/// hold it, otherwise a readable stand-in that names no file.
pub(crate) fn shown_path(bytes: &[u8]) -> PathBuf {
    made_platform::os_string_from_bytes(bytes)
        .unwrap_or_else(|| String::from_utf8_lossy(bytes).into_owned().into())
        .into()
}
fn path_escapes(path: &Path) -> bool {
    path.components().any(|c| {
        matches!(
            c,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        )
    })
}
fn resolve(root: &Path, top: Option<&Path>, raw: &[u8]) -> Option<(PathBuf, PathBuf)> {
    let raw = shown_path(raw);
    if raw.as_os_str().is_empty() || path_escapes(&raw) {
        return None;
    }
    let absolute = top.unwrap_or(root).join(raw);
    let relative = absolute.strip_prefix(root).ok()?.to_path_buf();
    if relative.as_os_str().is_empty() {
        None
    } else {
        Some((absolute, relative))
    }
}
fn side(code: char) -> Option<(char, ChangeKind)> {
    match code {
        'A' => Some(('A', ChangeKind::New)),
        'M' | 'T' => Some(('M', ChangeKind::Modified)),
        'D' => Some(('D', ChangeKind::Deleted)),
        'R' => Some(('R', ChangeKind::Renamed)),
        'C' => Some((COPY_LETTER, ChangeKind::Renamed)),
        _ => None,
    }
}
/// Group porcelain records into source-control sections and folder dots.
///
/// Paths outside `root` are dropped. Porcelain paths are relative to `top`
/// when it is known; otherwise they are treated as relative to `root`.
pub fn group_status(
    records: &[PorcelainRecord],
    root: &Path,
    top: Option<&Path>,
) -> GitStatusSnapshot {
    let mut groups: [Vec<GitStatusRow>; 4] = std::array::from_fn(|_| Vec::new());
    let mut marks: BTreeMap<PathBuf, BTreeSet<ChangeKind>> = BTreeMap::new();
    for record in records {
        let Some((absolute, relative)) = resolve(root, top, &record.path) else {
            continue;
        };
        let original_relative = record
            .original
            .as_deref()
            .and_then(|s| resolve(root, top, s))
            .map(|(_, r)| r);
        let conflict = record.index == 'U'
            || record.worktree == 'U'
            || (record.index == 'A' && record.worktree == 'A')
            || (record.index == 'D' && record.worktree == 'D');
        let mut placements = Vec::with_capacity(2);
        if conflict {
            placements.push((0, 'C', ChangeKind::Conflict));
        } else if record.index == '?' && record.worktree == '?' {
            placements.push((3, 'U', ChangeKind::New));
        } else {
            if let Some((l, k)) = side(record.index) {
                placements.push((1, l, k));
            }
            if let Some((l, k)) = side(record.worktree) {
                placements.push((2, l, k));
            }
        }
        for (group, letter, kind) in placements {
            groups[group].push(GitStatusRow {
                letter,
                kind,
                path: absolute.clone(),
                relative: relative.clone(),
                is_directory: record.is_directory,
                original_relative: original_relative.clone(),
            });
            mark(&mut marks, root, &absolute, record.is_directory, kind);
            if kind == ChangeKind::Renamed {
                if let Some(original) = record
                    .original
                    .as_deref()
                    .and_then(|s| resolve(root, top, s))
                {
                    mark(&mut marks, root, &original.0, false, kind);
                }
            }
        }
    }
    let titles = [GROUP_MERGE, GROUP_STAGED, GROUP_CHANGES, GROUP_UNTRACKED];
    GitStatusSnapshot {
        groups: groups
            .into_iter()
            .enumerate()
            .filter_map(|(i, mut rows)| {
                rows.sort_by(|a, b| a.relative.cmp(&b.relative));
                (!rows.is_empty()).then_some(GitStatusGroup {
                    title: titles[i],
                    rows,
                })
            })
            .collect(),
        folders: marks
            .into_iter()
            .map(|(p, k)| {
                (
                    p,
                    FolderMark {
                        kinds: k.into_iter().collect(),
                    },
                )
            })
            .collect(),
        sync: None,
    }
}
fn mark(
    marks: &mut BTreeMap<PathBuf, BTreeSet<ChangeKind>>,
    root: &Path,
    path: &Path,
    is_directory: bool,
    kind: ChangeKind,
) {
    let mut current = if is_directory {
        Some(path)
    } else {
        path.parent()
    };
    while let Some(dir) = current {
        if dir == root || !dir.starts_with(root) {
            break;
        }
        marks.entry(dir.into()).or_default().insert(kind);
        current = dir.parent();
    }
}

/// The metadata directories one working tree's Git state lives in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitDirs {
    /// Holds this working tree's `HEAD` and `index`. For a linked worktree it
    /// is `<common>/worktrees/<name>`, for a plain repository `<root>/.git`.
    pub git_dir: PathBuf,
    /// Holds the refs and `packed-refs` shared by every worktree.
    pub common_dir: PathBuf,
}

/// Most parent directories searched for a `.git` entry.
const MAX_GIT_ASCENT: usize = 64;
/// A `.git` file or `commondir` file is one short line; never read more.
const MAX_GIT_POINTER_BYTES: u64 = 4096;

/// Resolve the metadata directories of the repository `start` is inside,
/// without running Git: a `.git` directory, or a `.git` file whose
/// `gitdir: <path>` line points at one (linked worktrees and submodules), and
/// the `commondir` pointer of a linked worktree. `None` when no repository is
/// found. Only file metadata and two pointer lines are read.
///
/// What a repository can point at is bounded, because the result is watched:
/// a `.git` entry that exists but does not resolve ends the search (it is not
/// skipped in favour of an enclosing repository); a target must be a regular
/// Git directory (it holds a `HEAD` file); a `commondir` must be the
/// directory the worktree's own Git directory lives under (`<common>/
/// worktrees/<name>`); and the `refs` directory must be a real directory, not
/// a link to some other tree.
pub fn resolve_git_dirs(start: &Path) -> Option<GitDirs> {
    let mut directory = Some(start);
    for _ in 0..MAX_GIT_ASCENT {
        let current = directory?;
        let dot_git = current.join(".git");
        if let Ok(metadata) = fs::metadata(&dot_git) {
            let git_dir = if metadata.is_dir() {
                Some(dot_git)
            } else if metadata.is_file() {
                read_pointer(&dot_git)
                    .and_then(|line| {
                        line.strip_prefix("gitdir:")
                            .map(|rest| rest.trim().to_owned())
                    })
                    .map(|target| current.join(target))
            } else {
                None
            };
            // Present but unusable: stop here, never ascend past it.
            let git_dir = fs::canonicalize(git_dir?).ok()?;
            if !is_git_directory(&git_dir) {
                return None;
            }
            let common_dir = match read_pointer(&git_dir.join("commondir")) {
                Some(target) => {
                    let common = fs::canonicalize(git_dir.join(target.trim())).ok()?;
                    // A linked worktree's directory lives under the common one.
                    if !is_git_directory(&common) || !git_dir.starts_with(common.join("worktrees"))
                    {
                        return None;
                    }
                    common
                }
                None => git_dir.clone(),
            };
            return Some(GitDirs {
                git_dir,
                common_dir,
            });
        }
        directory = current.parent();
    }
    None
}

/// A Git directory holds a regular `HEAD` file.
fn is_git_directory(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|metadata| metadata.is_dir())
        && fs::metadata(path.join("HEAD")).is_ok_and(|metadata| metadata.is_file())
}

/// Whether `<common>/refs` can be watched recursively: a real directory of
/// the repository, not a link to another tree.
pub fn refs_directory(common_dir: &Path) -> Option<PathBuf> {
    let refs = common_dir.join("refs");
    fs::symlink_metadata(&refs)
        .is_ok_and(|metadata| metadata.is_dir())
        .then_some(refs)
}

fn read_pointer(path: &Path) -> Option<String> {
    let file = fs::File::open(path).ok()?;
    let mut text = String::new();
    file.take(MAX_GIT_POINTER_BYTES)
        .read_to_string(&mut text)
        .ok()?;
    text.lines().next().map(str::to_owned)
}

// Beside the sources: they start other programs than git.
#[cfg(test)]
#[path = "../tests/git_pipes/mod.rs"]
mod tests;
