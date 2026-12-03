//! Git sync coordination: one write at a time per repository across tabs,
//! the per-repository automatic fetch choice and its scheduler.
//!
//! A [`SyncCoordinator`] is shared by every tab of the window (the app model
//! owns it; a workbench built alone has one of its own). It never runs git
//! itself: a sync operation is a [`SyncJob`] that a [`SyncExecutor`] runs on a
//! worker thread, so a remote executor can plug in behind the same interface.
//! Everything is keyed by [`RepoKey`], the authority and the git common
//! directory, so two tabs on one repository, or two folders of one repository,
//! share one schedule and one running operation.
//!
//! Time comes from a [`Clock`], so schedule tests do not wait. The scheduler
//! is a real deadline ([`SyncCoordinator::next_deadline`]): nothing runs and
//! no thread wakes before it, and an automatic fetch that changes nothing
//! visible ends without waking the window.

use std::collections::HashMap;
use std::ffi::OsString;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use made_remote::client::RemoteClient;
pub use made_remote::git::SyncInfo;
pub use made_remote::git_sync::{
    SyncFailureKind, SyncOp, SyncOutcome, SyncRefusal, AUTOMATIC_FETCH_BOUND,
};
use made_remote::protocol::{ErrorCode, Operation, SyncState};

use crate::wake::AppWake;

/// Time from the end of the last fetch to the next automatic one.
pub const AUTOMATIC_FETCH_INTERVAL: Duration = Duration::from_secs(300);

/// Waits after consecutive automatic failures; the last one repeats.
pub const AUTOMATIC_FETCH_BACKOFF: [Duration; 4] = [
    Duration::from_secs(600),
    Duration::from_secs(1200),
    Duration::from_secs(1800),
    Duration::from_secs(1800),
];

/// Where a repository lives: this machine or one saved SSH server.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SyncAuthority {
    /// This machine.
    Local,
    /// A saved SSH server, by the identifier SSH workspaces use as their
    /// authority key.
    Server(String),
}

impl SyncAuthority {
    fn stored(&self) -> String {
        match self {
            Self::Local => "local".to_owned(),
            Self::Server(id) => format!("ssh:{id}"),
        }
    }
}

/// The repository every tab of it shares: an authority and the git common
/// directory (the same for linked worktrees).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RepoKey {
    /// Where the repository is.
    pub authority: SyncAuthority,
    /// Its git common directory, as that authority names it.
    pub common_dir: PathBuf,
}

impl RepoKey {
    /// A repository of this machine.
    pub fn local(common_dir: impl Into<PathBuf>) -> Self {
        Self {
            authority: SyncAuthority::Local,
            common_dir: common_dir.into(),
        }
    }
}

/// Who asked for an operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncOrigin {
    /// The user, from the strip or a menu.
    Manual,
    /// The scheduler.
    Automatic,
}

/// The user's choice of automatic fetch for one repository.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoFetch {
    /// Never asked, or asked and closed: automatic fetch is off.
    Unchosen,
    /// Fetch automatically.
    On,
    /// Never fetch automatically.
    Off,
}

/// Why automatic fetch stopped until the user does something.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    /// Credentials or a host key that Made cannot give.
    Credentials,
    /// The operation was refused before it ran.
    Refused,
}

/// A tab known to the coordinator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TabId(u64);

/// A sync operation handed to an executor.
#[derive(Debug, Clone)]
pub struct SyncJob {
    /// The tab's root, where git runs.
    pub root: PathBuf,
    /// The operation.
    pub op: SyncOp,
    /// Stop it after this long: set for an automatic fetch only.
    pub kill_after: Option<Duration>,
}

/// What an executor reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncRun {
    /// How the operation ended.
    pub outcome: SyncOutcome,
    /// Nothing the user can see changed (no count, upstream or tooltip text):
    /// the window is not woken for it.
    pub quiet: bool,
}

/// The marker message of a cancelled run; it is never shown.
const CANCELLED: &str = "cancelled by a root change";

impl SyncRun {
    /// The connection to the server was lost while `op` ran: what became of
    /// it is unknown. It is a failure, never retried; for an automatic fetch
    /// it counts as an automatic failure, so the next one waits for its
    /// backoff.
    pub fn connection_lost(op: &SyncOp, automatic: bool) -> Self {
        let message = if automatic {
            "The SSH connection was lost while the automatic fetch ran."
        } else {
            match op {
                SyncOp::Fetch => OUTCOME_UNKNOWN_FETCH,
                SyncOp::Pull => OUTCOME_UNKNOWN_PULL,
                SyncOp::Push => OUTCOME_UNKNOWN_PUSH,
                SyncOp::Publish { .. } => OUTCOME_UNKNOWN_PUBLISH,
            }
        };
        Self {
            outcome: SyncOutcome::Failed {
                kind: SyncFailureKind::Network,
                message: message.to_owned(),
            },
            quiet: false,
        }
    }

    /// A background automatic fetch that a root change ended: the connection
    /// is alive and nothing failed. It records no failure, no backoff and no
    /// message (see [`SyncRun::is_cancelled`]).
    pub fn cancelled() -> Self {
        Self {
            outcome: SyncOutcome::Failed {
                kind: SyncFailureKind::Other,
                message: CANCELLED.to_owned(),
            },
            quiet: true,
        }
    }

    /// Whether this is [`SyncRun::cancelled`].
    pub fn is_cancelled(&self) -> bool {
        matches!(&self.outcome, SyncOutcome::Failed { kind: SyncFailureKind::Other, message } if message == CANCELLED)
    }

    /// The operation could not be started on the server: nothing ran.
    pub fn not_started(reason: &str) -> Self {
        Self {
            outcome: SyncOutcome::Failed {
                kind: SyncFailureKind::Other,
                message: reason.to_owned(),
            },
            quiet: false,
        }
    }
}

/// What a manual operation says when the connection was lost under it.
const OUTCOME_UNKNOWN_FETCH: &str =
    "The SSH connection was lost, so it is unknown whether the fetch finished. The counts show where the repository stands.";
const OUTCOME_UNKNOWN_PULL: &str =
    "The SSH connection was lost, so it is unknown whether the pull finished. The counts show where the repository stands.";
const OUTCOME_UNKNOWN_PUSH: &str =
    "The SSH connection was lost, so it is unknown whether the push finished. The counts show where the repository stands.";
const OUTCOME_UNKNOWN_PUBLISH: &str =
    "The SSH connection was lost, so it is unknown whether the publish finished. The counts show where the repository stands.";

/// Runs sync operations; blocks the worker thread it is called on.
pub trait SyncExecutor: Send + Sync {
    /// Run `job`. `abort` is set when the application quits: stop at once.
    fn run(&self, job: &SyncJob, abort: &AtomicBool) -> SyncRun;
}

/// Runs sync operations of a local repository through the hardened runner.
#[derive(Debug, Clone)]
pub struct LocalSyncExecutor {
    program: OsString,
}

impl LocalSyncExecutor {
    /// The executable of [`crate::worktree::GitRunner::from_env`].
    pub fn from_env() -> Self {
        Self {
            program: crate::worktree::GitRunner::from_env()
                .program()
                .to_os_string(),
        }
    }
}

impl SyncExecutor for LocalSyncExecutor {
    fn run(&self, job: &SyncJob, abort: &AtomicBool) -> SyncRun {
        use made_remote::git::{GitLimits, GitRunner};
        let runner = GitRunner::with_limits(&self.program, GitLimits::UNBOUNDED);
        let reader = GitRunner::with_limits(&self.program, GitLimits::BOUNDED);
        // An automatic fetch that moves nothing the strip shows is quiet.
        let before = (job.kill_after.is_some() && job.op == SyncOp::Fetch)
            .then(|| reader.read_sync(&job.root));
        let control = made_remote::git_sync::SyncControl {
            kill_after: job.kill_after,
            abort: Some(abort),
        };
        let outcome = runner.sync(&job.root, &job.op, &control);
        let quiet = outcome == SyncOutcome::Done
            && before
                .is_some_and(|before| before.is_some() && before == reader.read_sync(&job.root));
        SyncRun { outcome, quiet }
    }
}

/// A sync operation of an SSH tab, handed to the tab's UI thread, which owns
/// the connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteSyncRequest {
    /// The operation.
    pub op: SyncOp,
    /// The bound an automatic fetch carries to the server; `None` for a
    /// manual operation, which has none.
    pub bound: Option<Duration>,
}

#[derive(Default)]
struct LinkState {
    request: Option<RemoteSyncRequest>,
    /// The request was taken and its end is awaited.
    taken: Option<RemoteSyncRequest>,
    done: Option<SyncRun>,
    closed: bool,
    /// The tab's connection: an automatic fetch is followed on it from the
    /// worker's own thread, so that the window runs no frame for it.
    client: Option<RemoteClient>,
}

/// The hand-over between the coordinator's worker thread, which blocks in
/// [`RemoteSyncExecutor::run`], and the tab's UI thread: the worker posts a
/// request, the tab sends it to the server, follows it and delivers its end.
struct RemoteSyncLink {
    state: Mutex<LinkState>,
    changed: std::sync::Condvar,
    wake: AppWake,
}

impl std::fmt::Debug for RemoteSyncLink {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RemoteSyncLink")
            .finish_non_exhaustive()
    }
}

/// How often a blocked worker looks whether the application quit, and how
/// often an automatic fetch asks the server how it goes: no thread of this
/// application wakes more than once a second for it (RE-08).
const LINK_ABORT_POLL: Duration = made_remote::protocol::WRITE_POLL_INTERVAL;

impl RemoteSyncLink {
    fn lock(&self) -> MutexGuard<'_, LinkState> {
        self.state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }
}

/// The tab's end of the hand-over. Dropping it ends the wait of a worker.
pub struct RemoteSyncTab {
    link: Arc<RemoteSyncLink>,
}

impl std::fmt::Debug for RemoteSyncTab {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("RemoteSyncTab").finish()
    }
}

impl RemoteSyncTab {
    /// A hand-over whose requests wake the window through `wake`.
    pub fn new(wake: AppWake) -> Self {
        Self {
            link: Arc::new(RemoteSyncLink {
                state: Mutex::new(LinkState::default()),
                changed: std::sync::Condvar::new(),
                wake,
            }),
        }
    }

    /// The connection an automatic fetch is followed on, off the UI thread, or
    /// `None` when there is none (it then goes through the tab like a manual
    /// operation). Set when a connection starts and cleared when it ends.
    pub fn set_client(&self, client: Option<RemoteClient>) {
        self.link.lock().client = client;
    }

    /// The executor that runs the tab's operations through this hand-over.
    pub fn executor(&self) -> Arc<dyn SyncExecutor> {
        Arc::new(RemoteSyncExecutor {
            link: Arc::clone(&self.link),
        })
    }

    /// The request a worker posted, once: the tab sends it to the server.
    pub fn take_request(&self) -> Option<RemoteSyncRequest> {
        let mut state = self.link.lock();
        let request = state.request.take()?;
        state.taken = Some(request.clone());
        Some(request)
    }

    /// The request the tab sent and awaits the end of.
    pub fn in_flight(&self) -> Option<RemoteSyncRequest> {
        self.link.lock().taken.clone()
    }

    /// The end of the request taken last: the worker returns it.
    pub fn deliver(&self, run: SyncRun) {
        let mut state = self.link.lock();
        if state.taken.take().is_some() {
            state.done = Some(run);
            self.link.changed.notify_all();
        }
    }
}

impl Drop for RemoteSyncTab {
    /// The tab is gone: a worker that waits returns a lost connection, and a
    /// later one does at once.
    fn drop(&mut self) {
        let mut state = self.link.lock();
        state.closed = true;
        state.client = None;
        self.link.changed.notify_all();
    }
}

/// Runs the sync operations of an SSH tab on the server, through the tab.
struct RemoteSyncExecutor {
    link: Arc<RemoteSyncLink>,
}

impl SyncExecutor for RemoteSyncExecutor {
    fn run(&self, job: &SyncJob, abort: &AtomicBool) -> SyncRun {
        let automatic = job.kill_after.is_some();
        let lost = || SyncRun::connection_lost(&job.op, automatic);
        let mut state = self.link.lock();
        if state.closed {
            return lost();
        }
        if let Some(client) = state.client.clone().filter(|_| automatic) {
            drop(state);
            return self.run_in_background(&client, job, abort);
        }
        state.done = None;
        state.request = Some(RemoteSyncRequest {
            op: job.op.clone(),
            bound: job.kill_after,
        });
        drop(state);
        self.link.wake.wake();
        let mut state = self.link.lock();
        loop {
            if let Some(run) = state.done.take() {
                return run;
            }
            if state.closed {
                return lost();
            }
            if abort.load(Ordering::SeqCst) {
                return SyncRun::not_started("Made quit before it finished.");
            }
            state = self
                .link
                .changed
                .wait_timeout(state, LINK_ABORT_POLL)
                .unwrap_or_else(|poison| poison.into_inner())
                .0;
        }
    }
}

impl RemoteSyncExecutor {
    /// An automatic fetch on the server, started and followed on the worker's
    /// own thread: the requests and their answers neither reach the UI nor
    /// wake it, and the window runs no frame until the fetch changes what it
    /// shows. The server is asked once a second. A lost connection, an answer
    /// the server cannot give any more or one that never came leaves the
    /// outcome unknown, and nothing is sent again.
    fn run_in_background(
        &self,
        client: &RemoteClient,
        job: &SyncJob,
        abort: &AtomicBool,
    ) -> SyncRun {
        use made_remote::client::BackgroundAnswer;
        let resets = client.reset_count();
        // A root change discards what the client waits for; the connection
        // stays up. That is a cancel, not a loss.
        let lost = || {
            if client.is_connected() && client.reset_count() != resets {
                SyncRun::cancelled()
            } else {
                SyncRun::connection_lost(&job.op, true)
            }
        };
        let bound = job
            .kill_after
            .map(|bound| u32::try_from(bound.as_secs().clamp(1, 120)).unwrap_or(120));
        let start = Operation::SyncStart {
            op: job.op.clone(),
            automatic_bound_secs: bound,
        };
        let Ok(reply) = client.request_background(start) else {
            return SyncRun::not_started("The connection to the server is not ready.");
        };
        let answer = |reply: &made_remote::client::BackgroundReply| loop {
            match reply.wait(LINK_ABORT_POLL) {
                BackgroundAnswer::Waiting => {
                    if self.link.lock().closed || abort.load(Ordering::SeqCst) {
                        return None;
                    }
                }
                BackgroundAnswer::Replied(operation) => return Some(*operation),
                BackgroundAnswer::Lost => return None,
            }
        };
        let sync_id = match answer(&reply) {
            Some(Operation::SyncStarted {
                sync_id,
                fresh: true,
            }) => sync_id,
            Some(Operation::SyncStarted { fresh: false, .. }) => {
                return SyncRun::not_started("Another operation is still running on the server.")
            }
            Some(Operation::Error {
                code: ErrorCode::Timeout,
            })
            | None => return self.ended_without_answer(abort, lost),
            Some(_) => {
                return SyncRun::not_started("The sync operation could not be started.");
            }
        };
        loop {
            // Between asks the worker sleeps, and ends at once for a tab that
            // closed or an application that quit.
            {
                let state = self.link.lock();
                let (state, _) = self
                    .link
                    .changed
                    .wait_timeout(state, LINK_ABORT_POLL)
                    .unwrap_or_else(|poison| poison.into_inner());
                if state.closed {
                    return lost();
                }
            }
            if abort.load(Ordering::SeqCst) {
                return SyncRun::not_started("Made quit before it finished.");
            }
            if client.reset_count() != resets {
                return lost();
            }
            let Ok(ask) = client.request_background(Operation::SyncStatus { sync_id }) else {
                return lost();
            };
            match answer(&ask) {
                Some(Operation::SyncProgress {
                    sync_id: seen,
                    state,
                }) if seen == sync_id => match state {
                    SyncState::Running => {}
                    SyncState::Finished { outcome, quiet } => {
                        return SyncRun {
                            outcome: crate::remote_workspace::sound_sync_outcome(outcome),
                            quiet,
                        }
                    }
                    SyncState::Unknown => return lost(),
                },
                _ => return self.ended_without_answer(abort, lost),
            }
        }
    }

    /// What an answer that did not come means: Made quit, or the outcome is
    /// not known.
    fn ended_without_answer(&self, abort: &AtomicBool, lost: impl Fn() -> SyncRun) -> SyncRun {
        if abort.load(Ordering::SeqCst) && !self.link.lock().closed {
            SyncRun::not_started("Made quit before it finished.")
        } else {
            lost()
        }
    }
}

/// The time source of a coordinator.
pub trait Clock: Send + Sync {
    /// The current instant.
    fn now(&self) -> Instant;
}

/// The real clock.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Instant {
        Instant::now()
    }
}

/// The schedule's intervals. [`Default`] is the specified timing; tests that
/// run in real time shorten it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyncTiming {
    /// From the end of the last fetch to the next automatic one.
    pub interval: Duration,
    /// Waits after consecutive automatic failures.
    pub backoff: [Duration; 4],
    /// How long an automatic fetch may run.
    pub bound: Duration,
}

impl Default for SyncTiming {
    fn default() -> Self {
        Self {
            interval: AUTOMATIC_FETCH_INTERVAL,
            backoff: AUTOMATIC_FETCH_BACKOFF,
            bound: AUTOMATIC_FETCH_BOUND,
        }
    }
}

/// What a tab says about its repository, from its latest successful status
/// read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabFacts {
    /// The explorer root is a known git worktree.
    pub known_worktree: bool,
    /// The executor behind the tab supports sync (an SSH companion may not).
    pub supports_sync: bool,
    /// The sync counts of the read; `None` when their read failed.
    pub counts: Option<SyncInfo>,
}

impl TabFacts {
    /// Whether an automatic fetch can run for the tab: a branch, a sync
    /// remote and no foreign upstream, in a known worktree.
    pub fn can_fetch_automatically(&self) -> bool {
        self.known_worktree
            && self.supports_sync
            && self.counts.as_ref().is_some_and(|counts| {
                counts.branch.is_some()
                    && counts.sync_remote.is_some()
                    && counts.foreign_upstream.is_none()
            })
    }
}

impl Default for TabFacts {
    fn default() -> Self {
        Self {
            known_worktree: false,
            supports_sync: true,
            counts: None,
        }
    }
}

/// What the coordinator tells a tab happened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncEvent {
    /// An operation of the tab's repository started (or, for `own`, was
    /// accepted and waits for a fetch to end).
    SyncStarted {
        /// The operation.
        op: SyncOp,
        /// Who asked for it.
        origin: SyncOrigin,
        /// This tab asked for it, or joined it.
        own: bool,
    },
    /// An operation of the tab's repository ended.
    SyncEnded {
        /// The operation.
        op: SyncOp,
        /// Who asked for it.
        origin: SyncOrigin,
        /// How it ended.
        outcome: SyncOutcome,
        /// This tab asked for it, or joined it.
        own: bool,
        /// Nothing visible changed: no re-read is needed.
        quiet: bool,
    },
    /// The automatic fetch question is to be shown in this tab.
    QuestionRaised,
    /// The automatic fetch question is to be removed from this tab.
    QuestionRemoved,
    /// The repository's choice changed, in this or another tab.
    ChoiceChanged(AutoFetch),
}

/// What [`SyncCoordinator::request`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestResult {
    /// The operation started.
    Started,
    /// A fetch joined the one that runs and shows its result.
    Joined,
    /// A pull, push or publish waits for the automatic fetch that runs, then
    /// starts; the tab shows it as running from now on.
    Waiting,
    /// Another git write of the tab or of the repository runs.
    Busy,
    /// The tab has no repository to sync, or its root changed.
    Unavailable,
}

/// The operation a tab shows as running.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningOp {
    /// The operation.
    pub op: SyncOp,
    /// It waits for an automatic fetch to end.
    pub waiting: bool,
}

/// What a tab shows of sync.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncTabState {
    /// The tab has a repository.
    pub known: bool,
    /// The repository's automatic fetch choice.
    pub choice: AutoFetch,
    /// The automatic fetch question is shown in this tab.
    pub question: bool,
    /// Why automatic fetch is stopped.
    pub stopped: Option<StopReason>,
    /// The operation this tab runs (or waits to run), if any.
    pub running: Option<RunningOp>,
    /// An automatic fetch of the repository runs.
    pub automatic_running: bool,
    /// Automatic fetch can run for this tab (the menu item is enabled).
    pub can_automatic: bool,
    /// How long ago the last successful fetch (or pull) of the repository
    /// ended this session; a failed one leaves it as it was.
    pub last_fetched_ago: Option<Duration>,
    /// Git's message of the last automatic failure, until one succeeds.
    pub automatic_failure: Option<String>,
    /// How the last operation of this tab ended, until the next one starts or
    /// the root changes.
    pub last_result: Option<(SyncOp, SyncOutcome)>,
    /// The sync counts of the latest read; `None` hides carets and counts.
    pub counts: Option<SyncInfo>,
    /// The tab's executor can sync. An SSH tab whose server helper predates
    /// sync cannot: its strip shows disabled controls and the reason.
    pub supported: bool,
    /// The operation this tab runs outlasted the bound a request to the
    /// server has: it is neither failed nor unknown, and its result comes
    /// when it ends.
    pub still_running: bool,
    /// Why the choice could not be saved, if it could not.
    pub store_error: Option<String>,
}

// ---- persistence ------------------------------------------------------------

const STORE_FILE: &str = "git-sync.json";
const STORE_MAX_BYTES: usize = 512 * 1024;
const STORE_MAX_ENTRIES: usize = 1000;

#[derive(Serialize, Deserialize)]
struct StoreDocument {
    schema: u32,
    repositories: Vec<StoredChoice>,
}

#[derive(Serialize, Deserialize, Clone)]
struct StoredChoice {
    authority: String,
    directory: String,
    automatic: bool,
}

/// The per-repository automatic fetch choices, in app-owned state beside the
/// preferences. An unreadable store reads as no choices.
#[derive(Debug)]
pub struct SyncStore {
    directory: Option<PathBuf>,
    entries: Vec<StoredChoice>,
    /// Why the stored choices could not be read.
    pub diagnostic: Option<String>,
}

impl std::fmt::Debug for StoredChoice {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("StoredChoice")
            .field("automatic", &self.automatic)
            .finish_non_exhaustive()
    }
}

impl SyncStore {
    /// Choices kept in memory only.
    pub fn in_memory() -> Self {
        Self {
            directory: None,
            entries: Vec::new(),
            diagnostic: None,
        }
    }

    /// The store in the private app-data `directory`, loaded now.
    pub fn in_directory(directory: impl Into<PathBuf>) -> Self {
        let directory = directory.into();
        let (entries, diagnostic) =
            match made_platform::read_private_metadata(&directory, STORE_FILE, STORE_MAX_BYTES) {
                Ok(None) => (Vec::new(), None),
                Ok(Some(bytes)) => match serde_json::from_slice::<StoreDocument>(&bytes) {
                    Ok(document) if document.schema == 1 => (document.repositories, None),
                    _ => (
                        Vec::new(),
                        Some("the stored automatic fetch choices are unreadable".to_owned()),
                    ),
                },
                Err(_) => (
                    Vec::new(),
                    Some("the stored automatic fetch choices cannot be read safely".to_owned()),
                ),
            };
        Self {
            directory: Some(directory),
            entries,
            diagnostic,
        }
    }

    /// The store in the host app-data directory.
    pub fn from_app_paths() -> Option<Self> {
        use made_platform::Platform;
        made_platform::host_platform()
            .app_paths()
            .ok()
            .map(|paths| Self::in_directory(paths.data_dir))
    }

    fn matches(entry: &StoredChoice, key: &RepoKey) -> bool {
        entry.authority == key.authority.stored()
            && Path::new(&entry.directory) == key.common_dir.as_path()
    }

    /// The choice stored for `key`.
    pub fn get(&self, key: &RepoKey) -> AutoFetch {
        match self.entries.iter().find(|entry| Self::matches(entry, key)) {
            None => AutoFetch::Unchosen,
            Some(entry) if entry.automatic => AutoFetch::On,
            Some(_) => AutoFetch::Off,
        }
    }

    /// Remember `choice` for `key`. The choice is kept in memory even when it
    /// cannot be written.
    pub fn set(&mut self, key: &RepoKey, choice: AutoFetch) -> Result<(), String> {
        self.entries.retain(|entry| !Self::matches(entry, key));
        if choice != AutoFetch::Unchosen {
            self.entries.push(StoredChoice {
                authority: key.authority.stored(),
                directory: key.common_dir.to_string_lossy().into_owned(),
                automatic: choice == AutoFetch::On,
            });
        }
        while self.entries.len() > STORE_MAX_ENTRIES {
            self.entries.remove(0);
        }
        let Some(directory) = &self.directory else {
            return Ok(());
        };
        let bytes = serde_json::to_vec_pretty(&StoreDocument {
            schema: 1,
            repositories: self.entries.clone(),
        })
        .map_err(|error| error.to_string())?;
        made_platform::write_private_metadata_atomic(directory, STORE_FILE, &bytes, STORE_MAX_BYTES)
            .map_err(|_| "the automatic fetch choice could not be saved".to_owned())
    }
}

// ---- state ------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Arrival {
    Opened,
    RootChanged,
}

struct Tab {
    executor: Arc<dyn SyncExecutor>,
    place: Option<(RepoKey, PathBuf)>,
    arrival: Arrival,
    awaiting_read: bool,
    visible: bool,
    writing: bool,
    facts: TabFacts,
    run: Option<RunningOp>,
    question: bool,
    result: Option<(SyncOp, SyncOutcome)>,
    events: Vec<SyncEvent>,
    still_running: bool,
}

struct Running {
    job: u64,
    op: SyncOp,
    origin: SyncOrigin,
    owner: Option<TabId>,
    joined: Vec<TabId>,
}

struct Repo {
    choice: AutoFetch,
    running: Option<Running>,
    waiting: Vec<(TabId, SyncOp)>,
    /// When the last fetch ended, however it ended: the schedule counts from it.
    last_fetch_end: Option<Instant>,
    /// When the last fetch ended well: what the tooltip says.
    last_fetch_ok: Option<Instant>,
    failures: u32,
    stopped: Option<StopReason>,
    due: Option<Instant>,
    automatic_failure: Option<String>,
    read_once: bool,
}

struct State {
    tabs: HashMap<TabId, Tab>,
    repos: HashMap<RepoKey, Repo>,
    next_tab: u64,
    next_job: u64,
    focused: bool,
    store: SyncStore,
    store_error: Option<String>,
}

struct Shared {
    state: Mutex<State>,
    clock: Arc<dyn Clock>,
    wake: AppWake,
    timing: SyncTiming,
    abort: AtomicBool,
}

/// The operations, choices and schedule of every tab, shared by cloning.
#[derive(Clone)]
pub struct SyncCoordinator {
    shared: Arc<Shared>,
}

impl std::fmt::Debug for SyncCoordinator {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SyncCoordinator")
            .finish_non_exhaustive()
    }
}

impl SyncCoordinator {
    /// A coordinator on `clock` that wakes the window through `wake`, keeps
    /// choices in `store` and follows `timing`.
    pub fn new(clock: Arc<dyn Clock>, wake: AppWake, store: SyncStore, timing: SyncTiming) -> Self {
        Self {
            shared: Arc::new(Shared {
                state: Mutex::new(State {
                    tabs: HashMap::new(),
                    repos: HashMap::new(),
                    next_tab: 1,
                    next_job: 1,
                    focused: true,
                    store,
                    store_error: None,
                }),
                clock,
                wake,
                timing,
                abort: AtomicBool::new(false),
            }),
        }
    }

    /// A coordinator of one workbench: the real clock and timing, choices in
    /// memory.
    pub fn standalone(wake: AppWake) -> Self {
        Self::new(
            Arc::new(SystemClock),
            wake,
            SyncStore::in_memory(),
            SyncTiming::default(),
        )
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.shared
            .state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    /// Add a tab whose operations `executor` runs.
    pub fn register_tab(&self, executor: Arc<dyn SyncExecutor>) -> TabId {
        let mut state = self.lock();
        let id = TabId(state.next_tab);
        state.next_tab += 1;
        state.tabs.insert(
            id,
            Tab {
                executor,
                place: None,
                arrival: Arrival::Opened,
                awaiting_read: true,
                visible: false,
                writing: false,
                facts: TabFacts::default(),
                run: None,
                question: false,
                result: None,
                events: Vec::new(),
                still_running: false,
            },
        );
        id
    }

    /// Run the tab's operations through `executor` from now on.
    pub fn set_executor(&self, tab: TabId, executor: Arc<dyn SyncExecutor>) {
        if let Some(entry) = self.lock().tabs.get_mut(&tab) {
            entry.executor = executor;
        }
    }

    /// Remove a closed tab. An operation it started goes on; only quitting
    /// stops it.
    pub fn unregister_tab(&self, tab: TabId) {
        let mut state = self.lock();
        for repo in state.repos.values_mut() {
            repo.waiting.retain(|(waiting, _)| *waiting != tab);
        }
        state.tabs.remove(&tab);
    }

    /// The tab's root changed: its question, result and place are gone, a stop
    /// of the repository it left ends, and the next successful status read
    /// counts as the first one.
    pub fn root_changed(&self, tab: TabId) {
        let mut guard = self.lock();
        let state = &mut *guard;
        let Some(entry) = state.tabs.get_mut(&tab) else {
            return;
        };
        let left = entry.place.take().map(|(key, _)| key);
        entry.arrival = Arrival::RootChanged;
        entry.awaiting_read = true;
        entry.result = None;
        entry.facts.counts = None;
        entry.facts.known_worktree = false;
        if std::mem::take(&mut entry.question) {
            entry.events.push(SyncEvent::QuestionRemoved);
        }
        if let Some(key) = left {
            if let Some(repo) = state.repos.get_mut(&key) {
                repo.waiting.retain(|(waiting, _)| *waiting != tab);
                repo.stopped = None;
            }
        }
    }

    /// The repository and root of the tab, once its worktree is known.
    pub fn set_place(&self, tab: TabId, place: Option<(RepoKey, PathBuf)>) {
        let mut guard = self.lock();
        let state = &mut *guard;
        let Some(entry) = state.tabs.get_mut(&tab) else {
            return;
        };
        if entry.place == place {
            return;
        }
        entry.place = place.clone();
        if let Some((key, _)) = place {
            let choice = state.store.get(&key);
            state.repos.entry(key).or_insert_with(|| Repo::new(choice));
        }
    }

    /// A status read of the tab's repository succeeded with `facts`. The first
    /// one after the tab opened or changed root, and the first of the
    /// repository in the session, starts the automatic fetch schedule.
    pub fn status_read(&self, tab: TabId, facts: TabFacts) {
        let now = self.shared.clock.now();
        let mut guard = self.lock();
        let state = &mut *guard;
        let Some(entry) = state.tabs.get_mut(&tab) else {
            return;
        };
        entry.facts = facts;
        let Some((key, _)) = entry.place.clone() else {
            return;
        };
        if !std::mem::take(&mut entry.awaiting_read) {
            return;
        }
        let arrived = std::mem::replace(&mut entry.arrival, Arrival::Opened);
        let choice = state.store.get(&key);
        let repo = state.repos.entry(key).or_insert_with(|| Repo::new(choice));
        let first = !repo.read_once || arrived == Arrival::RootChanged;
        repo.read_once = true;
        if arrived == Arrival::RootChanged {
            repo.stopped = None;
        }
        if first && repo.choice == AutoFetch::On && repo.stopped.is_none() {
            repo.due = Some(now);
        }
    }

    /// Whether the tab is the shown tab of its window.
    pub fn set_visible(&self, tab: TabId, visible: bool) {
        if let Some(entry) = self.lock().tabs.get_mut(&tab) {
            entry.visible = visible;
        }
    }

    /// Whether the window has OS focus.
    pub fn set_window_focus(&self, focused: bool) {
        self.lock().focused = focused;
    }

    /// Whether the operation the tab runs outlasted the bound a request to
    /// the server has. It ends with the operation.
    pub fn set_still_running(&self, tab: TabId, still: bool) {
        if let Some(entry) = self.lock().tabs.get_mut(&tab) {
            entry.still_running = still;
        }
    }

    /// Whether a branch write or discard of the tab runs.
    pub fn set_writing(&self, tab: TabId, writing: bool) {
        if let Some(entry) = self.lock().tabs.get_mut(&tab) {
            entry.writing = writing;
        }
    }

    /// Whether any sync operation of the tab's repository runs: a branch write
    /// or discard of the tab must not start.
    pub fn blocks_writes(&self, tab: TabId) -> bool {
        let state = self.lock();
        repo_of(&state, tab).is_some_and(|repo| repo.running.is_some())
    }

    /// Whether the tab shows its write controls as busy: a manual operation
    /// (or one waiting for an automatic fetch) runs. An automatic fetch alone
    /// changes nothing shown.
    pub fn shows_busy(&self, tab: TabId) -> bool {
        let state = self.lock();
        repo_of(&state, tab).is_some_and(|repo| {
            !repo.waiting.is_empty()
                || repo.running.as_ref().is_some_and(|running| {
                    running.origin == SyncOrigin::Manual || !running.joined.is_empty()
                })
        })
    }

    /// Whether a branch write or discard runs in another tab of the tab's
    /// repository (the same repository of the same authority): a sync
    /// operation of this tab would be refused, so its controls wait.
    pub fn writes_elsewhere(&self, tab: TabId) -> bool {
        let state = self.lock();
        let Some((key, _)) = state.tabs.get(&tab).and_then(|entry| entry.place.as_ref()) else {
            return false;
        };
        state.tabs.iter().any(|(id, other)| {
            *id != tab
                && other.writing
                && other.place.as_ref().is_some_and(|(place, _)| place == key)
        })
    }

    /// Ask for `op` in the tab's repository.
    pub fn request(&self, tab: TabId, op: SyncOp, origin: SyncOrigin) -> RequestResult {
        let mut guard = self.lock();
        self.shared.request_locked(&mut guard, tab, op, origin)
    }

    /// The user's choice for the tab's repository, from the question or the
    /// fetch menu. Every tab of the repository follows.
    pub fn choose(&self, tab: TabId, choice: AutoFetch) {
        let now = self.shared.clock.now();
        let mut guard = self.lock();
        let state = &mut *guard;
        let Some((key, _)) = state.tabs.get(&tab).and_then(|entry| entry.place.clone()) else {
            return;
        };
        if choice == AutoFetch::Unchosen {
            return;
        }
        state.store_error = state.store.set(&key, choice).err();
        for entry in state.tabs.values_mut() {
            if entry.place.as_ref().is_some_and(|(other, _)| *other == key) {
                if std::mem::take(&mut entry.question) {
                    entry.events.push(SyncEvent::QuestionRemoved);
                }
                entry.events.push(SyncEvent::ChoiceChanged(choice));
            }
        }
        let timing = self.shared.timing;
        if let Some(repo) = state.repos.get_mut(&key) {
            repo.choice = choice;
            if choice == AutoFetch::On {
                repo.stopped = None;
                repo.failures = 0;
            } else {
                // Off is off: what stopped it or made it fail no longer
                // says anything about a fetch that is not scheduled.
                repo.stopped = None;
                repo.automatic_failure = None;
            }
            repo.recompute_due(now, &timing);
        }
    }

    /// The fetch menu's item: on turns off, anything else turns on.
    pub fn toggle_automatic(&self, tab: TabId) {
        let choice = self.state(tab).choice;
        self.choose(
            tab,
            if choice == AutoFetch::On {
                AutoFetch::Off
            } else {
                AutoFetch::On
            },
        );
    }

    /// Remove the question of the tab without a choice.
    pub fn dismiss_question(&self, tab: TabId) {
        if let Some(entry) = self.lock().tabs.get_mut(&tab) {
            if std::mem::take(&mut entry.question) {
                entry.events.push(SyncEvent::QuestionRemoved);
            }
        }
    }

    /// Remove the notice of the tab's last result (the error notice's
    /// dismiss control).
    pub fn dismiss_result(&self, tab: TabId) {
        if let Some(entry) = self.lock().tabs.get_mut(&tab) {
            entry.result = None;
        }
    }

    /// Start the automatic fetch of every repository that is due, focused,
    /// shown and free. Returns whether one started.
    pub fn tick(&self) -> bool {
        let now = self.shared.clock.now();
        let mut guard = self.lock();
        let keys: Vec<RepoKey> = guard.repos.keys().cloned().collect();
        let mut started = false;
        for key in keys {
            let Some(tab) = guard.automatic_tab(&key, now) else {
                continue;
            };
            let outcome =
                self.shared
                    .request_locked(&mut guard, tab, SyncOp::Fetch, SyncOrigin::Automatic);
            started |= outcome == RequestResult::Started;
        }
        started
    }

    /// When the next automatic fetch is due, if one is scheduled for a
    /// repository that could run it then; the window registers it as a real
    /// timer. `None` while nothing is scheduled, the window has no focus or
    /// the repository is not shown.
    pub fn next_deadline(&self) -> Option<Instant> {
        let now = self.shared.clock.now();
        let state = self.lock();
        state
            .repos
            .iter()
            .filter(|(key, repo)| {
                repo.runnable()
                    && repo.due.is_some_and(|due| due > now)
                    && state.shown_tab(key).is_some()
            })
            .filter_map(|(_, repo)| repo.due)
            .min()
    }

    /// The events since the last call, oldest first.
    pub fn take_events(&self, tab: TabId) -> Vec<SyncEvent> {
        self.lock()
            .tabs
            .get_mut(&tab)
            .map(|entry| std::mem::take(&mut entry.events))
            .unwrap_or_default()
    }

    /// What the tab shows of sync.
    pub fn state(&self, tab: TabId) -> SyncTabState {
        let now = self.shared.clock.now();
        let state = self.lock();
        let Some(entry) = state.tabs.get(&tab) else {
            return SyncTabState::unknown();
        };
        let repo = repo_of(&state, tab);
        SyncTabState {
            known: repo.is_some(),
            choice: repo.map_or(AutoFetch::Unchosen, |repo| repo.choice),
            question: entry.question,
            stopped: repo.and_then(|repo| repo.stopped),
            running: entry.run.clone(),
            automatic_running: repo.is_some_and(|repo| {
                repo.running
                    .as_ref()
                    .is_some_and(|running| running.origin == SyncOrigin::Automatic)
            }),
            can_automatic: repo.is_some() && entry.facts.can_fetch_automatically(),
            last_fetched_ago: repo
                .and_then(|repo| repo.last_fetch_ok)
                .map(|end| now.saturating_duration_since(end)),
            automatic_failure: repo.and_then(|repo| repo.automatic_failure.clone()),
            last_result: entry.result.clone(),
            counts: entry.facts.counts.clone(),
            supported: entry.facts.supports_sync,
            still_running: entry.run.is_some() && entry.still_running,
            store_error: state.store_error.clone(),
        }
    }

    /// Whether any sync operation of any repository runs.
    pub fn is_running(&self) -> bool {
        self.lock()
            .repos
            .values()
            .any(|repo| repo.running.is_some())
    }

    /// The application is quitting: stop the operations that run.
    pub fn abandon_on_quit(&self) {
        self.shared.abort.store(true, Ordering::SeqCst);
    }
}

fn repo_of(state: &State, tab: TabId) -> Option<&Repo> {
    let (key, _) = state.tabs.get(&tab)?.place.as_ref()?;
    state.repos.get(key)
}

impl Default for SyncTabState {
    fn default() -> Self {
        Self::unknown()
    }
}

impl SyncTabState {
    fn unknown() -> Self {
        Self {
            known: false,
            choice: AutoFetch::Unchosen,
            question: false,
            stopped: None,
            running: None,
            automatic_running: false,
            can_automatic: false,
            last_fetched_ago: None,
            automatic_failure: None,
            last_result: None,
            counts: None,
            supported: true,
            still_running: false,
            store_error: None,
        }
    }
}

impl Repo {
    fn new(choice: AutoFetch) -> Self {
        Self {
            choice,
            running: None,
            waiting: Vec::new(),
            last_fetch_end: None,
            last_fetch_ok: None,
            failures: 0,
            stopped: None,
            due: None,
            automatic_failure: None,
            read_once: false,
        }
    }

    /// Automatic fetch is on and not stopped.
    fn runnable(&self) -> bool {
        self.choice == AutoFetch::On && self.stopped.is_none()
    }

    /// When the next automatic fetch is due: the backoff after failures, else
    /// the interval from the end of the last fetch, else at once.
    fn recompute_due(&mut self, now: Instant, timing: &SyncTiming) {
        self.due = if !self.runnable() {
            None
        } else if self.failures > 0 {
            let step = (self.failures as usize - 1).min(timing.backoff.len() - 1);
            self.last_fetch_end
                .map(|end| end + timing.backoff[step])
                .or(Some(now))
        } else {
            self.last_fetch_end
                .map(|end| end + timing.interval)
                .or(Some(now))
        };
    }
}

impl State {
    /// A tab of `key` that is shown, can fetch automatically, in a focused
    /// window.
    fn shown_tab(&self, key: &RepoKey) -> Option<TabId> {
        if !self.focused {
            return None;
        }
        self.tabs
            .iter()
            .filter(|(_, tab)| {
                tab.visible
                    && tab.facts.can_fetch_automatically()
                    && tab.place.as_ref().is_some_and(|(other, _)| other == key)
            })
            .map(|(id, _)| *id)
            .min_by_key(|id| id.0)
    }

    /// The tab that runs an automatic fetch of `key` now, if one is due.
    fn automatic_tab(&self, key: &RepoKey, now: Instant) -> Option<TabId> {
        let repo = self.repos.get(key)?;
        if !repo.runnable()
            || repo.running.is_some()
            || !repo.waiting.is_empty()
            || !repo.due.is_some_and(|due| due <= now)
            || self
                .tabs
                .values()
                .any(|tab| tab.writing && tab.place.as_ref().is_some_and(|(other, _)| other == key))
        {
            return None;
        }
        self.shown_tab(key)
    }
}

impl Shared {
    fn request_locked(
        self: &Arc<Self>,
        state: &mut State,
        tab: TabId,
        op: SyncOp,
        origin: SyncOrigin,
    ) -> RequestResult {
        let Some(entry) = state.tabs.get(&tab) else {
            return RequestResult::Unavailable;
        };
        let Some((key, _)) = entry.place.clone() else {
            return RequestResult::Unavailable;
        };
        if !entry.facts.supports_sync {
            return RequestResult::Unavailable;
        }
        if entry.run.is_some() || entry.writing {
            return RequestResult::Busy;
        }
        if state.tabs.values().any(|other| {
            other.writing && other.place.as_ref().is_some_and(|(place, _)| *place == key)
        }) {
            return RequestResult::Busy;
        }
        let Some(repo) = state.repos.get_mut(&key) else {
            return RequestResult::Unavailable;
        };
        let manual = origin == SyncOrigin::Manual;
        if let Some(running) = repo.running.as_mut() {
            let fetching = running.op == SyncOp::Fetch;
            if manual && op == SyncOp::Fetch && fetching {
                running.joined.push(tab);
                let announced = (running.op.clone(), running.origin);
                self.begin_for_tab(state, tab, op, announced);
                return RequestResult::Joined;
            }
            if manual && fetching && running.origin == SyncOrigin::Automatic && op != SyncOp::Fetch
            {
                repo.waiting.push((tab, op.clone()));
                let announced = (op.clone(), SyncOrigin::Manual);
                self.begin_for_tab(state, tab, op, announced);
                if let Some(entry) = state.tabs.get_mut(&tab) {
                    if let Some(run) = entry.run.as_mut() {
                        run.waiting = true;
                    }
                }
                return RequestResult::Waiting;
            }
            return RequestResult::Busy;
        }
        self.start_locked(state, &key, Some(tab), op, origin, true);
        RequestResult::Started
    }

    /// The tab shows `op` as running from now: it joined a fetch or waits.
    fn begin_for_tab(
        &self,
        state: &mut State,
        tab: TabId,
        op: SyncOp,
        announced: (SyncOp, SyncOrigin),
    ) {
        if let Some(entry) = state.tabs.get_mut(&tab) {
            entry.run = Some(RunningOp { op, waiting: false });
            entry.result = None;
            if std::mem::take(&mut entry.question) {
                entry.events.push(SyncEvent::QuestionRemoved);
            }
            entry.events.push(SyncEvent::SyncStarted {
                op: announced.0,
                origin: announced.1,
                own: true,
            });
        }
    }

    fn start_locked(
        self: &Arc<Self>,
        state: &mut State,
        key: &RepoKey,
        owner: Option<TabId>,
        op: SyncOp,
        origin: SyncOrigin,
        announce: bool,
    ) {
        let job = state.next_job;
        state.next_job += 1;
        let (executor, root) = match owner.and_then(|tab| state.tabs.get(&tab)) {
            Some(entry) => (
                Arc::clone(&entry.executor),
                entry.place.as_ref().map(|(_, root)| root.clone()),
            ),
            None => return,
        };
        let Some(root) = root else { return };
        if let Some(repo) = state.repos.get_mut(key) {
            repo.running = Some(Running {
                job,
                op: op.clone(),
                origin,
                owner,
                joined: Vec::new(),
            });
        }
        if let Some(tab) = owner.filter(|_| origin == SyncOrigin::Manual) {
            if let Some(entry) = state.tabs.get_mut(&tab) {
                entry.run = Some(RunningOp {
                    op: op.clone(),
                    waiting: false,
                });
                entry.result = None;
                if std::mem::take(&mut entry.question) {
                    entry.events.push(SyncEvent::QuestionRemoved);
                }
            }
        }
        if announce {
            for (id, entry) in &mut state.tabs {
                if entry.place.as_ref().is_some_and(|(other, _)| other == key) {
                    entry.events.push(SyncEvent::SyncStarted {
                        op: op.clone(),
                        origin,
                        own: origin == SyncOrigin::Manual && owner == Some(*id),
                    });
                }
            }
        }
        let shared = Arc::clone(self);
        let key = key.clone();
        let kill_after = (origin == SyncOrigin::Automatic).then_some(self.timing.bound);
        let job_spec = SyncJob {
            root,
            op,
            kill_after,
        };
        let spawned = std::thread::Builder::new()
            .name("made-git-sync".to_owned())
            .spawn({
                let shared = Arc::clone(&shared);
                let key = key.clone();
                move || {
                    let run =
                        catch_unwind(AssertUnwindSafe(|| executor.run(&job_spec, &shared.abort)))
                            .unwrap_or_else(|_| SyncRun {
                                outcome: SyncOutcome::Failed {
                                    kind: SyncFailureKind::Other,
                                    message: "the sync worker stopped unexpectedly".to_owned(),
                                },
                                quiet: false,
                            });
                    shared.finish(&key, job, run);
                }
            });
        if spawned.is_err() {
            let run = SyncRun {
                outcome: SyncOutcome::Failed {
                    kind: SyncFailureKind::Other,
                    message: "the sync worker could not start".to_owned(),
                },
                quiet: false,
            };
            let now = self.clock.now();
            let _ = self.end_locked(state, &key, job, run, now);
        }
    }

    /// Called by the worker thread once the executor returned.
    fn finish(self: &Arc<Self>, key: &RepoKey, job: u64, run: SyncRun) {
        let now = self.clock.now();
        let (wake, next) = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            let wake = self.end_locked(&mut state, key, job, run, now);
            let next = state.repos.get(key).and_then(|repo| repo.due);
            (wake, next)
        };
        if wake {
            self.wake.wake();
        } else if let Some(due) = next {
            // Nothing to show, but the next deadline must be registered.
            self.wake.wake_after(due.saturating_duration_since(now));
        }
    }

    /// Apply the end of `job`; whether the window must run a frame for it.
    fn end_locked(
        self: &Arc<Self>,
        state: &mut State,
        key: &RepoKey,
        job: u64,
        run: SyncRun,
        now: Instant,
    ) -> bool {
        let Some(repo) = state.repos.get_mut(key) else {
            return false;
        };
        if repo
            .running
            .as_ref()
            .is_none_or(|running| running.job != job)
        {
            return false;
        }
        let running = repo.running.take().expect("checked above");
        let cancelled = run.is_cancelled();
        let SyncRun { outcome, quiet } = run;
        let success = outcome == SyncOutcome::Done;
        let fetched = matches!(running.op, SyncOp::Fetch | SyncOp::Pull)
            && !matches!(outcome, SyncOutcome::Refused(_))
            && !cancelled;
        if fetched {
            repo.last_fetch_end = Some(now);
            // A pull that was refused as diverged, or by local changes, did
            // fetch: that part is done and stays done.
            let fetch_done = success
                || (running.op == SyncOp::Pull
                    && matches!(
                        outcome,
                        SyncOutcome::Failed {
                            kind: SyncFailureKind::Diverged | SyncFailureKind::LocalChanges,
                            ..
                        }
                    ));
            if fetch_done {
                repo.last_fetch_ok = Some(now);
            }
        }
        match running.origin {
            SyncOrigin::Automatic if cancelled => {}
            SyncOrigin::Automatic => {
                if success {
                    repo.failures = 0;
                    repo.automatic_failure = None;
                } else {
                    repo.failures = repo.failures.saturating_add(1);
                    repo.automatic_failure = Some(match &outcome {
                        SyncOutcome::Failed { message, .. } => message.clone(),
                        _ => "refused".to_owned(),
                    });
                    repo.stopped = match &outcome {
                        SyncOutcome::Refused(_) => Some(StopReason::Refused),
                        SyncOutcome::Failed {
                            kind: SyncFailureKind::Credential,
                            ..
                        } => Some(StopReason::Credentials),
                        _ => repo.stopped,
                    };
                }
            }
            SyncOrigin::Manual => {
                if success {
                    repo.failures = 0;
                    repo.stopped = None;
                    repo.automatic_failure = None;
                }
            }
        }
        let joined_manual = !running.joined.is_empty() || running.origin == SyncOrigin::Manual;
        repo.recompute_due(now, &self.timing);
        let raise = joined_manual && success && repo.choice == AutoFetch::Unchosen;
        // The tabs that asked for it: the owner of a manual operation and
        // whoever joined it. The tab an automatic fetch ran for asked for
        // nothing.
        let mut participants = running.joined.clone();
        if running.origin == SyncOrigin::Manual {
            participants.extend(running.owner);
        }
        let mut woke = !quiet;
        for (id, entry) in &mut state.tabs {
            let here = entry.place.as_ref().is_some_and(|(other, _)| other == key);
            if cancelled || !here {
                // A cancelled run says nothing: no result, no message.
                if participants.contains(id) {
                    entry.run = None;
                    entry.still_running = false;
                }
                continue;
            }
            let own = participants.contains(id);
            if own {
                entry.run = None;
                entry.still_running = false;
                entry.result = Some((running.op.clone(), outcome.clone()));
                woke = true;
            }
            entry.events.push(SyncEvent::SyncEnded {
                op: running.op.clone(),
                origin: running.origin,
                outcome: outcome.clone(),
                own,
                quiet: quiet && !own,
            });
            if own && raise && !entry.question {
                entry.question = true;
                entry.events.push(SyncEvent::QuestionRaised);
            }
        }
        // The first tab that waited for the fetch starts its operation.
        while let Some((tab, op)) = state
            .repos
            .get_mut(key)
            .and_then(|repo| (!repo.waiting.is_empty()).then(|| repo.waiting.remove(0)))
        {
            if !state.tabs.contains_key(&tab) {
                continue;
            }
            self.start_locked(state, key, Some(tab), op, SyncOrigin::Manual, false);
            if let Some(run) = state
                .tabs
                .get_mut(&tab)
                .and_then(|entry| entry.run.as_mut())
            {
                run.waiting = false;
            }
            woke = true;
            break;
        }
        woke
    }
}

/// A tab's handle on a coordinator: the coordinator and the tab's id, which
/// the tab leaves when dropped.
pub struct TabSync {
    coordinator: SyncCoordinator,
    tab: TabId,
    executor: Arc<dyn SyncExecutor>,
}

impl std::fmt::Debug for TabSync {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("TabSync")
            .field("tab", &self.tab)
            .finish()
    }
}

impl TabSync {
    /// Join `coordinator`, running operations through `executor`.
    pub fn join(coordinator: &SyncCoordinator, executor: Arc<dyn SyncExecutor>) -> Self {
        Self {
            coordinator: coordinator.clone(),
            tab: coordinator.register_tab(Arc::clone(&executor)),
            executor,
        }
    }

    /// A tab of a coordinator of its own, for a workbench built alone.
    pub fn standalone(wake: AppWake) -> Self {
        Self::join(
            &SyncCoordinator::standalone(wake),
            Arc::new(LocalSyncExecutor::from_env()),
        )
    }

    /// Run this tab's operations through `executor`.
    pub fn set_executor(&mut self, executor: Arc<dyn SyncExecutor>) {
        self.coordinator
            .set_executor(self.tab, Arc::clone(&executor));
        self.executor = executor;
    }

    /// Move to `coordinator`, keeping the executor.
    pub fn move_to(&mut self, coordinator: &SyncCoordinator) {
        self.coordinator.unregister_tab(self.tab);
        self.tab = coordinator.register_tab(Arc::clone(&self.executor));
        self.coordinator = coordinator.clone();
    }

    /// The coordinator the tab belongs to.
    pub fn coordinator(&self) -> &SyncCoordinator {
        &self.coordinator
    }

    /// The tab's id in its coordinator.
    pub fn id(&self) -> TabId {
        self.tab
    }

    /// See [`SyncCoordinator::request`].
    pub fn request(&self, op: SyncOp, origin: SyncOrigin) -> RequestResult {
        self.coordinator.request(self.tab, op, origin)
    }

    /// See [`SyncCoordinator::choose`].
    pub fn choose(&self, choice: AutoFetch) {
        self.coordinator.choose(self.tab, choice);
    }

    /// See [`SyncCoordinator::toggle_automatic`].
    pub fn toggle_automatic(&self) {
        self.coordinator.toggle_automatic(self.tab);
    }

    /// See [`SyncCoordinator::dismiss_question`].
    pub fn dismiss_question(&self) {
        self.coordinator.dismiss_question(self.tab);
    }

    /// See [`SyncCoordinator::dismiss_result`].
    pub fn dismiss_result(&self) {
        self.coordinator.dismiss_result(self.tab);
    }

    /// See [`SyncCoordinator::state`].
    pub fn state(&self) -> SyncTabState {
        self.coordinator.state(self.tab)
    }

    /// See [`SyncCoordinator::take_events`].
    pub fn take_events(&self) -> Vec<SyncEvent> {
        self.coordinator.take_events(self.tab)
    }

    /// See [`SyncCoordinator::set_still_running`].
    pub fn set_still_running(&self, still: bool) {
        self.coordinator.set_still_running(self.tab, still);
    }

    /// See [`SyncCoordinator::blocks_writes`].
    pub fn blocks_writes(&self) -> bool {
        self.coordinator.blocks_writes(self.tab)
    }

    /// See [`SyncCoordinator::shows_busy`].
    pub fn shows_busy(&self) -> bool {
        self.coordinator.shows_busy(self.tab)
    }

    /// See [`SyncCoordinator::writes_elsewhere`].
    pub fn writes_elsewhere(&self) -> bool {
        self.coordinator.writes_elsewhere(self.tab)
    }

    /// Whether the strip's controls wait for something another tab of the
    /// repository does: a sync operation or a branch write or discard.
    pub fn strip_busy(&self) -> bool {
        self.shows_busy() || self.writes_elsewhere()
    }
}

impl Drop for TabSync {
    fn drop(&mut self) {
        self.coordinator.unregister_tab(self.tab);
    }
}
