//! Read-only git metadata and worktree indicator.
//!
//! Made observes worktrees and can delete a linked one; it never creates, moves,
//! merges or prunes them.
//! Every read goes through the closed [`GitCommand`] enum so the process
//! surface is a fixed read-only allowlist. The only writes are the three
//! branch operations of [`BRANCH_WRITE_ARGUMENTS`] (switch, create, safe
//! delete), the unforced [`WORKTREE_REMOVE_ARGUMENTS`] and the discard operations of [`DISCARD_WRITE_ARGUMENTS`] (restore
//! working-tree files, unstage), each started by an explicit user action.
//! There is no API for an arbitrary git argument vector. The implementation, allowlist, and status
//! parsers are re-exported from `made_remote::git`.
//!
//! A non-repository folder or a branch/topology read failure yields unknown
//! metadata; a missing git executable yields unavailable metadata. Neither
//! blocks the explorer.
//!
//! [`GitRunner::read_metadata`] is a synchronous best-effort call. It runs a
//! fixed set of local `rev-parse`/`worktree list` commands; the UI should run
//! it on a worker when refreshing the header so a slow filesystem cannot stall
//! a frame. [`GitRunner::read_status`] is the same kind of call for
//! `status --porcelain=v1 -z`: read-only, fixed arguments, and never a reason
//! to block the explorer.
//!
//! The Open workspace screen reads the worktree list and change counts of its
//! launch target through [`WorktreeReads`]: bounded, on a worker thread, with
//! each reply tagged by the generation of the request it answers.

use std::collections::BTreeSet;
use std::env;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use made_explorer::root_switch::RootGeneration;

use crate::wake::{AppWake, WakingSender};
use crate::worktree_watch::{Built, Changes, WatcherSlot};

pub use made_remote::git::{
    group_status, is_read_only_git_args, parse_porcelain_v1_z, parse_worktree_entries,
    ChangeCounts, ChangeKind, FolderMark, GitCommand, GitLimits, GitStatusGroup, GitStatusRead,
    GitStatusRow, GitStatusSnapshot, MetadataStatus, PillKind, PorcelainRecord, SyncInfo,
    WorktreeEntry, WorktreeMetadata, GIT_PROGRAM_ENV, GROUP_CHANGES, GROUP_MERGE, GROUP_STAGED,
    GROUP_UNTRACKED, READ_ONLY_GIT_ARGUMENTS, WORKTREE_MANAGEMENT_AVAILABLE,
};

pub use made_remote::git_branch::{
    is_branch_write_args, BranchList, BranchListRead, BranchOutcome, BranchWrite, LocalBranch,
    RemoteBranch, WriteControl, BRANCH_WRITE_ARGUMENTS, FILE_FILTERS_MESSAGE, MAX_MESSAGE_CHARS,
};
pub use made_remote::git_diff::{
    DiffContent, DiffHunk, DiffLine, DiffLineKind, DiffRequest, DiffSide, DiffStatus, GitDiff,
    GitDiffRead, MAX_DIFF_BYTES,
};
pub use made_remote::git_discard::{
    is_discard_write_args, record_states, DiscardKind, DiscardOutcome, DiscardReport,
    DiscardRequest, DiscardTarget, FileAfter, PathOutcome, PathResult, RecordedState, SkipReason,
    UntrackedGuard, UntrackedRequest, UntrackedTarget, DISCARD_FILE_FILTERS_MESSAGE,
    DISCARD_WRITE_ARGUMENTS, EMPTY_TREE_SHA1, EMPTY_TREE_SHA256,
};
pub use made_remote::git_history::{HistoryQuery, HistoryRead};
pub use made_remote::git_recoverable::Recoverability as GitRecoverability;
pub use made_remote::git_worktree::{
    check_worktree_name, new_worktree_path, same_worktree_path, WorktreeAddition, WorktreeBase,
    WorktreeRemoval, WORKTREE_ADD_ARGUMENTS, WORKTREE_DIRTY_MESSAGE, WORKTREE_FILTERS_MESSAGE,
    WORKTREE_NO_MAIN_MESSAGE, WORKTREE_REMOVE_ARGUMENTS,
};

use crate::open_workspace::{CountsState, GitState, WorktreeItem};

/// Runs the fixed read-only git commands through the shared remote observer.
#[derive(Debug, Clone)]
pub struct GitRunner {
    inner: made_remote::git::GitRunner,
}

impl Default for GitRunner {
    fn default() -> Self {
        Self::from_env()
    }
}

impl GitRunner {
    /// Runner using [`GIT_PROGRAM_ENV`] or `git`.
    pub fn new() -> Self {
        Self::from_env()
    }

    /// Runner using [`GIT_PROGRAM_ENV`] or `git`, preserving local behavior.
    pub fn from_env() -> Self {
        Self::from_env_value(env::var_os(GIT_PROGRAM_ENV))
    }

    /// Build a runner from an explicit environment value.
    ///
    /// This is the testable form of [`GitRunner::from_env`]. An empty or
    /// missing value falls back to `git`.
    pub fn from_env_value(program: Option<OsString>) -> Self {
        Self::with_program(program.unwrap_or_default())
    }

    /// Runner with an explicit executable and no local execution limits.
    pub fn with_program(program: impl Into<OsString>) -> Self {
        Self {
            inner: made_remote::git::GitRunner::with_limits(program, GitLimits::UNBOUNDED),
        }
    }

    /// The same runner preparing the path lists of a discard in `directory`.
    /// See [`made_remote::git::GitRunner::with_list_directory`].
    pub fn with_list_directory(self, directory: impl Into<PathBuf>) -> Self {
        Self {
            inner: self.inner.with_list_directory(directory),
        }
    }

    /// Configured git executable.
    pub fn program(&self) -> &OsStr {
        self.inner.program()
    }

    /// Configured process execution limits.
    pub const fn limits(&self) -> GitLimits {
        self.inner.limits()
    }

    /// Read metadata for `directory`.
    ///
    /// Missing directories, non-repositories, and partial read failures return
    /// `Unknown`; a missing git executable returns `Unavailable`. The function
    /// never returns an error and never blocks longer than one git command.
    pub fn read_metadata(&self, directory: impl AsRef<Path>) -> WorktreeMetadata {
        let directory = directory.as_ref();
        if directory.as_os_str().is_empty() {
            return WorktreeMetadata::unknown("the directory path is empty");
        }
        let metadata = match fs::metadata(directory) {
            Ok(metadata) => metadata,
            Err(error) => {
                return WorktreeMetadata::unknown(format!(
                    "cannot inspect {}: {error}",
                    directory.display()
                ))
            }
        };
        if !metadata.is_dir() {
            return WorktreeMetadata::unknown(format!(
                "{} is not a directory",
                directory.display()
            ));
        }

        self.inner.read_metadata(directory)
    }

    /// Read porcelain status for `directory`.
    ///
    /// `directory` is both the process cwd and git's `-C` path. The fixed
    /// pathspec is `.`, so a subdirectory explorer root does not list the rest
    /// of the repository. `toplevel`, when known, interprets porcelain paths,
    /// which are relative to the repository root. A missing git executable is
    /// [`GitStatusRead::Unavailable`]; a failed read is [`GitStatusRead::Failed`].
    /// Neither panics. A ready snapshot carries the sync counts of the
    /// repository in `sync`, `None` when their read failed.
    pub fn read_status(&self, directory: &Path, toplevel: Option<&Path>) -> GitStatusRead {
        if directory.as_os_str().is_empty() {
            return GitStatusRead::Failed {
                reason: "the directory path is empty".to_owned(),
            };
        }
        match self.inner.read_status(directory, toplevel) {
            // The counts are read beside the status, bounded and local only; a
            // failed read leaves them out and the status is delivered.
            GitStatusRead::Ready(mut snapshot) => {
                snapshot.sync = self.bounded().read_sync(directory);
                GitStatusRead::Ready(snapshot)
            }
            other => other,
        }
    }
}

impl GitRunner {
    /// Whether git can restore everything deleting `entry` would remove.
    /// Read-only and bounded by the determination's own limits (30 seconds,
    /// 16 MiB); every undetermined case is not recoverable. Synchronous: the
    /// delete flow runs it on its worker. See
    /// [`made_remote::git::GitRunner::recoverability`].
    pub fn read_recoverability(&self, entry: &Path) -> GitRecoverability {
        if entry.as_os_str().is_empty() {
            return GitRecoverability::NotRecoverable("the path is empty");
        }
        self.inner.recoverability(entry)
    }

    /// Read the diff of `request` for the explorer root `directory`, with
    /// the bounded limits of the Open workspace screen reads. Synchronous:
    /// the UI runs it through [`GitDiffReads`]. See
    /// [`made_remote::git::GitRunner::read_diff`].
    pub fn read_diff(&self, directory: &Path, request: &DiffRequest) -> GitDiffRead {
        if directory.as_os_str().is_empty() {
            return GitDiffRead::Unavailable {
                reason: "the directory path is empty".to_owned(),
            };
        }
        self.bounded().read_diff(directory, request)
    }

    /// Read the branch list of the repository at `directory`, with the
    /// bounded limits of the Open workspace screen reads. Synchronous: the UI
    /// runs it through [`BranchOps`].
    pub fn read_branches(&self, directory: &Path) -> BranchListRead {
        if directory.as_os_str().is_empty() {
            return BranchListRead::Unavailable {
                reason: "the directory path is empty".to_owned(),
            };
        }
        self.bounded().read_branches(directory)
    }

    /// Run one branch write in the repository at `directory`: switch,
    /// create or safe delete, hardened and bounded as
    /// [`made_remote::git::GitRunner::write_branch`] describes. Synchronous:
    /// the UI runs it through [`BranchOps`].
    pub fn write_branch(&self, directory: &Path, write: &BranchWrite) -> BranchOutcome {
        if directory.as_os_str().is_empty() {
            return BranchOutcome::Unavailable {
                reason: "the directory path is empty".to_owned(),
            };
        }
        self.inner.write_branch(directory, write)
    }

    /// [`Self::write_branch`] under `control`: a soft deadline after which
    /// the running write is reported as pending (never killed), and an abort
    /// flag for shutdown.
    pub fn write_branch_with(
        &self,
        directory: &Path,
        write: &BranchWrite,
        control: &WriteControl<'_>,
    ) -> BranchOutcome {
        if directory.as_os_str().is_empty() {
            return BranchOutcome::Unavailable {
                reason: "the directory path is empty".to_owned(),
            };
        }
        self.inner.write_branch_with(directory, write, control)
    }

    /// Delete the linked worktree at `worktree` of the repository at
    /// `directory`, never forcing. Synchronous: the Open workspace screen runs
    /// it on a thread. See
    /// [`made_remote::git::GitRunner::remove_linked_worktree`].
    pub fn remove_linked_worktree(&self, directory: &Path, worktree: &Path) -> WorktreeRemoval {
        self.bounded()
            .remove_linked_worktree(directory, worktree, &WriteControl::default())
    }

    /// Add a worktree with the new branch `name` at `base` to the repository
    /// of the working tree at `directory`, at the path the runner derives.
    /// Synchronous: the Open workspace screen runs it on a thread. See
    /// [`made_remote::git::GitRunner::add_worktree`].
    pub fn add_worktree(
        &self,
        directory: &Path,
        name: &str,
        base: &WorktreeBase,
        control: &WriteControl<'_>,
    ) -> WorktreeAddition {
        self.bounded().add_worktree(directory, name, base, control)
    }

    /// Run one discard (restore working-tree files or unstage) in the
    /// repository whose working tree has its top level at `toplevel`,
    /// hardened as [`made_remote::git::GitRunner::write_discard`] describes.
    /// Synchronous: the UI runs it through [`DiscardOps`].
    pub fn write_discard(&self, toplevel: &Path, request: &DiscardRequest) -> DiscardOutcome {
        self.write_discard_with(toplevel, request, &WriteControl::default())
    }

    /// [`Self::write_discard`] under `control`: a soft deadline after which
    /// the running write is reported as pending (never killed), and an abort
    /// flag for shutdown.
    pub fn write_discard_with(
        &self,
        toplevel: &Path,
        request: &DiscardRequest,
        control: &WriteControl<'_>,
    ) -> DiscardOutcome {
        if toplevel.as_os_str().is_empty() {
            return DiscardOutcome::Unavailable {
                reason: "the directory path is empty".to_owned(),
            };
        }
        self.inner.write_discard_with(toplevel, request, control)
    }

    /// Why a restore in the working tree at `toplevel` would be refused as a
    /// whole now. Synchronous and read-only. See
    /// [`made_remote::git::GitRunner::restore_refusal`].
    pub fn restore_refusal(
        &self,
        toplevel: &Path,
        control: &WriteControl<'_>,
    ) -> Option<DiscardOutcome> {
        self.inner.restore_refusal(toplevel, control)
    }

    /// Which of `paths`, relative to `toplevel`, are submodules. Synchronous
    /// and read-only. See [`made_remote::git::GitRunner::submodules_among`].
    ///
    /// # Errors
    ///
    /// Nothing is known of any of them.
    pub fn submodules_among(
        &self,
        toplevel: &Path,
        paths: &[PathBuf],
    ) -> Result<Vec<PathBuf>, DiscardOutcome> {
        self.inner.submodules_among(toplevel, paths)
    }

    /// Prepare the deletion of untracked files. Synchronous and read-only. See
    /// [`made_remote::git::GitRunner::untracked_guard`].
    ///
    /// # Errors
    ///
    /// The refusal of the whole request.
    pub fn untracked_guard(
        &self,
        toplevel: &Path,
        request: &UntrackedRequest,
        control: &WriteControl<'_>,
    ) -> Result<UntrackedGuard, DiscardOutcome> {
        self.inner.untracked_guard(toplevel, request, control)
    }

    /// Whether target `at` of `guard`'s request may be deleted now, checked
    /// immediately before each deletion. Synchronous and read-only. See
    /// [`made_remote::git::GitRunner::check_untracked`].
    ///
    /// # Errors
    ///
    /// Why the file must be left alone.
    pub fn check_untracked(
        &self,
        guard: &mut UntrackedGuard,
        at: usize,
        control: &WriteControl<'_>,
    ) -> Result<(), SkipReason> {
        self.inner.check_untracked(guard, at, control)
    }
}

impl GitRunner {
    /// The same executable with the bounded limits the Open workspace screen
    /// requires.
    fn bounded(&self) -> made_remote::git::GitRunner {
        made_remote::git::GitRunner::with_limits(self.program(), GitLimits::BOUNDED)
    }

    /// Read the Open workspace git state of `target`: the top level of the
    /// working tree that contains it and every working tree of the repository
    /// (main first, then repository order) from the read-only
    /// `worktree list --porcelain`, run from `target`. A non-repository, a
    /// missing git or a failed read is [`GitState::NoRepository`]. Counts are
    /// left pending; read them with [`Self::read_change_counts`].
    pub fn read_open_workspace_target(&self, target: &Path) -> GitState {
        self.read_target_unless(target, &|| false)
            .unwrap_or(GitState::NoRepository)
    }

    /// [`Self::read_open_workspace_target`], abandoned (`None`) when
    /// `superseded` holds between its two git commands.
    fn read_target_unless(&self, target: &Path, superseded: &dyn Fn() -> bool) -> Option<GitState> {
        let runner = self.bounded();
        let Some(toplevel) = runner
            .read_bytes(GitCommand::ShowToplevel, target)
            .ok()
            .map(|bytes| String::from_utf8_lossy(&bytes).trim().to_owned())
            .filter(|text| !text.is_empty())
            .map(|text| canonical(Path::new(&text)))
        else {
            return Some(GitState::NoRepository);
        };
        if superseded() {
            return None;
        }
        let listed = runner
            .read_bytes(GitCommand::WorktreeList, target)
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
            .unwrap_or_default();
        let bare_main = made_remote::git::first_worktree_is_bare(&listed);
        let entries = parse_worktree_entries(&listed);
        let mut worktrees: Vec<WorktreeItem> = entries
            .into_iter()
            .map(|entry| {
                let path = canonical(&entry.path);
                WorktreeItem {
                    missing: entry.missing || fs::read_dir(&path).is_err(),
                    label: entry.head_label(),
                    path,
                    counts: CountsState::Pending,
                }
            })
            .collect();
        if !worktrees.iter().any(|item| item.path == toplevel) {
            // Without a usable list the working tree itself is the only item.
            worktrees = vec![WorktreeItem {
                path: toplevel.clone(),
                label: None,
                missing: false,
                counts: CountsState::Pending,
            }];
        }
        Some(GitState::Repository {
            toplevel,
            worktrees,
            counts: CountsState::Pending,
            bare_main,
        })
    }

    /// Whole-working-tree change counts of the working tree at `worktree`
    /// (its top level), from the bounded read-only status read.
    pub fn read_change_counts(&self, worktree: &Path) -> CountsState {
        match self.bounded().read_status(worktree, Some(worktree)) {
            GitStatusRead::Ready(snapshot) => {
                CountsState::Ready(ChangeCounts::from_snapshot(&snapshot))
            }
            GitStatusRead::Failed { .. } | GitStatusRead::Unavailable { .. } => CountsState::Failed,
        }
    }
}

fn canonical(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// One reply of an Open workspace git read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorktreeReadUpdate {
    /// The git state of the requested launch target.
    Target {
        /// Generation of the request.
        generation: u64,
        /// Repository and worktree list, counts pending.
        state: GitState,
    },
    /// Change counts of one working tree of that state.
    Counts {
        /// Generation of the request.
        generation: u64,
        /// Working-tree top level the counts belong to.
        path: PathBuf,
        /// Its counts.
        counts: CountsState,
    },
}

/// Off-thread Open workspace git reads on one worker thread, started with
/// the first request. Requests do not queue: the worker takes the newest
/// one, checks between git commands whether it was superseded and then
/// moves to the newest, so at most one git process runs at a time however
/// fast the target changes. Replies of any request but the latest are
/// discarded.
#[derive(Debug)]
pub struct WorktreeReads {
    runner: GitRunner,
    latest: Option<u64>,
    shared: Arc<WorkerSlot>,
    worker: Option<thread::JoinHandle<()>>,
    sender: WakingSender<WorktreeReadUpdate>,
    receiver: Receiver<WorktreeReadUpdate>,
}

/// The newest request and whether the owner is gone.
#[derive(Debug, Default)]
struct WorkerSlot {
    state: Mutex<WorkerState>,
    wake: Condvar,
}

#[derive(Debug, Default)]
struct WorkerState {
    request: Option<(u64, PathBuf)>,
    latest: u64,
    closed: bool,
}

impl WorkerSlot {
    fn lock(&self) -> std::sync::MutexGuard<'_, WorkerState> {
        self.state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    /// Whether `generation` is no longer the newest request.
    fn superseded(&self, generation: u64) -> bool {
        let state = self.lock();
        state.closed || state.latest != generation
    }

    /// Block until a request is waiting; `None` once the owner is gone.
    fn next(&self) -> Option<(u64, PathBuf)> {
        let mut state = self.lock();
        loop {
            if state.closed {
                return None;
            }
            if let Some(request) = state.request.take() {
                return Some(request);
            }
            state = self
                .wake
                .wait(state)
                .unwrap_or_else(|poison| poison.into_inner());
        }
    }
}

impl WorktreeReads {
    /// Reads with `runner`'s executable and the bounded limits.
    pub fn new(runner: GitRunner) -> Self {
        Self::with_wake(runner, AppWake::new())
    }

    /// [`Self::new`] whose replies wake the window through `wake`.
    pub fn with_wake(runner: GitRunner, wake: AppWake) -> Self {
        let (sender, receiver) = WakingSender::channel(wake);
        Self {
            runner,
            latest: None,
            shared: Arc::new(WorkerSlot::default()),
            worker: None,
            sender,
            receiver,
        }
    }

    /// Read `target` for request `generation`, superseding earlier requests.
    /// The worker reads the worktree list, then the counts of every listed
    /// worktree when `target` is a top level with linked worktrees, else of
    /// the working tree that contains `target`. A worker that cannot start
    /// leaves the screen without git details.
    pub fn request(&mut self, generation: u64, target: PathBuf) {
        self.latest = Some(generation);
        {
            let mut state = self.shared.lock();
            state.latest = generation;
            state.request = Some((generation, target));
        }
        self.shared.wake.notify_one();
        if self.worker.is_none() {
            let runner = self.runner.clone();
            let shared = Arc::clone(&self.shared);
            let sender = self.sender.clone();
            self.worker = thread::Builder::new()
                .name("made-open-workspace-git".to_owned())
                .spawn(move || {
                    while let Some((generation, target)) = shared.next() {
                        read_target(&runner, &shared, &sender, generation, &target);
                    }
                })
                .ok();
        }
    }

    /// Replies of the latest request received so far.
    pub fn poll(&mut self) -> Vec<WorktreeReadUpdate> {
        let latest = self.latest;
        self.receiver
            .try_iter()
            .filter(|update| {
                let generation = match update {
                    WorktreeReadUpdate::Target { generation, .. }
                    | WorktreeReadUpdate::Counts { generation, .. } => *generation,
                };
                Some(generation) == latest
            })
            .collect()
    }
}

impl Drop for WorktreeReads {
    /// Stop the worker after its current git command; never waits for it.
    fn drop(&mut self) {
        self.shared.lock().closed = true;
        self.shared.wake.notify_one();
    }
}

/// One request on the worker, abandoned between git commands as soon as a
/// newer request arrives.
fn read_target(
    runner: &GitRunner,
    shared: &WorkerSlot,
    sender: &WakingSender<WorktreeReadUpdate>,
    generation: u64,
    target: &Path,
) {
    let Some(state) = runner.read_target_unless(target, &|| shared.superseded(generation)) else {
        return;
    };
    if shared.superseded(generation) {
        return;
    }
    let counted: Vec<PathBuf> = match &state {
        GitState::NoRepository => Vec::new(),
        GitState::Repository {
            toplevel,
            worktrees,
            ..
        } if toplevel == target && !worktrees.is_empty() => worktrees
            .iter()
            .filter(|item| !item.missing)
            .map(|item| item.path.clone())
            .collect(),
        GitState::Repository { toplevel, .. } => vec![toplevel.clone()],
    };
    if sender
        .send(WorktreeReadUpdate::Target { generation, state })
        .is_err()
    {
        return;
    }
    for path in counted {
        if shared.superseded(generation) {
            return;
        }
        let counts = runner.read_change_counts(&path);
        let update = WorktreeReadUpdate::Counts {
            generation,
            path,
            counts,
        };
        if sender.send(update).is_err() {
            return;
        }
    }
}

/// Maximum number of worktrees whose change counts are read per explorer refresh.
pub const MAX_WORKTREE_COUNTS: usize = 64;

/// How long to wait before retrying a failed worktree list read automatically.
pub const WORKTREE_LIST_RETRY_AFTER: Duration = Duration::from_secs(30);

/// How often worktrees are read whose changes no event tells.
pub const WORKTREE_FALLBACK_INTERVAL: Duration = Duration::from_secs(30);

/// While worktrees keep changing, they are read again no sooner than this many
/// times what the last read took, and at most after
/// [`WORKTREE_FALLBACK_INTERVAL`]: a build in one would keep git running.
const WORKTREE_READ_GAP: u32 = 10;

/// What the explorer on view wants to be told of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeWatch {
    pub gate: GitGate,
    pub target: PathBuf,
    /// How often to read counts that no event tells; `None` while they do not
    /// show.
    pub counts_every: Option<Duration>,
}

/// One worktree row in the explorer's `WORKTREES` section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeSectionItem {
    /// Working-tree top-level path (canonicalized locally; POSIX remote path over SSH).
    pub path: PathBuf,
    /// Display folder name derived from `path`.
    pub folder: String,
    /// Branch name (including an unborn branch name when known), or 8-character
    /// detached commit id. `None` when unknown.
    pub head: Option<String>,
    /// Whether `HEAD` is detached.
    pub detached: bool,
    /// Whether this is the repository's main worktree (`false` for all
    /// worktrees of a bare repository).
    pub is_main: bool,
    /// Whether the worktree directory is missing or unreadable.
    pub missing: bool,
    /// Whole-working-tree change counts.
    pub counts: CountsState,
}

impl WorktreeSectionItem {
    /// Build a section item from a parsed `git worktree list --porcelain`
    /// entry. `counts` starts as [`CountsState::Pending`].
    ///
    /// `is_main` should be `true` only for the first entry of a non-bare
    /// repository (`index == 0 && !bare_main`).
    pub fn from_entry(entry: &WorktreeEntry, path: PathBuf, is_main: bool, missing: bool) -> Self {
        Self {
            folder: worktree_folder_name(&path),
            head: entry.head_label(),
            detached: entry.detached,
            is_main,
            missing,
            counts: CountsState::Pending,
            path,
        }
    }

    /// Whether `candidate` refers to the same worktree path as this item.
    pub fn matches_path(&self, candidate: &Path) -> bool {
        same_worktree_path(&self.path, candidate)
    }

    /// Put the branch or detached commit of this item into `meta`.
    pub(crate) fn update_head(&self, meta: &mut WorktreeMetadata) {
        if self.head.is_none() {
            return;
        }
        meta.detached = self.detached;
        if self.detached {
            meta.branch = None;
            meta.commit_abbrev = self.head.clone();
        } else if meta.branch != self.head {
            // The list names no commit for a branch.
            meta.branch = self.head.clone();
            meta.commit_abbrev = None;
        }
    }
}

/// Keep showing the counts of `previous` in a list whose own are still being
/// read, so they do not vanish on every refresh.
pub(crate) fn keep_known_counts(
    worktrees: &mut [WorktreeSectionItem],
    previous: &[WorktreeSectionItem],
) {
    for item in worktrees {
        if item.missing || item.counts != CountsState::Pending {
            continue;
        }
        if let Some(known) = previous.iter().find(|known| known.matches_path(&item.path)) {
            item.counts = known.counts;
        }
    }
}

/// Display folder name for a worktree path.
pub fn worktree_folder_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| path.display().to_string())
}

/// Convert `git worktree list --porcelain` output into
/// [`WorktreeSectionItem`]s in repository order (main worktree first, or the
/// first non-bare worktree first for a bare repository).
///
/// `resolve` maps each entry's raw path and git-reported `missing` flag to
/// `(resolved_path, missing)`. Local callers canonicalize and check directory
/// readability; remote callers pass the POSIX path through without touching the
/// local filesystem.
pub fn worktree_section_items(
    porcelain: &str,
    mut resolve: impl FnMut(&Path, bool) -> (PathBuf, bool),
) -> Vec<WorktreeSectionItem> {
    let bare_main = made_remote::git::first_worktree_is_bare(porcelain);
    parse_worktree_entries(porcelain)
        .into_iter()
        .enumerate()
        .map(|(index, entry)| {
            let (path, missing) = resolve(&entry.path, entry.missing);
            WorktreeSectionItem::from_entry(&entry, path, index == 0 && !bare_main, missing)
        })
        .collect()
}

/// Whether `worktree` equals or is an ancestor directory of `target`.
/// Pure: compares path components (handling Windows spelling variants via
/// [`same_worktree_path`]).
pub fn worktree_contains_path(worktree: &Path, target: &Path) -> bool {
    if same_worktree_path(worktree, target) {
        return true;
    }
    target.starts_with(worktree)
        || target
            .ancestors()
            .skip(1)
            .any(|ancestor| same_worktree_path(worktree, ancestor))
}

/// Return the index of the worktree in `items` that contains `target`
/// (matching the deepest worktree path when worktrees are nested). Pure: does
/// not touch the filesystem.
pub fn find_containing_worktree(items: &[WorktreeSectionItem], target: &Path) -> Option<usize> {
    items
        .iter()
        .enumerate()
        .filter(|(_, item)| worktree_contains_path(&item.path, target))
        .max_by_key(|(_, item)| item.path.components().count())
        .map(|(index, _)| index)
}

fn resolve_local_worktree(raw: &Path, git_missing: bool) -> (PathBuf, bool) {
    let path = canonical(raw);
    let missing = git_missing || fs::read_dir(&path).is_err();
    (path, missing)
}

/// One reply from [`ExplorerWorktreeReads`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExplorerWorktreeUpdate {
    /// The worktree list for the requested repository, with counts initially
    /// [`CountsState::Pending`].
    List {
        /// Root generation and connection epoch the request belonged to.
        gate: GitGate,
        /// Whether the repository's first (main) worktree record is bare.
        bare_main: bool,
        /// Non-bare worktrees in repository order (main first, or first
        /// non-bare first for a bare repository).
        worktrees: Vec<WorktreeSectionItem>,
    },
    /// Whole-working-tree change counts for one worktree of that list.
    Counts {
        /// Root generation and connection epoch the request belonged to.
        gate: GitGate,
        /// Worktree top-level path the counts belong to.
        path: PathBuf,
        /// Its counts.
        counts: CountsState,
    },
    /// The worktree list read failed.
    ListFailed {
        /// Root generation and connection epoch the request belonged to.
        gate: GitGate,
        /// Error reason suitable for display in tooltips.
        reason: String,
    },
}

impl ExplorerWorktreeUpdate {
    const fn gate(&self) -> GitGate {
        match self {
            Self::List { gate, .. } | Self::Counts { gate, .. } | Self::ListFailed { gate, .. } => {
                *gate
            }
        }
    }
}

#[derive(Debug)]
struct ExplorerJob {
    sequence: u64,
    gate: GitGate,
    target: PathBuf,
    /// Read only this again; `None` reads and reports everything.
    changes: Option<Changes>,
}

/// What the worker does next.
#[derive(Debug)]
enum ExplorerStep {
    Read(ExplorerJob),
    /// Ask the watcher what happened.
    Look,
    /// Use the watcher that was asked for.
    Adopt(Box<Built>),
    /// Nobody looks at the worktrees any more.
    Unwatch,
}

#[derive(Debug, Default)]
struct ExplorerWorkerSlot {
    state: Mutex<ExplorerWorkerState>,
    wake: Condvar,
}

#[derive(Debug, Default)]
struct ExplorerWorkerState {
    pending: Option<ExplorerJob>,
    running: Option<(u64, GitGate)>,
    latest_sequence: u64,
    latest_gate: Option<GitGate>,
    watch: Option<WorktreeWatch>,
    /// A watcher runs, and whether it tells all that shows.
    watching: Option<bool>,
    /// The worker tried to watch what `watch` asks for.
    followed: bool,
    /// The watcher that was asked for.
    built: Option<Box<Built>>,
    /// The watcher has events.
    events: bool,
    /// The worktree on view changed, as its own status says.
    viewed_changed: bool,
    changes: Changes,
    /// The last read of everything, and when the next one of changes may start.
    read_at: Option<Instant>,
    next_read: Option<Instant>,
    backoff_until: Option<(GitGate, Instant)>,
    closed: bool,
}

impl ExplorerWorkerSlot {
    fn lock(&self) -> std::sync::MutexGuard<'_, ExplorerWorkerState> {
        self.state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    fn superseded(&self, sequence: u64) -> bool {
        let state = self.lock();
        state.closed || state.latest_sequence != sequence
    }

    fn set_backoff(&self, gate: GitGate, until: Instant) {
        self.lock().backoff_until = Some((gate, until));
    }

    fn clear_backoff(&self, gate: GitGate) {
        let mut state = self.lock();
        if state
            .backoff_until
            .is_some_and(|(backoff_gate, _)| backoff_gate == gate)
        {
            state.backoff_until = None;
        }
    }

    fn next(&self) -> Option<ExplorerStep> {
        let mut state = self.lock();
        loop {
            if state.closed {
                return None;
            }
            if let Some(job) = state.pending.take() {
                state.running = Some((job.sequence, job.gate));
                return Some(ExplorerStep::Read(job));
            }
            if let Some(built) = state.built.take() {
                return Some(ExplorerStep::Adopt(built));
            }
            let Some(watch) = state.watch.clone() else {
                if state.watching.is_some() {
                    return Some(ExplorerStep::Unwatch);
                }
                state = self
                    .wake
                    .wait(state)
                    .unwrap_or_else(|poison| poison.into_inner());
                continue;
            };
            if std::mem::take(&mut state.events) {
                return Some(ExplorerStep::Look);
            }
            // The list says what to watch.
            state.changes.list |= !state.followed;
            if std::mem::take(&mut state.viewed_changed) && state.watching != Some(true) {
                state.changes.worktrees.insert(watch.target.clone());
            }
            let now = Instant::now();
            // Without a watcher the list is read, too.
            let every = match state.watching {
                Some(true) => None,
                Some(false) => watch.counts_every,
                None => Some(watch.counts_every.unwrap_or(WORKTREE_FALLBACK_INTERVAL)),
            };
            // What changes elsewhere must not put it off.
            let whole = every.map(|every| *state.read_at.get_or_insert(now) + every);
            let changed = (!state.changes.is_empty()).then(|| state.next_read.unwrap_or(now));
            let mut due = [whole, changed].into_iter().flatten().min();
            if let (Some(due), Some((gate, until))) = (due.as_mut(), state.backoff_until) {
                if gate == watch.gate {
                    *due = (*due).max(until);
                }
            }
            if due.is_some_and(|due| due <= now) {
                let mut changes = std::mem::take(&mut state.changes);
                if whole.is_some_and(|whole| whole <= now) {
                    changes.list = true;
                    changes.all = watch.counts_every.is_some();
                    state.read_at = Some(now);
                }
                // Not `running`: a request must not take it for its own.
                let sequence = state.latest_sequence;
                return Some(ExplorerStep::Read(ExplorerJob {
                    sequence,
                    gate: watch.gate,
                    target: watch.target,
                    changes: Some(changes),
                }));
            }
            state = match due {
                Some(due) => {
                    self.wake
                        .wait_timeout(state, due - now)
                        .unwrap_or_else(|poison| poison.into_inner())
                        .0
                }
                None => self
                    .wake
                    .wait(state)
                    .unwrap_or_else(|poison| poison.into_inner()),
            };
        }
    }

    /// The watcher has something to tell.
    fn note_events(&self) {
        self.lock().events = true;
        self.wake.notify_one();
    }

    /// A read that began at `started` ended; `all` counts were read.
    fn note_read(&self, started: Instant, all: bool) {
        let now = Instant::now();
        let gap = (now - started) * WORKTREE_READ_GAP;
        let mut state = self.lock();
        if all {
            state.read_at = Some(now);
        }
        state.next_read = Some(now + gap.min(WORKTREE_FALLBACK_INTERVAL));
    }

    fn finish(&self, sequence: u64) {
        let mut state = self.lock();
        if state.running.is_some_and(|(seq, _)| seq == sequence) {
            state.running = None;
        }
    }
}

struct RunningGuard<'a>(&'a ExplorerWorkerSlot, u64);

impl Drop for RunningGuard<'_> {
    fn drop(&mut self) {
        self.0.finish(self.1);
    }
}

/// Bounded off-thread worktree list and per-worktree change-count reads for
/// the explorer's `WORKTREES` section on one worker thread per workspace.
///
/// While watched, only what file events name is read again
/// ([`crate::worktree_watch`]); a slow timer reads what no event tells.
/// Counts are read only when there is more than one worktree to compare.
///
/// At most one refresh runs at a time per workspace: duplicate requests for
/// the current gate while in flight are ignored, requests for a new gate
/// supersede any earlier refresh between git commands, stale replies are
/// discarded, counts are capped at [`MAX_WORKTREE_COUNTS`] non-missing
/// worktrees per refresh, and list-read failures back off for
/// [`WORKTREE_LIST_RETRY_AFTER`] for the same gate.
#[derive(Debug)]
pub struct ExplorerWorktreeReads {
    runner: GitRunner,
    next_sequence: u64,
    latest_sequence: u64,
    latest_gate: Option<GitGate>,
    backoff: Option<(GitGate, Instant)>,
    /// Watch the files of the worktrees, not only the repository's metadata.
    contents: bool,
    shared: Arc<ExplorerWorkerSlot>,
    worker: Option<thread::JoinHandle<()>>,
    sender: WakingSender<(u64, ExplorerWorktreeUpdate)>,
    receiver: Receiver<(u64, ExplorerWorktreeUpdate)>,
}

impl ExplorerWorktreeReads {
    /// Reads with `runner`'s executable and the bounded limits.
    pub fn new(runner: GitRunner) -> Self {
        Self::with_wake(runner, AppWake::new())
    }

    /// [`Self::new`] whose replies wake the window through `wake`.
    pub fn with_wake(runner: GitRunner, wake: AppWake) -> Self {
        let (sender, receiver) = WakingSender::channel(wake);
        Self {
            runner,
            next_sequence: 0,
            latest_sequence: 0,
            latest_gate: None,
            backoff: None,
            contents: made_platform::WATCHES_TREES,
            shared: Arc::new(ExplorerWorkerSlot::default()),
            worker: None,
            sender,
            receiver,
        }
    }

    /// Request a worktree refresh for `target` under `gate`. Returns `true`
    /// when a refresh was queued, or `false` when suppressed by an in-flight
    /// refresh for the same gate or failure retry backoff.
    pub fn request(&mut self, gate: GitGate, target: PathBuf) -> bool {
        self.request_at(gate, target, Instant::now())
    }

    /// [`Self::request`] evaluated at `now` for deterministic retry backoff.
    pub fn request_at(&mut self, gate: GitGate, target: PathBuf, now: Instant) -> bool {
        if self
            .backoff
            .is_some_and(|(backoff_gate, _)| backoff_gate != gate)
        {
            self.backoff = None;
        }
        if self
            .backoff
            .is_some_and(|(backoff_gate, until)| backoff_gate == gate && now < until)
        {
            return false;
        }
        let sequence = {
            let mut state = self.shared.lock();
            if state.latest_gate == Some(gate)
                && (state.pending.is_some() || state.running.is_some())
            {
                return false;
            }
            self.next_sequence += 1;
            let sequence = self.next_sequence;
            self.latest_sequence = sequence;
            self.latest_gate = Some(gate);
            state.latest_sequence = sequence;
            state.latest_gate = Some(gate);
            state.backoff_until = None;
            state.pending = Some(ExplorerJob {
                sequence,
                gate,
                target,
                changes: None,
            });
            sequence
        };
        if !self.ensure_worker() {
            self.shared.lock().pending = None;
            let _ = self.sender.send((
                sequence,
                ExplorerWorktreeUpdate::ListFailed {
                    gate,
                    reason: "the worktree worker could not start".to_owned(),
                },
            ));
        }
        self.shared.wake.notify_one();
        true
    }

    /// Watch the worktrees (`Some`) while the active focused tab shows
    /// `EXPLORER` in a git repository, or stop it (`None`). Changes wake the UI
    /// only when the worktree list or change counts actually differ.
    pub fn watch(&mut self, wanted: Option<WorktreeWatch>) {
        {
            let mut state = self.shared.lock();
            if state.watch == wanted {
                return;
            }
            let place = |watch: &WorktreeWatch| (watch.gate, watch.target.clone());
            if state.watch.as_ref().map(place) != wanted.as_ref().map(place) {
                state.changes = Changes::default();
                state.viewed_changed = false;
            }
            state.followed = false;
            state.watch = wanted.clone();
        }
        if wanted.is_some() {
            let _ = self.ensure_worker();
        }
        self.shared.wake.notify_one();
    }

    /// The status of the worktree on view was read again.
    pub fn note_viewed_changed(&mut self) {
        self.shared.lock().viewed_changed = true;
        self.shared.wake.notify_one();
    }

    fn ensure_worker(&mut self) -> bool {
        if self.worker.is_some() {
            return true;
        }
        let mut reader = ExplorerWorktreeReader {
            runner: self.runner.clone(),
            shared: Arc::clone(&self.shared),
            sender: self.sender.clone(),
            contents: self.contents,
            watcher: WatcherSlot::default(),
            last: None,
        };
        self.worker = thread::Builder::new()
            .name("made-explorer-worktrees".to_owned())
            .spawn(move || reader.run())
            .ok();
        self.worker.is_some()
    }

    /// Whether a refresh is queued or currently running on the worker.
    pub fn is_in_flight(&self) -> bool {
        let state = self.shared.lock();
        state.pending.is_some() || state.running.is_some()
    }

    /// Earliest instant at which a failed refresh for `gate` may retry.
    pub fn retry_not_before(&self, gate: GitGate) -> Option<Instant> {
        self.backoff
            .filter(|(backoff_gate, _)| *backoff_gate == gate)
            .map(|(_, until)| until)
    }

    /// Replies matching `current` and the latest request sequence. Stale
    /// replies are discarded.
    pub fn poll(&mut self, current: GitGate) -> Vec<ExplorerWorktreeUpdate> {
        self.poll_at(current, Instant::now())
    }

    /// [`Self::poll`] recording failure retry backoff relative to `now`.
    pub fn poll_at(&mut self, current: GitGate, now: Instant) -> Vec<ExplorerWorktreeUpdate> {
        let latest = self.latest_sequence;
        let updates: Vec<ExplorerWorktreeUpdate> = self
            .receiver
            .try_iter()
            .filter(|(sequence, update)| *sequence == latest && update.gate() == current)
            .map(|(_, update)| update)
            .collect();
        for update in &updates {
            match update {
                ExplorerWorktreeUpdate::List { .. } => {
                    if self
                        .backoff
                        .is_some_and(|(backoff_gate, _)| backoff_gate == current)
                    {
                        self.backoff = None;
                    }
                }
                ExplorerWorktreeUpdate::ListFailed { .. } => {
                    self.backoff = Some((current, now + WORKTREE_LIST_RETRY_AFTER));
                }
                ExplorerWorktreeUpdate::Counts { .. } => {}
            }
        }
        updates
    }
}

impl Drop for ExplorerWorktreeReads {
    /// Stop the worker after its current git command; never waits for it.
    fn drop(&mut self) {
        self.shared.lock().closed = true;
        self.shared.wake.notify_one();
    }
}

/// The worker of [`ExplorerWorktreeReads`].
struct ExplorerWorktreeReader {
    runner: GitRunner,
    shared: Arc<ExplorerWorkerSlot>,
    sender: WakingSender<(u64, ExplorerWorktreeUpdate)>,
    contents: bool,
    watcher: WatcherSlot,
    /// What was last told, and whether the main worktree is bare.
    last: Option<(GitGate, bool, Vec<WorktreeSectionItem>)>,
}

impl ExplorerWorktreeReader {
    fn run(&mut self) {
        let shared = Arc::clone(&self.shared);
        while let Some(step) = shared.next() {
            match step {
                ExplorerStep::Read(job) => {
                    let _guard = job
                        .changes
                        .is_none()
                        .then(|| RunningGuard(&shared, job.sequence));
                    let started = Instant::now();
                    let read = self.read(&job);
                    let all = job.changes.as_ref().is_none_or(|changes| changes.all);
                    shared.note_read(started, read && all);
                    if read {
                        self.follow();
                    }
                }
                ExplorerStep::Adopt(built) => {
                    self.watcher.adopt(*built);
                    {
                        // What happened between the read and the subscription
                        // was not seen.
                        let mut state = shared.lock();
                        let counts = state.watch.as_ref().map(|watch| watch.counts_every);
                        state.changes.list |= counts.is_some();
                        state.changes.all |= counts.flatten().is_some();
                        // Also when there is no list to follow now.
                        state.watching = self.watcher.watcher().map(|watcher| watcher.sees_all());
                    }
                    self.follow();
                }
                ExplorerStep::Look => {
                    if let Some(watcher) = self.watcher.watcher() {
                        let changes = watcher.changes();
                        shared.lock().changes.add(changes);
                    }
                }
                ExplorerStep::Unwatch => {
                    self.watcher.stop();
                    shared.lock().watching = None;
                }
            }
        }
    }

    fn send(&self, sequence: u64, update: ExplorerWorktreeUpdate) -> bool {
        self.sender.send((sequence, update)).is_ok()
    }

    /// The worktrees with their counts pending, and whether the main one is
    /// bare. `None` when the list cannot be read, which is told.
    fn list(&mut self, job: &ExplorerJob) -> Option<(bool, Vec<WorktreeSectionItem>)> {
        let read = self
            .runner
            .bounded()
            .read_bytes(GitCommand::WorktreeList, &job.target);
        match read {
            Ok(bytes) => {
                self.shared.clear_backoff(job.gate);
                let listed = String::from_utf8_lossy(&bytes);
                let bare_main = made_remote::git::first_worktree_is_bare(&listed);
                let items = worktree_section_items(&listed, resolve_local_worktree);
                Some((bare_main, items))
            }
            Err(error) => {
                if !self.shared.superseded(job.sequence) {
                    self.last = None;
                    let until = Instant::now() + WORKTREE_LIST_RETRY_AFTER;
                    self.shared.set_backoff(job.gate, until);
                    // Read again when the wait is over.
                    self.shared.lock().changes.list = true;
                    let reason = error.to_string();
                    let gate = job.gate;
                    self.send(
                        job.sequence,
                        ExplorerWorktreeUpdate::ListFailed { gate, reason },
                    );
                }
                None
            }
        }
    }

    /// Watch the worktrees that were read, if they are still on view.
    fn follow(&mut self) {
        let watch = self.shared.lock().watch.clone();
        let Some(watch) = watch else {
            self.watcher.stop();
            return;
        };
        let last = self.last.as_ref();
        let Some((_, _, items)) = last.filter(|(gate, ..)| *gate == watch.gate) else {
            return;
        };
        let shared = Arc::downgrade(&self.shared);
        let woken = shared.clone();
        let wake: made_explorer::Wake = Arc::new(move || {
            if let Some(shared) = woken.upgrade() {
                shared.note_events();
            }
        });
        // Files matter only while their counts show.
        let contents = self.contents && watch.counts_every.is_some();
        self.watcher
            .follow(&watch.target, items, contents, wake, move |built| {
                if let Some(shared) = shared.upgrade() {
                    shared.lock().built = Some(Box::new(built));
                    shared.wake.notify_one();
                }
            });
        let sees = self.watcher.watcher().map(|watcher| watcher.sees_all());
        let mut state = self.shared.lock();
        state.watching = sees;
        // Asked for something else meanwhile: follow that next.
        state.followed = state.watch.as_ref() == Some(&watch);
    }

    /// Whether the read came to its end.
    fn read(&mut self, job: &ExplorerJob) -> bool {
        let (sequence, gate) = (job.sequence, job.gate);
        let shared = Arc::clone(&self.shared);
        if shared.superseded(sequence) {
            return false;
        }
        let Some((bare_main, mut worktrees)) = self.list(job) else {
            return false;
        };
        if shared.superseded(sequence) {
            return false;
        }
        let whole = job.changes.is_none();
        let list = |worktrees: &[WorktreeSectionItem], bare_main| ExplorerWorktreeUpdate::List {
            gate,
            bare_main,
            worktrees: worktrees.to_vec(),
        };
        if whole && !self.send(sequence, list(&worktrees, bare_main)) {
            return false;
        }
        let changes = job.changes.clone().unwrap_or(Changes {
            all: true,
            ..Changes::default()
        });
        let last = self.last.take().filter(|(last, ..)| *last == gate);
        let known = |path: &Path| {
            let (_, _, items) = last.as_ref()?;
            let item = items.iter().find(|item| item.path == path)?;
            matches!(item.counts, CountsState::Ready(_)).then_some(item.counts)
        };
        // A change of the root on view is one of the worktree around it.
        let changed: BTreeSet<PathBuf> = changes
            .worktrees
            .iter()
            .filter_map(|path| {
                let index = find_containing_worktree(&worktrees, &canonical(path))?;
                Some(worktrees[index].path.clone())
            })
            .collect();
        let counted = if worktrees.len() > 1 {
            MAX_WORKTREE_COUNTS
        } else {
            0
        };
        let present = (0..worktrees.len()).filter(|index| !worktrees[*index].missing);
        for index in present.take(counted).collect::<Vec<_>>() {
            if shared.superseded(sequence) {
                return false;
            }
            let path = worktrees[index].path.clone();
            let kept = known(&path).filter(|_| !changes.all && !changed.contains(&path));
            let counts = kept.unwrap_or_else(|| self.runner.read_change_counts(&path));
            worktrees[index].counts = counts;
            if shared.superseded(sequence) {
                return false;
            }
            if whole
                && !self.send(
                    sequence,
                    ExplorerWorktreeUpdate::Counts { gate, path, counts },
                )
            {
                return false;
            }
        }
        let now = (gate, bare_main, worktrees);
        if !whole && last.as_ref() != Some(&now) {
            self.send(sequence, list(&now.2, bare_main));
        }
        self.last = Some(now);
        true
    }
}

/// The root and connection a git result belongs to. A result is applied only
/// while both still match: `generation` is the explorer root's generation and
/// `epoch` the connection epoch of an SSH workspace (always 0 locally).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GitGate {
    /// Generation of the explorer root.
    pub generation: RootGeneration,
    /// Connection epoch; 0 for a local workspace.
    pub epoch: u64,
}

/// Off-thread reads of the commit list and of commits' files, on one worker
/// thread started with the first request. The section asks for one read at a
/// time, so nothing is superseded here; a reply is applied only while its
/// [`GitGate`] is still current.
#[derive(Debug)]
pub struct GitHistoryReads {
    runner: GitRunner,
    jobs: Option<Sender<(GitGate, PathBuf, HistoryQuery)>>,
    replies: Receiver<(GitGate, HistoryQuery, HistoryRead)>,
    reply_sender: WakingSender<(GitGate, HistoryQuery, HistoryRead)>,
}

impl GitHistoryReads {
    /// Reads with `runner`'s executable and the bounded limits; replies wake
    /// the window through `wake`.
    pub fn with_wake(runner: GitRunner, wake: AppWake) -> Self {
        let (reply_sender, replies) = WakingSender::channel(wake);
        Self {
            runner,
            jobs: None,
            replies,
            reply_sender,
        }
    }

    /// Answer `query` for the explorer root `root` under `gate`. Never blocks
    /// on git.
    pub fn request(&mut self, gate: GitGate, root: PathBuf, query: HistoryQuery) {
        if self.jobs.is_none() {
            let (jobs, queue) = mpsc::channel::<(GitGate, PathBuf, HistoryQuery)>();
            let runner = self.runner.bounded();
            let sender = self.reply_sender.clone();
            self.jobs = thread::Builder::new()
                .name("made-git-history".to_owned())
                .spawn(move || {
                    while let Ok((gate, root, query)) = queue.recv() {
                        let read = runner.read_history(&root, &query);
                        if sender.send((gate, query, read)).is_err() {
                            break;
                        }
                    }
                })
                .ok()
                .map(|_| jobs);
        }
        let sent = self
            .jobs
            .as_ref()
            .is_some_and(|jobs| jobs.send((gate, root, query)).is_ok());
        if !sent {
            // Nothing would ever answer.
            let read = HistoryRead::unavailable("the commit history worker could not start");
            let _ = self.reply_sender.send((gate, query, read));
        }
    }

    /// Replies read under `current`. Everything else received is discarded.
    pub fn poll(&mut self, current: GitGate) -> Vec<(HistoryQuery, HistoryRead)> {
        self.replies
            .try_iter()
            .filter(|(gate, ..)| *gate == current)
            .map(|(_, query, read)| (query, read))
            .collect()
    }
}

/// The result of one [`GitDiffReads`] request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitDiffReply {
    /// Root generation the request was made under.
    pub generation: RootGeneration,
    /// Connection epoch the request was made under.
    pub epoch: u64,
    /// The request this answers.
    pub request: DiffRequest,
    /// What git returned.
    pub read: GitDiffRead,
    /// What `read` hashes to ([`crate::diff_view::diff_fingerprint`]), computed
    /// on the worker so the UI thread need not compare two large diffs.
    pub fingerprint: u64,
}

struct DiffJob {
    sequence: u64,
    gate: GitGate,
    root: PathBuf,
    request: DiffRequest,
}

/// Off-thread change diff reads on one worker thread, started with the first
/// request. Only the newest request is answered: a request that is no longer
/// the newest when the worker reaches it is skipped, and a reply is applied
/// only for the newest request and while its [`GitGate`] is still current, so
/// a root or connection change drops it.
#[derive(Debug)]
pub struct GitDiffReads {
    runner: GitRunner,
    worker_fails: bool,
    next: u64,
    latest: Option<u64>,
    newest: Arc<AtomicU64>,
    jobs: Option<Sender<DiffJob>>,
    replies: Receiver<(u64, GitDiffReply)>,
    reply_sender: WakingSender<(u64, GitDiffReply)>,
}

impl GitDiffReads {
    /// Reads with `runner`'s executable and the bounded limits.
    pub fn new(runner: GitRunner) -> Self {
        Self::with_wake(runner, AppWake::new())
    }

    /// [`Self::new`] whose replies wake the window through `wake`.
    pub fn with_wake(runner: GitRunner, wake: AppWake) -> Self {
        let (reply_sender, replies) = WakingSender::channel(wake);
        Self {
            runner,
            worker_fails: false,
            next: 0,
            latest: None,
            newest: Arc::new(AtomicU64::new(0)),
            jobs: None,
            replies,
            reply_sender,
        }
    }

    /// A worker that cannot start, for tests of the failure path.
    #[doc(hidden)]
    pub fn without_worker(mut self) -> Self {
        self.worker_fails = true;
        self
    }

    /// Read `request` for the explorer root `root` under `gate`,
    /// superseding every earlier request. Never blocks on git; a worker that
    /// cannot start leaves the diff unanswered.
    pub fn request(&mut self, gate: GitGate, root: PathBuf, request: DiffRequest) {
        self.next += 1;
        let sequence = self.next;
        self.latest = Some(sequence);
        self.newest.store(sequence, Ordering::SeqCst);
        if self.jobs.is_none() && !self.worker_fails {
            let (jobs, queue) = mpsc::channel::<DiffJob>();
            let runner = self.runner.clone();
            let newest = Arc::clone(&self.newest);
            let sender = self.reply_sender.clone();
            let started = thread::Builder::new()
                .name("made-git-diff".to_owned())
                .spawn(move || {
                    while let Ok(job) = queue.recv() {
                        if newest.load(Ordering::SeqCst) != job.sequence {
                            continue;
                        }
                        let read = runner.read_diff(&job.root, &job.request);
                        let fingerprint = crate::diff_view::diff_fingerprint(&read);
                        let reply = GitDiffReply {
                            generation: job.gate.generation,
                            epoch: job.gate.epoch,
                            request: job.request,
                            read,
                            fingerprint,
                        };
                        if sender.send((job.sequence, reply)).is_err() {
                            break;
                        }
                    }
                })
                .is_ok();
            if started {
                self.jobs = Some(jobs);
            }
        }
        let job = DiffJob {
            sequence,
            gate,
            root,
            request,
        };
        // Without a worker nothing would ever answer, and the diff would load
        // forever: answer that it is unavailable.
        let unsent = match &self.jobs {
            Some(jobs) => jobs.send(job).err().map(|failed| failed.0),
            None => Some(job),
        };
        if let Some(job) = unsent {
            let read = GitDiffRead::Unavailable {
                reason: "the diff worker could not start".to_owned(),
            };
            let fingerprint = crate::diff_view::diff_fingerprint(&read);
            let _ = self.reply_sender.send((
                job.sequence,
                GitDiffReply {
                    generation: job.gate.generation,
                    epoch: job.gate.epoch,
                    request: job.request,
                    read,
                    fingerprint,
                },
            ));
        }
    }

    /// Drop the request in flight, as when the diff is closed.
    pub fn clear(&mut self) {
        self.next += 1;
        self.latest = None;
        self.newest.store(self.next, Ordering::SeqCst);
    }

    /// Replies of the newest request whose gate equals `current`. Everything
    /// else received so far is discarded.
    pub fn poll(&mut self, current: GitGate) -> Vec<GitDiffReply> {
        let latest = self.latest;
        self.replies
            .try_iter()
            .filter(|(sequence, reply)| {
                Some(*sequence) == latest
                    && reply.generation == current.generation
                    && reply.epoch == current.epoch
            })
            .map(|(_, reply)| reply)
            .collect()
    }
}

/// How long a branch write runs before it is reported as still running.
pub const BRANCH_PENDING_AFTER: Duration = Duration::from_secs(3);

/// A branch write was refused because another is still running.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BranchBusy;

/// The result of one [`BranchOps`] request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BranchReply {
    /// A branch-list read.
    List {
        /// Root generation the request was made under.
        generation: RootGeneration,
        /// Connection epoch the request was made under.
        epoch: u64,
        /// What git returned.
        read: BranchListRead,
    },
    /// A branch write is still running after its soft deadline; its result
    /// follows when git finishes.
    Pending {
        /// Root generation the request was made under.
        generation: RootGeneration,
        /// Connection epoch the request was made under.
        epoch: u64,
        /// The write that is running.
        write: BranchWrite,
    },
    /// A branch write.
    Write {
        /// Root generation the request was made under.
        generation: RootGeneration,
        /// Connection epoch the request was made under.
        epoch: u64,
        /// The write this answers.
        write: BranchWrite,
        /// What happened.
        outcome: BranchOutcome,
    },
}

impl BranchReply {
    const fn gate(&self) -> (RootGeneration, u64) {
        match self {
            Self::List {
                generation, epoch, ..
            }
            | Self::Pending {
                generation, epoch, ..
            }
            | Self::Write {
                generation, epoch, ..
            } => (*generation, *epoch),
        }
    }
}

enum BranchJob {
    List {
        gate: GitGate,
        root: PathBuf,
    },
    Write {
        gate: GitGate,
        root: PathBuf,
        write: BranchWrite,
    },
}

/// Off-thread branch reads and writes, started with the first request: list
/// reads on one worker and writes on another, so a long write never starves a
/// list read. At most one write runs at a time. A reply is applied only while
/// its [`GitGate`] is still current: a write that already started is never
/// rolled back, but its result for a previous root or connection is dropped,
/// and the state is read again afterwards.
///
/// Dropping the operations never stops a running write: git finishes and its
/// result is discarded. Only [`Self::abandon_on_quit`] kills it.
#[derive(Debug)]
pub struct BranchOps {
    runner: GitRunner,
    soft_deadline: Option<Duration>,
    worker_fails: bool,
    /// Set by [`Self::abandon_on_quit`]: a running write is abandoned and its
    /// process group killed.
    abort: Arc<AtomicBool>,
    writing: Arc<AtomicBool>,
    list_jobs: Option<Sender<BranchJob>>,
    write_jobs: Option<Sender<BranchJob>>,
    write_worker: Option<thread::JoinHandle<()>>,
    replies: Receiver<BranchReply>,
    reply_sender: WakingSender<BranchReply>,
}

impl BranchOps {
    /// Operations with `runner`'s executable.
    pub fn new(runner: GitRunner) -> Self {
        Self::with_wake(runner, AppWake::new())
    }

    /// [`Self::new`] whose replies wake the window through `wake`.
    pub fn with_wake(runner: GitRunner, wake: AppWake) -> Self {
        let (reply_sender, replies) = WakingSender::channel(wake);
        Self {
            runner,
            soft_deadline: None,
            worker_fails: false,
            abort: Arc::new(AtomicBool::new(false)),
            writing: Arc::new(AtomicBool::new(false)),
            list_jobs: None,
            write_jobs: None,
            write_worker: None,
            replies,
            reply_sender,
        }
    }

    /// Report a write as pending after `soft_deadline` instead of the
    /// runner's default; git is never killed for taking longer.
    pub fn with_soft_deadline(mut self, soft_deadline: Duration) -> Self {
        self.soft_deadline = Some(soft_deadline);
        self
    }

    /// A worker that cannot start, for tests of the failure path.
    #[doc(hidden)]
    pub fn without_worker(mut self) -> Self {
        self.worker_fails = true;
        self
    }

    /// Read the branch list of the repository at `root` under `gate`.
    pub fn request_list(&mut self, gate: GitGate, root: PathBuf) {
        self.send(BranchJob::List { gate, root });
    }

    /// Run `write` in the repository at `root` under `gate`. Refused with
    /// [`BranchBusy`], starting nothing, while another write runs.
    pub fn write(
        &mut self,
        gate: GitGate,
        root: PathBuf,
        write: BranchWrite,
    ) -> Result<(), BranchBusy> {
        if self.writing.swap(true, Ordering::SeqCst) {
            return Err(BranchBusy);
        }
        self.send(BranchJob::Write { gate, root, write });
        Ok(())
    }

    /// The application is quitting: abandon a running write, killing git's
    /// whole process group, and wait briefly (at most two seconds) until the
    /// write's thread has done so. Nothing else stops a started write.
    pub fn abandon_on_quit(&mut self) {
        self.abort.store(true, Ordering::SeqCst);
        self.list_jobs = None;
        self.write_jobs = None;
        if let Some(worker) = self.write_worker.take() {
            let limit = std::time::Instant::now() + Duration::from_secs(2);
            while !worker.is_finished() && std::time::Instant::now() < limit {
                thread::sleep(Duration::from_millis(5));
            }
        }
    }

    /// Whether a branch write is running, whatever its gate.
    pub fn is_writing(&self) -> bool {
        self.writing.load(Ordering::SeqCst)
    }

    /// Replies whose gate equals `current`, in request order. Replies of a
    /// previous root or connection are discarded.
    pub fn poll(&mut self, current: GitGate) -> Vec<BranchReply> {
        self.replies
            .try_iter()
            .filter(|reply| reply.gate() == (current.generation, current.epoch))
            .collect()
    }

    /// The thread that runs [`BranchJob`]s: for writes it announces a write
    /// that is still running after the soft deadline and waits for git.
    fn start_worker(&self, name: &str) -> Option<(Sender<BranchJob>, thread::JoinHandle<()>)> {
        let (jobs, queue) = mpsc::channel::<BranchJob>();
        let runner = self.runner.clone();
        let writing = Arc::clone(&self.writing);
        let abort = Arc::clone(&self.abort);
        let soft_deadline = self.soft_deadline.unwrap_or(BRANCH_PENDING_AFTER);
        let sender = self.reply_sender.clone();
        let worker = thread::Builder::new()
            .name(name.to_owned())
            .spawn(move || {
                while let Ok(job) = queue.recv() {
                    let reply = match job {
                        BranchJob::List { gate, root } => BranchReply::List {
                            generation: gate.generation,
                            epoch: gate.epoch,
                            read: runner.read_branches(&root),
                        },
                        BranchJob::Write { gate, root, write } => {
                            let announce = || {
                                let _ = sender.send(BranchReply::Pending {
                                    generation: gate.generation,
                                    epoch: gate.epoch,
                                    write: write.clone(),
                                });
                            };
                            let control = WriteControl {
                                soft_deadline: Some(soft_deadline),
                                on_pending: Some(&announce),
                                abort: Some(&abort),
                            };
                            let outcome = runner.write_branch_with(&root, &write, &control);
                            writing.store(false, Ordering::SeqCst);
                            BranchReply::Write {
                                generation: gate.generation,
                                epoch: gate.epoch,
                                write,
                                outcome,
                            }
                        }
                    };
                    if sender.send(reply).is_err() {
                        break;
                    }
                }
            })
            .ok()?;
        Some((jobs, worker))
    }

    fn send(&mut self, job: BranchJob) {
        let is_write = matches!(job, BranchJob::Write { .. });
        let started = if is_write {
            self.write_jobs.is_some()
        } else {
            self.list_jobs.is_some()
        };
        if !started && !self.worker_fails {
            let name = if is_write {
                "made-git-branch-write"
            } else {
                "made-git-branch-list"
            };
            if let Some((jobs, worker)) = self.start_worker(name) {
                if is_write {
                    self.write_jobs = Some(jobs);
                    self.write_worker = Some(worker);
                } else {
                    self.list_jobs = Some(jobs);
                }
            }
        }
        let jobs = if is_write {
            &self.write_jobs
        } else {
            &self.list_jobs
        };
        // Without a worker nothing would ever answer, and the list would
        // load, or the write stay busy, forever.
        let unsent = match jobs {
            Some(jobs) => jobs.send(job).err().map(|failed| failed.0),
            None => Some(job),
        };
        if let Some(job) = unsent {
            let reply = match job {
                BranchJob::List { gate, .. } => BranchReply::List {
                    generation: gate.generation,
                    epoch: gate.epoch,
                    read: BranchListRead::Unavailable {
                        reason: "the branch worker could not start".to_owned(),
                    },
                },
                BranchJob::Write { gate, write, .. } => {
                    self.writing.store(false, Ordering::SeqCst);
                    BranchReply::Write {
                        generation: gate.generation,
                        epoch: gate.epoch,
                        write,
                        outcome: BranchOutcome::Unavailable {
                            reason: "the branch worker could not start".to_owned(),
                        },
                    }
                }
            };
            let _ = self.reply_sender.send(reply);
        }
    }
}

/// How long a discard write runs before it is reported as still running.
pub const DISCARD_PENDING_AFTER: Duration = BRANCH_PENDING_AFTER;

/// A discard was refused because another is still running.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiscardBusy;

/// A question whose files' states are being recorded; see
/// [`DiscardOps::record`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct DiscardQuestion(u64);

/// The result of one [`DiscardOps`] request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiscardReply {
    /// A discard is still running after its soft deadline; its result follows
    /// when git finishes.
    Pending {
        /// Root generation the request was made under.
        generation: RootGeneration,
        /// Connection epoch the request was made under.
        epoch: u64,
        /// The discard that is running.
        request: DiscardRequest,
    },
    /// A discard finished.
    Write {
        /// Root generation the request was made under.
        generation: RootGeneration,
        /// Connection epoch the request was made under.
        epoch: u64,
        /// The discard this answers.
        request: DiscardRequest,
        /// What happened.
        outcome: DiscardOutcome,
    },
    /// The states of the files of an open question were recorded.
    Recorded {
        /// Root generation the request was made under.
        generation: RootGeneration,
        /// Connection epoch the request was made under.
        epoch: u64,
        /// The question this answers.
        question: DiscardQuestion,
        /// One state per path asked, in order; unreadable where it could not
        /// be recorded.
        states: Vec<RecordedState>,
    },
}

impl DiscardReply {
    const fn gate(&self) -> (RootGeneration, u64) {
        match self {
            Self::Pending {
                generation, epoch, ..
            }
            | Self::Write {
                generation, epoch, ..
            }
            | Self::Recorded {
                generation, epoch, ..
            } => (*generation, *epoch),
        }
    }
}

/// The write flag, held from the request until the write's worker is done with
/// it, however that ends. Git is never still running then: a write is waited
/// for, also while a panic unwinds (see [`made_remote::git`]).
struct WriteFlag(Arc<AtomicBool>);

impl Drop for WriteFlag {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

struct DiscardJob {
    gate: GitGate,
    root: PathBuf,
    request: DiscardRequest,
    flag: WriteFlag,
}

struct RecordJob {
    gate: GitGate,
    root: PathBuf,
    question: DiscardQuestion,
    paths: Vec<PathBuf>,
}

/// Where a test may interfere with a worker of [`DiscardOps`].
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiscardPoint {
    /// Before the write starts.
    BeforeWrite,
    /// While git runs past the soft deadline.
    DuringWrite,
    /// After the write ended.
    AfterWrite,
    /// While states are recorded.
    Recording,
}

#[derive(Clone, Default)]
struct Probe(Option<Arc<dyn Fn(DiscardPoint) + Send + Sync>>);

impl Probe {
    fn at(&self, point: DiscardPoint) {
        if let Some(probe) = &self.0 {
            probe(point);
        }
    }
}

impl std::fmt::Debug for Probe {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("Probe")
    }
}

/// Files recorded between two looks at whether the question is still open.
const RECORD_GROUP: usize = 64;

/// Off-thread discard writes, started with the first request, one at a time,
/// and the recording of file states for an open question on a thread of its
/// own, which takes no write flag. A reply is applied only while its
/// [`GitGate`] is still current: a write that already started is never rolled
/// back, but its result for a previous root or connection is dropped, and the
/// state is read again afterwards.
///
/// Dropping the operations never stops a running write: git finishes and its
/// result is discarded. Only [`Self::abandon_on_quit`] kills it.
#[derive(Debug)]
pub struct DiscardOps {
    runner: GitRunner,
    soft_deadline: Option<Duration>,
    worker_fails: bool,
    probe: Probe,
    /// Set by [`Self::abandon_on_quit`]: a running write is abandoned and its
    /// process group killed.
    abort: Arc<AtomicBool>,
    writing: Arc<AtomicBool>,
    jobs: Option<Sender<DiscardJob>>,
    worker: Option<thread::JoinHandle<()>>,
    records: Option<Sender<RecordJob>>,
    next_question: u64,
    open_questions: Arc<Mutex<BTreeSet<DiscardQuestion>>>,
    replies: Receiver<DiscardReply>,
    reply_sender: WakingSender<DiscardReply>,
}

impl DiscardOps {
    /// Operations with `runner`'s executable.
    pub fn new(runner: GitRunner) -> Self {
        Self::with_wake(runner, AppWake::new())
    }

    /// [`Self::new`] whose replies wake the window through `wake`.
    pub fn with_wake(runner: GitRunner, wake: AppWake) -> Self {
        let (reply_sender, replies) = WakingSender::channel(wake);
        Self {
            runner,
            soft_deadline: None,
            worker_fails: false,
            probe: Probe::default(),
            abort: Arc::new(AtomicBool::new(false)),
            writing: Arc::new(AtomicBool::new(false)),
            jobs: None,
            worker: None,
            records: None,
            next_question: 0,
            open_questions: Arc::default(),
            replies,
            reply_sender,
        }
    }

    /// Report a write as pending after `soft_deadline` instead of
    /// [`DISCARD_PENDING_AFTER`]; git is never killed for taking longer.
    pub fn with_soft_deadline(mut self, soft_deadline: Duration) -> Self {
        self.soft_deadline = Some(soft_deadline);
        self
    }

    /// A worker that cannot start, for tests of the failure path.
    #[doc(hidden)]
    pub fn without_worker(mut self) -> Self {
        self.worker_fails = true;
        self
    }

    /// Call `probe` at each [`DiscardPoint`], for tests of worker failures.
    #[doc(hidden)]
    pub fn with_probe(mut self, probe: impl Fn(DiscardPoint) + Send + Sync + 'static) -> Self {
        self.probe = Probe(Some(Arc::new(probe)));
        self
    }

    /// Run `request` in the repository whose working tree has its top level at
    /// `root`, under `gate`; the request carries the explorer root inside it.
    /// Refused with [`DiscardBusy`], starting nothing, while another write
    /// runs.
    pub fn write(
        &mut self,
        gate: GitGate,
        root: PathBuf,
        request: DiscardRequest,
    ) -> Result<(), DiscardBusy> {
        if self.writing.swap(true, Ordering::SeqCst) {
            return Err(DiscardBusy);
        }
        self.send(DiscardJob {
            gate,
            root,
            request,
            flag: WriteFlag(Arc::clone(&self.writing)),
        });
        Ok(())
    }

    /// Record the states of the working files at `paths`, relative to the top
    /// level `root`, for a question that opens now. Takes no write flag; the
    /// states follow in [`DiscardReply::Recorded`] unless the question is
    /// closed first.
    pub fn record(&mut self, gate: GitGate, root: PathBuf, paths: Vec<PathBuf>) -> DiscardQuestion {
        let question = DiscardQuestion(self.next_question);
        self.next_question += 1;
        open(&self.open_questions).insert(question);
        if self.records.is_none() && !self.worker_fails {
            self.records = self.start_recorder();
        }
        let job = RecordJob {
            gate,
            root,
            question,
            paths,
        };
        let unsent = match &self.records {
            Some(records) => records.send(job).err().map(|failed| failed.0),
            None => Some(job),
        };
        if let Some(job) = unsent {
            let states = unreadable(job.paths.len());
            let _ = self.reply_sender.send(job.reply(states));
        }
        question
    }

    /// The question was answered or cancelled: what is recorded for it is
    /// dropped.
    pub fn close_question(&mut self, question: DiscardQuestion) {
        open(&self.open_questions).remove(&question);
    }

    /// The application is quitting: abandon a running write, killing git's
    /// whole process group, and wait briefly (at most two seconds) until the
    /// write's thread has done so. Nothing else stops a started write.
    pub fn abandon_on_quit(&mut self) {
        self.abort.store(true, Ordering::SeqCst);
        self.jobs = None;
        self.records = None;
        if let Some(worker) = self.worker.take() {
            let limit = std::time::Instant::now() + Duration::from_secs(2);
            while !worker.is_finished() && std::time::Instant::now() < limit {
                thread::sleep(Duration::from_millis(5));
            }
        }
    }

    /// Whether a discard is running, whatever its gate.
    pub fn is_writing(&self) -> bool {
        self.writing.load(Ordering::SeqCst)
    }

    /// Replies whose gate equals `current`, in request order. Replies of a
    /// previous root or connection, and states recorded for a question that is
    /// no longer open, are discarded.
    pub fn poll(&mut self, current: GitGate) -> Vec<DiscardReply> {
        let mut questions = open(&self.open_questions);
        self.replies
            .try_iter()
            .filter(|reply| match reply {
                DiscardReply::Recorded { question, .. } => questions.remove(question),
                _ => true,
            })
            .filter(|reply| reply.gate() == (current.generation, current.epoch))
            .collect()
    }

    /// The thread that runs [`DiscardJob`]s: it announces a write that is
    /// still running after the soft deadline and waits for git. A panic is
    /// answered as an unknown outcome and the next job runs.
    fn start_worker(&self) -> Option<(Sender<DiscardJob>, thread::JoinHandle<()>)> {
        let (jobs, queue) = mpsc::channel::<DiscardJob>();
        let runner = self.runner.clone();
        let abort = Arc::clone(&self.abort);
        let soft_deadline = self.soft_deadline.unwrap_or(DISCARD_PENDING_AFTER);
        let sender = self.reply_sender.clone();
        let probe = self.probe.clone();
        let worker = thread::Builder::new()
            .name("made-git-discard-write".to_owned())
            .spawn(move || {
                while let Ok(DiscardJob {
                    gate,
                    root,
                    request,
                    flag,
                }) = queue.recv()
                {
                    let announce = || {
                        probe.at(DiscardPoint::DuringWrite);
                        let _ = sender.send(DiscardReply::Pending {
                            generation: gate.generation,
                            epoch: gate.epoch,
                            request: request.clone(),
                        });
                    };
                    let control = WriteControl {
                        soft_deadline: Some(soft_deadline),
                        on_pending: Some(&announce),
                        abort: Some(&abort),
                    };
                    let outcome = catch_unwind(AssertUnwindSafe(|| {
                        probe.at(DiscardPoint::BeforeWrite);
                        let outcome = runner.write_discard_with(&root, &request, &control);
                        probe.at(DiscardPoint::AfterWrite);
                        outcome
                    }))
                    .unwrap_or_else(|_| DiscardOutcome::Unknown {
                        reason: "Something failed inside Made, so what was discarded is not known."
                            .to_owned(),
                    });
                    drop(flag);
                    let reply = DiscardReply::Write {
                        generation: gate.generation,
                        epoch: gate.epoch,
                        request,
                        outcome,
                    };
                    if sender.send(reply).is_err() {
                        break;
                    }
                }
            })
            .ok()?;
        Some((jobs, worker))
    }

    /// The thread that runs [`RecordJob`]s.
    fn start_recorder(&self) -> Option<Sender<RecordJob>> {
        let (records, queue) = mpsc::channel::<RecordJob>();
        let abort = Arc::clone(&self.abort);
        let questions = Arc::clone(&self.open_questions);
        let sender = self.reply_sender.clone();
        let probe = self.probe.clone();
        thread::Builder::new()
            .name("made-git-discard-record".to_owned())
            .spawn(move || {
                while let Ok(job) = queue.recv() {
                    let wanted = || {
                        !abort.load(Ordering::SeqCst) && open(&questions).contains(&job.question)
                    };
                    let states = catch_unwind(AssertUnwindSafe(|| {
                        probe.at(DiscardPoint::Recording);
                        let mut states = Vec::with_capacity(job.paths.len());
                        for paths in job.paths.chunks(RECORD_GROUP) {
                            if !wanted() {
                                return Vec::new();
                            }
                            states.extend(record_states(&job.root, paths));
                        }
                        states
                    }))
                    .unwrap_or_else(|_| unreadable(job.paths.len()));
                    if sender.send(job.reply(states)).is_err() {
                        break;
                    }
                }
            })
            .ok()?;
        Some(records)
    }

    fn send(&mut self, job: DiscardJob) {
        if self.jobs.is_none() && !self.worker_fails {
            if let Some((jobs, worker)) = self.start_worker() {
                self.jobs = Some(jobs);
                self.worker = Some(worker);
            }
        }
        // Without a worker nothing would ever answer, and the write would stay
        // busy forever.
        let unsent = match &self.jobs {
            Some(jobs) => jobs.send(job).err().map(|failed| failed.0),
            None => Some(job),
        };
        if let Some(DiscardJob {
            gate,
            request,
            flag,
            ..
        }) = unsent
        {
            drop(flag);
            let _ = self.reply_sender.send(DiscardReply::Write {
                generation: gate.generation,
                epoch: gate.epoch,
                request,
                outcome: DiscardOutcome::Unavailable {
                    reason: "the discard worker could not start".to_owned(),
                },
            });
        }
    }
}

impl RecordJob {
    const fn reply(&self, states: Vec<RecordedState>) -> DiscardReply {
        DiscardReply::Recorded {
            generation: self.gate.generation,
            epoch: self.gate.epoch,
            question: self.question,
            states,
        }
    }
}

/// The states of `count` files of which nothing could be recorded.
fn unreadable(count: usize) -> Vec<RecordedState> {
    vec![RecordedState::unreadable(); count]
}

/// The open questions, whatever happened to a thread that held them.
fn open(
    questions: &Mutex<BTreeSet<DiscardQuestion>>,
) -> std::sync::MutexGuard<'_, BTreeSet<DiscardQuestion>> {
    questions.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Read metadata with the environment-configured runner.
pub fn read_metadata(directory: impl AsRef<Path>) -> WorktreeMetadata {
    GitRunner::from_env().read_metadata(directory)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn grouped(porcelain: &str) -> GitStatusSnapshot {
        let records = parse_porcelain_v1_z(porcelain);
        group_status(&records, Path::new("/repo"), Some(Path::new("/repo")))
    }

    fn letters(snapshot: &GitStatusSnapshot, title: &str) -> Vec<(char, String)> {
        snapshot
            .groups
            .iter()
            .find(|group| group.title == title)
            .map(|group| {
                group
                    .rows
                    .iter()
                    .map(|row| (row.letter, row.relative.display().to_string()))
                    .collect()
            })
            .unwrap_or_default()
    }

    #[test]
    fn porcelain_groups_partial_stage_conflict_and_omits_empty_sections() {
        let snapshot = grouped(
            "MM src/both.rs\0AM src/added.rs\0UU src/clash.rs\0?? src/new.txt\0D  src/gone.rs\0 M src/dirty.rs\0R  src/next.rs\0src/prev.rs\0!! src/skip.log\0",
        );
        let titles: Vec<_> = snapshot.groups.iter().map(|group| group.title).collect();
        assert_eq!(
            titles,
            vec![GROUP_MERGE, GROUP_STAGED, GROUP_CHANGES, GROUP_UNTRACKED]
        );
        assert_eq!(
            letters(&snapshot, GROUP_MERGE),
            vec![('C', "src/clash.rs".to_owned())]
        );
        assert_eq!(
            letters(&snapshot, GROUP_STAGED),
            vec![
                ('A', "src/added.rs".to_owned()),
                ('M', "src/both.rs".to_owned()),
                ('D', "src/gone.rs".to_owned()),
                ('R', "src/next.rs".to_owned()),
            ]
        );
        assert_eq!(
            letters(&snapshot, GROUP_CHANGES),
            vec![
                ('M', "src/added.rs".to_owned()),
                ('M', "src/both.rs".to_owned()),
                ('M', "src/dirty.rs".to_owned()),
            ]
        );
        assert_eq!(
            letters(&snapshot, GROUP_UNTRACKED),
            vec![('U', "src/new.txt".to_owned())]
        );
        let renamed = snapshot
            .groups
            .iter()
            .find(|group| group.title == GROUP_STAGED)
            .and_then(|group| {
                group
                    .rows
                    .iter()
                    .find(|row| row.relative.ends_with("next.rs"))
            })
            .unwrap();
        assert_eq!(
            renamed.original_relative.as_deref(),
            Some(Path::new("src/prev.rs"))
        );
        assert!(renamed.opens_preview());
    }

    #[test]
    fn directory_entries_do_not_open_a_preview() {
        let snapshot = grouped("?? vendor/\0");
        let row = &snapshot.groups[0].rows[0];
        assert!(row.is_directory);
        assert!(!row.opens_preview());
        assert_eq!(row.letter, 'U');
    }

    #[test]
    fn folder_dots_aggregate_single_and_mixed_kinds_including_collapsed_parents() {
        let snapshot = grouped(" M src/nested/dirty.rs\0?? src/nested/new.txt\0D  other/gone.rs\0");
        let nested = snapshot
            .folders
            .get(Path::new("/repo/src/nested"))
            .expect("collapsed nested folder");
        let parent = snapshot
            .folders
            .get(Path::new("/repo/src"))
            .expect("collapsed parent");
        let other = snapshot
            .folders
            .get(Path::new("/repo/other"))
            .expect("deleted ancestor");
        assert!(nested.is_mixed());
        assert!(parent.is_mixed());
        assert_eq!(nested.tooltip(), "New, Modified");
        assert_eq!(parent.tooltip(), "New, Modified");
        assert!(!other.is_mixed());
        assert_eq!(other.single(), Some(ChangeKind::Deleted));
        assert_eq!(other.tooltip(), "Deleted");
        assert!(!snapshot.folders.contains_key(Path::new("/repo")));
        assert!(!snapshot
            .folders
            .contains_key(Path::new("/repo/src/nested/dirty.rs")));
    }

    #[test]
    fn subdirectory_root_drops_paths_outside_the_explorer_root() {
        let records =
            parse_porcelain_v1_z(" M README.md\0 M sub/nested/keep.txt\0?? sub/nested/\0");
        let snapshot = group_status(&records, Path::new("/repo/sub"), Some(Path::new("/repo")));
        let paths: Vec<_> = snapshot
            .groups
            .iter()
            .flat_map(|group| group.rows.iter().map(|row| row.relative.clone()))
            .collect();
        assert_eq!(
            paths,
            vec![PathBuf::from("nested/keep.txt"), PathBuf::from("nested")]
        );
        let nested = snapshot
            .folders
            .get(Path::new("/repo/sub/nested"))
            .expect("folder inside the subdirectory root");
        assert!(nested.is_mixed());
        assert!(!snapshot
            .folders
            .keys()
            .any(|path| path.ends_with("README.md")));
        assert!(!snapshot.groups.iter().any(|group| group
            .rows
            .iter()
            .any(|row| row.relative.ends_with("README.md"))));
    }

    #[test]
    fn status_command_stays_on_the_closed_allowlist() {
        assert_eq!(GitCommand::ALL.len(), READ_ONLY_GIT_ARGUMENTS.len());
        for command in GitCommand::ALL {
            assert!(is_read_only_git_args(command.args()));
            assert!(READ_ONLY_GIT_ARGUMENTS.contains(&command.args()));
        }
        assert_eq!(
            GitCommand::CommitId.args(),
            &["rev-parse", "--short=8", "HEAD"]
        );
        assert_eq!(
            GitCommand::CommitSubject.args(),
            &["log", "-1", "--format=%s"]
        );
        assert_eq!(
            GitCommand::Status.args(),
            &[
                "status",
                "--porcelain=v1",
                "-z",
                "--untracked-files=all",
                "--ignore-submodules=dirty",
                "--",
                "."
            ]
        );
        assert!(!is_read_only_git_args(&["add", "."]));
        assert!(!is_read_only_git_args(&["commit", "-m", "x"]));
        assert!(!is_read_only_git_args(&["checkout", "main"]));
        assert!(!is_read_only_git_args(&["status", "--porcelain=v1"]));
    }

    use std::process::Command;
    use std::time::Instant;

    fn git(dir: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args([
                "-c",
                "user.name=Test User",
                "-c",
                "user.email=test@example.com",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .output()
            .expect("run git");
        assert!(
            output.status.success(),
            "git {:?} failed in {}: {}",
            args,
            dir.display(),
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    fn init_repo_with_commit(dir: &Path, branch: &str) -> String {
        fs::create_dir_all(dir).expect("create repo dir");
        git(dir, &["init", "-b", branch]);
        fs::write(dir.join("README.md"), "hello\n").expect("write README");
        git(dir, &["add", "README.md"]);
        git(dir, &["commit", "-m", "initial commit"]);
        git(dir, &["rev-parse", "HEAD"])
    }

    fn gate(generation: u64) -> GitGate {
        GitGate {
            generation: RootGeneration::new(generation),
            epoch: 0,
        }
    }

    fn drain_until_idle(
        reads: &mut ExplorerWorktreeReads,
        current: GitGate,
    ) -> Vec<ExplorerWorktreeUpdate> {
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut updates = Vec::new();
        loop {
            updates.extend(reads.poll(current));
            if !reads.is_in_flight() {
                updates.extend(reads.poll(current));
                return updates;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for ExplorerWorktreeReads"
            );
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn collect_list_and_counts(
        updates: Vec<ExplorerWorktreeUpdate>,
    ) -> (bool, Vec<WorktreeSectionItem>, Vec<(PathBuf, CountsState)>) {
        let mut bare_main = false;
        let mut list = None;
        let mut counts = Vec::new();
        for update in updates {
            match update {
                ExplorerWorktreeUpdate::List {
                    bare_main: bare,
                    worktrees,
                    ..
                } => {
                    bare_main = bare;
                    list = Some(worktrees);
                }
                ExplorerWorktreeUpdate::Counts {
                    path, counts: c, ..
                } => {
                    counts.push((path, c));
                }
                ExplorerWorktreeUpdate::ListFailed { reason, .. } => {
                    panic!("unexpected ListFailed: {reason}");
                }
            }
        }
        (
            bare_main,
            list.expect("expected ExplorerWorktreeUpdate::List"),
            counts,
        )
    }

    #[cfg(unix)]
    fn write_wrapper(path: &Path, body: &str) {
        use std::os::unix::fs::PermissionsExt;
        let script = format!("#!/bin/sh\n{body}\n");
        fs::write(path, script).expect("write wrapper script");
        let mut perms = fs::metadata(path).expect("stat wrapper").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(path, perms).expect("chmod wrapper");
    }

    #[test]
    fn explorer_worktree_reads_single_worktree() {
        if crate::isolated_home::isolated(
            "worktree::tests::explorer_worktree_reads_single_worktree",
        ) {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("single");
        init_repo_with_commit(&repo, "main");
        let canonical_repo = canonical(&repo);

        let mut reads = ExplorerWorktreeReads::new(GitRunner::new());
        assert!(reads.request(gate(1), repo));
        let (bare_main, items, counts) =
            collect_list_and_counts(drain_until_idle(&mut reads, gate(1)));
        assert!(!bare_main);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].path, canonical_repo);
        assert_eq!(items[0].folder, "single");
        assert_eq!(items[0].head.as_deref(), Some("main"));
        assert!(!items[0].detached);
        assert!(items[0].is_main);
        assert!(!items[0].missing);
        assert_eq!(items[0].counts, CountsState::Pending);
        assert_eq!(counts, [], "there is nothing to compare it with");
    }

    #[test]
    fn explorer_worktree_reads_bare_repo_one_and_two_linked() {
        if crate::isolated_home::isolated(
            "worktree::tests::explorer_worktree_reads_bare_repo_one_and_two_linked",
        ) {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let seed = temp.path().join("seed");
        init_repo_with_commit(&seed, "main");
        git(&seed, &["branch", "feat-b"]);

        let bare = temp.path().join("repo.git");
        let clone_out = Command::new("git")
            .args([
                "clone",
                "--bare",
                seed.to_str().unwrap(),
                bare.to_str().unwrap(),
            ])
            .output()
            .expect("bare clone");
        assert!(clone_out.status.success());

        let wt1 = temp.path().join("wt-one");
        git(&bare, &["worktree", "add", wt1.to_str().unwrap(), "main"]);
        let c_wt1 = canonical(&wt1);

        let mut reads = ExplorerWorktreeReads::new(GitRunner::new());
        assert!(reads.request(gate(1), wt1.clone()));
        let (bare_main, items, counts) =
            collect_list_and_counts(drain_until_idle(&mut reads, gate(1)));
        assert!(bare_main);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].path, c_wt1);
        assert_eq!(items[0].folder, "wt-one");
        assert_eq!(items[0].head.as_deref(), Some("main"));
        assert!(!items[0].is_main);
        assert_eq!(counts, [], "there is nothing to compare it with");

        let wt2 = temp.path().join("wt-two");
        git(&bare, &["worktree", "add", wt2.to_str().unwrap(), "feat-b"]);
        let c_wt2 = canonical(&wt2);
        fs::write(wt2.join("dirty.txt"), "x").unwrap();

        assert!(reads.request(gate(2), wt1));
        let (bare_main, items, counts) =
            collect_list_and_counts(drain_until_idle(&mut reads, gate(2)));
        assert!(bare_main);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].path, c_wt1);
        assert_eq!(items[1].path, c_wt2);
        assert!(!items[0].is_main);
        assert!(!items[1].is_main);
        assert_eq!(
            counts,
            vec![
                (c_wt1, CountsState::Ready(ChangeCounts::default())),
                (
                    c_wt2,
                    CountsState::Ready(ChangeCounts {
                        untracked: 1,
                        ..ChangeCounts::default()
                    })
                ),
            ]
        );
    }

    #[test]
    fn explorer_worktree_reads_multiple_worktrees_and_subdirectory() {
        if crate::isolated_home::isolated(
            "worktree::tests::explorer_worktree_reads_multiple_worktrees_and_subdirectory",
        ) {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let main = temp.path().join("made");
        init_repo_with_commit(&main, "main");
        let sub = main.join("crates/made-app");
        fs::create_dir_all(&sub).unwrap();
        git(&main, &["branch", "feat/auth"]);
        git(&main, &["branch", "feat/tests"]);

        let wt_auth = temp.path().join("wt-auth");
        let wt_tests = temp.path().join("wt-tests");
        git(
            &main,
            &["worktree", "add", wt_auth.to_str().unwrap(), "feat/auth"],
        );
        git(
            &main,
            &["worktree", "add", wt_tests.to_str().unwrap(), "feat/tests"],
        );
        fs::write(wt_auth.join("README.md"), "modified\n").unwrap();
        fs::write(wt_auth.join("new.rs"), "fn main() {}\n").unwrap();

        let c_main = canonical(&main);
        let c_sub = canonical(&sub);
        let c_auth = canonical(&wt_auth);
        let c_tests = canonical(&wt_tests);

        let mut reads = ExplorerWorktreeReads::new(GitRunner::new());
        assert!(reads.request(gate(1), sub));
        let (bare_main, items, counts) =
            collect_list_and_counts(drain_until_idle(&mut reads, gate(1)));
        assert!(!bare_main);
        assert_eq!(
            items.iter().map(|i| i.path.as_path()).collect::<Vec<_>>(),
            vec![c_main.as_path(), c_auth.as_path(), c_tests.as_path()]
        );
        assert!(items[0].is_main);
        assert!(!items[1].is_main);
        assert!(!items[2].is_main);
        assert_eq!(find_containing_worktree(&items, &c_sub), Some(0));
        assert_eq!(
            find_containing_worktree(&items, &c_auth.join("README.md")),
            Some(1)
        );
        assert_eq!(items[0].head.as_deref(), Some("main"));
        assert_eq!(items[1].head.as_deref(), Some("feat/auth"));
        assert_eq!(items[2].head.as_deref(), Some("feat/tests"));
        assert_eq!(
            counts,
            vec![
                (c_main, CountsState::Ready(ChangeCounts::default())),
                (
                    c_auth,
                    CountsState::Ready(ChangeCounts {
                        modified: 1,
                        untracked: 1,
                        ..ChangeCounts::default()
                    })
                ),
                (c_tests, CountsState::Ready(ChangeCounts::default())),
            ]
        );
    }

    #[test]
    fn explorer_worktree_reads_detached_unborn_and_missing() {
        if crate::isolated_home::isolated(
            "worktree::tests::explorer_worktree_reads_detached_unborn_and_missing",
        ) {
            return;
        }
        let temp = tempfile::tempdir().unwrap();

        // Unborn HEAD repository.
        let unborn = temp.path().join("unborn");
        fs::create_dir_all(&unborn).unwrap();
        git(&unborn, &["init", "-b", "draft"]);
        let mut reads = ExplorerWorktreeReads::new(GitRunner::new());
        assert!(reads.request(gate(1), unborn.clone()));
        let (_, unborn_items, _) = collect_list_and_counts(drain_until_idle(&mut reads, gate(1)));
        assert_eq!(unborn_items.len(), 1);
        assert_eq!(unborn_items[0].head.as_deref(), Some("draft"));
        assert!(!unborn_items[0].detached);
        assert!(unborn_items[0].is_main);

        // Detached HEAD + missing linked worktree.
        let main = temp.path().join("main");
        let sha = init_repo_with_commit(&main, "main");
        let short_sha = &sha[..8];
        let detached = temp.path().join("detached");
        let missing = temp.path().join("gone");
        git(
            &main,
            &[
                "worktree",
                "add",
                "--detach",
                detached.to_str().unwrap(),
                "HEAD",
            ],
        );
        git(
            &main,
            &[
                "worktree",
                "add",
                "-b",
                "stale",
                missing.to_str().unwrap(),
                "HEAD",
            ],
        );
        fs::remove_dir_all(&missing).unwrap();

        assert!(reads.request(gate(2), main));
        let (_, items, counts) = collect_list_and_counts(drain_until_idle(&mut reads, gate(2)));
        assert_eq!(items.len(), 3);
        assert_eq!(items[1].folder, "detached");
        assert_eq!(items[1].head.as_deref(), Some(short_sha));
        assert!(items[1].detached);
        assert!(!items[1].missing);
        assert_eq!(items[2].folder, "gone");
        assert!(items[2].missing);
        assert!(!counts.iter().any(|(path, _)| path == &missing));
        assert_eq!(counts.len(), 2);
    }

    #[test]
    fn explorer_worktree_reads_caps_counts_at_64() {
        if crate::isolated_home::isolated(
            "worktree::tests::explorer_worktree_reads_caps_counts_at_64",
        ) {
            return;
        }
        assert_eq!(MAX_WORKTREE_COUNTS, 64);
        let temp = tempfile::tempdir().unwrap();
        let main = temp.path().join("main");
        init_repo_with_commit(&main, "main");
        for index in 0..65 {
            let wt = temp.path().join(format!("wt-{index:02}"));
            git(
                &main,
                &["worktree", "add", "--detach", wt.to_str().unwrap(), "HEAD"],
            );
        }

        let mut reads = ExplorerWorktreeReads::new(GitRunner::new());
        assert!(reads.request(gate(1), main));
        let (_, items, counts) = collect_list_and_counts(drain_until_idle(&mut reads, gate(1)));
        assert_eq!(items.len(), 66);
        assert_eq!(counts.len(), MAX_WORKTREE_COUNTS);
    }

    #[cfg(unix)]
    #[test]
    fn explorer_worktree_reads_single_in_flight_and_stale_discard() {
        if crate::isolated_home::isolated(
            "worktree::tests::explorer_worktree_reads_single_in_flight_and_stale_discard",
        ) {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let repo_a = temp.path().join("repo-a");
        let repo_b = temp.path().join("repo-b");
        init_repo_with_commit(&repo_a, "alpha");
        init_repo_with_commit(&repo_b, "beta");

        let entered = temp.path().join("entered");
        let release = temp.path().join("release");
        let log = temp.path().join("calls.log");
        let wrapper = temp.path().join("fake-git");
        write_wrapper(
            &wrapper,
            &format!(
                r#"
case "$*" in
  *"repo-a"*"worktree list --porcelain"*)
    echo "a" >> "{log}"
    : > "{entered}"
    while [ ! -f "{release}" ]; do sleep 0.01; done
    ;;
esac
exec git "$@"
"#,
                log = log.display(),
                entered = entered.display(),
                release = release.display(),
            ),
        );

        let mut reads = ExplorerWorktreeReads::new(GitRunner::with_program(wrapper));
        assert!(reads.request(gate(1), repo_a.clone()));
        let wait_deadline = Instant::now() + Duration::from_secs(5);
        while !entered.exists() {
            assert!(Instant::now() < wait_deadline, "wrapper was not entered");
            thread::sleep(Duration::from_millis(5));
        }
        assert!(reads.is_in_flight());
        // Duplicate request for the same gate must not enqueue a second run.
        assert!(!reads.request(gate(1), repo_a));

        // Switching to a new gate supersedes gate(1) and discards its reply.
        assert!(reads.request(gate(2), repo_b.clone()));
        fs::write(&release, "go").unwrap();

        let updates = drain_until_idle(&mut reads, gate(2));
        let (_, items, counts) = collect_list_and_counts(updates);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].path, canonical(&repo_b));
        assert_eq!(items[0].head.as_deref(), Some("beta"));
        assert_eq!(counts, [], "there is nothing to compare it with");
        let calls = fs::read_to_string(&log).unwrap_or_default();
        assert_eq!(calls.lines().count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn explorer_worktree_reads_failure_retries_after_30s() {
        if crate::isolated_home::isolated(
            "worktree::tests::explorer_worktree_reads_failure_retries_after_30s",
        ) {
            return;
        }
        assert_eq!(WORKTREE_LIST_RETRY_AFTER, Duration::from_secs(30));
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        init_repo_with_commit(&repo, "main");
        let other = temp.path().join("other");
        init_repo_with_commit(&other, "other");

        let wrapper = temp.path().join("fail-git");
        write_wrapper(
            &wrapper,
            r#"
case "$*" in
  *"repo"*"worktree list --porcelain"*)
    echo "simulated worktree failure" >&2
    exit 128
    ;;
esac
exec git "$@"
"#,
        );

        let mut reads = ExplorerWorktreeReads::new(GitRunner::with_program(wrapper));
        let t0 = Instant::now();
        assert!(reads.request_at(gate(1), repo.clone(), t0));

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut failed = None;
        while failed.is_none() {
            for update in reads.poll_at(gate(1), t0) {
                if let ExplorerWorktreeUpdate::ListFailed { gate: g, reason } = update {
                    failed = Some((g, reason));
                }
            }
            if failed.is_none() {
                assert!(
                    Instant::now() < deadline,
                    "timed out waiting for ListFailed"
                );
                thread::sleep(Duration::from_millis(5));
            }
        }
        assert_eq!(failed.unwrap().0, gate(1));
        assert_eq!(
            reads.retry_not_before(gate(1)),
            Some(t0 + Duration::from_secs(30))
        );
        assert!(!reads.request_at(gate(1), repo.clone(), t0 + Duration::from_secs(29)));
        // Different gate is not blocked by gate(1)'s backoff.
        assert!(reads.request_at(gate(2), other, t0 + Duration::from_secs(1)));
        let _ = drain_until_idle(&mut reads, gate(2));
        // Wait for worker idle and verify exact 30s boundary on a fresh failure.
        let t1 = t0 + Duration::from_secs(2);
        assert!(reads.request_at(gate(3), repo.clone(), t1));
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut saw_failure = false;
        while !saw_failure || reads.is_in_flight() {
            for update in reads.poll_at(gate(3), t1) {
                if matches!(update, ExplorerWorktreeUpdate::ListFailed { .. }) {
                    saw_failure = true;
                }
            }
            if !saw_failure || reads.is_in_flight() {
                assert!(
                    Instant::now() < deadline,
                    "timed out waiting for ListFailed"
                );
                thread::sleep(Duration::from_millis(5));
            }
        }
        assert!(!reads.request_at(gate(3), repo.clone(), t1 + Duration::from_secs(29)));
        assert!(reads.request_at(gate(3), repo, t1 + Duration::from_secs(30)));
        let _ = reads.poll_at(gate(3), t1 + Duration::from_secs(30));
    }

    #[test]
    fn explorer_worktree_reads_watch_discovers_new_sibling_worktree_and_stays_quiet_when_unchanged()
    {
        if crate::isolated_home::isolated("worktree::tests::explorer_worktree_reads_watch_discovers_new_sibling_worktree_and_stays_quiet_when_unchanged") {
            return;
        }
        let tmp = tempfile::tempdir().expect("tempdir");
        let main_dir = tmp.path().join("made");
        init_repo_with_commit(&main_dir, "main");

        let (wake, wakes) = AppWake::counting();
        let mut reads = ExplorerWorktreeReads::with_wake(GitRunner::new(), wake);
        let g = gate(1);
        assert!(reads.request(g, main_dir.clone()));
        let initial = drain_until_idle(&mut reads, g);
        assert!(initial.iter().any(
            |u| matches!(u, ExplorerWorktreeUpdate::List { worktrees, .. } if worktrees.len() == 1)
        ));

        // While the repo is unchanged, no extra wakes fire.
        let wakes_before_idle = wakes.load(std::sync::atomic::Ordering::SeqCst);
        let watch = WorktreeWatch {
            gate: g,
            target: main_dir.clone(),
            counts_every: Some(WORKTREE_FALLBACK_INTERVAL),
        };
        reads.watch(Some(watch));
        thread::sleep(Duration::from_millis(220));
        assert!(
            reads.poll(g).is_empty(),
            "unchanged watch must emit no update"
        );
        assert_eq!(
            wakes.load(std::sync::atomic::Ordering::SeqCst),
            wakes_before_idle,
            "unchanged watch must not wake the UI"
        );

        // Subagent creates a new sibling worktree and edits a file inside it.
        let sibling = tmp.path().join("subagent-auth");
        git(
            &main_dir,
            &[
                "worktree",
                "add",
                "-b",
                "feat/subagent-auth",
                sibling.to_str().unwrap(),
            ],
        );
        fs::write(sibling.join("auth.rs"), "pub fn auth() {}\n").expect("write auth");

        let deadline = Instant::now() + Duration::from_secs(30);
        let mut found = None;
        while found.is_none() && Instant::now() < deadline {
            for update in reads.poll(g) {
                if let ExplorerWorktreeUpdate::List { worktrees, .. } = update {
                    if worktrees.len() == 2 {
                        found = Some(worktrees);
                    }
                }
            }
            if found.is_none() {
                thread::sleep(Duration::from_millis(20));
            }
        }
        reads.watch(None);
        let items = found.expect("background watch must discover newly created sibling worktree");
        assert_eq!(items.len(), 2);
        assert_eq!(items[1].folder, "subagent-auth");
        assert_eq!(
            items[1].counts,
            CountsState::Ready(ChangeCounts {
                untracked: 1,
                ..Default::default()
            })
        );
    }

    #[cfg(unix)]
    #[test]
    fn explorer_worktree_reads_watch_reports_periodic_failure_and_respects_30s_backoff() {
        if crate::isolated_home::isolated("worktree::tests::explorer_worktree_reads_watch_reports_periodic_failure_and_respects_30s_backoff") {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        init_repo_with_commit(&repo, "main");
        let fail_flag = temp.path().join("fail");
        let calls_log = temp.path().join("calls.log");
        let wrapper = temp.path().join("toggle-git");
        write_wrapper(
            &wrapper,
            &format!(
                r#"
case "$*" in
  *"worktree list --porcelain"*)
    if [ -f "{fail_flag}" ]; then
      echo "fail" >> "{calls_log}"
      echo "simulated failure" >&2
      exit 128
    fi
    ;;
esac
exec git "$@"
"#,
                fail_flag = fail_flag.display(),
                calls_log = calls_log.display(),
            ),
        );

        let mut reads = ExplorerWorktreeReads::new(GitRunner::with_program(wrapper));
        let g = gate(1);
        assert!(reads.request(g, repo.clone()));
        let _ = drain_until_idle(&mut reads, g);

        // The watch lists the worktrees first, which fails.
        fs::write(&fail_flag, "1").unwrap();
        reads.watch(Some(WorktreeWatch {
            gate: g,
            target: repo.clone(),
            counts_every: Some(Duration::from_millis(50)),
        }));

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut saw_failed = false;
        while !saw_failed && Instant::now() < deadline {
            for update in reads.poll(g) {
                if matches!(update, ExplorerWorktreeUpdate::ListFailed { .. }) {
                    saw_failed = true;
                }
            }
            if !saw_failed {
                thread::sleep(Duration::from_millis(15));
            }
        }
        assert!(
            saw_failed,
            "the watch must emit ListFailed when worktree list fails"
        );

        // Even with a 50ms watch interval, the worker must honor the 30s backoff
        // and not retry during the next 200ms.
        thread::sleep(Duration::from_millis(200));
        reads.watch(None);
        let calls = fs::read_to_string(&calls_log).unwrap_or_default();
        assert_eq!(
            calls.lines().count(),
            1,
            "periodic watch must not retry during the 30s failure backoff"
        );
    }

    /// How long a test waits for what the system tells of files, which takes
    /// long while the computer is busy.
    #[cfg(unix)]
    const PATIENCE: Duration = Duration::from_secs(120);

    /// Two worktrees watched with `contents`, once the watch settled, with a
    /// log of the folders whose status git read since.
    #[cfg(unix)]
    struct Watched {
        reads: ExplorerWorktreeReads,
        sibling: PathBuf,
        log: PathBuf,
        _temp: tempfile::TempDir,
    }

    #[cfg(unix)]
    impl Watched {
        fn new(contents: bool, counts_every: Option<Duration>) -> Self {
            let temp = tempfile::tempdir().unwrap();
            let base = fs::canonicalize(temp.path()).unwrap();
            let (main, sibling) = (base.join("main"), base.join("sibling"));
            init_repo_with_commit(&main, "main");
            let path = sibling.to_str().unwrap();
            git(&main, &["worktree", "add", "-b", "other", path]);
            let (wrapper, log) = (base.join("logging-git"), base.join("calls.log"));
            write_wrapper(
                &wrapper,
                &format!(
                    "case \"$*\" in\n*list*) echo list ;;\n*) echo \"$PWD $*\" ;;\nesac >> '{}'\nexec git \"$@\"\n",
                    log.display()
                ),
            );
            let mut reads = ExplorerWorktreeReads::new(GitRunner::with_program(wrapper));
            reads.contents = contents;
            reads.watch(Some(WorktreeWatch {
                gate: gate(1),
                target: main.clone(),
                counts_every,
            }));
            assert!(reads.request(gate(1), main));
            let _ = drain_until_idle(&mut reads, gate(1));
            let mut watched = Self {
                reads,
                sibling,
                log,
                _temp: temp,
            };
            watched.settle();
            watched
        }

        /// Wait until late events of the setup are read.
        fn settle(&mut self) {
            let deadline = Instant::now() + PATIENCE;
            loop {
                let _ = fs::remove_file(&self.log);
                thread::sleep(Duration::from_millis(700));
                let _ = self.reads.poll(gate(1));
                let state = self.reads.shared.lock();
                let rests = state.followed
                    && state.watching.is_some()
                    && state.changes.is_empty()
                    && !state.events;
                drop(state);
                if rests && self.calls().is_empty() {
                    return;
                }
                assert!(
                    Instant::now() < deadline,
                    "git never rests: {:?}",
                    self.calls()
                );
            }
        }

        fn calls(&self) -> Vec<String> {
            let log = fs::read_to_string(&self.log).unwrap_or_default();
            log.lines().map(str::to_owned).collect()
        }

        /// The sibling as next told.
        fn told(&mut self) -> WorktreeSectionItem {
            let deadline = Instant::now() + PATIENCE;
            loop {
                for update in self.reads.poll(gate(1)) {
                    if let ExplorerWorktreeUpdate::List { worktrees, .. } = update {
                        return worktrees[1].clone();
                    }
                }
                assert!(
                    Instant::now() < deadline,
                    "nothing told: {:?}",
                    self.calls()
                );
                thread::sleep(Duration::from_millis(10));
            }
        }
    }

    #[cfg(unix)]
    fn untracked(count: usize) -> CountsState {
        CountsState::Ready(ChangeCounts {
            untracked: count as _,
            ..Default::default()
        })
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn an_edit_in_a_sibling_reads_only_that_worktree_again() {
        if crate::isolated_home::isolated(
            "worktree::tests::an_edit_in_a_sibling_reads_only_that_worktree_again",
        ) {
            return;
        }
        let mut watched = Watched::new(true, Some(WORKTREE_FALLBACK_INTERVAL));
        fs::write(watched.sibling.join("new.rs"), "").unwrap();
        assert_eq!(watched.told().counts, untracked(1));
        let sibling = watched.sibling.display().to_string();
        let calls = watched.calls();
        let status: Vec<_> = calls.iter().filter(|call| *call != "list").collect();
        assert!(!status.is_empty());
        assert!(
            status.iter().all(|call| call.contains(&sibling)),
            "{calls:?}"
        );
        // Then git rests again.
        watched.settle();
    }

    #[cfg(unix)]
    #[test]
    fn without_file_events_a_branch_is_told_at_once_and_an_edit_by_the_timer() {
        if crate::isolated_home::isolated(
            "worktree::tests::without_file_events_a_branch_is_told_at_once_and_an_edit_by_the_timer",
        ) {
            return;
        }
        let mut watched = Watched::new(false, Some(Duration::from_secs(4)));
        git(&watched.sibling.clone(), &["switch", "-c", "renamed"]);
        let told = watched.told();
        assert_eq!(told.head.as_deref(), Some("renamed"));
        assert_eq!(told.counts, untracked(0));
        fs::write(watched.sibling.join("new.rs"), "").unwrap();
        assert_eq!(watched.told().counts, untracked(1));
    }

    #[cfg(unix)]
    #[test]
    fn a_closed_section_or_a_stopped_watch_reads_no_edits() {
        if crate::isolated_home::isolated(
            "worktree::tests::a_closed_section_or_a_stopped_watch_reads_no_edits",
        ) {
            return;
        }
        let mut watched = Watched::new(true, None);
        fs::write(watched.sibling.join("new.rs"), "").unwrap();
        thread::sleep(Duration::from_millis(700));
        assert_eq!(watched.calls(), Vec::<String>::new());

        watched.reads.watch(None);
        let deadline = Instant::now() + PATIENCE;
        while watched.reads.shared.lock().watching.is_some() {
            assert!(Instant::now() < deadline, "the watcher stays");
            thread::sleep(Duration::from_millis(10));
        }
        git(&watched.sibling.clone(), &["switch", "-c", "renamed"]);
        thread::sleep(Duration::from_millis(700));
        assert_eq!(watched.calls(), Vec::<String>::new());
    }

    #[cfg(unix)]
    #[test]
    fn a_commit_is_told_when_it_ends_after_its_hooks() {
        if crate::isolated_home::isolated(
            "worktree::tests::a_commit_is_told_when_it_ends_after_its_hooks",
        ) {
            return;
        }
        // No timer helps within the time of the test.
        let mut watched = Watched::new(false, Some(WORKTREE_FALLBACK_INTERVAL));
        let sibling = watched.sibling.clone();
        fs::write(sibling.join("new.rs"), "").unwrap();
        git(&sibling, &["add", "new.rs"]);
        let staged = CountsState::Ready(ChangeCounts {
            staged: 1,
            ..Default::default()
        });
        assert_eq!(watched.told().counts, staged);
        let hook = sibling.parent().unwrap().join("main/.git/hooks/pre-commit");
        fs::create_dir_all(hook.parent().unwrap()).unwrap();
        write_wrapper(&hook, "sleep 1");
        git(&sibling, &["commit", "-m", "slow"]);
        assert_eq!(watched.told().counts, untracked(0));
        git(&sibling, &["reset", "--soft", "HEAD~1"]);
        assert_eq!(watched.told().counts, staged);
    }

    #[cfg(unix)]
    #[test]
    fn work_in_one_worktree_does_not_put_off_the_timer_of_the_others() {
        if crate::isolated_home::isolated(
            "worktree::tests::work_in_one_worktree_does_not_put_off_the_timer_of_the_others",
        ) {
            return;
        }
        let mut watched = Watched::new(false, Some(Duration::from_secs(3)));
        let main = watched.sibling.parent().unwrap().join("main");
        fs::write(watched.sibling.join("new.rs"), "").unwrap();
        let deadline = Instant::now() + PATIENCE;
        for step in 0.. {
            assert!(Instant::now() < deadline, "the edit was never told");
            fs::write(main.join("busy"), step.to_string()).unwrap();
            git(&main, &["add", "busy"]);
            let told = watched.reads.poll(gate(1)).into_iter().any(|update| {
                matches!(update, ExplorerWorktreeUpdate::List { worktrees, .. }
                    if worktrees[1].counts == untracked(1))
            });
            if told {
                break;
            }
            thread::sleep(Duration::from_millis(500));
        }
    }

    #[cfg(unix)]
    #[test]
    fn edits_beside_a_missing_worktree_are_followed() {
        if crate::isolated_home::isolated(
            "worktree::tests::edits_beside_a_missing_worktree_are_followed",
        ) {
            return;
        }
        let mut watched = Watched::new(made_platform::WATCHES_TREES, Some(Duration::from_secs(4)));
        let main = watched.sibling.parent().unwrap().join("main");
        fs::remove_dir_all(&watched.sibling).unwrap();
        let deadline = Instant::now() + PATIENCE;
        while !watched.told().missing {
            assert!(Instant::now() < deadline);
        }
        watched.settle();
        fs::write(main.join("new.rs"), "").unwrap();
        let deadline = Instant::now() + PATIENCE;
        loop {
            assert!(Instant::now() < deadline, "the edit was never told");
            let told = watched.reads.poll(gate(1)).into_iter().any(|update| {
                matches!(update, ExplorerWorktreeUpdate::List { worktrees, .. }
                    if worktrees[0].counts == untracked(1))
            });
            if told {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
    }
}
