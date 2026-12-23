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
use std::time::Duration;

use made_explorer::root_switch::RootGeneration;

use crate::wake::{AppWake, WakingSender};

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
}
