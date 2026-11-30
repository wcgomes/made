//! Native workbench runtime: launch composition, bridge events, session follow,
//! explorer, worktree metadata, diagnostics, and metrics.
//!
//! This is the composition root. It owns the privileged runtime side of the
//! workspace. Runtime queues are bounded and nonblocking. Construction still
//! performs synchronous config/PTY setup (including shell policy preflight);
//! callers must not mistake that remaining launch cost for background work.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use eframe::egui;
use made_bridge::security::Token;
use made_bridge::server::{BridgeEvent, BridgeHandle};
use made_bridge::state::SessionSnapshot;
use made_explorer::highlight::Highlighter;
use made_explorer::root_switch::RootGeneration;
use made_platform::{
    host_platform, AppPaths, LogIssue, LogIssueSeverity, Platform, PlatformFamily, PtySize,
};

use crate::app::WorkspaceId;
use crate::branch_switcher::BranchRequest;
use crate::diagnostics::{
    Diagnostics, DiagnosticsSnapshot, LogEntry, LogLevel, WorkspaceDiagnostics, DEFAULT_LOG_FILE,
    MAX_LOG_FILE_BYTES,
};
use crate::discard_support::SupportOps;
use crate::explorer_file_ops::Recoverability;
use crate::explorer_view::{
    ExplorerGitChrome, ExplorerPane, GitHeader, PreviewDocument, PreviewUiAction,
};
use crate::git_discard_view::{Effect, Step, Ticket, BUSY_MESSAGE};
use crate::integration_status::{IntegrationState, IntegrationStatus};
use crate::integrations::{
    apply_contributions, session_bridge, session_token, AppState, DiagnosticsDecl, EnvContribution,
    FollowKind, FollowPort, FollowStep, IntegrationList, LaunchCtx, Presentation, PresentationCtx,
    RowReport, Slots, StartCtx, TabInit, TabIo, TabState, WorkspaceNotices, WorkspaceTabs, PRODUCT,
};
use crate::metrics::Metrics;
use crate::sanitize::{sanitize_copy_text, sanitize_display};
use crate::session_focus::{FocusErrorKind, FocusOutcome, FocusUpdate, SessionFocusController};
use crate::session_follow::{SessionFollowCoordinator, SessionFollowUpdate};
use crate::session_map::{SessionActivity, SessionMap};
use crate::terminal_view::{TerminalPane, DEFAULT_COLS, DEFAULT_ROWS};
use crate::theme::EXPLORER_DEFAULT_WIDTH_WIDE;
use crate::tui::TerminalTarget;
use crate::workspace::{fallback_terminal_cwd, LaunchPlan, WorkspaceError};
use crate::worktree::{
    BranchOps, DiscardKind, DiscardOps, DiscardQuestion, DiscardReply, GitDiffReads, GitGate,
    GitRunner, GitStatusRead, GitStatusSnapshot, MetadataStatus, WorktreeMetadata,
    DISCARD_PENDING_AFTER,
};
use crate::{APP_NAME, APP_VERSION};

/// Default application title.
const BASE_TITLE: &str = APP_NAME;

/// How many bridge events are handled in one frame.
const MAX_BRIDGE_EVENTS_PER_FRAME: usize = 128;

/// How long a transient terminal notice stays in the status area.
const NOTICE_TTL: Duration = Duration::from_secs(8);

/// Default low-frequency revalidation cadence for the shell-owned root.
///
/// The check runs on a private worker thread, never on the UI thread. It is
/// deliberately much slower than terminal pumping: a deleted/renamed directory
/// does not need 60 Hz polling to be reported honestly.
const SHELL_ROOT_REVALIDATION_INTERVAL: Duration = Duration::from_secs(1);

/// Coalesce explorer watcher bursts before reading git status again.
const GIT_STATUS_DEBOUNCE: Duration = Duration::from_millis(200);
/// Longest a remote TUI's clean exit waits for its last directory report to
/// settle the explorer root before the shell is requested in the root as it is.
const REMOTE_SHELL_SETTLE: Duration = Duration::from_secs(2);
/// Longest the companion has to answer a request to start the remote shell
/// before the exit banner shows.
const REMOTE_SHELL_START_TIMEOUT: Duration = Duration::from_secs(10);

static NEXT_PANE: AtomicU64 = AtomicU64::new(1);

/// Which transition created an explorer root.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RootSwitchOrigin {
    /// A validated shell cwd report changed the root.
    ShellCwd,
    /// Session-follow state created or restored the root.
    Session,
}

/// A shell-owned root observed unavailable by the background revalidator.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ShellRootUnavailable {
    path: PathBuf,
    detail: String,
}

/// One availability transition for the shell-owned root.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ShellRootTransition {
    /// Availability did not change.
    Unchanged,
    /// The root became unavailable for the first time in this episode.
    BecameUnavailable(String),
    /// A previously unavailable root is usable again.
    Recovered,
}

/// Apply an availability observation, deduplicating repeated failures at the
/// same path. This is the state machine behind "mark once and recover once";
/// callers log only the two transition variants.
fn apply_shell_root_availability(
    state: &mut Option<ShellRootUnavailable>,
    path: &Path,
    result: &Result<(), String>,
) -> ShellRootTransition {
    match result {
        Err(detail) => {
            if state
                .as_ref()
                .is_some_and(|unavailable| unavailable.path == path)
            {
                ShellRootTransition::Unchanged
            } else {
                *state = Some(ShellRootUnavailable {
                    path: path.to_path_buf(),
                    detail: detail.clone(),
                });
                ShellRootTransition::BecameUnavailable(detail.clone())
            }
        }
        Ok(()) => {
            if state.take().is_some() {
                ShellRootTransition::Recovered
            } else {
                ShellRootTransition::Unchanged
            }
        }
    }
}

/// Per-frame instrumentation state. Every field is a scalar, an `Option`, or
/// one bounded callback slot; no per-frame collection is retained here.
#[derive(Debug)]
struct RuntimeInstrumentation {
    activation_started: Option<Instant>,
    layout_change_started: Option<Instant>,
    preview_entered_at: Option<Instant>,
    preview_open_latency: Option<Duration>,
    preview_return_started: Option<Instant>,
    cwd_root_started_at: Option<Instant>,
    root_switch_origin: Option<RootSwitchOrigin>,
    last_grid_paints: u64,
    /// End-of-pass timestamp written by egui after this workspace's UI has
    /// submitted all shapes. Metrics are finalized from this timestamp, not
    /// from `Workbench::ui` entry.
    paint_submitted_at: Arc<Mutex<Option<Instant>>>,
    /// One callback per workspace, registered on first paint.
    paint_callback_registered: bool,
    /// A visible pass is waiting for its end-of-pass timestamp.
    paint_pending: bool,
    /// Whether the explorer panel was expected to paint in the pending pass.
    paint_explorer_visible: bool,
}

impl RuntimeInstrumentation {
    fn new() -> Self {
        Self {
            activation_started: None,
            layout_change_started: None,
            preview_entered_at: None,
            preview_open_latency: None,
            preview_return_started: None,
            cwd_root_started_at: None,
            root_switch_origin: None,
            last_grid_paints: 0,
            paint_submitted_at: Arc::new(Mutex::new(None)),
            paint_callback_registered: false,
            paint_pending: false,
            paint_explorer_visible: false,
        }
    }
}

/// Exactly one left surface receives painting and input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeftSurface {
    Terminal,
    Preview,
}

/// Worktree metadata state for the header and diagnostics.
#[derive(Debug, Clone, Default)]
pub struct WorktreeState {
    /// Latest metadata for the active root.
    pub metadata: Option<WorktreeMetadata>,
    /// Root generation the metadata belongs to.
    pub generation: RootGeneration,
    /// A metadata read is in flight.
    pub loading: bool,
}

#[derive(Debug)]
enum RemotePhase {
    Connecting,
    NeedsConsent,
    NeedsHostApproval,
    /// Same-version companion bytes differ. Waiting for this attempt's separate
    /// update approval; nothing has been written or deleted.
    NeedsUpdate,
    Staging,
    AwaitingAttach,
    Ready,
    Failed,
}

/// The PTY size an attach asks for. A reattach keeps the size the previous
/// pane had: the child's program still believes in that size, and asking for
/// the default would resize it to 120x36 and back, which makes an inline TUI
/// repaint at the wrong width over a screen laid out for the real one.
fn remote_open_size(
    open: crate::remote_session::SessionOpen,
    previous: Option<&TerminalPane>,
) -> (u16, u16) {
    match (open, previous) {
        (crate::remote_session::SessionOpen::Reattach, Some(pane)) => {
            let size = pane.size();
            (
                size.rows.clamp(1, u16::MAX as usize) as u16,
                size.cols.clamp(2, u16::MAX as usize) as u16,
            )
        }
        _ => (DEFAULT_ROWS as u16, DEFAULT_COLS as u16),
    }
}

#[derive(Clone, Copy)]
enum OpenRetry {
    Probe,
    Stage,
    Companion,
    /// The approved same-version update stage failed; Retry stays on the
    /// update card instead of becoming a generic open failure.
    Update,
}

struct PendingUpload {
    upload_id: u64,
    bytes: Vec<u8>,
    offset: u64,
    begin_id: Option<u64>,
    begin_acked: bool,
    inflight_chunk: Option<u64>,
    commit_id: Option<u64>,
}

struct RemoteTab {
    snapshot: crate::ssh_servers::ServerSnapshot,
    workspace: crate::remote_workspace::RemoteWorkspace,
    phase: RemotePhase,
    detail: String,
    prompt: Option<made_platform::ssh_askpass::PromptRequest>,
    prompt_draft: String,
    /// Password handling of the running probe, stage or companion attempt.
    secret: crate::credential_cache::AttemptSecret,
    // BEGIN remote-path (AIA-02)
    opencode: bool,
    /// Whether the remote launch target is Grok: the first frame opens
    /// `grok dashboard` through LaunchTarget::Grok.
    grok: bool,
    /// Whether the remote launch target is Claude Code: the first frame opens
    /// the companion's direct `LaunchTarget::Claude`.
    claude: bool,
    // END remote-path
    /// Sanitized target triple for the update card. The version is the shipped
    /// app version; no path or hash is stored here.
    update_target: Option<String>,
    /// This attempt's explicit `Update companion` approval. Never persisted.
    update_approved: bool,
    /// The approved update attempt itself failed; Retry stays actionable.
    update_failed: bool,
    // BEGIN remote-path (AIA-02)
    /// What the tab's own launch probe detected. Absence is undetected; the
    /// host PATH is never consulted for a remote tab.
    grok_detected: bool,
    /// What the tab's own launch probe detected for OpenCode.
    opencode_detected: bool,
    /// The companion's `Capabilities.opencode` for the current attach.
    companion_opencode: Option<bool>,
    /// Pending `Capabilities` request sent after the current attach.
    capabilities_request: Option<u64>,
    /// Whether the current attach's supervisor decodes the Claude Code
    /// operations, from its `Capabilities.helper_version`; `None` until the
    /// reply. An older supervisor is never sent them.
    claude_supported: Option<bool>,
    /// Whether the current attach's supervisor decodes `StartShell`, from its
    /// `Capabilities.start_shell`; `None` until the reply. A supervisor that
    /// predates the request treats it as a fatal decode error, so it is never
    /// sent it.
    start_shell: Option<bool>,
    /// Pending `ClaudeState` request of the current attach.
    claude_state_request: Option<u64>,
    // END remote-path
    probe: Option<crate::ssh_servers::ProbeAttempt>,
    stage: Option<crate::ssh_servers::StageAttempt>,
    client_rx: Option<
        Receiver<Result<crate::ssh_servers::CompanionSession, crate::ssh_servers::AttemptError>>,
    >,
    failures: crate::ssh_servers::SshFailureSlot,
    host_fingerprint: Option<String>,
    approved_fingerprint: Option<String>,
    host_retry: Option<OpenRetry>,
    snapshot_gate: crate::remote_session::SnapshotGate,
    companion_spawn_requested: bool,
    client: Option<made_remote::client::RemoteClient>,
    /// Whether this tab is on screen, read by the client's wake callback on
    /// the transport thread. A hidden tab's output must not repaint the window.
    wake_visible: Arc<std::sync::atomic::AtomicBool>,
    /// Shell cwd report that arrived before the attach reply was processed.
    /// The frame's own identity is kept so applying it re-checks authority,
    /// tab and epoch against the workspace.
    deferred_shell_cwd: Option<(
        made_remote::protocol::Identity,
        made_remote::protocol::RemotePath,
    )>,
    cancel: Arc<std::sync::atomic::AtomicBool>,
    /// Client request id -> workspace request id. RemoteClient assigns its own ids.
    id_map: std::collections::HashMap<u64, u64>,
    /// What the server answered for the open file, the file operations, the
    /// diff and the branches, until the tab applies it.
    file_results: Vec<crate::remote_workspace::RemoteResult>,
    /// Answers were dropped because `file_results` was full.
    file_results_overflowed: bool,
    /// Branch lists the server answered, until the branch list takes them.
    branch_results: Vec<made_remote::git_branch::BranchListRead>,
    cleanup_unconfirmed: bool,
    /// Set when the user approves provisioning for this launch.
    consent_granted: bool,
    consent_persist: bool,
    /// The private companion was staged/verified successfully in this launch.
    /// Only then can the automatic Grok plugin installer find its helper.
    companion_provisioned: bool,
    session_open: crate::remote_session::SessionOpen,
    /// Epoch stamped on the next client. The workspace epoch stays put until Attached.
    client_epoch: u64,
    attach_request: Option<u64>,
    attached_once: bool,
    holding_input: bool,
    remote_target: Option<String>,
    upload: Option<PendingUpload>,
    next_upload: u64,
    /// Where the clean exit of this tab's TUI stands on the way to the remote
    /// shell that takes its place.
    shell_start: ShellStart,
}

/// The clean exit of a remote TUI launched from the launch bar is answered by
/// the remote interactive shell in the same pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShellStart {
    /// The TUI runs, or its exit has not been looked at yet.
    Idle,
    /// The companion's capabilities are not known yet; the start waits for
    /// them, a moment at most.
    Waiting(Instant),
    /// The TUI exited and its follow is released; the explorer root settles.
    Settling(Instant),
    /// The start request is out under this id since this moment.
    Requested(u64, Instant),
    /// The shell cannot be started: the exit banner shows.
    Failed,
}

/// Whether the tab's SSH attachment is connected and current: the session
/// can take a request and the terminal is attached to it.
fn remote_session_attached(remote: &RemoteTab) -> bool {
    matches!(remote.phase, RemotePhase::Ready)
        && remote.workspace.connection() == crate::remote_workspace::ConnectionState::Connected
        && remote.attach_request.is_none()
        && !remote.holding_input
        && remote.client.is_some()
}

/// A client reset (a root transition) drops the pending `StartShell` and its
/// answer with it: ask again, once the transition is done and the tab knows
/// its new root. A shell the companion had already started answers
/// `InvalidRequest`, which the tab takes as that shell.
fn rearm_shell_start(remote: &mut RemoteTab, client: &made_remote::client::RemoteClient) {
    if let ShellStart::Requested(_, since) = remote.shell_start {
        let request = client.request(
            made_remote::protocol::Operation::StartShell {
                directory: remote.workspace.root().clone(),
                fallback: remote.workspace.launch_directory().clone(),
            },
            None,
        );
        if let Ok(id) = request {
            remote.shell_start = ShellStart::Requested(id, since);
        }
    }
}

// BEGIN remote-path (AIA-02)
/// Whether a supervisor whose `Capabilities.helper_version` is `helper`
/// decodes the Claude Code operations. An older supervisor treats an unknown
/// operation as a fatal decode error, so only a supervisor of this release or
/// a newer one is sent them; an unparsable version is older. Pre-release and
/// build suffixes are ignored, so `0.2.0-beta.1` counts as `0.2.0`. The same
/// gate decides whether `StartShell` is sent (see `poll_follow_up_shell`):
/// every operation added since is covered by the release that adds it, which
/// raises the app version above every supervisor that cannot decode it.
///
/// A development build carries the placeholder `0.0.0-dev`, which orders below
/// every release and says nothing about which operations it decodes, so it
/// only trusts a supervisor whose version is exactly its own.
fn claude_ops_supported(helper: &str) -> bool {
    claude_ops_supported_by(APP_VERSION, helper)
}

/// [`claude_ops_supported`] for an explicit own version.
fn claude_ops_supported_by(own: &str, helper: &str) -> bool {
    fn parse(version: &str) -> Option<(u64, u64, u64)> {
        let core = version.split(['-', '+']).next()?;
        let mut parts = core.split('.').map(|part| part.parse::<u64>().ok());
        let version = (parts.next()??, parts.next()??, parts.next()??);
        parts.next().is_none().then_some(version)
    }
    let own_core = own.split('+').next().unwrap_or(own);
    if own_core.contains('-') {
        return helper == own;
    }
    matches!((parse(helper), parse(own)), (Some(helper), Some(own)) if helper >= own)
}

/// Ask the current attach's supervisor for its Claude Code state, but only
/// when its `helper_version` says it decodes the operation.
fn arm_claude_state(
    remote: &mut RemoteTab,
    client: &made_remote::client::RemoteClient,
    helper: &str,
) {
    let supported = claude_ops_supported(helper);
    remote.claude_supported = Some(supported);
    remote.claude_state_request = supported
        .then(|| {
            client
                .request(made_remote::protocol::Operation::ClaudeState, None)
                .ok()
        })
        .flatten();
}

/// A client reset drops the pending `ClaudeState`, whose reply the server
/// defers until its resnapshot completes; ask again so the attachment still
/// receives its fresh snapshot.
fn rearm_claude_state(remote: &mut RemoteTab, client: &made_remote::client::RemoteClient) {
    if remote.claude_state_request.is_some() {
        remote.claude_state_request = client
            .request(made_remote::protocol::Operation::ClaudeState, None)
            .ok();
    }
}

/// Whether a relayed Claude Code snapshot or event holds a live owned session.
fn claude_snapshot_is_live(operation: &made_remote::protocol::Operation) -> bool {
    use made_remote::protocol::Operation;
    matches!(
        operation,
        Operation::ClaudeSnapshot { snapshot } | Operation::ClaudeEvent { snapshot }
            if !snapshot.sessions.is_empty()
    )
}

/// Whether a relayed Claude Code event shows a hook-derived status change: a
/// session that is new, or whose activity differs from the last accepted
/// snapshot. A directory, title or recency change alone is not one, and a
/// nested session never counts.
fn claude_status_changed(
    previous: Option<&made_remote::protocol::ClaudeSessionSnapshot>,
    operation: &made_remote::protocol::Operation,
) -> bool {
    let made_remote::protocol::Operation::ClaudeEvent { snapshot } = operation else {
        return false;
    };
    // A nested `claude -p` child is not the tab's interaction.
    snapshot
        .sessions
        .iter()
        .filter(|session| !session.nested)
        .any(|session| {
            !previous.is_some_and(|previous| {
                previous.sessions.iter().any(|old| {
                    old.session_id == session.session_id && old.activity == session.activity
                })
            })
        })
}

/// The attach-time Claude Code snapshot arrived: a live session in it predates
/// the attach and emits no status until its next state change.
fn note_attach_snapshot(list: IntegrationList, slots: &mut Slots<Box<dyn TabState>>, live: bool) {
    if let Some(state) = crate::integrations::claude_code::tab_state_mut(list, slots) {
        state.note_remote_attach_snapshot(live);
    }
}

/// A hook-derived Claude Code status change arrived.
fn note_hook_event(list: IntegrationList, slots: &mut Slots<Box<dyn TabState>>) {
    if let Some(state) = crate::integrations::claude_code::tab_state_mut(list, slots) {
        state.note_remote_hook_event(Instant::now());
    }
}
// END remote-path

impl RemoteTab {
    fn connecting(
        snapshot: crate::ssh_servers::ServerSnapshot,
        directory: made_remote::protocol::RemotePath,
    ) -> Result<Self, String> {
        let identity = made_remote::protocol::Identity {
            authority: snapshot.server().id(),
            tab: made_remote::protocol::TabCapability::random()
                .map_err(|_| "could not allocate a remote tab capability".to_owned())?,
            epoch: 1,
            generation: 1,
        };
        let workspace = crate::remote_workspace::RemoteWorkspace::new(identity, directory)
            .map_err(|_| "remote workspace identity was rejected".to_owned())?;
        let mut workspace = workspace;
        workspace.disconnect();
        let secret =
            crate::credential_cache::AttemptSecret::new(crate::credential_cache::CacheKey::new(
                snapshot.server().id(),
                snapshot.server().metadata(),
            ));
        Ok(Self {
            snapshot,
            workspace,
            phase: RemotePhase::Connecting,
            detail: "Connecting. No local shell was started.".to_owned(),
            prompt: None,
            prompt_draft: String::new(),
            secret,
            // BEGIN remote-path (AIA-02)
            opencode: false,
            grok: false,
            claude: false,
            // END remote-path
            update_target: None,
            update_approved: false,
            update_failed: false,
            // BEGIN remote-path (AIA-02)
            grok_detected: false,
            opencode_detected: false,
            companion_opencode: None,
            capabilities_request: None,
            claude_supported: None,
            start_shell: None,
            claude_state_request: None,
            // END remote-path
            probe: None,
            stage: None,
            client_rx: None,
            failures: crate::ssh_servers::SshFailureSlot::default(),
            host_fingerprint: None,
            approved_fingerprint: None,
            host_retry: None,
            snapshot_gate: crate::remote_session::SnapshotGate::default(),
            companion_spawn_requested: false,
            client: None,
            wake_visible: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            deferred_shell_cwd: None,
            cancel: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            id_map: std::collections::HashMap::new(),
            file_results: Vec::new(),
            file_results_overflowed: false,
            branch_results: Vec::new(),
            cleanup_unconfirmed: false,
            consent_granted: false,
            consent_persist: false,
            companion_provisioned: false,
            session_open: crate::remote_session::SessionOpen::New,
            client_epoch: 1,
            attach_request: None,
            attached_once: false,
            holding_input: false,
            remote_target: None,
            upload: None,
            next_upload: 1,
            shell_start: ShellStart::Idle,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RemotePreviewKey {
    path: made_remote::protocol::RemotePath,
    freshness: crate::remote_workspace::Freshness,
    len: usize,
    revision: u64,
}

struct RemotePreviewJob {
    key: RemotePreviewKey,
    path: made_remote::protocol::RemotePath,
    kind: made_remote::protocol::PreviewKind,
    data: Vec<u8>,
}

struct RemotePreviewResult {
    key: RemotePreviewKey,
    document: PreviewDocument,
}

/// What a remote change diff is about: the changed path under the root, the
/// side compared and the previous path of a staged rename.
#[derive(Debug, Clone, PartialEq, Eq)]
struct RemoteDiffTarget {
    path: made_remote::protocol::RemotePath,
    side: made_remote::git_diff::DiffSide,
    original: Option<made_remote::protocol::RemotePath>,
    deleted: bool,
}

/// The diff card's view and what it was read for.
struct RemoteDiff {
    view: crate::diff_view::DiffView,
    target: RemoteDiffTarget,
    /// The root it was opened under (see `RemoteWorkspace::root_moves`).
    root: u64,
    /// Hash of the status read the diff was last read under, so a changed
    /// status reads it again. `None` until there is one.
    status: Option<u64>,
    /// The request reading it, until it is answered.
    reading: Option<u64>,
    /// Why it is to be read again once nothing is reading it.
    due: Option<crate::remote_workspace::DiffDue>,
    /// The tab was hidden and Git is yet to be read: how often it had been.
    awaits_git: Option<u64>,
    /// Reads in a row that were not answered in time, and when they let the
    /// next one be.
    timeouts: u32,
    rest_until: Option<Instant>,
}

impl RemoteDiff {
    /// The read of it ended without an answer to show.
    fn fail(&mut self, reason: &str) {
        self.reading = None;
        self.view
            .apply(made_remote::git_diff::GitDiffRead::Unavailable {
                reason: reason.to_owned(),
            });
    }

    /// A read was not answered in time. It may still hold the server's worker,
    /// so each one that follows waits longer for its turn, and what came up
    /// meanwhile is no reason to ask again at once.
    fn time_out(&mut self) {
        self.fail(DIFF_UNREAD);
        self.due = self.due.map(|_| crate::remote_workspace::DiffDue::Routine);
        let rest = DIFF_REST * (1 << self.timeouts.min(8));
        self.rest_until = Some(Instant::now() + rest.min(DIFF_REST_MAX));
        self.timeouts += 1;
    }

    /// Whether `due` waits after reads that timed out: the safety net's reason
    /// after one, any reason after two in a row.
    fn rests(&self, due: crate::remote_workspace::DiffDue) -> bool {
        (self.timeouts > 1 || due == crate::remote_workspace::DiffDue::Routine)
            && self.rest_until.is_some_and(|until| Instant::now() < until)
    }
}

const DIFF_UNREAD: &str = "The diff could not be read.";
/// How long a diff that was not answered in time rests, doubling up to the
/// second.
const DIFF_REST: Duration = Duration::from_secs(30);
const DIFF_REST_MAX: Duration = Duration::from_secs(300);

struct RemotePreviewWorker {
    jobs: SyncSender<RemotePreviewJob>,
    results: Receiver<RemotePreviewResult>,
}

impl RemotePreviewWorker {
    fn start() -> Self {
        let (jobs, job_rx) = mpsc::sync_channel::<RemotePreviewJob>(2);
        let (result_tx, results) = mpsc::sync_channel::<RemotePreviewResult>(8);
        thread::Builder::new()
            .name("made-remote-preview".to_owned())
            .spawn(move || {
                let mut highlighter: Option<Highlighter> = None;
                while let Ok(job) = job_rx.recv() {
                    let highlighter = highlighter.get_or_insert_with(Highlighter::new);
                    let document =
                        PreviewDocument::from_remote(&job.path, job.kind, &job.data, highlighter);
                    if result_tx
                        .send(RemotePreviewResult {
                            key: job.key,
                            document,
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .ok();
        Self { jobs, results }
    }

    fn request(&self, job: RemotePreviewJob) -> bool {
        self.jobs.try_send(job).is_ok()
    }

    fn try_recv(&self) -> Option<RemotePreviewResult> {
        self.results.try_recv().ok()
    }
}

#[derive(Default)]
struct RemotePreviewView {
    key: Option<RemotePreviewKey>,
    document: Option<PreviewDocument>,
    document_key: Option<RemotePreviewKey>,
    worker: Option<RemotePreviewWorker>,
    pending: Option<RemotePreviewKey>,
}

const PREVIEW_STALE: &str = "Preview is stale. Refresh to try again.";

fn remote_preview_loading_and_error(
    preview: &crate::remote_workspace::PreviewProjection,
    has_document: bool,
    pending: bool,
) -> (bool, Option<String>) {
    use crate::remote_workspace::Freshness;
    let error = match preview.freshness {
        Freshness::Unavailable(code) => Some(format!(
            "Preview unavailable: {}. Refresh to try again.",
            remote_error_reason(code)
        )),
        Freshness::Stale if !has_document => Some(PREVIEW_STALE.to_owned()),
        _ => None,
    };
    let loading = error.is_none() && (preview.freshness == Freshness::Loading || pending);
    (loading, error)
}

fn remote_error_reason(code: made_remote::protocol::ErrorCode) -> &'static str {
    use made_remote::protocol::ErrorCode;
    match code {
        ErrorCode::Unsupported => "unsupported request",
        ErrorCode::Unavailable => "the remote path is unavailable",
        ErrorCode::Unauthorized => "the remote path is not authorized",
        ErrorCode::InvalidRequest => "the remote request was rejected",
        ErrorCode::Stale => "the remote state is stale",
        ErrorCode::Cancelled => "the remote request was cancelled",
        ErrorCode::Timeout => "the remote request timed out",
        ErrorCode::Limit => "the remote limit was reached",
        ErrorCode::SessionLost => "the remote session was lost",
        ErrorCode::CleanupUnconfirmed => "remote cleanup was not confirmed",
        ErrorCode::Io => "the remote I/O failed",
    }
}

impl RemotePreviewView {
    fn clear(&mut self) {
        self.key = None;
        self.document = None;
        self.document_key = None;
        self.pending = None;
    }

    fn request(
        &mut self,
        key: RemotePreviewKey,
        path: made_remote::protocol::RemotePath,
        kind: made_remote::protocol::PreviewKind,
        data: Vec<u8>,
    ) -> bool {
        if self.pending.as_ref() == Some(&key) {
            return true;
        }
        let worker = self.worker.get_or_insert_with(RemotePreviewWorker::start);
        if worker.request(RemotePreviewJob {
            key: key.clone(),
            path,
            kind,
            data,
        }) {
            self.pending = Some(key);
            true
        } else {
            false
        }
    }

    /// `keep_text`: an editor holds the text, which a read that found none does
    /// not replace.
    fn poll(&mut self, keep_text: bool) {
        let mut results = Vec::new();
        if let Some(worker) = self.worker.as_ref() {
            while let Some(result) = worker.try_recv() {
                results.push(result);
            }
        }
        for result in results {
            if self.key.as_ref() == Some(&result.key) {
                let text = self.document.as_ref().is_some_and(PreviewDocument::is_text);
                if !(keep_text && text) || result.document.is_text() {
                    self.document = Some(result.document);
                }
                self.document_key = Some(result.key);
                self.pending = None;
            }
        }
    }
}

/// How a file view opens `path`, once the unsaved-changes dialog lets it.
struct RemoteOpenAs {
    path: made_remote::protocol::RemotePath,
    /// The face of a Markdown or HTML file.
    mode: crate::rendered_view::DocMode,
    /// The heading a link leads to.
    anchor: Option<String>,
}

/// A hash of the last status read of the remote workspace, to notice when what
/// a diff compares may have changed. `None` while a read is not finished or
/// failed: that says nothing about the status.
fn remote_status_hash(projection: &crate::remote_workspace::WorkspaceProjection) -> Option<u64> {
    use std::hash::{Hash, Hasher};
    let git = projection.git.iter().find(|git| {
        git.command == made_remote::protocol::GitRead::Status
            && git.freshness == crate::remote_workspace::Freshness::Current
    })?;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    git.data.hash(&mut hasher);
    Some(hasher.finish())
}

/// Drop the open remote file. One kept across a root change also has its root
/// released on the server.
fn drop_remote_file(
    file: &mut Option<crate::remote_file_view::RemoteFileView>,
    root: &mut Option<made_remote::protocol::OwningRoot>,
    workspace: Option<&mut crate::remote_workspace::RemoteWorkspace>,
) {
    let kept = file.take().is_some_and(|file| file.owner().is_some());
    *root = None;
    if let (true, Some(workspace)) = (kept, workspace) {
        let _ = workspace.release_root();
    }
}

/// One workspace owner; siblings share no process, bridge or load receiver.
pub struct Workbench {
    pub(crate) platform: made_platform::HostPlatform,
    pub(crate) plan: Option<LaunchPlan>,
    pub(crate) workspace_error: Option<WorkspaceError>,
    pub(crate) terminal_cwd: PathBuf,
    pub(crate) terminal_target: TerminalTarget,
    pub(crate) paths: Option<AppPaths>,
    pub(crate) config_failure: Option<String>,
    pub(crate) diag: Diagnostics,
    pub(crate) metrics: Metrics,
    pub(crate) integration: IntegrationState,
    pub(crate) follow: Option<SessionFollowCoordinator>,
    pub(crate) session_map: SessionMap,
    pub(crate) focus: SessionFocusController,
    pub(crate) terminal: Option<TerminalPane>,
    pub(crate) terminal_error: Option<String>,
    pub(crate) shell_cwd_error: Option<String>,
    pub(crate) explorer: Option<ExplorerPane>,
    pub(crate) worktree: WorktreeState,
    worktree_worker: WorktreeWorker,
    pending_worktree: PendingWorktreeRequest,
    git_status_worker: GitStatusWorker,
    pending_git_status: PendingGitStatusRequest,
    git_status: GitStatusRuntime,
    /// Off-thread reads of the diff the explorer shows.
    git_diff: GitDiffReads,
    /// Off-thread branch reads and writes of the branch list.
    branch_ops: BranchOps,
    /// A branch write was running at the last tick.
    branch_writing: bool,
    /// Off-thread discard writes and the recording of file states.
    discard_ops: DiscardOps,
    /// What else Undo runs off the UI thread: the removal of untracked files,
    /// the trash probe and the restore checks.
    support_ops: SupportOps,
    /// The recording each open question of the git view waits for.
    discard_questions: std::collections::HashMap<Ticket, DiscardQuestion>,
    /// The root generation and start of the step that runs.
    discard_step: Option<(RootGeneration, Instant)>,
    /// A discard was running at the last tick.
    discard_running: bool,
    /// The explorer root relative to its working tree, by the two paths it was
    /// derived from.
    discard_root: Option<(PathBuf, PathBuf, Option<PathBuf>)>,
    shell_capability: Option<made_platform::ShellCwdCapability>,
    shell_root_worker: ShellRootWorker,
    shell_root_unavailable: Option<ShellRootUnavailable>,
    shell_root_check_in_flight: bool,
    shell_root_checked_at: Instant,
    shell_root_check_interval: Duration,
    /// The integrations this tab was built with, in catalog order.
    integrations: IntegrationList,
    /// Per-tab integration state, parallel to `integrations`.
    tab_states: Slots<Box<dyn TabState>>,
    instrumentation: RuntimeInstrumentation,
    pane_id: String,
    visible: bool,
    left_surface: LeftSurface,
    explorer_visible: bool,
    /// The document a pending document link card belongs to.
    document_card_serial: u64,
    explorer_width: f32,
    sessions_visible: bool,
    /// Whether the About card is revealing its diagnostics detail.
    pub(crate) about_diagnostics_visible: bool,
    /// Increments when About opens so its reveal animation starts hidden.
    pub(crate) about_open_generation: u64,
    tick_count: u64,
    paint_count: u64,
    last_osc7_cwd: Option<PathBuf>,
    log_path: Option<PathBuf>,
    pub(crate) log_write_issue: Option<LogIssue>,
    /// Preparation start for this workspace, not the application launch.
    pub(crate) started_at: Instant,
    startup_recorded: bool,
    shutdown_done: bool,
    /// UI context captured during tick so the one bounded end-of-pass callback
    /// can be registered without editing the UI module's entry point.
    frame_ctx: Option<egui::Context>,
    pub(crate) last_activity: Instant,
    last_frame: Instant,
    last_tick_active: bool,
    benchmark_frames: bool,
    pending_notice: Option<(String, Instant)>,
    /// The focus request refused because the session channel was not
    /// connected; it is the diagnostics reason until the channel connects.
    pub(crate) focus_unavailable: Option<String>,
    remote: Option<RemoteTab>,
    remote_preview: RemotePreviewView,
    /// The editable document or media view of the open remote file.
    remote_file: Option<crate::remote_file_view::RemoteFileView>,
    /// The root the open remote file was opened under.
    remote_file_root: Option<made_remote::protocol::OwningRoot>,
    /// The user's choices let this remote workspace's tab close.
    remote_close_tab_ready: bool,
    /// The explorer's file operations, run by the server.
    remote_file_ops: crate::explorer_file_ops::ExplorerFileOps,
    remote_ops_pump: crate::explorer_file_ops::RemoteFileOpsPump,
    /// The root generation the file operations in flight were started under.
    remote_ops_generation: u64,
    /// Files to open once the unsaved-changes dialog allows it: what the
    /// file operations created.
    remote_open_after_ops: Vec<made_remote::protocol::RemotePath>,
    /// How to show the file that is to be opened next.
    remote_open_as: Option<RemoteOpenAs>,
    /// A link revealed a folder: the explorer is to be shown.
    remote_reveal_requested: bool,
    /// The change diff shown in place of a file, read on the server.
    remote_diff: Option<RemoteDiff>,
    /// The diff the unsaved-changes dialog is deciding about.
    remote_pending_diff: Option<RemoteDiffTarget>,
    /// The branch list of the remote head line.
    remote_branches: crate::branch_switcher::BranchSwitcher,
    /// When the running remote branch write was started, for the row that
    /// says it is still running once the RPC bound has passed.
    remote_branch_started: Option<Instant>,
    /// The write the list was told is still running, so it is told once.
    remote_branch_pending: bool,
    /// The root generation the running branch write was started under.
    remote_branch_generation: u64,
    /// Undo in the remote git view.
    remote_discards: crate::discard_support::RemoteDiscards,
    remote_explorer_cache: crate::explorer_view::RemoteExplorerCache,
    pub(crate) remote_preview_focus_pending: bool,
    /// The pane's URL request endpoint, launch token and confirmation card.
    url_open: crate::url_open::PaneUrlOpen,
}

impl std::fmt::Debug for Workbench {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Workbench")
            .field("plan", &self.plan)
            .field("workspace_error", &self.workspace_error)
            .field("integration", &self.integration.status())
            .field("session_rows", &self.session_map.len())
            .field("terminal", &self.terminal)
            .field("explorer", &self.explorer)
            .field("worktree", &self.worktree)
            .finish_non_exhaustive()
    }
}

impl Workbench {
    /// Start the runtime for a validated plan or an invalid-workspace fallback.
    ///
    /// `started_at` is this workspace's preparation start captured by the app
    /// when it schedules the work, not the application launch instant. A tab
    /// opened minutes later must not inherit a multi-second startup metric.
    /// Every failure becomes visible state; this constructor does not panic and
    /// does not prevent the terminal from starting.
    pub fn start(
        plan: Option<LaunchPlan>,
        workspace_error: Option<WorkspaceError>,
        terminal_cwd: PathBuf,
        terminal_target: TerminalTarget,
        started_at: Instant,
    ) -> Self {
        Self::start_in(
            PRODUCT,
            plan,
            workspace_error,
            terminal_cwd,
            terminal_target,
            started_at,
        )
    }

    /// [`Self::start`] over a given integration list instead of the product's.
    #[doc(hidden)]
    pub fn start_in(
        integrations: IntegrationList,
        plan: Option<LaunchPlan>,
        workspace_error: Option<WorkspaceError>,
        terminal_cwd: PathBuf,
        terminal_target: TerminalTarget,
        started_at: Instant,
    ) -> Self {
        debug_assert_eq!(crate::integrations::validate(integrations), Ok(()));
        Self::start_with(
            integrations,
            plan,
            workspace_error,
            terminal_cwd,
            terminal_target,
            started_at,
            None,
        )
    }

    /// Open a remote tab without starting a host shell, bridge, or explorer.
    ///
    /// Connection continues on a worker. Failure stays on this tab.
    pub fn start_remote(
        snapshot: crate::ssh_servers::ServerSnapshot,
        directory: made_remote::protocol::RemotePath,
        target: TerminalTarget,
        started_at: Instant,
    ) -> Result<Self, String> {
        Self::start_remote_in(PRODUCT, snapshot, directory, target, started_at)
    }

    /// [`Self::start_remote`] over a given integration list instead of the
    /// product's.
    #[doc(hidden)]
    pub fn start_remote_in(
        integrations: IntegrationList,
        snapshot: crate::ssh_servers::ServerSnapshot,
        directory: made_remote::protocol::RemotePath,
        target: TerminalTarget,
        started_at: Instant,
    ) -> Result<Self, String> {
        let mut remote = RemoteTab::connecting(snapshot.clone(), directory)?;
        // BEGIN remote-path (AIA-02)
        remote.opencode = matches!(target, TerminalTarget::RemoteOpenCode { .. });
        remote.grok = matches!(target, TerminalTarget::RemoteGrok { .. });
        remote.claude = matches!(target, TerminalTarget::RemoteClaude { .. });
        remote.grok_detected = false;
        // END remote-path
        remote.probe = Some(crate::ssh_servers::spawn_probe(
            crate::ssh_servers::ProbeRequest {
                ticket: crate::ssh_servers::ProbeTicket {
                    authority: snapshot.server().id(),
                    attempt: 1,
                },
                server: snapshot,
            },
        ));
        Ok(Self::start_with(
            integrations,
            None,
            None,
            PathBuf::new(),
            target,
            started_at,
            Some(remote),
        ))
    }

    /// Insert an already-built remote model. Used by UI tests and by a caller
    /// that has a projection but no live SSH process. It does not claim a
    /// successful connection.
    pub fn bind_remote_model(
        snapshot: crate::ssh_servers::ServerSnapshot,
        workspace: crate::remote_workspace::RemoteWorkspace,
        target: TerminalTarget,
        detail: impl Into<String>,
    ) -> Self {
        let secret =
            crate::credential_cache::AttemptSecret::new(crate::credential_cache::CacheKey::new(
                snapshot.server().id(),
                snapshot.server().metadata(),
            ));
        let remote = RemoteTab {
            snapshot,
            workspace,
            phase: RemotePhase::Ready,
            detail: detail.into(),
            prompt: None,
            prompt_draft: String::new(),
            secret,
            // BEGIN remote-path (AIA-02)
            opencode: matches!(target, TerminalTarget::RemoteOpenCode { .. }),
            grok: matches!(target, TerminalTarget::RemoteGrok { .. }),
            claude: matches!(target, TerminalTarget::RemoteClaude { .. }),
            // END remote-path
            update_target: None,
            update_approved: false,
            update_failed: false,
            // BEGIN remote-path (AIA-02)
            grok_detected: false,
            opencode_detected: false,
            companion_opencode: None,
            capabilities_request: None,
            claude_supported: None,
            start_shell: None,
            claude_state_request: None,
            // END remote-path
            probe: None,
            stage: None,
            client_rx: None,
            failures: crate::ssh_servers::SshFailureSlot::default(),
            host_fingerprint: None,
            approved_fingerprint: None,
            host_retry: None,
            snapshot_gate: crate::remote_session::SnapshotGate::default(),
            companion_spawn_requested: false,
            client: None,
            wake_visible: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            deferred_shell_cwd: None,
            cancel: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            id_map: std::collections::HashMap::new(),
            file_results: Vec::new(),
            file_results_overflowed: false,
            branch_results: Vec::new(),
            cleanup_unconfirmed: false,
            consent_granted: false,
            consent_persist: false,
            companion_provisioned: false,
            session_open: crate::remote_session::SessionOpen::New,
            client_epoch: 1,
            attach_request: None,
            attached_once: false,
            holding_input: false,
            remote_target: None,
            upload: None,
            next_upload: 1,
            shell_start: ShellStart::Idle,
        };
        Self::start_with(
            PRODUCT,
            None,
            None,
            PathBuf::new(),
            target,
            Instant::now(),
            Some(remote),
        )
    }

    fn start_with(
        integrations: IntegrationList,
        plan: Option<LaunchPlan>,
        mut workspace_error: Option<WorkspaceError>,
        terminal_cwd: PathBuf,
        terminal_target: TerminalTarget,
        started_at: Instant,
        remote: Option<RemoteTab>,
    ) -> Self {
        let platform = host_platform();
        let mut app_paths = None;
        let mut path_error = None;
        match platform.app_paths() {
            Ok(paths) => {
                if let Err(error) = paths.ensure_directories() {
                    path_error = Some(format!("app directories: {error}"));
                }
                // Opportunistic retention: a new tab or app launch bounds the
                // clipboard image directory even before the next image paste.
                let _ = made_platform::prune_clipboard_images(&paths.temp_dir);
                app_paths = Some(paths);
            }
            Err(error) => path_error = Some(format!("app paths: {error}")),
        }
        let tab_states = Slots::from_list(integrations, |entry| {
            entry.new_tab_state(
                terminal_target,
                &TabInit {
                    paths: app_paths.as_ref(),
                    remote: remote.is_some(),
                },
            )
        });
        let log_path = diagnostics_log_path(app_paths.as_ref());
        #[cfg(test)]
        if let Some(path) = &log_path {
            let temp = std::env::temp_dir();
            if std::env::var_os(crate::isolated_home::CHILD_ENV).is_some() {
                // A child of `isolated_home` has a home of its own.
                crate::isolated_home::private_home::require();
            } else if !path.starts_with(&temp) {
                panic!(
                    "unit tests must isolate app paths before Workbench::start; resolved log path {} is not under TMPDIR {}",
                    path.display(),
                    temp.display()
                );
            }
        }
        let diag = match &log_path {
            Some(path) => Diagnostics::new(path.clone()),
            None => Diagnostics::unavailable(
                "app paths are unavailable; no shared temporary log is used",
            ),
        }
        .with_integrations(integrations);

        let launch_root = plan.as_ref().map(|plan| plan.explorer_root.clone());
        let integration = IntegrationState::new(launch_root.clone(), terminal_cwd.clone());
        let follow = plan
            .as_ref()
            .and_then(|plan| SessionFollowCoordinator::from_launch_plan(plan).ok())
            .map(|coordinator| coordinator.with_integrations(integrations));
        if plan.is_some() && follow.is_none() {
            let error = WorkspaceError::new(
                crate::workspace::WorkspaceErrorKind::Unreadable,
                terminal_cwd.clone(),
                "the workspace cannot be followed",
            );
            workspace_error = Some(error);
        }

        let mut workbench = Self {
            platform,
            plan,
            workspace_error,
            terminal_cwd,
            terminal_target,
            paths: app_paths,
            config_failure: None,
            diag,
            metrics: Metrics::new(),
            integration,
            follow,
            session_map: SessionMap::new(),
            focus: SessionFocusController::new(),
            terminal: None,
            terminal_error: None,
            shell_cwd_error: None,
            explorer: None,
            worktree: WorktreeState::default(),
            worktree_worker: WorktreeWorker::start(),
            pending_worktree: PendingWorktreeRequest::default(),
            git_status_worker: GitStatusWorker::start(),
            pending_git_status: PendingGitStatusRequest::default(),
            git_status: GitStatusRuntime::default(),
            git_diff: GitDiffReads::new(GitRunner::from_env()),
            branch_ops: BranchOps::new(GitRunner::from_env()),
            branch_writing: false,
            discard_ops: DiscardOps::new(GitRunner::from_env()),
            support_ops: SupportOps::new(GitRunner::from_env()),
            discard_questions: std::collections::HashMap::new(),
            discard_step: None,
            discard_running: false,
            discard_root: None,
            shell_capability: None,
            shell_root_worker: ShellRootWorker::start(),
            shell_root_unavailable: None,
            shell_root_check_in_flight: false,
            shell_root_checked_at: Instant::now(),
            integrations,
            tab_states,
            shell_root_check_interval: SHELL_ROOT_REVALIDATION_INTERVAL,
            instrumentation: RuntimeInstrumentation::new(),
            pane_id: format!(
                "made-{}-{}",
                std::process::id(),
                NEXT_PANE.fetch_add(1, Ordering::Relaxed)
            ),
            visible: true,
            left_surface: LeftSurface::Terminal,
            explorer_visible: true,
            document_card_serial: 0,
            explorer_width: EXPLORER_DEFAULT_WIDTH_WIDE,
            sessions_visible: false,
            about_diagnostics_visible: false,
            about_open_generation: 0,
            tick_count: 0,
            paint_count: 0,
            last_osc7_cwd: None,
            log_path,
            log_write_issue: None,
            started_at,
            startup_recorded: false,
            shutdown_done: false,
            frame_ctx: None,
            last_activity: Instant::now(),
            last_frame: Instant::now(),
            last_tick_active: false,
            benchmark_frames: false,
            pending_notice: None,
            focus_unavailable: None,
            remote,
            remote_preview: RemotePreviewView::default(),
            remote_file: None,
            remote_file_root: None,
            remote_close_tab_ready: false,
            remote_file_ops: crate::explorer_file_ops::ExplorerFileOps::new_remote(),
            remote_ops_pump: crate::explorer_file_ops::RemoteFileOpsPump::default(),
            remote_ops_generation: 0,
            remote_open_after_ops: Vec::new(),
            remote_open_as: None,
            remote_reveal_requested: false,
            remote_diff: None,
            remote_pending_diff: None,
            remote_branches: crate::branch_switcher::BranchSwitcher::new(),
            remote_branch_started: None,
            remote_branch_pending: false,
            remote_branch_generation: 0,
            remote_discards: crate::discard_support::RemoteDiscards::default(),
            remote_explorer_cache: crate::explorer_view::RemoteExplorerCache::default(),
            remote_preview_focus_pending: false,
            url_open: crate::url_open::PaneUrlOpen::default(),
        };

        if let Some(error) = path_error {
            workbench.log_write_issue = Some(LogIssue::error(format!(
                "app path resolution failed: {error}"
            )));
        } else if workbench.log_path.is_none() {
            workbench.log_write_issue = Some(LogIssue::error(
                "diagnostics log unavailable: app paths are unavailable (fail-closed)",
            ));
        } else if let Some(path) = &workbench.log_path {
            // Preflight the private log so a permissions/symlink failure is
            // visible in diagnostics while the window is still open. A legacy
            // file above the threshold is not refused: the next clean shutdown
            // keeps it as the previous log and starts a fresh active log.
            if let Err(error) = made_platform::open_private_log(path) {
                workbench.log_write_issue = Some(LogIssue::error(format!(
                    "diagnostics log unavailable: {error}"
                )));
            } else {
                let mut warnings = Vec::new();
                if let Ok(metadata) = std::fs::symlink_metadata(path) {
                    if metadata.len() > MAX_LOG_FILE_BYTES {
                        warnings.push(format!(
                            "diagnostics log is {} bytes, above the 1 MiB threshold; it will be kept as {} on the next shutdown write",
                            metadata.len(),
                            made_platform::previous_private_log_path(path).display()
                        ));
                    }
                }
                let backup = made_platform::previous_private_log_path(path);
                match std::fs::symlink_metadata(&backup) {
                    Ok(metadata) if metadata.is_file() => {
                        if let Err(error) = made_platform::tighten_private_log_permissions(&backup)
                        {
                            warnings.push(format!(
                                "previous diagnostics log permissions could not be tightened: {error}"
                            ));
                        }
                    }
                    Ok(_) => warnings.push(format!(
                        "previous diagnostics log path is not a regular file ({}); rotation will be refused if required",
                        backup.display()
                    )),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => warnings.push(format!(
                        "previous diagnostics log path could not be inspected ({}): {error}",
                        backup.display()
                    )),
                }
                let lock = made_platform::private_log_lock_path(path);
                match std::fs::symlink_metadata(&lock) {
                    Ok(metadata) if metadata.is_file() => {}
                    Ok(_) => warnings.push(format!(
                        "diagnostics log lock path is not a regular file ({}); writes will be refused",
                        lock.display()
                    )),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => warnings.push(format!(
                        "diagnostics log lock path could not be inspected ({}): {error}",
                        lock.display()
                    )),
                }
                workbench.log_write_issue = if warnings.is_empty() {
                    None
                } else {
                    Some(LogIssue::warning(warnings.join("; ")))
                };
            }
        }
        if let Some(issue) = &workbench.log_write_issue {
            let level = match issue.severity {
                LogIssueSeverity::Warning => LogLevel::Warn,
                LogIssueSeverity::Error => LogLevel::Error,
            };
            workbench
                .diag
                .log_mut()
                .record(level, issue.message.clone());
        }
        workbench.log_launch_context();
        if workbench.remote.is_some() {
            workbench.follow = None;
            workbench.explorer = None;
            workbench.plan = None;
            workbench.diag.log_mut().record(
                LogLevel::Info,
                "remote workspace opened without a host shell",
            );
            return workbench;
        }
        workbench.start_integration();
        workbench.start_terminal();
        workbench.refresh_shell_capability();

        if let Some(root) = workbench.explorer_root().map(Path::to_path_buf) {
            let generation = workbench
                .follow
                .as_ref()
                .map(SessionFollowCoordinator::generation)
                .unwrap_or(RootGeneration::INITIAL);
            workbench.explorer = Some(local_explorer(&root, generation));
            workbench.request_worktree(root, generation);
        }
        workbench
    }

    /// Let every integration start what its terminal needs before the terminal
    /// starts, in list order.
    fn start_integration(&mut self) {
        let mut ctx = StartCtx {
            paths: self.paths.as_ref(),
            pane_id: &self.pane_id,
            diag: &mut self.diag,
            session: &mut self.integration,
            failure: &mut self.config_failure,
        };
        for state in self.tab_states.iter_mut() {
            state.start(&mut ctx);
        }
    }

    fn start_terminal(&mut self) {
        // Remote tabs already return before this function. If it is reached,
        // do not start a host PTY or inject the local OpenCode plugin.
        if self.terminal_target.is_remote() {
            return;
        }
        // One PATH snapshot serves the primary spawn and the fallback retry, so
        // a TUI resolves to the same executable for both.
        let path = std::env::var_os("PATH").unwrap_or_default();
        let cwd = self.terminal_cwd.clone();
        let Some(options) = self.terminal_target.pty_options(cwd, &path) else {
            let detail = format!(
                "{} is not available on PATH",
                self.terminal_target.program_label()
            );
            self.diag.log_mut().record(LogLevel::Error, detail.clone());
            self.terminal_error = Some(detail);
            return;
        };
        let (contributions, composed) = self.prepare_launches();
        let options = launch_pty_options(
            &self.platform,
            options,
            PtySize {
                rows: DEFAULT_ROWS as u16,
                cols: DEFAULT_COLS as u16,
            },
            &contributions,
        );

        match TerminalPane::spawn(&self.platform, options.clone()) {
            Ok(pane) => {
                let pane = pane.with_target(self.terminal_target);
                if let Some(pid) = pane.pid() {
                    self.diag.log_mut().record(
                        LogLevel::Info,
                        format!(
                            "terminal {} started (pid {pid})",
                            self.terminal_target.log_label()
                        ),
                    );
                }
                self.notify_spawned(pane.pid());
                self.terminal = Some(pane);
                self.terminal_error = None;
                if !composed {
                    self.note_unconfigured_launch();
                }
            }
            Err(first_error) => {
                // The workspace may have disappeared between validation and
                // spawn. Retry once in the documented safe fallback directory.
                let fallback = fallback_terminal_cwd();
                if fallback != self.terminal_cwd {
                    if let Some(retry) = self.terminal_target.pty_options(fallback.clone(), &path) {
                        let retry =
                            launch_pty_options(&self.platform, retry, options.size, &contributions);
                        if let Ok(pane) = TerminalPane::spawn(&self.platform, retry) {
                            let pane = pane.with_target(self.terminal_target);
                            self.diag.log_mut().record(
                                LogLevel::Warn,
                                format!(
                                    "workspace {} failed; terminal started in the fallback directory",
                                    self.terminal_target.log_label()
                                ),
                            );
                            self.terminal_cwd = fallback;
                            self.integration.set_terminal_cwd(&self.terminal_cwd);
                            if let Some(follow) = self.follow.as_mut() {
                                follow.set_terminal_cwd(&self.terminal_cwd);
                            }
                            self.notify_spawned(pane.pid());
                            self.terminal = Some(pane);
                            self.terminal_error = None;
                            return;
                        }
                    }
                }
                let detail = format!(
                    "terminal {} could not start: {first_error}",
                    self.terminal_target.log_label()
                );
                self.diag.log_mut().record(LogLevel::Error, detail.clone());
                self.terminal_error = Some(detail);
                for state in self.tab_states.iter_mut() {
                    state.on_launch_failed();
                }
            }
        }
    }

    /// Ask every integration state to prepare this tab's launch, in list
    /// order. Also whether an integration's contribution is the configuration
    /// the launch needs.
    fn prepare_launches(&mut self) -> (Vec<EnvContribution>, bool) {
        let target = self.terminal_target;
        let mut ctx = LaunchCtx {
            paths: self.paths.as_ref(),
            pane_id: &self.pane_id,
            log: self.diag.log_mut(),
        };
        let mut contributions = Vec::new();
        let mut configured = false;
        for (index, entry) in self.integrations.iter().enumerate() {
            let Some(state) = self.tab_states.get_mut(index) else {
                continue;
            };
            let policy = entry.env_policy();
            let covered = policy.covers(*entry, target);
            let contribution = state.prepare_launch(target, covered, &mut ctx);
            let contribution = if covered {
                contribution
            } else {
                policy.uncovered_contribution()
            };
            configured |= entry.configures_launch(&contribution);
            contributions.push(contribution);
        }
        // The core BROWSER contribution comes first, so it wins over any
        // integration's. Remote targets never receive local variables.
        if !target.is_remote() {
            let helper = self.url_open.helper_path();
            let inherited = std::env::var_os(made_platform::open_url::BROWSER_ENV);
            let original = std::env::var_os(made_platform::open_url::ORIGINAL_BROWSER_ENV);
            contributions.insert(
                0,
                self.url_open.launch_contribution(
                    self.paths.as_ref(),
                    helper.as_deref(),
                    inherited.as_deref(),
                    original.as_deref(),
                ),
            );
        }
        (contributions, configured)
    }

    /// Tell every integration state that the terminal child started.
    fn notify_spawned(&mut self, pid: Option<u32>) {
        for state in self.tab_states.iter_mut() {
            state.on_spawned(pid);
        }
    }

    /// Tell every integration state that its terminal is gone.
    fn teardown_tab_states(&mut self) {
        for state in self.tab_states.iter_mut() {
            state.teardown();
        }
    }

    /// Whether this shell tab's shell (local, or remote with its attachment
    /// intact) exited cleanly, so the tab closes as its close action closes it.
    pub fn shell_exited_cleanly(&self) -> bool {
        let plain_shell = match self.terminal_target {
            TerminalTarget::Shell => true,
            // A remote shell closes its tab only while its SSH attachment is
            // intact: a lost transport keeps the tab for Reconnect.
            TerminalTarget::RemoteShell { .. } => self.remote_attached(),
            _ => false,
        };
        plain_shell
            && self
                .terminal
                .as_ref()
                .is_some_and(TerminalPane::exited_cleanly)
    }

    fn note_unconfigured_launch(&mut self) {
        self.diag.log_mut().record(
            LogLevel::Warn,
            format!(
                "terminal {} started with the original environment (no Made configuration)",
                self.terminal_target.log_label()
            ),
        );
    }

    /// Replace a TUI that exited cleanly with the plain shell in the same
    /// pane, so the TUI's last output stays above the new prompt. The shell
    /// starts in the folder the tab was following, or in its launch folder
    /// when that one is no longer usable. The per-terminal integration state
    /// and the TUI's own directory follow go with the TUI.
    fn replace_cleanly_exited_tui(&mut self) {
        let TerminalTarget::Tui(tui) = self.terminal_target else {
            return;
        };
        let Some(mut terminal) = self.terminal.take_if(|terminal| terminal.exited_cleanly()) else {
            return;
        };
        let launch_folder = self.plan.as_ref().map_or_else(
            || self.terminal_cwd.clone(),
            |plan| plan.terminal_cwd().to_path_buf(),
        );
        let cwd = self
            .explorer_root()
            .filter(|root| usable_directory(root))
            .map_or(launch_folder, Path::to_path_buf);
        self.diag.log_mut().record(
            LogLevel::Info,
            format!(
                "terminal {} exited cleanly; starting a shell",
                self.terminal_target.log_label()
            ),
        );
        self.teardown_tab_states();
        self.terminal_target = TerminalTarget::Shell;
        self.terminal_cwd = cwd;
        self.last_osc7_cwd = None;
        self.integration.set_terminal_cwd(&self.terminal_cwd);
        let released = self.follow.as_mut().map(|follow| {
            follow.set_terminal_cwd(&self.terminal_cwd);
            follow.follow_directory(tui, None)
        });
        if let Some(outcome) = released {
            if outcome.root_switched || self.explorer_generation_mismatch(outcome.generation) {
                self.switch_root(outcome.root, outcome.generation, RootSwitchOrigin::Session);
            }
        }

        let (contributions, composed) = self.prepare_launches();
        let size = terminal.options().size;
        let mut started = terminal.relaunch_in_place(
            &self.platform,
            launch_pty_options(
                &self.platform,
                made_terminal::PtyOptions::new(&self.terminal_cwd),
                size,
                &contributions,
            ),
            self.terminal_target,
            self.diag.log_mut(),
        );
        // The folder may have disappeared since it was checked. Retry once in
        // the documented safe fallback directory, as a new tab does.
        let fallback = fallback_terminal_cwd();
        if started.is_err() && fallback != self.terminal_cwd {
            started = terminal.relaunch_in_place(
                &self.platform,
                launch_pty_options(
                    &self.platform,
                    made_terminal::PtyOptions::new(&fallback),
                    size,
                    &contributions,
                ),
                self.terminal_target,
                self.diag.log_mut(),
            );
            if started.is_ok() {
                self.diag.log_mut().record(
                    LogLevel::Warn,
                    "terminal shell started in the fallback directory",
                );
                self.terminal_cwd = fallback;
                self.integration.set_terminal_cwd(&self.terminal_cwd);
                if let Some(follow) = self.follow.as_mut() {
                    follow.set_terminal_cwd(&self.terminal_cwd);
                }
            }
        }
        match started {
            Ok(()) => {
                self.notify_spawned(terminal.pid());
                self.terminal = Some(terminal);
                self.terminal_error = None;
                if !composed {
                    self.note_unconfigured_launch();
                }
            }
            Err(error) => {
                let detail = format!("terminal shell could not start: {error}");
                self.diag.log_mut().record(LogLevel::Error, detail.clone());
                self.terminal_error = Some(detail);
                for state in self.tab_states.iter_mut() {
                    state.on_launch_failed();
                }
            }
        }
    }

    /// Poll every integration state whose turn it is: all of them but the
    /// session-channel owner on a local tab, those that declare it on a remote
    /// tab. A directory report goes to the follow coordinator and its outcome
    /// back to the state that reported it.
    fn poll_integrations(&mut self, now: Instant) {
        let remote = self.remote.is_some();
        for index in 0..self.integrations.len() {
            let entry = self.integrations[index];
            let polled = if remote {
                entry.polls_remote_tabs()
            } else {
                entry.follow() != FollowKind::SessionChannel
            };
            if !polled {
                continue;
            }
            let Some(state) = self.tab_states.get_mut(index) else {
                continue;
            };
            let mut io = TabIo {
                terminal: self.terminal.as_mut(),
                target: self.terminal_target,
                remote,
                follow: FollowPort::new(
                    self.follow.as_mut(),
                    self.plan.as_ref().map(|plan| plan.explorer_root.as_path()),
                ),
            };
            let report = state.poll(now, &mut io);
            for step in io.follow.into_steps() {
                match step {
                    FollowStep::Outcome(outcome) => {
                        if outcome.root_switched
                            || self.explorer_generation_mismatch(outcome.generation)
                        {
                            self.switch_root(
                                outcome.root,
                                outcome.generation,
                                RootSwitchOrigin::Session,
                            );
                        }
                    }
                    FollowStep::Activity => self.last_activity = now,
                }
            }
            let Some(directory) = report.directory else {
                continue;
            };
            let outcome = self
                .follow
                .as_mut()
                .map(|follow| follow.follow_directory(entry, directory.as_deref()));
            if let Some(outcome) = outcome.as_ref() {
                if outcome.root_switched || self.explorer_generation_mismatch(outcome.generation) {
                    self.switch_root(
                        outcome.root.clone(),
                        outcome.generation,
                        RootSwitchOrigin::Session,
                    );
                }
            }
            if let Some(state) = self.tab_states.get_mut(index) {
                state.on_follow_outcome(outcome.as_ref());
            }
        }
    }

    /// The per-tab integration states, parallel to [`Self::integrations`].
    pub(crate) fn tab_states(&self) -> &Slots<Box<dyn TabState>> {
        &self.tab_states
    }

    /// The integrations this tab was built with, in catalog order.
    pub(crate) fn integrations(&self) -> IntegrationList {
        self.integrations
    }

    /// Hand what one integration's app-wide state knows about this local
    /// workspace to the tab states.
    pub(crate) fn publish_app_state(&mut self, id: WorkspaceId, state: &dyn AppState) {
        let terminal_running = self.terminal.as_ref().is_some_and(TerminalPane::is_running);
        state.publish(&mut WorkspaceTabs {
            id,
            list: self.integrations,
            target: self.terminal_target,
            terminal_running,
            tab_states: &mut self.tab_states,
        });
    }

    /// How the integration at `index` of this tab's list brands the tab, or
    /// `None` when it does not.
    pub(crate) fn presentation_of(&self, index: usize) -> Option<Presentation> {
        let state = self.tab_states.get(index)?;
        let terminal = self.terminal.as_ref();
        state.presentation(&PresentationCtx {
            target: self.terminal_target,
            remote: self.remote.is_some(),
            terminal_running: terminal.is_some_and(TerminalPane::is_running),
            terminal_title: terminal.and_then(TerminalPane::title),
            connected: self.is_connected(),
            session_map: &self.session_map,
        })
    }

    /// The diagnostics rows of this tab's integrations, in list order, under
    /// the keys they declared. An integration with no tab state keeps the row
    /// it declared before detection.
    pub(crate) fn row_reports(&self) -> Vec<(&'static str, RowReport)> {
        let remote = self.remote.is_some();
        self.integrations
            .iter()
            .enumerate()
            .filter_map(|(index, entry)| {
                let DiagnosticsDecl::Row(decl) = entry.diagnostics() else {
                    return None;
                };
                let report = self
                    .tab_states
                    .get(index)
                    .and_then(|state| state.row(remote))?;
                Some((decl.status_key, report))
            })
            .collect()
    }

    // BEGIN remote-path (AIA-02)
    /// Record this remote tab's own `claude` detection: `None` while its probe
    /// is pending. The host PATH is never consulted for a remote tab.
    pub fn set_remote_claude_detection(&mut self, detected: Option<bool>) {
        if self.remote.is_none() {
            return;
        }
        if let Some(state) =
            crate::integrations::claude_code::tab_state_mut(self.integrations, &mut self.tab_states)
        {
            state.set_remote_detection(detected);
        }
    }

    /// Keep this remote tab's Grok Build diagnostics row for the next
    /// snapshot.
    pub(crate) fn set_remote_grok_row(
        &mut self,
        row: crate::integrations::grok::diagnostics::GrokDiagnosticsRow,
    ) {
        let remote_hooks_ready =
            self.remote_grok_running() && self.remote_grok_hooks_ready() == Some(true);
        if let Some(state) =
            crate::integrations::grok::tab_state_mut(self.integrations, &mut self.tab_states)
        {
            state.set_diagnostics(row, remote_hooks_ready);
        }
    }
    // END remote-path

    /// The tab's bridge, once it started.
    pub(crate) fn bridge(&self) -> Option<&BridgeHandle> {
        session_bridge(self.integrations, &self.tab_states)
    }

    /// The bridge credential, while the tab runs.
    pub(crate) fn token(&self) -> Option<&Token> {
        session_token(self.integrations, &self.tab_states)
    }

    fn log_launch_context(&mut self) {
        let source = self
            .plan
            .as_ref()
            .map(|plan| plan.workspace.source().label())
            .unwrap_or("invalid-workspace");
        let root = self.terminal_cwd.display().to_string();
        self.diag.log_mut().record(
            LogLevel::Info,
            format!("{BASE_TITLE} {APP_VERSION} starting ({source})"),
        );
        self.diag.log_mut().record(
            LogLevel::Info,
            format!("terminal working directory: {root}"),
        );
        if let Some(paths) = &self.paths {
            self.diag.log_mut().record(
                LogLevel::Info,
                format!(
                    "plugin source: {} ({})",
                    paths.plugin_source.name(),
                    paths.plugin_dir.display()
                ),
            );
        }
        if let Some(error) = &self.workspace_error {
            self.diag
                .log_mut()
                .record(LogLevel::Warn, format!("workspace unavailable: {error}"));
        }
    }

    /// Active explorer root.
    pub fn explorer_root(&self) -> Option<&Path> {
        self.follow
            .as_ref()
            .map(SessionFollowCoordinator::current_root)
            .or_else(|| self.plan.as_ref().map(|plan| plan.explorer_root.as_path()))
    }

    /// Integration state.
    pub fn integration(&self) -> &IntegrationState {
        &self.integration
    }

    /// Session map.
    pub fn session_map(&self) -> &SessionMap {
        &self.session_map
    }

    /// Focus controller.
    pub fn focus_controller(&self) -> &SessionFocusController {
        &self.focus
    }

    /// Metrics.
    pub fn metrics(&self) -> &Metrics {
        &self.metrics
    }

    /// Diagnostics.
    pub fn diagnostics(&self) -> &Diagnostics {
        &self.diag
    }

    /// Record in this workspace what an app-wide integration state knows that
    /// the workspace has to keep.
    pub(crate) fn notify_from(&mut self, state: &dyn AppState) {
        state.notify_workspace(&mut WorkspaceNotices {
            log: self.diag.log_mut(),
            session: &mut self.integration,
        });
    }

    /// Terminal pane, when the shell started.
    pub fn terminal(&self) -> Option<&TerminalPane> {
        self.terminal.as_ref()
    }

    /// Mutable terminal for explicit input and lifecycle actions.
    pub fn terminal_mut(&mut self) -> Option<&mut TerminalPane> {
        self.terminal.as_mut()
    }
    /// Which child process this workspace's terminal starts.
    pub fn terminal_target(&self) -> TerminalTarget {
        self.terminal_target
    }
    /// Validated launch plan for picker cancellation and folder labels.
    pub fn launch_plan(&self) -> Option<&LaunchPlan> {
        self.plan.as_ref()
    }
    /// Authenticated pane identity, distinct from all sibling workspaces.
    pub fn pane_id(&self) -> &str {
        &self.pane_id
    }
    /// Latest validated shell cwd, tracked even while OpenCode overrides it.
    pub fn shell_cwd(&self) -> &Path {
        &self.terminal_cwd
    }
    /// Last rejected shell cwd report, when the shell is not authoritative.
    ///
    /// This is tracked separately from the effective root: a bad shell report
    /// must not mark a healthy agent-owned root unavailable.
    pub fn shell_cwd_error(&self) -> Option<&str> {
        self.shell_cwd_error.as_deref()
    }
    /// Configuration composition failure or unsafe-config detail, if any.
    pub fn config_failure(&self) -> Option<&str> {
        self.config_failure.as_deref()
    }
    /// Whether the effective tree is currently owned by OpenCode.
    pub fn root_source(&self) -> &'static str {
        self.follow
            .as_ref()
            .map_or("shell", |follow| follow.effective_root_source().as_str())
    }
    /// Reporting capability delegated from the owning live PTY.
    ///
    /// The capability is also cached at launch and before shutdown so
    /// diagnostics can still describe the selected workspace after the terminal
    /// has been terminated.
    pub fn shell_cwd_capability(&self) -> Option<&made_platform::ShellCwdCapability> {
        self.terminal
            .as_ref()
            .and_then(TerminalPane::shell_cwd_capability)
            .or(self.shell_capability.as_ref())
    }

    /// Cache the live terminal's capability before it can be dropped.
    fn refresh_shell_capability(&mut self) {
        if let Some(capability) = self
            .terminal
            .as_ref()
            .and_then(TerminalPane::shell_cwd_capability)
        {
            self.shell_capability = Some(capability.clone());
        }
    }

    /// Latest shell-owned root unavailability detail, when the background
    /// revalidator has observed a deletion/rename/permission failure.
    pub fn shell_root_unavailable(&self) -> Option<&str> {
        self.shell_root_unavailable
            .as_ref()
            .map(|unavailable| unavailable.detail.as_str())
    }

    /// Override the low-frequency shell-root revalidation cadence (tests use a
    /// short interval; production keeps the default).
    #[doc(hidden)]
    pub fn set_shell_root_revalidation_interval(&mut self, interval: Duration) {
        self.shell_root_check_interval = interval;
    }
    /// Current visible left surface.
    pub fn left_surface(&self) -> LeftSurface {
        self.left_surface
    }
    /// Whether the explorer should allocate a visible panel.
    pub fn explorer_visible(&self) -> bool {
        self.explorer_visible
    }
    /// Retained explorer width, clamped again by the layout owner.
    pub fn explorer_width(&self) -> f32 {
        self.explorer_width
    }
    /// Optional session map is initially hidden and retained per workspace.
    pub fn sessions_visible(&self) -> bool {
        self.sessions_visible
    }
    /// Change optional session map visibility.
    pub fn set_sessions_visible(&mut self, visible: bool) {
        self.sessions_visible = visible;
    }
    /// Change explorer visibility without discarding its model.
    pub fn set_explorer_visible(&mut self, visible: bool) {
        if self.explorer_visible == visible {
            return;
        }
        self.explorer_visible = visible;
        self.instrumentation
            .layout_change_started
            .get_or_insert_with(Instant::now);
    }
    /// Store a finite explorer width; actual viewport bounds belong to layout.
    pub fn set_explorer_width(&mut self, width: f32) {
        if width.is_finite() {
            let width = width.clamp(160.0, 1200.0);
            if (width - self.explorer_width).abs() > f32::EPSILON {
                self.explorer_width = width;
                self.instrumentation
                    .layout_change_started
                    .get_or_insert_with(Instant::now);
            }
        }
    }
    /// Switch left surfaces without replacing or stopping the shell.
    pub fn set_left_surface(&mut self, surface: LeftSurface) {
        let previous = self.left_surface;
        if previous != surface {
            let now = Instant::now();
            match (previous, surface) {
                (LeftSurface::Terminal, LeftSurface::Preview) => {
                    self.instrumentation.preview_entered_at = Some(now);
                    self.instrumentation.preview_open_latency = None;
                    self.instrumentation.preview_return_started = None;
                }
                (LeftSurface::Preview, LeftSurface::Terminal) => {
                    let open = self
                        .instrumentation
                        .preview_open_latency
                        .take()
                        .or_else(|| {
                            self.instrumentation
                                .preview_entered_at
                                .map(|started| now.saturating_duration_since(started))
                        })
                        .unwrap_or_default();
                    self.instrumentation.preview_open_latency = Some(open);
                    self.instrumentation.preview_return_started = Some(now);
                }
                _ => {}
            }
            self.left_surface = surface;
        }
        if let Some(terminal) = self.terminal.as_mut() {
            terminal.set_visible(self.visible && surface == LeftSurface::Terminal);
        }
    }
    /// Return from preview to the same live terminal with fresh focus. Closing
    /// clears the loaded preview: it reopens only by selecting the file in the
    /// Explorer again.
    pub fn close_preview(&mut self) {
        self.set_left_surface(LeftSurface::Terminal);
        // A pending document link card goes with the file view.
        self.url_open.prompt_mut().close_document();
        if let Some(explorer) = self.explorer.as_mut() {
            explorer.clear_preview();
        }
        self.git_diff.clear();
        drop_remote_file(
            &mut self.remote_file,
            &mut self.remote_file_root,
            self.remote.as_mut().map(|remote| &mut remote.workspace),
        );
        self.remote_diff = None;
        self.remote_pending_diff = None;
        if let Some(remote) = self.remote.as_mut() {
            if remote.workspace.projection().preview.is_some() {
                let _ = remote.workspace.close_preview();
            }
        }
    }

    /// Whether the open document has unsaved edits. A document kept open
    /// across a root change counts, wherever its file lives.
    pub fn has_unsaved_edits(&self) -> bool {
        self.explorer
            .as_ref()
            .is_some_and(ExplorerPane::has_unsaved_edits)
            || self
                .remote_file
                .as_ref()
                .is_some_and(crate::remote_file_view::RemoteFileView::is_dirty)
    }

    /// Path of the document with unsaved edits, for the quit prompt.
    pub fn unsaved_document_path(&self) -> Option<&Path> {
        self.explorer
            .as_ref()
            .and_then(ExplorerPane::unsaved_document_path)
            .or_else(|| {
                self.remote_file
                    .as_ref()
                    .filter(|file| file.is_dirty())
                    .map(crate::remote_file_view::RemoteFileView::display_path)
            })
    }

    /// Ask to close this workspace's tab. With unsaved edits the workspace's
    /// own unsaved-changes dialog opens; [`Self::take_close_tab_ready`] reports
    /// when the tab may close.
    pub fn request_close_tab(&mut self) {
        if let Some(explorer) = self.explorer.as_mut() {
            explorer.request_close_tab();
        } else if let Some(file) = self.remote_file.as_mut() {
            let outcome = file.request(crate::unsaved::Intent::CloseTab);
            self.drive_remote_file(outcome);
        }
    }

    /// Whether the user's choices let this workspace's tab close now.
    pub fn take_close_tab_ready(&mut self) -> bool {
        self.explorer
            .as_mut()
            .is_some_and(ExplorerPane::take_close_tab_ready)
            || std::mem::take(&mut self.remote_close_tab_ready)
    }

    /// Start saving the document with unsaved edits for the quit prompt.
    pub fn save_for_quit(&mut self) -> bool {
        if let Some(file) = self.remote_file.as_mut().filter(|file| file.is_dirty()) {
            let outcome = file.save_requested();
            self.drive_remote_file(outcome);
            return self
                .remote_file
                .as_ref()
                .is_some_and(crate::remote_file_view::RemoteFileView::is_saving);
        }
        self.explorer
            .as_mut()
            .is_some_and(ExplorerPane::save_for_quit)
    }

    /// Whether a save is being written for this workspace's document.
    pub fn save_in_flight(&self) -> bool {
        self.explorer
            .as_ref()
            .is_some_and(ExplorerPane::save_in_flight)
            || self
                .remote_file
                .as_ref()
                .is_some_and(crate::remote_file_view::RemoteFileView::is_saving)
    }

    /// Whether a save left this workspace's edits unsaved and the user needs
    /// to look at why.
    pub fn save_needs_attention(&self) -> bool {
        self.explorer
            .as_ref()
            .is_some_and(ExplorerPane::save_needs_attention)
            || self.remote_file.as_ref().is_some_and(|file| {
                matches!(
                    file.notice(),
                    Some(crate::unsaved::Notice::Conflict | crate::unsaved::Notice::SaveFailed(_))
                )
            })
    }

    /// Drop any in-flight preview timing when the preview is invalidated by a
    /// root transition instead of a user close. An auto-close is not a
    /// user-visible preview roundtrip and must not be reported as one.
    fn clear_preview_instrumentation(&mut self) {
        self.instrumentation.preview_entered_at = None;
        self.instrumentation.preview_open_latency = None;
        self.instrumentation.preview_return_started = None;
    }

    /// A root is no longer a safe base for the loaded preview: return the left
    /// surface to the terminal, clear the preview document and pending read,
    /// and mark the retained tree unavailable.
    fn invalidate_preview_for_unavailable_root(&mut self, detail: impl Into<String>) {
        if self
            .explorer
            .as_ref()
            .is_some_and(ExplorerPane::keeps_file_view_across_root_change)
        {
            // Unsaved edits are not the root's to discard: the document stays
            // open on its own path while the tree shows the problem.
            if let Some(explorer) = self.explorer.as_mut() {
                explorer.mark_root_unavailable(detail);
            }
            return;
        }
        self.close_preview();
        self.clear_preview_instrumentation();
        if let Some(explorer) = self.explorer.as_mut() {
            // Drain a queued open event as well as the loaded document so the
            // next UI pass cannot resurrect the stale preview.
            let _ = explorer.take_preview_opened();
            explorer.clear_preview();
            explorer.mark_root_unavailable(detail);
        }
    }
    /// Explicit workspace activation resets focus and IME, not PTY state.
    pub fn set_visible(&mut self, visible: bool) {
        let was_visible = self.visible;
        if was_visible != visible {
            self.visible = visible;
            if !visible {
                // Another workspace was selected: its list closes.
                if let Some(explorer) = self.explorer.as_mut() {
                    explorer.close_branch_list();
                }
                self.remote_branches.close();
            }
            if visible {
                self.instrumentation
                    .activation_started
                    .get_or_insert_with(Instant::now);
            } else {
                self.instrumentation.activation_started = None;
            }
        }
        if let Some(terminal) = self.terminal.as_mut() {
            terminal.set_visible(visible && self.left_surface == LeftSurface::Terminal);
        }
    }
    /// Whether this workspace can paint or receive UI input.
    pub fn is_visible(&self) -> bool {
        self.visible
    }
    /// Bounded runtime passes, including inactive workspaces.
    pub fn tick_count(&self) -> u64 {
        self.tick_count
    }
    /// Visible workspace paint passes (hidden polling never increments this).
    pub fn paint_count(&self) -> u64 {
        self.paint_count
    }

    /// Arm a paint-pass measurement from the UI entry point.
    ///
    /// This is called before the UI code runs, but it does not record any
    /// measurement yet. It registers one bounded egui end-of-pass callback (on
    /// first use) and marks the pass pending. The callback timestamps the point
    /// where this workspace has submitted all shapes; the next tick finalizes
    /// activation, explorer-layout, preview-return, hidden-grid, and
    /// cwd-to-root metrics from that timestamp. That keeps the numbers tied to
    /// paint submission rather than layout-entry time.
    pub(crate) fn record_paint(&mut self) {
        self.paint_count = self.paint_count.saturating_add(1);
        self.instrumentation.paint_explorer_visible =
            self.explorer_visible && self.explorer.is_some();
        self.instrumentation.paint_pending = true;
        self.register_paint_callback();
        if let Ok(mut submitted) = self.instrumentation.paint_submitted_at.lock() {
            *submitted = None;
        }
    }

    fn register_paint_callback(&mut self) {
        if self.instrumentation.paint_callback_registered {
            return;
        }
        let Some(ctx) = self.frame_ctx.as_ref() else {
            return;
        };
        let submitted = Arc::clone(&self.instrumentation.paint_submitted_at);
        // One callback per workspace for the process lifetime. Registering per
        // frame would grow egui's callback list without bound.
        ctx.on_end_pass(
            "made-workbench-paint",
            Arc::new(move |_ui| {
                if let Ok(mut slot) = submitted.lock() {
                    *slot = Some(Instant::now());
                }
            }),
        );
        self.instrumentation.paint_callback_registered = true;
    }

    /// Complete metrics for the pass armed by [`Self::record_paint`].
    ///
    /// Runs at the start of the next tick (after egui has submitted the frame)
    /// and in shutdown. Timestamps come from the end-of-pass callback.
    fn finalize_paint_metrics(&mut self) {
        if !self.instrumentation.paint_pending {
            return;
        }
        let Some(submitted_at) = self
            .instrumentation
            .paint_submitted_at
            .lock()
            .ok()
            .and_then(|mut slot| slot.take())
        else {
            // The callback has not run yet; keep the pass pending.
            return;
        };
        self.instrumentation.paint_pending = false;

        if let Some(terminal) = self.terminal.as_ref() {
            let grid_paints = terminal.grid_paint_count();
            let delta = grid_paints.saturating_sub(self.instrumentation.last_grid_paints);
            if delta > 0 {
                // The terminal reports whether each grid paint itself happened
                // while visible. A surface transition after a visible paint
                // (for example File -> preview in the same pass) is therefore
                // not misclassified as hidden work.
                if !terminal.last_grid_paint_visible() {
                    self.metrics.record_hidden_grid_paints(delta);
                }
                self.instrumentation.last_grid_paints = grid_paints;
            }
        }

        if let Some(started) = self.instrumentation.activation_started.take() {
            self.metrics
                .record_activation(submitted_at.saturating_duration_since(started));
        }
        if let Some(started) = self.instrumentation.layout_change_started.take() {
            self.metrics
                .record_explorer_layout(submitted_at.saturating_duration_since(started));
        }
        if self.instrumentation.preview_open_latency.is_none()
            && self.left_surface == LeftSurface::Preview
            && self
                .explorer
                .as_ref()
                .is_some_and(|explorer| explorer.preview_document().is_some())
        {
            if let Some(started) = self.instrumentation.preview_entered_at {
                // The first pass that actually paints the loaded preview.
                self.instrumentation.preview_open_latency =
                    Some(submitted_at.saturating_duration_since(started));
            }
        }
        if let Some(return_started) = self.instrumentation.preview_return_started.take() {
            let open = self
                .instrumentation
                .preview_open_latency
                .take()
                .unwrap_or_default();
            self.metrics.record_preview_roundtrip(
                open.saturating_add(submitted_at.saturating_duration_since(return_started)),
            );
        }
        if self.instrumentation.root_switch_origin == Some(RootSwitchOrigin::ShellCwd) {
            if self.instrumentation.paint_explorer_visible {
                if let Some(started) = self.instrumentation.cwd_root_started_at.take() {
                    self.metrics
                        .record_cwd_to_root(submitted_at.saturating_duration_since(started));
                }
            }
            // Keep a pending measurement while the explorer is hidden; the
            // first pass that actually paints it completes the metric.
            if self.instrumentation.cwd_root_started_at.is_none() {
                self.instrumentation.root_switch_origin = None;
            }
        }
    }

    /// Explorer pane, when the workspace is valid.
    pub fn explorer(&self) -> Option<&ExplorerPane> {
        self.explorer.as_ref()
    }

    /// Mutable explorer pane for explicit user actions and tests.
    pub fn explorer_mut(&mut self) -> Option<&mut ExplorerPane> {
        self.explorer.as_mut()
    }

    /// Workspace validation error from launch, if any.
    pub fn workspace_error(&self) -> Option<&WorkspaceError> {
        self.workspace_error.as_ref()
    }

    /// Terminal spawn error, if any.
    pub fn terminal_error(&self) -> Option<&str> {
        self.terminal_error.as_deref()
    }

    /// Latest worktree metadata.
    pub fn worktree(&self) -> Option<&WorktreeMetadata> {
        self.worktree.metadata.as_ref()
    }

    /// Worktree header label.
    pub fn worktree_label(&self) -> String {
        worktree_indicator(self.worktree.metadata.as_ref(), self.worktree.loading)
    }

    /// Active session identity from the follow coordinator.
    pub fn active_session(&self) -> Option<&crate::session_follow::FollowedSession> {
        self.follow
            .as_ref()
            .and_then(SessionFollowCoordinator::active_session)
    }

    /// The pane's URL confirmation card, if one is showing.
    pub fn url_card(&self) -> Option<&crate::url_open::UrlCard> {
        self.url_open.prompt().card()
    }

    /// The card about to be painted; its first paint arms Open.
    pub(crate) fn url_card_painted(&mut self, now: Instant) -> Option<crate::url_open::UrlCard> {
        self.url_open.prompt_mut().mark_painted(now).cloned()
    }

    /// Record whether this frame's card layout shows the whole host.
    pub(crate) fn set_url_card_reviewable(&mut self, reviewable: bool) {
        self.url_open
            .prompt_mut()
            .set_reviewable(reviewable, Instant::now());
    }

    /// Apply the user's card action. Open hands the URL to the host browser;
    /// Copy returns the text for the UI to put on the clipboard. Nothing else
    /// ever opens a URL.
    pub fn act_on_url_card(&mut self, action: crate::url_open::UrlCardAction) -> Option<String> {
        let effect = self.url_open.prompt_mut().act(action, Instant::now())?;
        self.apply_url_effect(effect)
    }

    /// The pane's document-origin card, which covers the file view.
    pub fn document_url_card(&self) -> Option<&crate::url_open::UrlCard> {
        self.url_open
            .prompt()
            .card_of(crate::url_open::CardSurface::Document)
    }

    /// Whether the document card takes keyboard focus now: once, when it
    /// appears.
    pub(crate) fn take_document_card_focus(&mut self) -> bool {
        self.url_open.prompt_mut().take_document_focus()
    }

    /// A dialog shows over the document card and owns the keyboard.
    pub(crate) fn cover_document_card(&mut self) {
        self.url_open.prompt_mut().cover_document();
    }

    /// A dialog shows in place of the document card.
    pub(crate) fn hide_document_card(&mut self) {
        self.url_open.prompt_mut().hide_document();
    }

    /// Drop the document card when its document is not in the file view any
    /// more. `serial` names the document there now.
    pub(crate) fn sync_document_card(&mut self, serial: u64) {
        if std::mem::replace(&mut self.document_card_serial, serial) != serial {
            self.url_open.prompt_mut().close_document();
        }
    }

    /// The document card about to be painted; its first paint arms Open.
    pub(crate) fn document_url_card_painted(
        &mut self,
        now: Instant,
    ) -> Option<crate::url_open::UrlCard> {
        self.url_open
            .prompt_mut()
            .mark_painted_of(crate::url_open::CardSurface::Document, now)
            .cloned()
    }

    /// Record whether this frame's document card shows the whole host.
    pub(crate) fn set_document_card_reviewable(&mut self, reviewable: bool) {
        self.url_open.prompt_mut().set_reviewable_of(
            crate::url_open::CardSurface::Document,
            reviewable,
            Instant::now(),
        );
    }

    /// The action keyboard focus is on in the document card.
    pub fn document_card_focus(&self) -> Option<crate::url_open::UrlCardAction> {
        self.url_open.prompt().document_focus()
    }

    /// Tab or Shift+Tab inside the document card.
    pub(crate) fn move_document_card_focus(&mut self, reverse: bool) {
        self.url_open.prompt_mut().move_document_focus(reverse);
    }

    /// Enter or Space inside the document card. Returns text to copy.
    pub(crate) fn activate_document_card_focus(&mut self) -> Option<String> {
        let effect = self
            .url_open
            .prompt_mut()
            .activate_document_focus(Instant::now())?;
        self.apply_url_effect(effect)
    }

    /// Apply a pointer action of the document card. Returns text to copy.
    pub fn act_on_document_card(
        &mut self,
        action: crate::url_open::UrlCardAction,
    ) -> Option<String> {
        let effect = self.url_open.prompt_mut().act_on(
            crate::url_open::CardSurface::Document,
            action,
            Instant::now(),
        )?;
        self.apply_url_effect(effect)
    }

    /// Escape inside the document card.
    pub(crate) fn escape_document_card(&mut self) {
        self.url_open.prompt_mut().escape_document(Instant::now());
    }

    /// Offer a web link the user activated in a rendered document. A URL the
    /// card cannot show safely is refused with a notice.
    pub fn offer_document_url(&mut self, url: &str) {
        let url = match made_platform::open_url::validate_url(url) {
            Ok(url) => url,
            Err(rejection) => {
                self.set_notice(crate::url_open::rejection_notice(url, rejection));
                return;
            }
        };
        let origin = if self.is_remote() {
            crate::url_open::UrlOrigin::Remote(self.remote_label().unwrap_or_default())
        } else {
            crate::url_open::UrlOrigin::Local
        };
        if self.url_open.offer_document(url, origin, Instant::now()) {
            self.note_url_card();
        }
    }

    fn apply_url_effect(&mut self, effect: crate::url_open::UrlEffect) -> Option<String> {
        match effect {
            crate::url_open::UrlEffect::Open(url) => {
                if made_platform::open_url(&url).is_err() {
                    self.diag
                        .log_mut()
                        .record(LogLevel::Warn, "default browser could not be started");
                    self.set_notice("The default browser could not be started.");
                }
                None
            }
            crate::url_open::UrlEffect::Copy(text) => {
                self.set_notice("Link copied.");
                Some(text)
            }
        }
    }

    /// Counts only: a URL never reaches diagnostics.
    fn note_url_card(&mut self) {
        let (shown, refused) = self.url_open.counts();
        self.diag.log_mut().record(
            LogLevel::Info,
            format!("URL open request awaiting confirmation ({shown} shown, {refused} refused on this tab)"),
        );
    }

    /// Current task notice, if one is still fresh.
    pub fn notice(&self) -> Option<&str> {
        self.pending_notice
            .as_ref()
            .filter(|(_, until)| Instant::now() < *until)
            .map(|(text, _)| text.as_str())
    }

    /// Record every frame regardless of activity. Used by the smoke run so its
    /// p95 describes the real render loop rather than the idle polling cadence.
    pub fn set_benchmark_frames(&mut self, enabled: bool) {
        self.benchmark_frames = enabled;
    }

    /// Set a transient status notice.
    pub fn set_notice(&mut self, notice: impl Into<String>) {
        let notice = sanitize_copy_text(&notice.into(), self.token(), 240);
        self.pending_notice = Some((notice, Instant::now() + NOTICE_TTL));
    }

    /// Request focus for a session from the session map.
    pub fn focus_session(&mut self, session_id: &str) {
        if self.remote.is_some() {
            let update = self
                .remote
                .as_mut()
                .and_then(|remote| remote.workspace.focus_session(session_id).ok());
            if update.is_none() {
                self.set_notice("That session is not in the remote map.");
            }
            return;
        }
        let Some(bridge) = session_bridge(self.integrations, &self.tab_states) else {
            let owner = crate::integrations::session_channel_label(self.integrations)
                .unwrap_or("the integration");
            let reason = format!("Focus is unavailable: {owner} is not connected.");
            self.set_notice(reason.clone());
            self.focus_unavailable = Some(reason);
            return;
        };
        self.focus_unavailable = None;
        let update = self.focus.request(bridge, session_id.to_owned());
        self.handle_focus_update(update);
    }

    /// Dismiss the visible focus error.
    pub fn dismiss_focus_error(&mut self) {
        self.focus.clear_error();
    }

    fn handle_focus_update(&mut self, update: FocusUpdate) {
        match update.outcome {
            FocusOutcome::Started => {
                self.diag.log_mut().record(
                    LogLevel::Info,
                    format!(
                        "focus requested{}",
                        update
                            .session_id
                            .as_ref()
                            .map(|session| format!(" for {session}"))
                            .unwrap_or_default()
                    ),
                );
                self.last_activity = Instant::now();
            }
            FocusOutcome::Succeeded => {
                self.integration.note_focus_succeeded();
                self.diag
                    .log_mut()
                    .record(LogLevel::Info, "focus request succeeded");
            }
            FocusOutcome::Failed | FocusOutcome::SendFailed => {
                if let Some(error) = &update.error {
                    if error.kind == FocusErrorKind::TimedOut {
                        self.integration.note_focus_timed_out();
                    } else {
                        self.integration.note_focus_failed(error.message.clone());
                    }
                    self.diag.log_mut().record(
                        LogLevel::Warn,
                        format!("focus request failed: {}", error.message),
                    );
                    self.set_notice(format!("Focus failed: {}", error.message));
                }
            }
            FocusOutcome::TimedOut => {
                self.integration.note_focus_timed_out();
                self.diag
                    .log_mut()
                    .record(LogLevel::Warn, "focus request timed out");
                self.set_notice("Focus failed: the request timed out.");
            }
            FocusOutcome::Busy => {
                self.set_notice("A focus request is already pending.");
            }
            FocusOutcome::Idle | FocusOutcome::Uncorrelated => {}
        }
        if update.state_refresh_triggered() {
            self.diag
                .log_mut()
                .record(LogLevel::Info, "requested a fresh session state");
        }
        self.last_activity = Instant::now();
    }

    /// Poll PTY, bridge, explorer, focus, and worktree work.
    pub fn is_remote(&self) -> bool {
        self.remote.is_some()
    }

    /// The SSH host of a remote tab from its own record snapshot: the saved
    /// display name and `[user@]host[:port]`.
    pub fn remote_host(&self) -> Option<(String, String)> {
        let metadata = self.remote.as_ref()?.snapshot.server().metadata();
        Some((
            metadata.display_name.clone(),
            crate::ssh_servers::host_address(metadata),
        ))
    }

    /// The host-bar state shape of a remote tab's transport while it is not
    /// connected: approval, reconnecting, disconnected or failed. `None` for a
    /// connected or local tab.
    pub fn remote_transport_glyph(&self) -> Option<crate::theme::HostStatusGlyph> {
        use crate::theme::HostStatusGlyph as G;
        let remote = self.remote.as_ref()?;
        match remote.phase {
            RemotePhase::Failed => Some(G::Failed),
            RemotePhase::NeedsConsent
            | RemotePhase::NeedsHostApproval
            | RemotePhase::NeedsUpdate => Some(G::ApprovalNeeded),
            RemotePhase::Connecting | RemotePhase::Staging | RemotePhase::AwaitingAttach => {
                Some(G::Connecting)
            }
            RemotePhase::Ready => (remote.workspace.connection()
                != crate::remote_workspace::ConnectionState::Connected)
                .then_some(G::NotConnected),
        }
    }

    pub fn remote_label(&self) -> Option<String> {
        self.remote
            .as_ref()
            .map(|remote| remote.snapshot.server().metadata().display_name.clone())
    }

    /// The remote shell's current directory, or the remote root before the
    /// shell reports one.
    pub fn remote_cwd_label(&self) -> Option<String> {
        let remote = self.remote.as_ref()?;
        let cwd = remote
            .workspace
            .shell_cwd()
            .unwrap_or_else(|| remote.workspace.root());
        cwd.to_utf8().ok().map(str::to_owned)
    }

    pub fn remote_path_label(&self) -> Option<String> {
        self.remote
            .as_ref()
            .and_then(|remote| remote.workspace.root().to_utf8().ok().map(str::to_owned))
    }

    pub fn remote_detail(&self) -> Option<&str> {
        self.remote.as_ref().map(|remote| remote.detail.as_str())
    }

    pub fn remote_authority(&self) -> Option<made_remote::protocol::AuthorityId> {
        self.remote
            .as_ref()
            .map(|remote| remote.snapshot.server().id())
    }

    pub fn remote_needs_consent(&self) -> bool {
        self.remote
            .as_ref()
            .is_some_and(|remote| matches!(remote.phase, RemotePhase::NeedsConsent))
    }

    /// A same-version companion mismatch is waiting for this attempt's own
    /// approval. Initial staging consent never authorizes changed bytes.
    pub fn remote_needs_update(&self) -> bool {
        self.remote
            .as_ref()
            .is_some_and(|remote| matches!(remote.phase, RemotePhase::NeedsUpdate))
    }

    pub fn remote_update_failed(&self) -> bool {
        self.remote.as_ref().is_some_and(|remote| {
            remote.update_failed && matches!(remote.phase, RemotePhase::NeedsUpdate)
        })
    }

    /// Sanitized target triple for the update card.
    pub fn remote_update_target(&self) -> Option<&str> {
        self.remote
            .as_ref()
            .and_then(|remote| remote.update_target.as_deref())
    }

    /// Whether approval of this attempt's update has started the fixed stage.
    pub fn remote_update_approved(&self) -> bool {
        self.remote
            .as_ref()
            .is_some_and(|remote| remote.update_approved)
    }

    pub fn remote_update_in_progress(&self) -> bool {
        self.remote.as_ref().is_some_and(|remote| {
            remote.update_approved && matches!(remote.phase, RemotePhase::Staging)
        })
    }

    /// Show a sanitized open failure on this tab. Does not start SSH.
    pub fn present_open_failure(
        &mut self,
        class: crate::remote_session::SshFailureClass,
        detail: impl Into<String>,
        fingerprint: Option<&str>,
    ) -> bool {
        if self.remote.is_none() {
            return false;
        }
        let shown = crate::remote_session::shown_failure(class, detail, fingerprint);
        self.apply_attempt_error(
            crate::ssh_servers::AttemptError {
                class: shown.class,
                detail: shown.detail,
                fingerprint: shown.fingerprint,
            },
            OpenRetry::Probe,
        );
        true
    }

    pub fn remote_needs_host_approval(&self) -> bool {
        self.remote
            .as_ref()
            .is_some_and(|remote| matches!(remote.phase, RemotePhase::NeedsHostApproval))
    }

    pub fn remote_host_fingerprint(&self) -> Option<&str> {
        self.remote
            .as_ref()
            .and_then(|remote| remote.host_fingerprint.as_deref())
    }

    pub fn approve_unknown_host(&mut self) {
        let retry = {
            let Some(remote) = self.remote.as_mut() else {
                return;
            };
            if !matches!(remote.phase, RemotePhase::NeedsHostApproval) {
                return;
            }
            remote.approved_fingerprint = remote.host_fingerprint.clone();
            remote.host_retry.take()
        };
        match retry {
            Some(OpenRetry::Probe) => self.retry_remote_probe(),
            Some(OpenRetry::Stage) => self.start_remote_stage(),
            Some(OpenRetry::Update) => {
                if let Some(remote) = self.remote.as_mut() {
                    remote.update_approved = true;
                    remote.update_failed = false;
                }
                self.start_remote_stage_with(true);
            }
            Some(OpenRetry::Companion) => self.spawn_remote_companion(),
            None => {}
        }
    }

    pub fn deny_unknown_host(&mut self) {
        self.cancel_remote_attempt("the remote host key is not in the app trust file");
    }

    /// The remote tab is still establishing its session: not a failure, and
    /// no terminal yet.
    pub fn remote_connecting(&self) -> bool {
        self.remote.as_ref().is_some_and(|remote| {
            matches!(
                remote.phase,
                RemotePhase::Connecting | RemotePhase::Staging | RemotePhase::AwaitingAttach
            )
        })
    }

    pub fn remote_can_reconnect(&self) -> bool {
        self.remote.as_ref().is_some_and(|remote| {
            remote.attached_once && matches!(remote.phase, RemotePhase::Failed)
        })
    }

    /// Approve only this attempt's same-version companion update. This is
    /// separate from initial staging consent and is never persisted. Approval
    /// starts the fixed update-mode stage; the companion still waits for a
    /// successful stage result.
    pub fn approve_remote_update(&mut self) -> bool {
        let approved = self
            .remote
            .as_ref()
            .is_some_and(|remote| matches!(remote.phase, RemotePhase::NeedsUpdate));
        if !approved {
            return false;
        }
        if let Some(remote) = self.remote.as_mut() {
            remote.update_approved = true;
            remote.update_failed = false;
            remote.prompt = None;
            crate::credential_cache::wipe_in_place(&mut remote.prompt_draft);
        }
        self.start_remote_stage_with(true);
        true
    }

    /// Retry a failed approved update. Refusal and cancellation never enter
    /// update mode.
    pub fn retry_remote_update(&mut self) -> bool {
        self.remote
            .as_ref()
            .is_some_and(|remote| remote.update_failed)
            && self.approve_remote_update()
    }

    /// Refuse or cancel the update. No update-mode stage is started, so no
    /// remote file is written or deleted by this action.
    pub fn refuse_remote_update(&mut self) {
        let pending = self
            .remote
            .as_ref()
            .is_some_and(|remote| matches!(remote.phase, RemotePhase::NeedsUpdate));
        if !pending {
            return;
        }
        if let Some(remote) = self.remote.as_mut() {
            remote.update_approved = false;
            remote.update_failed = false;
        }
        self.cancel_remote_attempt(
            "The companion update was not approved. Nothing was written or deleted, and no local shell was started.",
        );
    }

    /// Show an authentication card on an existing remote tab. Does not start SSH.
    pub fn present_remote_prompt(&mut self, text: impl Into<String>) -> bool {
        let Some(remote) = self.remote.as_mut() else {
            return false;
        };
        remote.prompt = Some(made_platform::ssh_askpass::PromptRequest {
            id: 1,
            text: text.into(),
            expires_at: Instant::now() + Duration::from_secs(60),
        });
        true
    }

    pub fn remote_auth(&self) -> Option<crate::remote_session::SshPromptClass> {
        self.remote.as_ref().and_then(|remote| {
            remote
                .prompt
                .as_ref()
                .map(|prompt| crate::remote_session::classify_prompt(&prompt.text))
        })
    }

    pub fn remote_prompt_id(&self) -> Option<u64> {
        self.remote
            .as_ref()
            .and_then(|remote| remote.prompt.as_ref().map(|prompt| prompt.id))
    }

    pub fn remote_prompt_draft(&mut self) -> Option<&mut String> {
        self.remote
            .as_mut()
            .and_then(|remote| remote.prompt.is_some().then_some(&mut remote.prompt_draft))
    }

    /// Persist consent outside this method. This only continues the launch.
    pub fn grant_remote_consent(&mut self) {
        let allowed = self
            .remote
            .as_ref()
            .is_some_and(|remote| matches!(remote.phase, RemotePhase::NeedsConsent));
        if !allowed {
            return;
        }
        if let Some(remote) = self.remote.as_mut() {
            remote.consent_granted = true;
            remote.consent_persist = true;
            remote.prompt = None;
        }
        self.start_remote_stage();
    }

    pub fn take_consent_persist(&mut self) -> Option<made_remote::protocol::AuthorityId> {
        let remote = self.remote.as_mut()?;
        if !remote.consent_persist {
            return None;
        }
        remote.consent_persist = false;
        Some(remote.snapshot.server().id())
    }

    pub fn deny_remote_consent(&mut self) {
        self.cancel_remote_attempt(
            "Provisioning was not approved. No remote files were written and no local shell was started.",
        );
    }

    pub fn submit_remote_auth(&mut self, accept: bool) {
        let Some(remote) = self.remote.as_mut() else {
            return;
        };
        let Some(prompt) = remote.prompt.take() else {
            return;
        };
        let class = crate::remote_session::classify_prompt(&prompt.text);
        let draft = std::mem::take(&mut remote.prompt_draft);
        // An expired prompt is never answered: OpenSSH stopped waiting.
        if crate::credential_cache::expired(&prompt) {
            crate::credential_cache::wipe(draft);
            return;
        }
        match class {
            crate::remote_session::SshPromptClass::ChangedHostKey { .. } => {
                self.cancel_remote_attempt("the remote host key changed and was refused");
            }
            crate::remote_session::SshPromptClass::UnknownHost { .. } => {
                if accept {
                    let answer =
                        made_platform::ssh_askpass::PromptAnswer::new(b"yes".to_vec()).ok();
                    let _ = self.deliver_remote_answer(prompt.id, answer);
                } else {
                    self.cancel_remote_attempt(
                        crate::remote_session::SshFailureClass::Cancelled.detail(),
                    );
                }
            }
            crate::remote_session::SshPromptClass::Secret { .. } => {
                if accept {
                    match made_platform::ssh_askpass::PromptAnswer::new(draft.as_bytes().to_vec()) {
                        Ok(answer) => {
                            // Held only once the attempt took it, and cached
                            // only once that attempt authenticates.
                            if self.deliver_remote_answer(prompt.id, Some(answer)) {
                                if let Some(remote) = self.remote.as_mut() {
                                    remote.secret.typed(&prompt, &draft);
                                }
                            }
                        }
                        Err(_) => {
                            if let Some(remote) = self.remote.as_mut() {
                                remote.prompt = Some(prompt);
                                remote.detail =
                                    "That answer was rejected locally. Nothing was sent."
                                        .to_owned();
                            }
                        }
                    }
                } else {
                    let _ = self.deliver_remote_answer(prompt.id, None);
                    if let Some(remote) = self.remote.as_mut() {
                        let cancelled = crate::remote_session::SshFailureClass::Cancelled;
                        remote.secret.failed(Some(cancelled));
                    }
                    self.cancel_remote_attempt(
                        crate::remote_session::SshFailureClass::Cancelled.detail(),
                    );
                }
            }
        }
        crate::credential_cache::wipe(draft);
    }

    pub fn reconnect_remote(&mut self) -> bool {
        let Some(remote) = self.remote.as_mut() else {
            return false;
        };
        if !remote.attached_once || !matches!(remote.phase, RemotePhase::Failed) {
            return false;
        }
        remote.session_open = crate::remote_session::SessionOpen::Reattach;
        remote.client_epoch = remote.workspace.identity().epoch.saturating_add(1);
        if remote.client_epoch == remote.workspace.identity().epoch {
            return false;
        }
        remote.phase = RemotePhase::Connecting;
        remote.detail =
            "Reconnecting. The previous session is not replaced until attach succeeds.".to_owned();
        remote.prompt = None;
        crate::credential_cache::wipe_in_place(&mut remote.prompt_draft);
        remote.attach_request = None;
        remote.deferred_shell_cwd = None;
        remote.workspace.disconnect();
        let snapshot = remote.snapshot.clone();
        remote.probe = Some(crate::ssh_servers::spawn_probe(
            crate::ssh_servers::ProbeRequest {
                ticket: crate::ssh_servers::ProbeTicket {
                    authority: snapshot.server().id(),
                    attempt: remote.client_epoch,
                },
                server: snapshot,
            },
        ));
        true
    }

    /// Hand the live client to a worker that sends Close and waits at most 2s.
    /// The UI thread does not wait. Call this before [`Self::shutdown`].
    pub fn take_remote_close(&mut self) -> Option<Receiver<crate::remote_session::CloseReport>> {
        let remote = self.remote.as_mut()?;
        remote.cancel.store(true, Ordering::Release);
        if let Some(probe) = remote.probe.as_ref() {
            probe.cancel();
        }
        if let Some(stage) = remote.stage.as_ref() {
            stage.cancel();
        }
        let (tx, rx) = mpsc::channel();
        if let Some(client) = remote.client.take() {
            // Only what the user confirmed goes before the close, and requests
            // that a busy server has not answered leave it room. An attachment
            // goes out first: a close means nothing without it.
            if remote.attach_request.is_none() {
                let _ = client.reset_for_close();
                while let Some(command) = remote.workspace.next_command() {
                    if made_remote::client::confirmed_write(&command.operation) {
                        let _ = client.request(command.operation, None);
                    }
                }
            }
            let _ = thread::Builder::new()
                .name("made-ssh-close".to_owned())
                .spawn(move || {
                    let report = crate::remote_session::await_close(client);
                    let _ = tx.send(report);
                });
            return Some(rx);
        }
        if remote.attached_once
            && remote.workspace.close_state() != crate::remote_workspace::CloseState::Confirmed
        {
            let _ = tx.send(crate::remote_session::CloseReport::Unconfirmed);
            return Some(rx);
        }
        None
    }

    /// Hand an answer to the attempt that is running; whether it took it.
    fn deliver_remote_answer(
        &mut self,
        id: u64,
        answer: Option<made_platform::ssh_askpass::PromptAnswer>,
    ) -> bool {
        let Some(remote) = self.remote.as_mut() else {
            return false;
        };
        if let Some(probe) = remote.probe.as_ref() {
            return probe.answer(id, answer);
        }
        if let Some(stage) = remote.stage.as_ref() {
            return stage.answer(id, answer);
        }
        remote
            .client
            .as_ref()
            .is_some_and(|client| client.answer_prompt(id, answer).is_ok())
    }

    fn cancel_remote_attempt(&mut self, detail: &str) {
        let Some(remote) = self.remote.as_mut() else {
            return;
        };
        remote.cancel.store(true, Ordering::Release);
        if let Some(probe) = remote.probe.as_ref() {
            probe.cancel();
        }
        if let Some(stage) = remote.stage.as_ref() {
            stage.cancel();
        }
        if let Some(client) = remote.client.take() {
            client.disconnect();
        }
        remote.probe = None;
        remote.stage = None;
        remote.client_rx = None;
        remote.prompt = None;
        crate::credential_cache::wipe_in_place(&mut remote.prompt_draft);
        remote.secret.failed(None);
        remote.phase = RemotePhase::Failed;
        remote.detail = detail.to_owned();
        remote.update_approved = false;
        remote.update_failed = false;
        remote.update_target = None;
    }

    pub fn remote_connection(&self) -> Option<crate::remote_workspace::ConnectionState> {
        self.remote
            .as_ref()
            .map(|remote| remote.workspace.connection())
    }

    pub fn remote_integration(&self) -> Option<crate::remote_workspace::IntegrationState> {
        self.remote
            .as_ref()
            .map(|remote| remote.workspace.integration())
    }

    // BEGIN remote-path (AIA-02)
    /// Whether this remote tab presents OpenCode: the owning remote
    /// integration is connected through the attached session, or a directly
    /// launched remote OpenCode process is still alive before its first
    /// plugin handshake. A reported remote integration exit ends the direct
    /// launch's branding. Never reads host integration or process state.
    pub(crate) fn remote_opencode_active(&self) -> bool {
        let Some(remote) = self.remote.as_ref() else {
            return false;
        };
        if remote.workspace.connection() != crate::remote_workspace::ConnectionState::Connected {
            return false;
        }
        let integration = remote.workspace.integration();
        integration == crate::remote_workspace::IntegrationState::Connected
            || (remote.opencode
                && integration != crate::remote_workspace::IntegrationState::Unavailable)
    }

    /// Whether the tab's remote Grok state currently justifies Grok Build
    /// branding: the tab's managed child is a living grok process, or at
    /// least one open Grok session is owned by this tab's process ancestry.
    /// OpenCode branding is decided by the caller; this only reports the
    /// remote Grok projection. Never reads host process state.
    pub(crate) fn remote_grok_running(&self) -> bool {
        self.remote_projection()
            .and_then(|projection| projection.grok.as_ref())
            .is_some_and(|snapshot| snapshot.running || !snapshot.sessions.is_empty())
    }

    /// The companion's explicit hook tier, independent of session activity.
    fn remote_grok_hooks_ready(&self) -> Option<bool> {
        self.remote
            .as_ref()
            .and_then(|remote| remote.workspace.grok_hooks_ready())
    }

    /// The owning tab's own launch-probe Grok detection. The host PATH is
    /// never consulted; a tab without a finished probe reports undetected.
    pub(crate) fn remote_grok_detected(&self) -> bool {
        self.remote
            .as_ref()
            .is_some_and(|remote| remote.grok_detected)
    }

    /// Record the tab's own remote detection after its launch probe finishes.
    /// Test-only seam: record the resolved remote target without a live probe.
    /// Production sets this from the server's own capabilities.
    pub fn hold_remote_target(&mut self, target: impl Into<String>) {
        if let Some(remote) = self.remote.as_mut() {
            remote.remote_target = Some(target.into());
        }
    }

    pub(crate) fn set_remote_grok_detection(&mut self, detected: bool) {
        if let Some(remote) = self.remote.as_mut() {
            remote.grok_detected = detected;
        }
    }

    /// Whether the tab's SSH transport is down: the attempt failed or the
    /// attached session is disconnected. Transport failure outranks every
    /// remote Grok claim in diagnostics.
    pub(crate) fn remote_transport_failed(&self) -> bool {
        self.remote.as_ref().is_some_and(|remote| {
            matches!(remote.phase, RemotePhase::Failed | RemotePhase::NeedsUpdate)
                || remote.workspace.connection()
                    == crate::remote_workspace::ConnectionState::Disconnected
        })
    }

    /// The owning tab's own bounded failure sentence when opening failed.
    /// About reports this instead of the generic transport row so a vanished
    /// grok, stage, companion or launch failure keeps its actual reason.
    pub(crate) fn remote_failure_detail(&self) -> Option<&str> {
        self.remote
            .as_ref()
            .filter(|remote| matches!(remote.phase, RemotePhase::Failed | RemotePhase::NeedsUpdate))
            .map(|remote| remote.detail.as_str())
    }

    /// The owning tab's own resolved remote target triple, once its launch
    /// probe reported one.
    pub(crate) fn remote_target(&self) -> Option<&str> {
        self.remote
            .as_ref()
            .and_then(|remote| remote.remote_target.as_deref())
    }

    /// Whether this tab's private companion was staged or verified in this
    /// launch. The automatic Grok installer needs that helper on the server.
    pub(crate) fn remote_companion_provisioned(&self) -> bool {
        self.remote
            .as_ref()
            .is_some_and(|remote| remote.companion_provisioned)
    }

    /// Whether the tab's SSH session is attached and current.
    pub(crate) fn remote_attached(&self) -> bool {
        self.remote.as_ref().is_some_and(|remote| {
            matches!(remote.phase, RemotePhase::Ready)
                && remote.workspace.connection()
                    == crate::remote_workspace::ConnectionState::Connected
        })
    }

    /// Remote Grok session dots in attachment order, mapped with the local
    /// idle/working/attention treatment (`error` shows as attention). Empty
    /// when no owned Grok projection is current for this tab.
    pub(crate) fn remote_grok_activities(&self) -> Vec<SessionActivity> {
        let Some(snapshot) = self
            .remote_projection()
            .and_then(|projection| projection.grok.as_ref())
            .cloned()
        else {
            return Vec::new();
        };
        let mut sessions = snapshot.sessions;
        sessions.sort_by_key(|session| session.opened_at);
        sessions
            .into_iter()
            .map(|session| match session.activity {
                made_remote::protocol::GrokActivity::Idle => SessionActivity::Idle,
                made_remote::protocol::GrokActivity::Working => SessionActivity::Busy,
                made_remote::protocol::GrokActivity::Attention
                | made_remote::protocol::GrokActivity::Error => SessionActivity::Attention,
            })
            .collect()
    }
    // END remote-path

    pub fn remote_projection(&self) -> Option<&crate::remote_workspace::WorkspaceProjection> {
        self.remote
            .as_ref()
            .map(|remote| remote.workspace.projection())
    }

    pub(crate) fn remote_explorer_ui(
        &mut self,
        ui: &mut egui::Ui,
        root: &made_remote::protocol::RemotePath,
        layout: &crate::theme::Layout,
        scope: egui::Id,
        native_backdrop: bool,
    ) -> Vec<crate::explorer_view::RemoteExplorerAction> {
        let Some(remote) = self.remote.as_ref() else {
            return Vec::new();
        };
        // A helper that cannot run file operations (or has not said yet) says
        // so in the menu, in words that name no program.
        self.remote_file_ops.set_unavailable(
            (!remote
                .workspace
                .features()
                .is_some_and(|features| features.file_ops))
            .then_some(crate::remote_workspace::NEEDS_UPDATED_HELPER),
        );
        self.remote_file_ops.begin_frame();
        let unsaved = self
            .remote_file
            .as_ref()
            .filter(|file| file.is_dirty())
            .map(|file| file.display_path().to_path_buf());
        let loses_unsaved = move |path: &Path| {
            unsaved
                .as_deref()
                .is_some_and(|open| open.starts_with(path))
        };
        crate::explorer_view::remote_explorer_ui_with(
            ui,
            root,
            remote.workspace.projection(),
            layout,
            crate::explorer_view::RemoteExplorerOptions {
                scope,
                native_backdrop,
                allow_root_retry: remote.workspace.connection()
                    == crate::remote_workspace::ConnectionState::Connected,
            },
            &mut self.remote_explorer_cache,
            crate::explorer_view::RemoteExplorerExtras {
                branches: Some(&mut self.remote_branches),
                discards: Some(&mut self.remote_discards),
                file_ops: Some(crate::explorer_view::RemoteOpsContext {
                    ops: &mut self.remote_file_ops,
                    loses_unsaved: &loses_unsaved,
                }),
            },
        )
    }

    /// Whether the open remote file outlives the preview of it: it was kept
    /// across a root change, or had unsaved edits when the preview went.
    fn keeps_remote_file(&self) -> bool {
        self.remote_file
            .as_ref()
            .is_some_and(|file| file.owner().is_some() || file.is_kept())
    }

    /// Names what the remote file view shows: another file, a diff or nothing
    /// has another.
    pub(crate) fn remote_file_view_serial(&self) -> u64 {
        if self.remote_diff.is_some() {
            return 0;
        }
        self.remote_file
            .as_ref()
            .map_or(0, crate::remote_file_view::RemoteFileView::serial)
    }

    /// Whether a link revealed a folder the explorer should show.
    pub(crate) fn take_remote_reveal_request(&mut self) -> bool {
        std::mem::take(&mut self.remote_reveal_requested)
    }

    pub fn remote_has_preview(&self) -> bool {
        self.remote_diff.is_some()
            || self.remote_file.is_some()
            || self
                .remote
                .as_ref()
                .is_some_and(|remote| remote.workspace.projection().preview.is_some())
    }

    fn sync_remote_preview(&mut self) {
        use crate::remote_workspace::Freshness;
        let Some(remote) = self.remote.as_ref() else {
            self.remote_preview.clear();
            return;
        };
        let projection = remote.workspace.projection();
        if let Some(file) = self.remote_file.as_mut() {
            file.note_preview(projection.preview.is_some());
        }
        let Some(preview) = projection.preview.as_ref() else {
            if !self.keeps_remote_file() {
                self.remote_preview.clear();
            }
            return;
        };
        let key = RemotePreviewKey {
            path: preview.path.clone(),
            freshness: preview.freshness,
            len: preview.data.len(),
            revision: projection.preview_revision,
        };
        let key_changed = self.remote_preview.key.as_ref() != Some(&key);
        if key_changed {
            let same_path = self
                .remote_preview
                .key
                .as_ref()
                .is_some_and(|old| old.path == preview.path);
            if !same_path {
                self.remote_preview.document = None;
                self.remote_preview.document_key = None;
            }
            self.remote_preview.key = Some(key.clone());
        }
        if preview.freshness != Freshness::Current {
            return;
        }
        let Some(kind) = preview.kind else {
            return;
        };
        if !key_changed
            && (self.remote_preview.pending.as_ref() == Some(&key)
                || self.remote_preview.document_key.as_ref() == Some(&key))
        {
            return;
        }
        let _ = self
            .remote_preview
            .request(key, preview.path.clone(), kind, preview.data.clone());
    }

    pub(crate) fn remote_preview_ui(
        &mut self,
        ui: &mut egui::Ui,
        layout: &crate::theme::Layout,
    ) -> PreviewUiAction {
        let editing = self
            .remote_file
            .as_ref()
            .is_some_and(crate::remote_file_view::RemoteFileView::is_dirty);
        self.remote_preview.poll(editing);
        self.sync_remote_preview();
        if self.remote_diff.is_some() {
            return self.remote_diff_ui(ui, layout);
        }
        if let Some(file) = self.remote_file.as_mut() {
            file.poll();
        }
        // A file kept open across an automatic root change outlives the
        // preview the workspace cleared with the old root, and one with unsaved
        // edits the preview a lost connection cleared.
        let retained = self.keeps_remote_file();
        let Some(remote) = self.remote.as_ref() else {
            return PreviewUiAction::Close;
        };
        let projection_preview = remote.workspace.projection().preview.as_ref();
        if projection_preview.is_none() && !retained {
            return PreviewUiAction::Close;
        }
        let path = self
            .remote_file
            .as_ref()
            .map(|file| file.path().clone())
            .or_else(|| projection_preview.map(|preview| preview.path.clone()));
        let Some(path) = path else {
            return PreviewUiAction::Close;
        };
        let full = crate::explorer_view::remote_path_text(&path);
        let name = crate::explorer_view::remote_file_name(&path);
        let has_document = self.remote_preview.document.is_some();
        let (mut loading, mut error) = match projection_preview {
            Some(preview) => remote_preview_loading_and_error(
                preview,
                has_document,
                self.remote_preview.pending.is_some(),
            ),
            None => (false, None),
        };
        // An image nothing would tell of a change to says so over its picture.
        if error.is_none() && remote.workspace.preview_unverified() {
            error = Some(PREVIEW_STALE.to_owned());
        }
        // A media file on a helper that cannot read it says so, in words that
        // name no program.
        if self.remote_file.is_some() {
            let features = remote.workspace.features();
            let media = made_explorer::media::classify(&PathBuf::from(&full)).is_some();
            if media && features.is_some_and(|features| !features.media) {
                error = Some(crate::remote_workspace::NEEDS_UPDATED_HELPER.to_owned());
                loading = false;
            }
        }
        // Reading a shown document again does not take its rendering away.
        if self
            .remote_file
            .as_ref()
            .is_some_and(|file| file.doc_mode().is_some())
        {
            loading &= !has_document;
        }
        let scope = egui::Id::unique(("made-remote-preview", self.pane_id()));
        let ids = crate::explorer_view::FileViewIds {
            base: crate::explorer_view::PreviewCardIds {
                focus: scope.with("preview-focus"),
                close: scope.with(("preview-action", "Close")),
                refresh: scope.with(("preview-action", "Refresh")),
                copy: scope.with(("preview-action", "Copy path")),
            },
            save: scope.with(("preview-action", "Save")),
            unsaved: scope.with("unsaved"),
            editor: scope.with("editor"),
        };
        let paste = || {
            use made_platform::Platform;
            made_platform::host_platform()
                .clipboard()
                .ok()?
                .get_text()
                .ok()
        };
        let focus_pending = self.remote_preview_focus_pending;
        let cannot_save_text = self
            .remote
            .as_ref()
            .and_then(|remote| remote.workspace.features())
            .is_some_and(|features| !features.editing)
            && self
                .remote_preview
                .document
                .as_ref()
                .is_some_and(crate::explorer_view::PreviewDocument::is_text);
        let base = crate::explorer_view::PreviewCardState {
            path_name: Some(&name),
            path_full: Some(&full),
            document: self.remote_preview.document.as_ref(),
            loading,
            error: error.as_deref(),
            focus_pending,
        };
        let card_open = self.document_url_card().is_some();
        let mut link = None;
        let mut raw = None;
        let result = if let Some(file) = self.remote_file.as_mut() {
            // A text file on a helper that cannot save says so, in words that
            // name no program.
            let helper_notice =
                cannot_save_text.then_some(crate::unsaved::Notice::NeedsUpdatedHelper);
            let notice = file.notice().cloned().or(helper_notice);
            // A document link card owns the keyboard while it shows.
            let interactive = !file.blocks_input() && !card_open;
            let read_only_label = file.read_only_text() && !file.is_editing();
            let file_size = file.file_size();
            let revision = self
                .remote_preview
                .document_key
                .as_ref()
                .map_or(0, |key| key.revision);
            file.sync_markup(self.remote_preview.document.as_ref(), revision);
            let (editor, media, markup) = file.all_parts();
            crate::explorer_view::file_view_card_ui(
                ui,
                crate::explorer_view::FileViewCard {
                    base,
                    ids,
                    editor,
                    file_size,
                    read_only_label,
                    interactive,
                    paste: &paste,
                    notice: notice.as_ref(),
                    media,
                    markup: markup.map(|markup| crate::explorer_view::MarkupParts {
                        view: &mut markup.view,
                        mode: &mut markup.mode,
                        link: &mut link,
                        raw: Some(&mut raw),
                    }),
                },
                layout,
            )
        } else {
            // A helper that predates editing: the read-only preview as before.
            crate::explorer_view::preview_card_ui(ui, base, ids.base, layout)
        };
        self.remote_preview_focus_pending = false;
        if let Some(link) = link {
            self.follow_remote_link(link, raw.as_deref());
        }
        if result.copy_path {
            ui.ctx().copy_text(sanitize_display(&full, 4096));
            self.diag
                .log_mut()
                .record(LogLevel::Info, "preview path copied");
        }
        let mut close = false;
        if let Some(action) = result.notice_action {
            if let Some(file) = self.remote_file.as_mut() {
                let outcome = file.answer_notice(action);
                close |= self.drive_remote_file(outcome);
            }
        }
        if result.save {
            if let Some(file) = self.remote_file.as_mut() {
                let outcome = file.save_requested();
                close |= self.drive_remote_file(outcome);
            }
        }
        if result.refresh {
            match self.remote_file.as_mut() {
                Some(file) => {
                    file.refresh_images();
                    let outcome = file.request(crate::unsaved::Intent::Refresh);
                    close |= self.drive_remote_file(outcome);
                }
                None => {
                    if let Some(remote) = self.remote.as_mut() {
                        let _ = remote.workspace.refresh_preview();
                    }
                }
            }
        }
        if result.surface == PreviewUiAction::Close {
            match self.remote_file.as_mut() {
                Some(file) => {
                    let outcome = file.request(crate::unsaved::Intent::Close);
                    close |= self.drive_remote_file(outcome);
                }
                None => close = true,
            }
        }
        if close {
            ui.ctx()
                .memory_mut(|memory| memory.surrender_focus(scope.with("preview-focus")));
            if let Some(remote) = self.remote.as_mut() {
                let _ = remote.workspace.close_preview();
            }
            self.remote_preview.clear();
            drop_remote_file(
                &mut self.remote_file,
                &mut self.remote_file_root,
                self.remote.as_mut().map(|remote| &mut remote.workspace),
            );
            return PreviewUiAction::Close;
        }
        PreviewUiAction::None
    }

    /// Act on a link activated in the rendered remote document. A web link is
    /// offered on the pane's card; where a relative one leads is asked of the
    /// server, which alone can tell; anything else leaves a notice.
    fn follow_remote_link(
        &mut self,
        link: crate::rendered_view::LinkActivation,
        raw: Option<&str>,
    ) {
        use crate::rendered_view::LinkActivation;
        let asked = self
            .remote_file
            .as_ref()
            .zip(raw)
            .and_then(|(file, raw)| file.link_request(raw));
        match (asked, link) {
            (_, LinkActivation::Web(url)) => self.offer_document_url(&url),
            (Some(Ok(request)), _) => {
                let sent = self
                    .remote
                    .as_mut()
                    .map(|remote| remote.workspace.follow_link(request));
                if let Some(Err(error)) = sent {
                    self.set_notice(error.reason());
                }
            }
            (_, LinkActivation::Notice(message)) => self.set_notice(message),
            (_, LinkActivation::File(_)) => self.set_notice("This link target is not valid."),
        }
    }

    /// Act on where a relative link of the remote document leads. The answer
    /// was checked to be the one to its request, inside the document's root.
    fn apply_remote_link(
        &mut self,
        document: &made_remote::protocol::RemotePath,
        answer: made_remote::protocol::LinkAnswer,
        fragment: Option<String>,
    ) {
        use made_remote::protocol::LinkAnswer;
        let Some(file) = self
            .remote_file
            .as_mut()
            .filter(|file| file.path() == document)
        else {
            return;
        };
        let Some(remote) = self.remote.as_mut() else {
            return;
        };
        match answer {
            LinkAnswer::File { path } if &path == document => file.scroll_to(fragment),
            // A document kept open after the root changed: the file view opens
            // only files of the current root.
            LinkAnswer::File { path } | LinkAnswer::Folder { path }
                if !remote.workspace.opens(&path) =>
            {
                self.set_notice(crate::explorer_view::LINK_OUTSIDE_FOLDER);
            }
            LinkAnswer::File { path } => {
                self.open_remote_files(vec![RemoteOpenAs {
                    path,
                    mode: crate::rendered_view::DocMode::Rendered,
                    anchor: fragment,
                }]);
            }
            LinkAnswer::Folder { path } => {
                if remote.workspace.reveal(&path).is_ok() {
                    self.remote_reveal_requested = true;
                }
            }
            LinkAnswer::OutsideRoot => {
                self.set_notice("This link points outside the workspace and was not opened.");
            }
            LinkAnswer::Missing => self.set_notice("The linked file does not exist."),
            LinkAnswer::Unsupported => self.set_notice("The linked file could not be read."),
        }
    }

    /// Why a link of the remote document was not followed.
    fn remote_link_failed(&mut self, code: made_remote::protocol::ErrorCode) {
        use made_remote::protocol::ErrorCode;
        self.set_notice(match code {
            ErrorCode::SessionLost | ErrorCode::Timeout => {
                crate::remote_workspace::REASON_CONNECTION_LOST
            }
            ErrorCode::Unauthorized => "This link points outside the workspace and was not opened.",
            ErrorCode::InvalidRequest => {
                "The server's answer to this link was not valid, so it was not opened."
            }
            _ => "The linked file could not be read.",
        });
    }

    /// The diff of a remote change in the file view's place: the same card as
    /// the local diff, fed by the server's text.
    fn remote_diff_ui(
        &mut self,
        ui: &mut egui::Ui,
        layout: &crate::theme::Layout,
    ) -> PreviewUiAction {
        let scope = egui::Id::unique(("made-remote-diff", self.pane_id()));
        let ids = crate::diff_view::DiffIds {
            focus: scope.with("diff-focus"),
            close: scope.with(("diff-action", "Close")),
            copy: scope.with(("diff-action", "Copy path")),
            unified: scope.with(("diff-action", "Unified")),
            side_by_side: scope.with(("diff-action", "Side by side")),
            open_file: scope.with(("diff-action", "Open file")),
        };
        let focus_pending = std::mem::take(&mut self.remote_preview_focus_pending);
        let Some(diff) = self.remote_diff.as_mut() else {
            return PreviewUiAction::Close;
        };
        let painted = crate::diff_view::diff_card_ui(
            ui,
            crate::diff_view::DiffCard {
                view: &mut diff.view,
                ids,
                focus_pending,
                scope,
            },
            layout,
        );
        let path = diff.target.path.clone();
        if painted.copy_path {
            ui.ctx().copy_text(sanitize_display(
                &crate::explorer_view::remote_path_text(&path),
                4096,
            ));
            self.diag
                .log_mut()
                .record(LogLevel::Info, "diff path copied");
        }
        if painted.open_file {
            // The working-tree file on the server, in the file view.
            self.remote_open_as = None;
            self.start_remote_file(path);
            return PreviewUiAction::None;
        }
        if painted.close {
            self.remote_diff = None;
            return PreviewUiAction::Close;
        }
        PreviewUiAction::None
    }

    /// The unsaved-changes dialog of the open remote file, while it asks.
    pub(crate) fn remote_file_prompt_view(&self) -> Option<crate::explorer_view::PromptView> {
        let file = self.remote_file.as_ref()?;
        Some(crate::explorer_view::PromptView {
            file_name: crate::explorer_view::remote_file_name(file.path()),
            intent: file.prompt()?.clone(),
        })
    }

    /// The user answered the unsaved-changes dialog of the remote file.
    pub(crate) fn answer_remote_file_prompt(&mut self, choice: crate::unsaved::Choice) {
        if let Some(file) = self.remote_file.as_mut() {
            let outcome = file.choose(choice);
            self.drive_remote_file(outcome);
        }
    }

    /// Carry out what the unsaved-edit rulebook decided for the remote file,
    /// including a write it asked for. `true` when the file view is to close.
    fn drive_remote_file(&mut self, outcome: crate::remote_file_view::Outcome) -> bool {
        use crate::remote_file_view::Outcome;
        let mut close = false;
        let mut outcome = outcome;
        for _ in 0..8 {
            match outcome {
                Outcome::None => {}
                Outcome::Close => close = true,
                Outcome::Open(path) => self.start_remote_file(path),
                Outcome::Reload => {
                    if let Some(remote) = self.remote.as_mut() {
                        let _ = remote.workspace.refresh_preview();
                    }
                }
                Outcome::CloseTab => self.remote_close_tab_ready = true,
                Outcome::Diff(_) => self.start_remote_diff(),
            }
            outcome = match (self.remote_file.as_mut(), self.remote.as_mut()) {
                (Some(file), Some(remote)) => file.begin_save(&mut remote.workspace),
                _ => Outcome::None,
            };
            if outcome == Outcome::None {
                break;
            }
        }
        close
    }

    /// Open `path` in the file view, replacing the current one. The caller has
    /// already settled any unsaved edits of the file being replaced.
    fn start_remote_file(&mut self, path: made_remote::protocol::RemotePath) {
        let Some(remote) = self.remote.as_mut() else {
            return;
        };
        if remote.workspace.open_file(path.clone()).is_ok() {
            self.remote_diff = None;
            self.remote_file_root = Some(remote.workspace.owning_root());
            let open_as = self.remote_open_as.take_if(|open| open.path == path);
            let mut file = crate::remote_file_view::RemoteFileView::new(path);
            if let Some(open) = open_as {
                file.set_doc_mode(open.mode);
                file.scroll_to(open.anchor);
            }
            self.remote_file = Some(file);
            self.remote_preview.clear();
            self.remote_preview_focus_pending = true;
        }
    }

    /// What a finished file operation means for the tree and the open file:
    /// the folders concerned are read again, the new entry is selected, and
    /// the file view follows a moved file or leaves a deleted one.
    fn apply_remote_tree_effects(&mut self, effects: Vec<crate::explorer_file_ops::TreeEffect>) {
        use crate::explorer_file_ops::TreeEffect;
        use made_remote::protocol::RemotePath;
        let remote_of = crate::explorer_file_ops::remote_from_display;
        let parent_of = |path: &RemotePath| {
            let bytes = path.as_bytes();
            let cut = bytes.iter().rposition(|byte| *byte == b'/')?;
            RemotePath::new(if cut == 0 {
                b"/".to_vec()
            } else {
                bytes[..cut].to_vec()
            })
            .ok()
        };
        for effect in effects {
            let Some(remote) = self.remote.as_mut() else {
                return;
            };
            match effect {
                TreeEffect::ExpandFolder(dir) => {
                    if let Some(path) = self.remote_explorer_cache.remote_path(&dir) {
                        if &path != remote.workspace.root() {
                            let _ = remote.workspace.expand(path);
                        }
                    }
                }
                TreeEffect::Created { path, kind } => {
                    let Some(created) = remote_of(&path) else {
                        continue;
                    };
                    if let Some(parent) = parent_of(&created) {
                        let _ = remote.workspace.load_directory(parent);
                    }
                    let _ = remote.workspace.select(created.clone());
                    if kind == made_explorer::tree::EntryKind::Directory {
                        let _ = remote.workspace.expand(created);
                    } else {
                        self.remote_open_after_ops.push(created);
                    }
                }
                TreeEffect::Moved { from, to } => {
                    let (Some(from), Some(to)) = (remote_of(&from), remote_of(&to)) else {
                        continue;
                    };
                    for parent in [parent_of(&from), parent_of(&to)].into_iter().flatten() {
                        let _ = remote.workspace.load_directory(parent);
                    }
                    let _ = remote.workspace.select(to.clone());
                    remote.workspace.retarget_file(&from, &to);
                    if let Some(file) = self.remote_file.as_mut() {
                        file.retarget(&from, &to);
                    }
                }
                TreeEffect::Deleted { path } => {
                    let Some(deleted) = remote_of(&path) else {
                        continue;
                    };
                    if let Some(parent) = parent_of(&deleted) {
                        let _ = remote.workspace.load_directory(parent);
                    }
                    // The open file inside it goes, edits included: the
                    // confirmation said so.
                    if self
                        .remote_file
                        .as_ref()
                        .is_some_and(|file| file.path().is_within(&deleted))
                    {
                        drop_remote_file(
                            &mut self.remote_file,
                            &mut self.remote_file_root,
                            Some(&mut remote.workspace),
                        );
                        let _ = remote.workspace.close_preview();
                    }
                }
                TreeEffect::PartiallyDeleted { path } => {
                    if let Some(parent) = remote_of(&path).as_ref().and_then(parent_of) {
                        let _ = remote.workspace.load_directory(parent);
                    }
                }
            }
        }
    }

    /// Run what Undo in the git view asked for on the server, and show what
    /// came back. One write at a time in a tab, whatever root it was started
    /// under: a branch write and a discard exclude each other.
    fn sync_remote_discards(&mut self, now: Instant) {
        let Some(remote) = self.remote.as_mut() else {
            return;
        };
        let unsaved = self
            .remote_file
            .as_ref()
            .filter(|file| file.is_dirty())
            .map(|file| file.path().clone());
        self.remote_discards
            .sync(&mut remote.workspace, unsaved.as_ref(), now);
        self.remote_branches.set_shared_busy(
            self.remote_discards.model().is_busy() || remote.workspace.writes_elsewhere(),
        );
    }

    /// Paint the Undo all dialog of an SSH workspace over `body` and apply what
    /// the user chose.
    pub(crate) fn remote_discard_dialog_ui(
        &mut self,
        ui: &mut egui::Ui,
        body: egui::Rect,
        layout: &crate::theme::Layout,
        scope: egui::Id,
    ) {
        use crate::git_discard_view::{DialogChoice, DiscardIds};
        let model = self.remote_discards.model_mut();
        if !model.dialog_open() {
            return;
        }
        match model
            .dialog_ui(ui, body, layout, &DiscardIds::new(scope))
            .choice
        {
            Some(DialogChoice::UndoAll) => {
                model.confirm_undo_all();
            }
            Some(DialogChoice::Cancel) => model.cancel_undo_all(),
            None => {}
        }
    }

    /// Run what the branch list asked for on the server, and show what came
    /// back. A write is a start request; its progress is read from the server
    /// until git finishes, however long that takes while the connection lives.
    fn sync_remote_branches(&mut self) {
        use crate::remote_workspace::BranchWritePhase;
        use crate::worktree::BranchReply;
        use made_explorer::root_switch::RootGeneration;
        use made_remote::git_branch::{BranchListRead, BranchOutcome};
        let Some(remote) = self.remote.as_mut() else {
            return;
        };
        let epoch = remote.workspace.identity().epoch;
        let current_generation = remote.workspace.identity().generation;
        let generation = RootGeneration::new(current_generation);
        // The list only exists while the head line is on screen.
        while let Some(request) = self.remote_branches.take_request() {
            match request {
                BranchRequest::List => match remote.workspace.read_branches() {
                    Ok(_) => {}
                    Err(crate::remote_workspace::ActionError::NeedsUpdatedHelper) => {
                        self.remote_branches.needs_updated_helper();
                    }
                    Err(error) => self.remote_branches.apply_reply(BranchReply::List {
                        generation,
                        epoch,
                        read: BranchListRead::Unavailable {
                            reason: error.reason().to_owned(),
                        },
                    }),
                },
                BranchRequest::Write(write) => {
                    match remote.workspace.start_branch_write(write.clone()) {
                        Ok(_) => {
                            self.remote_branch_started = Some(Instant::now());
                            self.remote_branch_pending = false;
                            self.remote_branch_generation = current_generation;
                        }
                        Err(crate::remote_workspace::ActionError::Busy) => {
                            self.remote_branches.write_busy();
                        }
                        Err(error) => self.remote_branches.apply_reply(BranchReply::Write {
                            generation,
                            epoch,
                            write,
                            outcome: BranchOutcome::Unavailable {
                                reason: error.reason().to_owned(),
                            },
                        }),
                    }
                }
            }
        }
        for read in std::mem::take(&mut remote.branch_results) {
            self.remote_branches.apply_reply(BranchReply::List {
                generation,
                epoch,
                read,
            });
        }
        let Some(view) = remote.workspace.projection().branch_write.clone() else {
            return;
        };
        // A write started under another root belongs to that root's
        // repository: what it did is not shown for this one, and it no longer
        // holds the list.
        let stale = self.remote_branch_generation != 0
            && self.remote_branch_generation != current_generation;
        if stale
            && matches!(
                view.phase,
                BranchWritePhase::Finished(_) | BranchWritePhase::Unknown | BranchWritePhase::Busy
            )
        {
            self.remote_branches.abandon_write();
            remote.workspace.clear_branch_write();
            self.remote_branch_started = None;
            return;
        }
        match view.phase {
            BranchWritePhase::Busy => {
                self.remote_branches.write_busy();
                remote.workspace.clear_branch_write();
                self.remote_branch_started = None;
            }
            BranchWritePhase::Starting => {}
            // Past the RPC bound with the connection alive the row says the
            // write is still running: neither failed nor unknown.
            BranchWritePhase::Running { .. } => {
                if !self.remote_branch_pending
                    && self.remote_branch_started.is_some_and(|started| {
                        started.elapsed() >= made_remote::protocol::RPC_BOUND
                    })
                {
                    self.remote_branch_pending = true;
                    self.remote_branches.apply_reply(BranchReply::Pending {
                        generation,
                        epoch,
                        write: view.write,
                    });
                }
            }
            BranchWritePhase::Finished(outcome) => {
                self.remote_branches.apply_reply(BranchReply::Write {
                    generation,
                    epoch,
                    write: view.write,
                    outcome,
                });
                remote.workspace.clear_branch_write();
                self.remote_branch_started = None;
            }
            // The connection was lost mid-operation: unknown until the
            // branches are read again, which the list does on its own.
            BranchWritePhase::Unknown => {
                self.remote_branches.apply_reply(BranchReply::Write {
                    generation,
                    epoch,
                    write: view.write,
                    outcome: BranchOutcome::Unavailable {
                        reason: "The SSH connection was lost; the outcome of this operation is unknown until the branches are read again."
                            .to_owned(),
                    },
                });
                remote.workspace.clear_branch_write();
                self.remote_branch_started = None;
            }
        }
    }

    /// Apply what the server answered to the open file and the actions around
    /// it, and keep a file with unsaved edits open across a root change.
    fn process_remote_file(&mut self) {
        use crate::remote_workspace::{ActionKind, RemoteResult};
        use made_remote::protocol::ErrorCode;
        let Some(remote) = self.remote.as_mut() else {
            return;
        };
        let mut results = std::mem::take(&mut remote.file_results);
        let lost = remote.workspace.take_lost();
        let generation = remote.workspace.identity().generation;
        // The root changed: what the old root's operations were waiting for
        // will never be answered, and says so.
        if self.remote_ops_generation != generation {
            if self.remote_ops_generation != 0 {
                // Answers that arrived with the change are told as finished
                // before it, not as lost.
                self.remote_ops_pump
                    .root_changed_after(&mut self.remote_file_ops, &mut results);
            }
            self.remote_ops_generation = generation;
        }
        // More answers than a tick can hold are failures, never silent drops.
        if remote.file_results_overflowed {
            remote.file_results_overflowed = false;
            self.remote_ops_pump.fail_all(
                &mut self.remote_file_ops,
                "Too many answers arrived at once; that operation was not applied.",
            );
        }
        // File operations first: their answers are theirs alone.
        {
            let cache = &self.remote_explorer_cache;
            self.remote_ops_pump.run(
                &mut self.remote_file_ops,
                &mut remote.workspace,
                &mut results,
                &lost,
                &|path: &Path| cache.remote_path(path),
            );
        }
        let effects = self.remote_file_ops.take_effects();
        self.apply_remote_tree_effects(effects);
        let Some(remote) = self.remote.as_mut() else {
            return;
        };
        // The explorer changed root on its own: a clean file view goes with
        // the old root, one with unsaved edits (or kept open before) stays and
        // saves under the root that owned it.
        if let (Some(file), Some(owner)) =
            (self.remote_file.as_mut(), self.remote_file_root.as_ref())
        {
            if owner.generation != generation {
                if file.is_dirty() || file.owner().is_some() {
                    if file.retain(owner.clone()) && !remote.workspace.root_declared(owner) {
                        // The server keeps that root for this document, and
                        // no other root takes its saves. A root declared
                        // before the change needs no second declaration.
                        if remote.workspace.retain_root(owner.clone()).is_err() {
                            file.retention_failed();
                        }
                    }
                } else {
                    self.remote_file = None;
                    self.remote_file_root = None;
                }
            }
        }
        // A document that may outlive a root change has its root declared by
        // the change itself, while that root is still the current one.
        remote.workspace.keep_document_root(
            self.remote_file
                .as_ref()
                .filter(|file| file.is_dirty() || file.owner().is_some())
                .and(self.remote_file_root.clone()),
        );
        // A diff goes with the root it was read under, and so does an answer
        // that arrived with the change.
        let root = remote.workspace.root_moves();
        self.remote_diff.take_if(|diff| diff.root != root);
        let mut outcomes = Vec::new();
        for result in &results {
            if let Some(diff) = self.remote_diff.as_mut() {
                match result {
                    RemoteResult::Diff(reply) if reply.path == diff.target.path => {
                        diff.reading = None;
                        diff.timeouts = 0;
                        diff.rest_until = None;
                        diff.view.apply(reply.clone().into_read());
                    }
                    RemoteResult::Failed(failure) if failure.kind == ActionKind::Diff => {
                        diff.fail(DIFF_UNREAD);
                    }
                    _ => {}
                }
            }
        }
        // A read that went with the connection is read again; one that timed
        // out or whose answer could not be trusted waits for another reason.
        for failure in lost.iter().filter(|lost| lost.kind == ActionKind::Diff) {
            if let Some(diff) = self.remote_diff.as_mut() {
                match failure.code {
                    ErrorCode::SessionLost => {}
                    ErrorCode::Timeout => diff.time_out(),
                    _ => diff.fail(DIFF_UNREAD),
                }
            }
        }
        self.refresh_remote_diff();
        let mut links = Vec::new();
        let mut failed_links = Vec::new();
        for result in results {
            let Some(file) = self.remote_file.as_mut() else {
                break;
            };
            match result {
                RemoteResult::DocumentImage {
                    request_id,
                    state,
                    bytes,
                } => file.image_result(request_id, state, bytes),
                RemoteResult::Link {
                    document,
                    answer,
                    fragment,
                } => links.push((document, answer, fragment)),
                RemoteResult::Failed(failure) if failure.kind == ActionKind::DocumentImage => {
                    file.image_failed(failure.code);
                }
                RemoteResult::Failed(failure) if failure.kind == ActionKind::Link => {
                    failed_links.push(failure.code);
                }
                RemoteResult::Document {
                    path,
                    kind,
                    version,
                    writable,
                    text,
                } if &path == file.path() => {
                    outcomes.push(file.apply_document(kind, version, writable, &text));
                }
                RemoteResult::Media {
                    path,
                    state,
                    size,
                    bytes,
                } if &path == file.path() => file.apply_media(state, size, bytes),
                RemoteResult::Saved { save_id, outcome } => {
                    outcomes.push(file.save_result(save_id, &outcome));
                }
                RemoteResult::Failed(failure) if failure.kind == ActionKind::Save => {
                    outcomes.push(file.save_failed(failure.save_id, failure.code));
                }
                RemoteResult::Failed(failure) if failure.kind == ActionKind::Retain => {
                    file.retention_failed();
                }
                _ => {}
            }
        }
        for failure in lost {
            let Some(file) = self.remote_file.as_mut() else {
                continue;
            };
            match failure.kind {
                ActionKind::Save => outcomes.push(file.save_failed(failure.save_id, failure.code)),
                ActionKind::Retain => file.retention_failed(),
                ActionKind::DocumentImage => file.image_failed(failure.code),
                ActionKind::Link => failed_links.push(failure.code),
                _ => {}
            }
        }
        for outcome in outcomes {
            self.drive_remote_file(outcome);
        }
        for code in failed_links {
            self.remote_link_failed(code);
        }
        for (document, answer, fragment) in links {
            self.apply_remote_link(&document, answer, fragment);
        }
        self.reopen_kept_remote_file();
        if let (Some(file), Some(remote)) = (self.remote_file.as_mut(), self.remote.as_mut()) {
            file.pump_images(&mut remote.workspace);
        }
    }

    /// Read the shown diff again when what it compares changed or may have: a
    /// changed status, its file, or its folder's reload. Only a change that is
    /// known marks it out of date meanwhile. A read in flight may predate the
    /// change, so it is answered first; one that could not be sent is tried
    /// again with the next tick. A hidden tab collects what is due and asks for
    /// nothing until it is shown.
    fn refresh_remote_diff(&mut self) {
        use crate::remote_workspace::{ActionError, ConnectionState, DiffDue, Freshness};
        use made_remote::protocol::ProtocolError;
        let Some(remote) = self.remote.as_mut() else {
            return;
        };
        let workspace = &mut remote.workspace;
        let Some(diff) = self.remote_diff.as_mut() else {
            workspace.follow_diff(None);
            return;
        };
        workspace.follow_diff(Some(&diff.target.path));
        let mut due = workspace.take_diff_due();
        if let Some(status) = remote_status_hash(workspace.projection()) {
            due = due.max(match diff.status.replace(status) {
                Some(last) if last == status => None,
                Some(_) => Some(DiffDue::Changed),
                None => Some(DiffDue::Check),
            });
        }
        if diff
            .reading
            .take_if(|id| !workspace.is_pending(*id))
            .is_some()
        {
            due = due.max(Some(DiffDue::Check));
        }
        // A new connection owes nothing to what the last one did not answer.
        if workspace.connection() != ConnectionState::Connected {
            diff.timeouts = 0;
            diff.rest_until = None;
        }
        if !workspace.features().is_none_or(|known| known.git_diff) {
            diff.due = None;
            return;
        }
        diff.due = diff.due.max(due);
        // Shown again, the status the tab did not read while it was hidden is
        // read first: what it says is part of the one read that follows.
        let git_reads = workspace.git_reads();
        let git_due = workspace
            .projection()
            .git
            .iter()
            .any(|git| matches!(git.freshness, Freshness::Stale | Freshness::Loading));
        diff.awaits_git = if self.visible {
            diff.awaits_git
                .filter(|reads| git_due && *reads == git_reads)
        } else {
            Some(git_reads)
        };
        let Some(due) = diff.due else {
            return;
        };
        // What rests shows why it could not be read, which is not out of date.
        if diff.rests(due) {
            return;
        }
        if due == DiffDue::Changed {
            diff.view.begin_refresh();
        }
        // A root change under way drops what is asked for before it.
        if diff.awaits_git.is_none() && workspace.root_settled() && diff.reading.is_none() {
            let target = &diff.target;
            let read =
                workspace.read_diff(target.side, target.path.clone(), target.original.clone());
            match read {
                Ok(id) => {
                    diff.reading = Some(id);
                    diff.due = None;
                }
                // Refused for good.
                Err(ActionError::Rejected(error)) if error != ProtocolError::Limit => {
                    diff.fail(DIFF_UNREAD);
                    diff.due = None;
                }
                Err(_) => {}
            }
        }
    }

    /// A file with unsaved edits lost its preview with the connection: once the
    /// tab is attached again it is read again, so it goes on following the
    /// server. Its edits are not touched.
    fn reopen_kept_remote_file(&mut self) {
        use crate::remote_workspace::{ConnectionState, Freshness};
        let (Some(file), Some(remote)) = (self.remote_file.as_mut(), self.remote.as_mut()) else {
            return;
        };
        let workspace = &mut remote.workspace;
        file.note_preview(workspace.projection().preview.is_some());
        if file.is_kept()
            && file.owner().is_none()
            && workspace.connection() == ConnectionState::Connected
            && workspace.features().is_some()
            && workspace.projection().root_state == Freshness::Current
            && workspace.projection().preview.is_none()
        {
            // Not possible now: tried again with the next tick.
            let _ = workspace.open_file(file.path().clone());
        }
    }

    pub fn remote_sessions_available(&self) -> bool {
        self.remote.as_ref().is_some_and(|remote| {
            remote.workspace.integration() == crate::remote_workspace::IntegrationState::Connected
                || remote
                    .workspace
                    .projection()
                    .sessions
                    .as_ref()
                    .is_some_and(|snapshot| !snapshot.sessions.is_empty())
        })
    }

    pub fn remote_workspace(&self) -> Option<&crate::remote_workspace::RemoteWorkspace> {
        self.remote.as_ref().map(|remote| &remote.workspace)
    }

    pub fn remote_workspace_mut(
        &mut self,
    ) -> Option<&mut crate::remote_workspace::RemoteWorkspace> {
        self.remote.as_mut().map(|remote| &mut remote.workspace)
    }

    pub fn answer_remote_prompt(&mut self, text: Option<String>) {
        if let Some(text) = text {
            if let Some(remote) = self.remote.as_mut() {
                crate::credential_cache::wipe_in_place(&mut remote.prompt_draft);
                remote.prompt_draft = text;
            }
            self.submit_remote_auth(true);
        } else {
            self.submit_remote_auth(false);
        }
    }

    pub fn apply_remote_actions(
        &mut self,
        ctx: &egui::Context,
        actions: Vec<crate::explorer_view::RemoteExplorerAction>,
    ) {
        use crate::rendered_view::DocMode;
        let mut open_preview = false;
        // A file the user just created is empty: it opens where it is written.
        let mut open_files: Vec<_> = std::mem::take(&mut self.remote_open_after_ops)
            .into_iter()
            .map(|path| RemoteOpenAs {
                path,
                mode: DocMode::Source,
                anchor: None,
            })
            .collect();
        let mut open_changes = Vec::new();
        let Some(remote) = self.remote.as_mut() else {
            return;
        };
        for action in actions {
            match action {
                crate::explorer_view::RemoteExplorerAction::SetMode(mode) => {
                    remote.workspace.set_mode(mode);
                    if mode == crate::remote_workspace::ExplorerMode::Git {
                        let _ = remote.workspace.refresh_git_if_idle();
                    }
                }
                crate::explorer_view::RemoteExplorerAction::Expand(path) => {
                    let _ = remote.workspace.expand(path);
                }
                crate::explorer_view::RemoteExplorerAction::Collapse(path) => {
                    remote.workspace.collapse(&path);
                }
                crate::explorer_view::RemoteExplorerAction::Select(path) => {
                    let _ = remote.workspace.select(path);
                }
                crate::explorer_view::RemoteExplorerAction::SelectGit(path) => {
                    let _ = remote.workspace.select_git(path);
                }
                crate::explorer_view::RemoteExplorerAction::OpenPreview(path) => {
                    open_files.push(RemoteOpenAs {
                        path,
                        mode: DocMode::Rendered,
                        anchor: None,
                    });
                }
                crate::explorer_view::RemoteExplorerAction::OpenConflicted(path) => {
                    open_files.push(RemoteOpenAs {
                        path,
                        mode: DocMode::Source,
                        anchor: None,
                    });
                }
                crate::explorer_view::RemoteExplorerAction::OpenChange {
                    path,
                    title,
                    original,
                    deleted,
                } => {
                    use crate::worktree::{GROUP_STAGED, GROUP_UNTRACKED};
                    use made_remote::git_diff::DiffSide;
                    let side = match title {
                        GROUP_STAGED => DiffSide::Staged,
                        GROUP_UNTRACKED => DiffSide::Untracked,
                        _ => DiffSide::WorkingTree,
                    };
                    open_changes.push(RemoteDiffTarget {
                        path,
                        side,
                        original,
                        deleted,
                    });
                }
                crate::explorer_view::RemoteExplorerAction::RetryRoot => {
                    let root = remote
                        .workspace
                        .projection()
                        .requested_root
                        .clone()
                        .unwrap_or_else(|| remote.workspace.root().clone());
                    let _ = remote.workspace.load_directory(root);
                }
            }
        }
        open_preview |= self.open_remote_files(open_files);
        for target in open_changes {
            // A file with unsaved edits is replaced only after the user chose.
            let display = self.remote_diff_target(&target);
            self.remote_pending_diff = Some(target);
            let outcome = match self.remote_file.as_mut() {
                Some(file) if file.is_dirty() => file.request_diff(display),
                _ => crate::remote_file_view::Outcome::Diff(display),
            };
            self.drive_remote_file(outcome);
            open_preview |= self.remote_diff.is_some() || self.remote_file.is_some();
        }
        if open_preview {
            self.set_left_surface(LeftSurface::Preview);
            self.sync_terminal_visibility(ctx);
            self.remote_preview_focus_pending = true;
        }
    }

    /// Open files of the server in the file view, one after the other. The file
    /// being replaced keeps its unsaved edits until the user chooses; the
    /// dialog opens on this file view. Whether there is a file view.
    fn open_remote_files(&mut self, files: Vec<RemoteOpenAs>) -> bool {
        let mut open_preview = false;
        for open in files {
            let path = open.path.clone();
            let same = self
                .remote_file
                .as_ref()
                .is_some_and(|file| file.path() == &path);
            let outcome = match self.remote_file.as_mut() {
                Some(file) if !same => file.request_open(path),
                Some(file) if file.is_dirty() => {
                    if open.mode == crate::rendered_view::DocMode::Source {
                        file.set_doc_mode(open.mode);
                    }
                    crate::remote_file_view::Outcome::None
                }
                _ => crate::remote_file_view::Outcome::Open(path),
            };
            self.remote_open_as = Some(open);
            let opened = matches!(outcome, crate::remote_file_view::Outcome::Open(_));
            self.drive_remote_file(outcome);
            open_preview |= opened || self.remote_file.is_some();
        }
        open_preview
    }

    /// The diff target of the shared diff card for a remote change: the path
    /// under the root for the request and the whole path for display.
    fn remote_diff_target(&self, target: &RemoteDiffTarget) -> crate::diff_view::DiffTarget {
        let text = |path: &made_remote::protocol::RemotePath| {
            String::from_utf8_lossy(path.as_bytes()).into_owned()
        };
        let root = self
            .remote
            .as_ref()
            .map(|remote| text(remote.workspace.root()))
            .unwrap_or_default();
        let relative = |path: &made_remote::protocol::RemotePath| {
            let full = text(path);
            PathBuf::from(
                full.strip_prefix(root.trim_end_matches('/'))
                    .unwrap_or(&full)
                    .trim_start_matches('/')
                    .to_owned(),
            )
        };
        crate::diff_view::DiffTarget {
            request: made_remote::git_diff::DiffRequest {
                side: target.side,
                path: relative(&target.path),
                original: target.original.as_ref().map(relative),
            },
            path: PathBuf::from(text(&target.path)),
            deleted: target.deleted,
        }
    }

    /// Replace the file view with the diff of the pending change and ask the
    /// server for it.
    fn start_remote_diff(&mut self) {
        let Some(target) = self.remote_pending_diff.take() else {
            return;
        };
        let display = self.remote_diff_target(&target);
        let mut view = crate::diff_view::DiffView::new(display);
        let Some(remote) = self.remote.as_mut() else {
            return;
        };
        remote.workspace.follow_diff(Some(&target.path));
        let mut reading = None;
        match remote
            .workspace
            .read_diff(target.side, target.path.clone(), target.original.clone())
        {
            Ok(id) => reading = Some(id),
            // An older helper cannot read it: the diff says so, and the git
            // view itself keeps working.
            Err(error) => view.apply(made_remote::git_diff::GitDiffRead::Unavailable {
                reason: error.reason().to_owned(),
            }),
        }
        let status = remote_status_hash(remote.workspace.projection());
        drop_remote_file(
            &mut self.remote_file,
            &mut self.remote_file_root,
            Some(&mut remote.workspace),
        );
        self.remote_diff = Some(RemoteDiff {
            view,
            target,
            root: remote.workspace.root_moves(),
            status,
            reading,
            due: None,
            awaits_git: None,
            timeouts: 0,
            rest_until: None,
        });
        self.remote_preview.clear();
        self.remote_preview_focus_pending = true;
    }

    fn tick_remote(&mut self, ctx: &egui::Context) {
        if let Some(remote) = self.remote.as_ref() {
            remote.wake_visible.store(self.visible, Ordering::Relaxed);
        }
        self.poll_remote_prompt();
        self.take_observed_failure();
        let probe_done = self
            .remote
            .as_ref()
            .and_then(|remote| remote.probe.as_ref())
            .and_then(|probe| probe.poll());
        if let Some(result) = probe_done {
            self.finish_remote_probe(result);
        }
        let stage_done = self
            .remote
            .as_ref()
            .and_then(|remote| remote.stage.as_ref())
            .and_then(|stage| stage.poll());
        if let Some(result) = stage_done {
            self.finish_remote_stage(result);
        }
        if let Some(remote) = self.remote.as_mut() {
            if let Some(rx) = remote.client_rx.as_ref() {
                if let Ok(client) = rx.try_recv() {
                    remote.client_rx = None;
                    match client {
                        Ok(session) => {
                            if let Some(remote) = self.remote.as_mut() {
                                remote.failures = session.failures;
                            }
                            self.arm_remote_client(session.client);
                        }
                        Err(error) => self.apply_attempt_error(error, OpenRetry::Companion),
                    }
                }
            }
        }
        self.pump_remote_client();
        self.process_remote_file();
        self.sync_remote_discards(Instant::now());
        self.sync_remote_branches();
        self.sync_remote_sessions();
        // BEGIN remote-path (AIA-02)
        self.sync_remote_claude();
        // END remote-path
        let terminal_changed = self.pump_remote_terminal();
        if let Some(terminal) = self.terminal.as_mut() {
            terminal.apply_clipboard_store(&self.platform, ctx, self.diag.log_mut());
        }
        self.poll_integrations(Instant::now());
        self.poll_follow_up_shell(Instant::now());
        self.pump_remote_upload();
        // Remote output belongs to this tab, not the window. A hidden tab
        // must not drive an immediate repaint of the active local tab: that
        // turned every remote output frame into a full-window repaint at the
        // display refresh rate. Match the local terminal's output cadence;
        // keyboard input still requests its own immediate repaint in the
        // terminal view.
        if terminal_changed {
            if let Some(delay) = Self::remote_output_repaint_delay(self.visible) {
                ctx.request_repaint_after(delay);
            }
        }
        // The wake callback covers output; this bounded poll covers whatever it
        // cannot signal, and replaces the idle cadence the local tick ends with,
        // which a remote tab never reaches.
        if self.visible
            && self
                .remote
                .as_ref()
                .is_some_and(|remote| remote.client.is_some())
        {
            ctx.request_repaint_after(Duration::from_millis(50));
        }
        if self.visible
            && self.remote.as_ref().is_some_and(|remote| {
                remote.prompt.is_some()
                    || remote.holding_input
                    || remote.upload.is_some()
                    || remote.workspace.moves_discard()
                    || matches!(
                        remote.phase,
                        RemotePhase::Connecting
                            | RemotePhase::NeedsConsent
                            | RemotePhase::NeedsHostApproval
                            | RemotePhase::Staging
                            | RemotePhase::AwaitingAttach
                    )
            })
        {
            ctx.request_repaint_after(crate::metrics::ACTIVE_REPAINT_INTERVAL);
        }
    }

    /// A hidden remote tab must not repaint the active local tab. Its output
    /// is still pumped; the next visible frame shows it.
    fn remote_output_repaint_delay(visible: bool) -> Option<Duration> {
        visible.then_some(crate::metrics::ACTIVE_REPAINT_INTERVAL)
    }

    fn poll_remote_prompt(&mut self) {
        let Some(remote) = self.remote.as_mut() else {
            return;
        };
        if remote.prompt.is_some() {
            return;
        }
        let approved = remote.approved_fingerprint.clone();
        let prompt = remote
            .probe
            .as_ref()
            .and_then(|probe| probe.poll_prompt())
            .or_else(|| remote.stage.as_ref().and_then(|stage| stage.poll_prompt()))
            .or_else(|| {
                remote
                    .client
                    .as_ref()
                    .and_then(|client| client.poll_prompt())
            });
        let Some(prompt) = prompt else {
            return;
        };
        let class = crate::remote_session::classify_prompt(&prompt.text);
        if matches!(
            class,
            crate::remote_session::SshPromptClass::ChangedHostKey { .. }
        ) {
            return self.cancel_remote_attempt("the remote host key changed and was refused");
        }
        if crate::remote_session::may_answer_yes(&class, approved.as_deref(), &prompt.text) {
            let answer = made_platform::ssh_askpass::PromptAnswer::new(b"yes".to_vec()).ok();
            if let Some(probe) = remote.probe.as_ref() {
                let _ = probe.answer(prompt.id, answer);
            } else if let Some(stage) = remote.stage.as_ref() {
                let _ = stage.answer(prompt.id, answer);
            } else if let Some(client) = remote.client.as_ref() {
                let _ = client.answer_prompt(prompt.id, answer);
            }
            return;
        }
        // A cached password is sent at most once per attempt; a repeated
        // password prompt means it was rejected and the user is asked.
        {
            if let Some(answer) = remote.secret.on_prompt(&prompt) {
                if let Some(probe) = remote.probe.as_ref() {
                    let _ = probe.answer(prompt.id, Some(answer));
                    return;
                }
                if let Some(stage) = remote.stage.as_ref() {
                    let _ = stage.answer(prompt.id, Some(answer));
                    return;
                }
                if let Some(client) = remote.client.as_ref() {
                    let _ = client.answer_prompt(prompt.id, Some(answer));
                    return;
                }
            }
        }
        // A new card starts from an empty draft.
        crate::credential_cache::wipe_in_place(&mut remote.prompt_draft);
        remote.prompt = Some(prompt);
    }

    fn take_observed_failure(&mut self) {
        let failure = self
            .remote
            .as_ref()
            .and_then(|remote| remote.failures.take());
        let Some(failure) = failure else {
            return;
        };
        // The card stays a fixed sentence; ssh's own last words go to the
        // local log only, so a drop can be diagnosed afterwards.
        if let Some(tail) = self
            .remote
            .as_ref()
            .and_then(|remote| remote.failures.take_tail())
        {
            self.diag.log_mut().record(
                LogLevel::Error,
                format!(
                    "ssh connection ended: {}",
                    crate::sanitize::sanitize_log_text(&tail)
                ),
            );
        }
        if let Some(client) = self.remote.as_mut().and_then(|remote| remote.client.take()) {
            client.disconnect();
        }
        self.apply_attempt_error(
            crate::ssh_servers::AttemptError::from_failure(&failure),
            OpenRetry::Companion,
        );
    }

    fn finish_remote_probe(
        &mut self,
        result: Result<crate::ssh_servers::ProbeReport, crate::ssh_servers::AttemptError>,
    ) {
        let Some(remote) = self.remote.as_mut() else {
            return;
        };
        remote.probe = None;
        remote.prompt = None;
        crate::credential_cache::wipe_in_place(&mut remote.prompt_draft);
        let report = match result {
            Ok(report) => report,
            Err(error) => return self.apply_attempt_error(error, OpenRetry::Probe),
        };
        remote.secret.authenticated();
        let capabilities = report.capabilities;
        // Presence is recorded; the field itself is not a gate.
        let _ = capabilities.tmux;
        // BEGIN remote-path (AIA-02)
        let missing = [
            (
                remote.opencode && !capabilities.opencode,
                crate::integrations::OPENCODE,
            ),
            (remote.grok && !capabilities.grok, crate::integrations::GROK),
            (
                remote.claude && !report.claude,
                crate::integrations::CLAUDE_CODE,
            ),
        ];
        if let Some((_, tui)) = missing.into_iter().find(|(missing, _)| *missing) {
            remote.phase = RemotePhase::Failed;
            let label = tui.descriptor().label;
            remote.detail =
                format!("{label} was not detected on this server. Nothing ran locally.");
            remote
                .workspace
                .project_unavailable(made_remote::protocol::ErrorCode::Unavailable);
            return;
        }
        // The owning tab's own detection feeds its Grok Build diagnostics row.
        remote.grok_detected = capabilities.grok;
        remote.opencode_detected = capabilities.opencode;
        if let Some(state) =
            crate::integrations::claude_code::tab_state_mut(self.integrations, &mut self.tab_states)
        {
            state.set_remote_detection(Some(report.claude));
        }
        // END remote-path
        let target = match capabilities.target {
            made_remote::protocol::RemoteTarget::LinuxX64 => "x86_64-unknown-linux-gnu",
            made_remote::protocol::RemoteTarget::LinuxArm64 => "aarch64-unknown-linux-gnu",
            made_remote::protocol::RemoteTarget::MacosX64 => "x86_64-apple-darwin",
            made_remote::protocol::RemoteTarget::MacosArm64 => "aarch64-apple-darwin",
        };
        remote.remote_target = Some(target.to_owned());
        if crate::ssh_servers::companion_artifact(target).is_none() {
            remote.phase = RemotePhase::Failed;
            remote.detail = "The remote companion is not packaged with this build. Made did not start a local shell.".to_owned();
            remote
                .workspace
                .project_unavailable(made_remote::protocol::ErrorCode::Unavailable);
            return;
        }
        let allowed =
            remote.consent_granted || remote.snapshot.server().allows_provision(APP_VERSION);
        if !allowed {
            remote.phase = RemotePhase::NeedsConsent;
            remote.detail = format!(
                "Approve installing or reusing the private companion {APP_VERSION} on this server. No files are written until you approve."
            );
            return;
        }
        self.start_remote_stage();
    }

    fn start_remote_stage(&mut self) {
        self.start_remote_stage_with(false);
    }

    /// Initial staging stays on `consent-v1`; only an approved update builds
    /// the platform's `consent-v2-update` payload.
    fn start_remote_stage_with(&mut self, update: bool) {
        let Some(remote) = self.remote.as_mut() else {
            return;
        };
        // A new attempt never inherits the previous attempt's update outcome.
        // Initial/consented staging also never inherits an update approval.
        remote.update_failed = false;
        if !update {
            remote.update_approved = false;
            remote.update_target = None;
        }
        let Some(target) = remote.remote_target.clone() else {
            remote.phase = RemotePhase::Failed;
            remote.detail =
                "The remote target is unknown. Made did not start a local shell.".to_owned();
            remote.update_approved = false;
            remote.update_failed = false;
            remote.update_target = None;
            remote
                .workspace
                .project_unavailable(made_remote::protocol::ErrorCode::Unavailable);
            return;
        };
        let metadata = remote.snapshot.server().metadata().clone();
        // A new attempt never inherits a card of the previous one.
        remote.prompt = None;
        crate::credential_cache::wipe_in_place(&mut remote.prompt_draft);
        remote.stage = Some(if update {
            crate::ssh_servers::spawn_approved_update_stage(
                metadata,
                APP_VERSION.to_owned(),
                target,
            )
        } else {
            crate::ssh_servers::spawn_consented_stage(metadata, APP_VERSION.to_owned(), target)
        });
        remote.phase = RemotePhase::Staging;
        remote.detail = if update {
            "Updating the private companion only after your approval. A running session is not signalled."
                .to_owned()
        } else {
            "Checking the private companion. Existing matching files are reused; nothing runs locally."
                .to_owned()
        };
    }

    fn finish_remote_stage(&mut self, result: Result<(), crate::ssh_servers::AttemptError>) {
        let Some(remote) = self.remote.as_mut() else {
            return;
        };
        remote.stage = None;
        remote.prompt = None;
        crate::credential_cache::wipe_in_place(&mut remote.prompt_draft);
        let update = remote.update_approved;
        let Err(error) = result else {
            remote.secret.authenticated();
            remote.update_approved = false;
            remote.update_failed = false;
            remote.update_target = None;
            remote.companion_provisioned = true;
            return self.spawn_remote_companion();
        };
        if error.class == crate::remote_session::SshFailureClass::UpdateRequired {
            // The platform confirmed a same-version mismatch. Nothing was
            // written or deleted; keep this attempt's own approval pending.
            remote.companion_provisioned = false;
            remote.update_approved = false;
            remote.update_failed = false;
            remote.update_target = remote.remote_target.clone();
            remote.phase = RemotePhase::NeedsUpdate;
            remote.detail = error.detail.clone();
            if !remote.attached_once {
                remote
                    .workspace
                    .project_unavailable(made_remote::protocol::ErrorCode::Unavailable);
            }
            self.diag.log_mut().record(
                LogLevel::Warn,
                format!("remote companion update required: {}", error.detail),
            );
            return;
        }
        // A failed stage must not open another SSH session or the companion.
        self.apply_attempt_error(
            error,
            if update {
                OpenRetry::Update
            } else {
                OpenRetry::Stage
            },
        );
    }

    fn apply_attempt_error(&mut self, error: crate::ssh_servers::AttemptError, retry: OpenRetry) {
        self.diag.log_mut().record(
            LogLevel::Error,
            format!("remote attempt failed: {}", error.detail),
        );
        let Some(remote) = self.remote.as_mut() else {
            return;
        };
        remote.secret.failed(Some(error.class));
        remote.prompt = None;
        crate::credential_cache::wipe_in_place(&mut remote.prompt_draft);
        // A pre-attach failure cannot supply a tree. Project a bounded
        // unavailable Explorer state instead of leaving it loading forever.
        if !remote.attached_once {
            remote
                .workspace
                .project_unavailable(made_remote::protocol::ErrorCode::Unavailable);
        }
        if error.class == crate::remote_session::SshFailureClass::UnknownHost {
            remote.phase = RemotePhase::NeedsHostApproval;
            remote.detail = error.detail;
            remote.host_fingerprint = error.fingerprint;
            remote.host_retry = Some(retry);
            return;
        }
        // Only update-required itself, or a retryable failure of an approved
        // update attempt, keeps the update card. Changed keys, auth failures,
        // cancellation and missing packaged capabilities stay terminal.
        let retryable_update = matches!(retry, OpenRetry::Update)
            && matches!(
                error.class,
                crate::remote_session::SshFailureClass::Timeout
                    | crate::remote_session::SshFailureClass::Other
            );
        if error.class == crate::remote_session::SshFailureClass::UpdateRequired || retryable_update
        {
            remote.companion_provisioned = false;
            remote.update_approved = false;
            remote.update_target = remote.remote_target.clone();
            remote.update_failed =
                error.class != crate::remote_session::SshFailureClass::UpdateRequired;
            remote.phase = RemotePhase::NeedsUpdate;
            remote.detail = error.detail;
            remote.host_fingerprint = None;
            remote.host_retry = None;
            return;
        }
        remote.host_fingerprint = None;
        remote.host_retry = None;
        remote.phase = RemotePhase::Failed;
        remote.detail = error.detail;
        remote.companion_provisioned = false;
        // Terminal failures end this update attempt. A later normal stage
        // must not inherit its consent or its retry card.
        remote.update_approved = false;
        remote.update_failed = false;
        remote.update_target = None;
    }

    fn retry_remote_probe(&mut self) {
        let Some(remote) = self.remote.as_mut() else {
            return;
        };
        let snapshot = remote.snapshot.clone();
        remote.phase = RemotePhase::Connecting;
        remote.detail = "Retrying after host approval. No local shell was started.".to_owned();
        remote.prompt = None;
        crate::credential_cache::wipe_in_place(&mut remote.prompt_draft);
        remote.probe = Some(crate::ssh_servers::spawn_probe(
            crate::ssh_servers::ProbeRequest {
                ticket: crate::ssh_servers::ProbeTicket {
                    authority: snapshot.server().id(),
                    attempt: remote.client_epoch.saturating_add(1),
                },
                server: snapshot,
            },
        ));
    }

    /// Apply a finished Stage result. Success is the only path that starts the companion.
    pub fn deliver_stage_result(&mut self, result: Result<(), crate::ssh_servers::AttemptError>) {
        self.finish_remote_stage(result);
    }

    pub fn companion_spawn_requested(&self) -> bool {
        self.remote
            .as_ref()
            .is_some_and(|remote| remote.companion_spawn_requested)
    }

    fn spawn_remote_companion(&mut self) {
        if let Some(remote) = self.remote.as_mut() {
            remote.companion_spawn_requested = true;
        }
        let Some(remote) = self.remote.as_mut() else {
            return;
        };
        // A new attempt never inherits a card of the previous one.
        remote.prompt = None;
        crate::credential_cache::wipe_in_place(&mut remote.prompt_draft);
        let Some(target) = remote.remote_target.clone() else {
            remote.phase = RemotePhase::Failed;
            remote.detail =
                "The remote target is unknown. Made did not start a local shell.".to_owned();
            remote.companion_provisioned = false;
            return;
        };
        let metadata = remote.snapshot.server().metadata().clone();
        let mut identity = remote.workspace.identity().clone();
        identity.epoch = remote.client_epoch;
        let root = remote.workspace.launch_directory().clone();
        let version = APP_VERSION.to_owned();
        let (tx, rx) = mpsc::channel();
        remote.client_rx = Some(rx);
        remote.phase = RemotePhase::Connecting;
        remote.detail = "Companion staged. Opening the authenticated session.".to_owned();
        let _ = thread::Builder::new()
            .name("made-ssh-attach".to_owned())
            .spawn(move || {
                let result = crate::ssh_servers::connect_companion(
                    &metadata, &version, &target, identity, root,
                );
                let _ = tx.send(result);
            });
    }

    /// The first authenticated frame is Open or Attach. Nothing else is queued.
    fn arm_remote_client(&mut self, client: made_remote::client::RemoteClient) {
        let Some(remote) = self.remote.as_mut() else {
            client.disconnect();
            return;
        };
        let directory = remote.workspace.launch_directory().clone();
        let (rows, cols) = remote_open_size(remote.session_open, self.terminal.as_ref());
        // BEGIN remote-path (AIA-02)
        let launch = if remote.opencode {
            made_remote::protocol::LaunchTarget::OpenCode
        } else if remote.grok {
            made_remote::protocol::LaunchTarget::Grok
        } else if remote.claude {
            made_remote::protocol::LaunchTarget::Claude
        } else {
            made_remote::protocol::LaunchTarget::Shell
        };
        // END remote-path
        let operation = crate::remote_session::first_operation(
            remote.session_open,
            directory,
            launch,
            rows,
            cols,
        );
        debug_assert!(crate::remote_session::allow_before_attached(&operation));
        // Remote output arrives on the transport thread. Without a wake the
        // window repaints only on the next poll, so an animation frame that
        // lands after an idle gap waits for it.
        if let Some(ctx) = self.frame_ctx.clone() {
            let visible = remote.wake_visible.clone();
            client.set_wake(move || {
                if visible.load(Ordering::Relaxed) {
                    ctx.request_repaint_after(crate::metrics::ACTIVE_REPAINT_INTERVAL);
                }
            });
        }
        self.diag.log_mut().record(
            LogLevel::Info,
            format!("remote opening: {:?} epoch {}", launch, remote.client_epoch),
        );
        match client.request(operation, None) {
            Ok(id) => {
                remote.client = Some(client);
                remote.attach_request = Some(id);
                remote.capabilities_request = None;
                remote.phase = RemotePhase::AwaitingAttach;
                remote.detail =
                    "Session opening. Root checks wait until the remote session is attached."
                        .to_owned();
            }
            Err(_) => {
                client.disconnect();
                remote.phase = RemotePhase::Failed;
                remote.detail =
                    "The remote session rejected the opening frame. No local shell was started."
                        .to_owned();
                remote.companion_provisioned = false;
                remote
                    .workspace
                    .project_unavailable(made_remote::protocol::ErrorCode::Unavailable);
            }
        }
    }

    fn pump_remote_client(&mut self) {
        let mut remote_urls = Vec::new();
        let mut shell_reply = None;
        let mut running_shell = false;
        let (attach_reply, upload_replies, disconnected) = {
            let Some(remote) = self.remote.as_mut() else {
                return;
            };
            let Some(client) = remote.client.clone() else {
                return;
            };
            if !client.is_connected() {
                (None, Vec::new(), true)
            } else {
                let waiting_attach = remote.attach_request;
                let mut attach_reply = None;
                let mut upload_replies = Vec::new();
                while let Some(reply) = client.poll_reply() {
                    // The shell's cwd report is an unsolicited, untrusted
                    // event, not a reply to a pending request. It enters
                    // the root precedence only through server validation.
                    // The report is not a filesystem result, so a root
                    // generation that moved while it was in flight must
                    // not drop it; transport authority and epoch still
                    // have to match. A reattach re-sends it right behind
                    // `Attached`, carrying the same request id, so it must
                    // neither replace the attach reply nor be applied
                    // before the new epoch is attached: it is held.
                    if let made_remote::protocol::Operation::ShellCwd { path } = reply.operation {
                        if remote.attach_request.is_some() {
                            remote.deferred_shell_cwd = Some((reply.identity, path));
                        } else {
                            let mut identity = reply.identity;
                            identity.generation = remote.workspace.identity().generation;
                            let _ = remote.workspace.report_shell_cwd(&identity, path);
                        }
                        continue;
                    }
                    // A remote child's URL request: shown on this tab's
                    // card, never opened. The companion already routed it
                    // by the tab's token; the URL is validated again here.
                    if let made_remote::protocol::Operation::OpenUrlRequest { url } =
                        &reply.operation
                    {
                        if let Ok(url) = made_platform::open_url::validate_url(url) {
                            remote_urls.push(url);
                        }
                        continue;
                    }
                    if waiting_attach == Some(reply.request_id) {
                        attach_reply = Some(reply);
                        continue;
                    }
                    // The companion's answer to the request to start the
                    // remote shell after a TUI exit.
                    if matches!(
                        remote.shell_start,
                        ShellStart::Requested(id, _) if id == reply.request_id
                    ) {
                        shell_reply = Some(reply);
                        continue;
                    }
                    // BEGIN remote-path (AIA-02)
                    // A failed Capabilities reply leaves the signal unknown.
                    if remote.capabilities_request == Some(reply.request_id) {
                        remote.capabilities_request = None;
                        if let made_remote::protocol::Operation::CapabilitiesResult {
                            capabilities,
                        } = &reply.operation
                        {
                            remote.companion_opencode = Some(capabilities.opencode);
                            // What the helper can do beyond reading: an
                            // older one never sends the flags, which then
                            // count as nothing.
                            remote.workspace.set_features(
                                crate::remote_workspace::RemoteFeatures::from_capabilities(
                                    capabilities,
                                ),
                            );
                            remote.workspace.set_watch_dirs(capabilities.watch_dirs);
                            remote.start_shell = Some(capabilities.start_shell);
                            // A launch-bar program has no shell plan: a
                            // supervisor that reports one runs the shell
                            // a start request put in its place, whose
                            // answer this tab never saw (a reattach).
                            running_shell = capabilities.shell_cwd
                                && matches!(
                                    self.terminal_target,
                                    TerminalTarget::RemoteOpenCode { .. }
                                        | TerminalTarget::RemoteGrok { .. }
                                        | TerminalTarget::RemoteClaude { .. }
                                );
                            arm_claude_state(remote, &client, &capabilities.helper_version);
                        }
                        continue;
                    }
                    // The deferred Claude Code state reply never uses the
                    // workspace id map; it is not root-generation scoped.
                    if remote.claude_state_request == Some(reply.request_id) {
                        remote.claude_state_request = None;
                        let live = claude_snapshot_is_live(&reply.operation);
                        if remote.workspace.accept_claude(reply).is_ok() {
                            note_attach_snapshot(self.integrations, &mut self.tab_states, live);
                        }
                        continue;
                    }
                    // END remote-path
                    if remote.upload.as_ref().is_some_and(|upload| {
                        upload.begin_id == Some(reply.request_id)
                            || upload.inflight_chunk == Some(reply.request_id)
                            || upload.commit_id == Some(reply.request_id)
                    }) {
                        upload_replies.push(reply);
                        continue;
                    }
                    if remote.attach_request.is_some() {
                        continue;
                    }
                    let listed = matches!(
                        reply.operation,
                        made_remote::protocol::Operation::Listed { .. }
                    );
                    let client_id = reply.request_id;
                    // A streamed reply (directory, preview, git, watch)
                    // keeps the same client request id across batches.
                    // Remove the mapping only when that stream is done.
                    let terminal = match &reply.operation {
                        made_remote::protocol::Operation::Listed { done, .. }
                        | made_remote::protocol::Operation::PreviewResult { done, .. }
                        | made_remote::protocol::Operation::GitResult { done, .. }
                        | made_remote::protocol::Operation::DocumentResult { done, .. }
                        | made_remote::protocol::Operation::MediaResult { done, .. }
                        | made_remote::protocol::Operation::DocumentImageResult { done, .. }
                        | made_remote::protocol::Operation::DiffResult { done, .. }
                        | made_remote::protocol::Operation::BranchListResult { done, .. } => *done,
                        // A subscription's acknowledgement is followed by
                        // pushes under the same id: keep the mapping for
                        // as long as the workspace holds the stream.
                        made_remote::protocol::Operation::Changed { .. }
                        | made_remote::protocol::Operation::GitChanged => false,
                        _ => true,
                    };
                    let push = matches!(
                        reply.operation,
                        made_remote::protocol::Operation::Changed { .. }
                            | made_remote::protocol::Operation::GitChanged
                    );
                    let mut reply = reply;
                    let mapped = remote.id_map.get(&client_id).copied();
                    if let Some(workspace_id) = mapped {
                        reply.request_id = workspace_id;
                        if terminal {
                            remote.id_map.remove(&client_id);
                        }
                    }
                    // A notification of a request this tab no longer maps
                    // (released, or from before a root change) is dropped:
                    // its id is the client's, not a workspace request's.
                    if push && mapped.is_none() {
                        continue;
                    }
                    let accepted = remote.workspace.accept(reply);
                    // A notification that belongs to no live stream (a
                    // `Rescan` answer, a push after the unsubscribe)
                    // leaves nothing to keep the mapping for.
                    if push && !mapped.is_some_and(|id| remote.workspace.is_stream(id)) {
                        remote.id_map.remove(&client_id);
                    }
                    if let Ok(Some(result)) = &accepted {
                        use crate::remote_workspace::{ActionKind, RemoteResult};
                        match result {
                            RemoteResult::Branches(read) if remote.branch_results.len() < 8 => {
                                remote.branch_results.push(read.clone());
                            }
                            RemoteResult::Failed(failure)
                                if failure.kind == ActionKind::BranchList =>
                            {
                                remote.branch_results.push(
                                    made_remote::git_branch::BranchListRead::Unavailable {
                                        reason: "The branch list could not be read.".to_owned(),
                                    },
                                );
                            }
                            result if crate::remote_workspace::is_action_result(result) => {
                                if remote.file_results.len() < 256 {
                                    remote.file_results.push(result.clone());
                                } else {
                                    remote.file_results_overflowed = true;
                                }
                            }
                            _ => {}
                        }
                    }
                    if listed {
                        let root = remote.workspace.root().clone();
                        let entries = remote
                            .workspace
                            .projection()
                            .directories
                            .get(&root)
                            .map(|directory| directory.entries.len());
                        self.diag.log_mut().record(
                            LogLevel::Info,
                            format!(
                                "remote listed applied: ok={} root_present={} entries={entries:?}",
                                accepted.is_ok(),
                                remote
                                    .workspace
                                    .projection()
                                    .directories
                                    .contains_key(&root)
                            ),
                        );
                    }
                }
                // Root and session results use dedicated client ports. They
                // still belong to workspace request ids and must be applied
                // through the same id map as the generic queue.
                use made_remote::protocol::{RootResolver, SessionCommandSink};
                let mut resolver = client.root_resolver();
                while let Some(mut resolution) = resolver.poll() {
                    self.diag.log_mut().record(
                        LogLevel::Info,
                        format!(
                            "remote root reply: generation {} ok={}",
                            resolution.generation,
                            resolution.result.is_ok()
                        ),
                    );
                    if let Some(workspace_id) = remote.id_map.remove(&resolution.request_id) {
                        resolution.request_id = workspace_id;
                    } else {
                        continue;
                    }
                    let generation = resolution.generation;
                    if let Ok(Some(crate::remote_workspace::RemoteResult::Root(path))) =
                        remote.workspace.accept_root(resolution)
                    {
                        if generation > client.identity().generation
                            && client.set_root(path, generation).is_ok()
                        {
                            // BEGIN remote-path (AIA-02)
                            rearm_claude_state(remote, &client);
                            // END remote-path
                            rearm_shell_start(remote, &client);
                        }
                    }
                }
                let mut sessions = client.session_sink();
                while let Some(reply) = sessions.poll() {
                    self.diag.log_mut().record(
                        LogLevel::Info,
                        format!("remote session reply: {}", operation_name(&reply.operation)),
                    );
                    // BEGIN remote-path (AIA-02)
                    // The client classifies Grok snapshots and events as
                    // unsolicited pushes riding the current attach id.
                    // They never consume a pending workspace request
                    // mapping, even by numeric id equality; a correlated
                    // GrokState reply arrives on the generic queue above.
                    if matches!(
                        reply.operation,
                        made_remote::protocol::Operation::GrokSnapshot { .. }
                            | made_remote::protocol::Operation::GrokEvent { .. }
                    ) {
                        let _ = remote.workspace.accept_grok_push(reply);
                        continue;
                    }
                    // Claude Code events and listings are pushes too.
                    if matches!(
                        reply.operation,
                        made_remote::protocol::Operation::ClaudeEvent { .. }
                            | made_remote::protocol::Operation::ClaudeListing { .. }
                    ) {
                        let changed = claude_status_changed(
                            remote.workspace.projection().claude.as_ref(),
                            &reply.operation,
                        );
                        if remote.workspace.accept_claude(reply).is_ok() && changed {
                            note_hook_event(self.integrations, &mut self.tab_states);
                        }
                        continue;
                    }
                    // END remote-path
                    if let Some(workspace_id) = remote.id_map.remove(&reply.request_id) {
                        let mut reply = reply;
                        reply.request_id = workspace_id;
                        let _ = remote.workspace.accept(reply);
                    } else {
                        // Unsolicited plugin state uses the attach request id,
                        // which can collide with a workspace request id.
                        let _ = remote.workspace.accept_session_event(reply);
                    }
                }
                (attach_reply, upload_replies, false)
            }
        };
        if !remote_urls.is_empty() {
            let server = self.remote_label().unwrap_or_default();
            let now = Instant::now();
            for url in remote_urls {
                let origin = crate::url_open::UrlOrigin::Remote(server.clone());
                if self.url_open.offer(url, origin, now) {
                    self.note_url_card();
                }
            }
        }
        if disconnected {
            self.fail_remote_transport();
            return;
        }
        if let Some(reply) = shell_reply {
            self.finish_follow_up_shell(reply);
        }
        if running_shell {
            self.adopt_follow_up_shell(None);
        }
        if attach_reply.is_some() || !upload_replies.is_empty() {
            self.finish_remote_replies(attach_reply, upload_replies);
        }
        if let Some(remote) = self.remote.as_mut() {
            if remote.attach_request.is_none() {
                if let Some((mut identity, path)) = remote.deferred_shell_cwd.take() {
                    // Only the generation is rebased; a report from another
                    // epoch fails `Identity::matches` and is dropped.
                    identity.generation = remote.workspace.identity().generation;
                    let _ = remote.workspace.report_shell_cwd(&identity, path);
                }
            }
        }
        {
            let Some(remote) = self.remote.as_mut() else {
                return;
            };
            if remote.attach_request.is_some() {
                return;
            }
            let Some(client) = remote.client.clone() else {
                return;
            };
            while let Some(command) = remote.workspace.next_command() {
                if remote.workspace.connection()
                    != crate::remote_workspace::ConnectionState::Connected
                    && !crate::remote_session::allow_before_attached(&command.operation)
                {
                    continue;
                }
                let workspace_id = command.request_id;
                let command_identity = command.identity;
                let operation = command.operation;
                // The client assigns its own ids, and those are the ones the
                // server knows: what never went out needs no cancel.
                if let made_remote::protocol::Operation::Cancel { request_id } = operation {
                    let sent = remote
                        .id_map
                        .iter()
                        .find(|(_, workspace_id)| **workspace_id == request_id)
                        .map(|(client_id, _)| *client_id);
                    if let Some(client_id) = sent {
                        remote.id_map.remove(&client_id);
                        client.cancel_request(client_id);
                    }
                    continue;
                }
                let root_select = matches!(
                    &operation,
                    made_remote::protocol::Operation::RootSelect { .. }
                );
                let grant = match &operation {
                    made_remote::protocol::Operation::RootSelect { path }
                    | made_remote::protocol::Operation::RootValidate { path } => Some(path.clone()),
                    _ => None,
                };
                if root_select {
                    // The transition already dropped the workspace's old-root
                    // work silently. Reset the client's bounded queues and id
                    // map too, so old pending requests cannot consume the
                    // in-flight slots the RootSelect needs. What the workspace
                    // still waits for is which root the server keeps.
                    let workspace = &remote.workspace;
                    remote.id_map.retain(|_, id| workspace.is_pending(*id));
                    if client.reset_pending().is_err() {
                        remote.workspace.disconnect();
                        break;
                    }
                    // BEGIN remote-path (AIA-02)
                    rearm_claude_state(remote, &client);
                    // END remote-path
                }
                match client.request(operation.clone(), grant.as_ref()) {
                    Ok(client_id) => {
                        remote.id_map.insert(client_id, workspace_id);
                    }
                    // The client's in-flight window is full: back-pressure,
                    // not a broken link. Keep the command and its place in
                    // line and try again on the next pump; the workspace's own
                    // request deadline ends it if the window never opens.
                    Err(made_remote::protocol::ProtocolError::Limit) => {
                        remote
                            .workspace
                            .requeue(made_remote::protocol::WireEnvelope::new(
                                command_identity,
                                workspace_id,
                                operation,
                            ));
                        break;
                    }
                    Err(_) => {
                        remote.workspace.disconnect();
                        break;
                    }
                }
            }
            let _ = remote.workspace.expire(Instant::now());
            remote.workspace.poll_branch_write(Instant::now());
            // Notifications are primary; the safety net only runs while the
            // tab is shown, and `reconcile` then reloads what it marked.
            // A hidden tab only marks what changed: it reloads on being
            // shown, so a background tab costs the server nothing per push.
            if self.visible {
                remote.workspace.refresh_safety_net(Instant::now());
                let _ = remote.workspace.reconcile();
            }
            let released = remote.workspace.take_released_streams();
            if !released.is_empty() {
                remote
                    .id_map
                    .retain(|_, workspace_id| !released.contains(workspace_id));
            }
        };
        self.sync_remote_sessions();
        // BEGIN remote-path (AIA-02)
        self.sync_remote_claude();
        // END remote-path
    }

    // BEGIN remote-path (AIA-02)
    /// Hand the remote workspace's owned Claude Code state to the tab, send
    /// a listing trigger the tab detected, and feed the tab's selected
    /// directory into the remote root precedence. Nothing here reads host
    /// processes or host paths.
    fn sync_remote_claude(&mut self) {
        let Some(remote) = self.remote.as_mut() else {
            return;
        };
        let Some(state) = crate::integrations::claude_code::tab_state_mut(
            self.integrations,
            &mut self.tab_states,
        ) else {
            return;
        };
        let hooks = match remote.claude_supported {
            Some(false) => Some(false),
            _ => remote.workspace.claude_hooks_available(),
        };
        let listing = remote.workspace.take_claude_listing();
        let sessions = remote
            .workspace
            .projection()
            .claude
            .as_ref()
            .map(|snapshot| snapshot.sessions.clone())
            .unwrap_or_default();
        state.apply_remote(
            &sessions,
            listing.as_ref(),
            self.terminal.as_ref().and_then(TerminalPane::title),
            hooks,
        );
        // A trigger carries no input or title bytes and goes only to a
        // supervisor that decodes it; the server ignores it while the tab
        // owns no live session.
        if state.take_remote_trigger()
            && remote.claude_supported == Some(true)
            && remote.attach_request.is_none()
        {
            if let Some(client) = remote.client.as_ref() {
                let _ = client.request(made_remote::protocol::Operation::ClaudeTrigger, None);
            }
        }
        let directory = state.remote_directory().and_then(|directory| {
            made_remote::protocol::RemotePath::new(directory.into_bytes()).ok()
        });
        let _ = remote.workspace.set_claude_root(directory);
    }
    // END remote-path

    /// Mirror the remote projection's session snapshot into the shared session
    /// map and drop stale rows once the remote integration no longer carries
    /// sessions. The projection is the only remote session channel; the
    /// shared map feeds the sessions panel and the workspace tab dots.
    fn sync_remote_sessions(&mut self) {
        let Some(remote) = self.remote.as_ref() else {
            return;
        };
        match remote.workspace.projection().sessions.clone() {
            Some(snapshot) => {
                self.session_map.apply_snapshot(&snapshot);
            }
            None => {
                if remote.workspace.integration()
                    != crate::remote_workspace::IntegrationState::Connected
                {
                    self.session_map.clear();
                }
            }
        }
    }

    fn fail_remote_transport(&mut self) {
        self.diag
            .log_mut()
            .record(LogLevel::Error, "remote transport disconnected");
        // Remote Claude Code status and title do not outlive the transport.
        self.teardown_tab_states();
        if let Some(remote) = self.remote.as_mut() {
            remote.workspace.disconnect();
            remote.phase = RemotePhase::Failed;
            remote.detail =
                "SSH disconnected. Queued input was discarded and will not be replayed.".to_owned();
            remote.companion_provisioned = false;
            remote.client = None;
            remote.attach_request = None;
            remote.capabilities_request = None;
            // BEGIN remote-path (AIA-02)
            remote.claude_supported = None;
            remote.claude_state_request = None;
            remote.start_shell = None;
            // END remote-path
            remote.deferred_shell_cwd = None;
            remote.holding_input = false;
            remote.upload = None;
            remote.shell_start = ShellStart::Idle;
            // Stale remote session rows must not outlive the transport.
            self.session_map.clear();
        }
        if let Some(terminal) = self.terminal.as_mut() {
            terminal.fail_remote_image_paste();
        }
    }

    fn finish_remote_replies(
        &mut self,
        attach_reply: Option<made_remote::protocol::WireEnvelope>,
        upload_replies: Vec<made_remote::protocol::WireEnvelope>,
    ) {
        if let Some(reply) = attach_reply {
            self.note_attach_reply(reply);
        }
        for reply in upload_replies {
            self.apply_upload_reply(reply);
        }
    }

    fn apply_upload_reply(&mut self, reply: made_remote::protocol::WireEnvelope) {
        let outcome = {
            let Some(remote) = self.remote.as_mut() else {
                return;
            };
            let Some(upload) = remote.upload.as_mut() else {
                return;
            };
            use made_remote::protocol::Operation;
            match &reply.operation {
                Operation::Ack if upload.begin_id == Some(reply.request_id) => {
                    upload.begin_acked = true;
                    upload.begin_id = None;
                    None
                }
                Operation::Ack if upload.inflight_chunk == Some(reply.request_id) => {
                    upload.inflight_chunk = None;
                    None
                }
                Operation::UploadResult { path, .. } => {
                    let pasted = path.to_utf8().ok().map(str::to_owned);
                    remote.upload = None;
                    Some(pasted)
                }
                Operation::Error { .. } => {
                    remote.upload = None;
                    Some(None)
                }
                _ => None,
            }
        };
        let Some(pasted) = outcome else {
            return;
        };
        let Some(terminal) = self.terminal.as_mut() else {
            return;
        };
        match pasted {
            Some(path) => {
                let _ = terminal.finish_remote_image_paste(&path, self.diag.log_mut());
            }
            None => terminal.fail_remote_image_paste(),
        }
    }

    fn note_attach_reply(&mut self, reply: made_remote::protocol::WireEnvelope) {
        self.diag.log_mut().record(
            LogLevel::Info,
            format!("remote attach reply: {}", operation_name(&reply.operation)),
        );
        let Some(remote) = self.remote.as_mut() else {
            return;
        };
        remote.attach_request = None;
        if !matches!(reply.operation, made_remote::protocol::Operation::Attached) {
            remote.deferred_shell_cwd = None;
        }
        match reply.operation {
            made_remote::protocol::Operation::Attached => {}
            made_remote::protocol::Operation::Error { code } => {
                self.diag
                    .log_mut()
                    .record(LogLevel::Error, format!("remote attach error: {code:?}"));
                remote.phase = RemotePhase::Failed;
                remote.detail = crate::remote_session::classify_error(code)
                    .detail()
                    .to_owned();
                remote.companion_provisioned = false;
                remote
                    .workspace
                    .project_unavailable(made_remote::protocol::ErrorCode::Unavailable);
                if let Some(client) = remote.client.take() {
                    client.disconnect();
                }
                return;
            }
            _ => {
                remote.phase = RemotePhase::Failed;
                remote.detail =
                    "The remote session did not attach. No local shell was started.".to_owned();
                remote.companion_provisioned = false;
                remote
                    .workspace
                    .project_unavailable(made_remote::protocol::ErrorCode::Unavailable);
                return;
            }
        }
        let open = remote.session_open;
        let epoch = remote.client.as_ref().map(|client| client.identity().epoch);
        // The companion attempt authenticated.
        remote.secret.authenticated();
        let attached = match open {
            crate::remote_session::SessionOpen::New => remote
                .workspace
                .mark_attached()
                .and_then(|()| remote.workspace.begin_resnapshot()),
            crate::remote_session::SessionOpen::Reattach => {
                remote.workspace.reattach(epoch.unwrap_or(0))
            }
        };
        if attached.is_err() {
            remote.phase = RemotePhase::Failed;
            remote.detail =
                "The remote session attached, but this tab could not accept it. Input was not sent."
                    .to_owned();
            remote.companion_provisioned = false;
            remote
                .workspace
                .project_unavailable(made_remote::protocol::ErrorCode::Unavailable);
            return;
        }
        remote.attached_once = true;
        remote.phase = RemotePhase::Ready;
        remote.shell_start = ShellStart::Idle;
        // BEGIN remote-path (AIA-02)
        // The companion's own OpenCode capability for this attach feeds the
        // diagnostics row. Attach never depends on the reply.
        remote.companion_opencode = None;
        remote.claude_supported = None;
        remote.claude_state_request = None;
        remote.start_shell = None;
        remote.capabilities_request = remote.client.as_ref().and_then(|client| {
            client
                .request(made_remote::protocol::Operation::Capabilities, None)
                .ok()
        });
        // END remote-path
        remote.holding_input = true;
        remote.detail =
            "SSH attached. Applying the remote snapshot before accepting input.".to_owned();
        let Some(client) = remote.client.clone() else {
            return;
        };
        let target = self.terminal_target;
        let (rows, cols) = remote_open_size(open, self.terminal.as_ref());
        let mut pane = TerminalPane::open_remote(target, rows, cols);
        pane.attach_remote_transport(Box::new(client.terminal_transport()));
        self.terminal = Some(pane);
        // A new remote terminal waits for its own fresh emission.
        self.teardown_tab_states();
        self.terminal_error = None;
        if let Some(remote) = self.remote.as_mut() {
            remote.snapshot_gate = crate::remote_session::SnapshotGate::default();
            remote.holding_input = true;
        }
        // An empty queue here is not completion. Input stays paused until done.
        self.pull_resnapshot();
    }

    /// A remote TUI launched from the launch bar (OpenCode, Grok Build or
    /// Claude Code) that exited with status 0 while the SSH attachment stays
    /// connected gives way to the remote interactive shell `Terminal SSH`
    /// starts, in the same pane and on the same attachment, with no exit
    /// banner. The banner's `Open shell` action starts the same shell after
    /// any other end while the attachment is connected. The shell starts in
    /// the explorer root once the directory reports the TUI made before it
    /// ended are applied; the companion falls back to the launch folder when
    /// that root is no longer usable on the server. A companion that cannot
    /// start it leaves the exit banner with the reason.
    fn poll_follow_up_shell(&mut self, now: Instant) {
        // BEGIN remote-path (AIA-02)
        let clean_tui_exit = matches!(
            self.terminal_target,
            TerminalTarget::RemoteOpenCode { .. }
                | TerminalTarget::RemoteGrok { .. }
                | TerminalTarget::RemoteClaude { .. }
        ) && self
            .terminal
            .as_ref()
            .is_some_and(TerminalPane::exited_cleanly);
        // END remote-path
        let Some(remote) = self.remote.as_mut() else {
            return;
        };
        let attached = remote_session_attached(remote);
        match remote.shell_start {
            ShellStart::Failed => {}
            // A lost transport is not a TUI exit: the tab offers Reconnect.
            ShellStart::Idle if !clean_tui_exit || !attached => {}
            ShellStart::Idle => self.begin_follow_up_shell(now),
            ShellStart::Waiting(_) | ShellStart::Settling(_) if !attached => {
                remote.shell_start = ShellStart::Idle;
            }
            ShellStart::Waiting(since) => {
                if remote.start_shell.is_some() {
                    self.begin_follow_up_shell(now);
                } else if remote.capabilities_request.is_none()
                    || now.saturating_duration_since(since) >= REMOTE_SHELL_SETTLE
                {
                    self.fail_follow_up_shell(
                        "The server's abilities are not known yet. Try again in a moment.",
                    );
                }
            }
            ShellStart::Settling(since) => {
                if !remote.workspace.root_settled()
                    && now.saturating_duration_since(since) < REMOTE_SHELL_SETTLE
                {
                    return;
                }
                let directory = remote.workspace.root().clone();
                let fallback = remote.workspace.launch_directory().clone();
                let request = remote.client.as_ref().map(|client| {
                    client.request(
                        made_remote::protocol::Operation::StartShell {
                            directory,
                            fallback,
                        },
                        None,
                    )
                });
                match request {
                    Some(Ok(id)) => remote.shell_start = ShellStart::Requested(id, now),
                    _ => self.fail_follow_up_shell("The request could not be sent. Try again."),
                }
            }
            ShellStart::Requested(_, since) => {
                if now.saturating_duration_since(since) >= REMOTE_SHELL_START_TIMEOUT {
                    self.fail_follow_up_shell(
                        "The server did not answer. Check the connection and try again.",
                    );
                }
            }
        }
    }

    /// Start the remote shell for the tab whose program ended: release the
    /// TUI's follow, so the shell starts where it left the tab, and let the
    /// explorer root settle. A companion that cannot decode the request is
    /// never sent it; the banner says why.
    fn begin_follow_up_shell(&mut self, now: Instant) {
        let Some(remote) = self.remote.as_mut() else {
            return;
        };
        match remote.start_shell {
            Some(true) => {}
            Some(false) => {
                self.fail_follow_up_shell(
                    "This server's Made helper is older than the app. Close this tab and open the server again to update it.",
                );
                return;
            }
            // The capabilities reply is on its way: wait for it, a moment at
            // most; when it never comes, say that, not that the helper is old.
            None => {
                if remote.capabilities_request.is_some() {
                    if !matches!(remote.shell_start, ShellStart::Waiting(_)) {
                        remote.shell_start = ShellStart::Waiting(now);
                    }
                } else {
                    self.fail_follow_up_shell(
                        "The server's abilities are not known yet. Try again in a moment.",
                    );
                }
                return;
            }
        }
        // The TUI's own end of follow is not the user's navigation: the shell
        // starts where the TUI left the tab.
        let directory = remote.workspace.tui_exit_directory(now);
        let _ = remote.workspace.release_tui_follow(directory);
        remote.shell_start = ShellStart::Settling(now);
        self.poll_follow_up_shell(now);
    }

    /// The exit banner's `Open shell` action of a remote tab whose SSH
    /// transport is connected: start the remote shell in the same pane after
    /// any end of its program, under the rules of a clean TUI exit. Returns
    /// whether the action applies; a lost transport has Reconnect instead.
    pub(crate) fn open_remote_shell(&mut self) -> bool {
        let Some(remote) = self.remote.as_ref() else {
            return false;
        };
        // The action belongs to the exit banner of a connected session.
        if !remote_session_attached(remote)
            || !self
                .terminal
                .as_ref()
                .is_some_and(|terminal| terminal.exit_banner_message().is_some())
        {
            return false;
        }
        match remote.shell_start {
            // A start is on its way; the banner follows its outcome.
            ShellStart::Waiting(..) | ShellStart::Settling(..) | ShellStart::Requested(..) => {}
            ShellStart::Idle | ShellStart::Failed => {
                if let Some(terminal) = self.terminal.as_mut() {
                    terminal.set_open_shell_failure(None);
                }
                self.begin_follow_up_shell(Instant::now());
            }
        }
        true
    }

    /// The companion answered the request to start the remote shell. On
    /// success the tab presents as a plain remote terminal tab, in the same
    /// pane: the ended program's per-terminal integration state and launch
    /// target are released. State a session channel carries goes when its
    /// integration reports the disconnect.
    fn finish_follow_up_shell(&mut self, reply: made_remote::protocol::WireEnvelope) {
        use made_remote::protocol::{ErrorCode, Operation};
        match reply.operation {
            Operation::ShellStarted { path } => self.adopt_follow_up_shell(Some(path)),
            // A child still runs in this terminal. A tab that saw its program
            // end is out of step with a shell that already runs there: take
            // that shell. Without an exit the program's state is unknown.
            Operation::Error {
                code: ErrorCode::InvalidRequest,
            } => {
                let ended = self
                    .terminal
                    .as_ref()
                    .is_some_and(|terminal| terminal.exit_status().is_some());
                if ended {
                    self.adopt_follow_up_shell(None);
                } else {
                    self.fail_follow_up_shell(
                        "The program may still be running on the server, so no shell was started. Close this tab and open the server again if it does not respond.",
                    );
                }
            }
            _ => self.fail_follow_up_shell(
                "The server could not start it. Try again, or close this tab and open the server again.",
            ),
        }
    }

    /// The tab's terminal now runs the remote shell, started in `path` (or
    /// already running there when the folder is not known).
    fn adopt_follow_up_shell(&mut self, path: Option<made_remote::protocol::RemotePath>) {
        let Some(authority) = self.terminal_target.authority() else {
            return;
        };
        self.diag.log_mut().record(
            LogLevel::Info,
            format!(
                "terminal {} ended; the remote shell started",
                self.terminal_target.log_label()
            ),
        );
        self.teardown_tab_states();
        self.terminal_target = TerminalTarget::RemoteShell { authority };
        if let Some(remote) = self.remote.as_mut() {
            // Whichever answer told the tab, the terminal's child is a new one:
            // a reset can have discarded the `ShellStarted` that does this
            // for the client, so it is done here as well.
            if let Some(client) = remote.client.as_ref() {
                client.child_replaced();
            }
            // BEGIN remote-path (AIA-02)
            remote.opencode = false;
            remote.grok = false;
            remote.claude = false;
            // END remote-path
            remote.shell_start = ShellStart::Idle;
            // The shell may have started in the launch folder instead.
            if let Some(path) = path.filter(|path| remote.workspace.shell_cwd() != Some(path)) {
                let identity = remote.workspace.identity().clone();
                let _ = remote.workspace.report_shell_cwd(&identity, path);
            }
        }
        if let Some(terminal) = self.terminal.as_mut() {
            terminal.restart_remote_in_place(self.terminal_target);
        }
    }

    /// The remote shell cannot be started: the tab keeps the exit banner and
    /// its `Open shell` action, now with the reason. Nothing runs locally and
    /// nothing is retried until the user asks again.
    fn fail_follow_up_shell(&mut self, reason: &str) {
        self.diag.log_mut().record(
            LogLevel::Warn,
            format!(
                "terminal {} ended; the remote shell could not start: {reason}",
                self.terminal_target.log_label()
            ),
        );
        if let Some(remote) = self.remote.as_mut() {
            remote.shell_start = ShellStart::Failed;
        }
        if let Some(terminal) = self.terminal.as_mut() {
            terminal.force_exit_banner();
            terminal.set_open_shell_failure(Some(reason.to_owned()));
        }
    }

    fn pump_remote_terminal(&mut self) -> bool {
        let before = self.terminal.as_ref().map(TerminalPane::output_bytes);
        let holding = self
            .remote
            .as_ref()
            .is_some_and(|remote| remote.holding_input);
        if !holding {
            if let Some(terminal) = self.terminal.as_mut() {
                let _ = terminal.pump(self.diag.log_mut());
            }
        } else {
            self.pull_resnapshot();
        }
        before != self.terminal.as_ref().map(TerminalPane::output_bytes)
    }

    /// Apply queued `TerminalOutput` frames. `poll_output` returning `None` does
    /// not resume input. Only the first `done: true` frame does, after it is fed.
    fn pull_resnapshot(&mut self) {
        let Some(client) = self
            .remote
            .as_ref()
            .and_then(|remote| remote.client.clone())
        else {
            return;
        };
        if !self
            .remote
            .as_ref()
            .is_some_and(|remote| remote.holding_input)
        {
            return;
        }
        let mut transport = client.terminal_transport();
        loop {
            let frame = transport.poll_output();
            let gate = self
                .remote
                .as_ref()
                .map(|remote| remote.snapshot_gate)
                .unwrap_or_default();
            let (gate, step) = match &frame {
                None => gate.observe_empty(),
                Some(frame) => gate.observe_frame(frame.done),
            };
            if let Some(remote) = self.remote.as_mut() {
                remote.snapshot_gate = gate;
            }
            let Some(frame) = frame else {
                break;
            };
            self.apply_snapshot_step(step, &frame.bytes);
            if matches!(step, crate::remote_session::SnapshotStep::Complete { .. }) {
                if let Some(terminal) = self.terminal.as_mut() {
                    terminal.resume_input();
                }
                if let Some(remote) = self.remote.as_mut() {
                    remote.holding_input = false;
                    remote.detail = "SSH attached.".to_owned();
                }
            }
        }
    }

    fn apply_snapshot_step(&mut self, step: crate::remote_session::SnapshotStep, bytes: &[u8]) {
        let Some(terminal) = self.terminal.as_mut() else {
            return;
        };
        match step {
            crate::remote_session::SnapshotStep::StillWaiting => {}
            crate::remote_session::SnapshotStep::Feed { reset: true }
            | crate::remote_session::SnapshotStep::Complete { reset: true } => {
                terminal.apply_resnapshot(bytes);
            }
            crate::remote_session::SnapshotStep::Feed { reset: false }
            | crate::remote_session::SnapshotStep::Complete { reset: false }
            | crate::remote_session::SnapshotStep::Live => {
                if !bytes.is_empty() {
                    terminal.feed_remote_output(bytes);
                }
            }
        }
    }

    fn pump_remote_upload(&mut self) {
        let pending = self
            .terminal
            .as_mut()
            .and_then(TerminalPane::take_pending_image);
        if let Some(bytes) = pending {
            let ready = self.remote.as_ref().is_some_and(|remote| {
                remote.attach_request.is_none()
                    && remote.client.is_some()
                    && !remote.holding_input
                    && remote.upload.is_none()
            });
            if !ready {
                if let Some(terminal) = self.terminal.as_mut() {
                    terminal.fail_remote_image_paste();
                }
            } else if let Some(remote) = self.remote.as_mut() {
                let upload_id = remote.next_upload;
                remote.next_upload = remote.next_upload.saturating_add(1);
                remote.upload = Some(PendingUpload {
                    upload_id,
                    bytes,
                    offset: 0,
                    begin_id: None,
                    begin_acked: false,
                    inflight_chunk: None,
                    commit_id: None,
                });
            }
        }
        let mut failed = false;
        {
            let Some(remote) = self.remote.as_mut() else {
                return;
            };
            let Some(client) = remote.client.clone() else {
                return;
            };
            let Some(upload) = remote.upload.as_mut() else {
                return;
            };
            if upload.begin_id.is_none() && !upload.begin_acked {
                match client.request(
                    made_remote::protocol::Operation::UploadBegin {
                        upload_id: upload.upload_id,
                        total: upload.bytes.len() as u64,
                    },
                    None,
                ) {
                    Ok(id) => upload.begin_id = Some(id),
                    Err(_) => {
                        remote.upload = None;
                        failed = true;
                    }
                }
            } else if upload.begin_acked
                && upload.inflight_chunk.is_none()
                && upload.commit_id.is_none()
            {
                if upload.offset < upload.bytes.len() as u64 {
                    let start = upload.offset as usize;
                    let end =
                        (start + made_remote::protocol::MAX_CHUNK_BYTES).min(upload.bytes.len());
                    let chunk = upload.bytes[start..end].to_vec();
                    let offset = upload.offset;
                    let upload_id = upload.upload_id;
                    match made_remote::protocol::Chunk::new(chunk) {
                        Ok(data) => match client.request(
                            made_remote::protocol::Operation::UploadChunk {
                                upload_id,
                                offset,
                                data,
                            },
                            None,
                        ) {
                            Ok(id) => {
                                if let Some(upload) = remote.upload.as_mut() {
                                    upload.inflight_chunk = Some(id);
                                    upload.offset = end as u64;
                                }
                            }
                            Err(_) => {
                                remote.upload = None;
                                failed = true;
                            }
                        },
                        Err(_) => {
                            remote.upload = None;
                            failed = true;
                        }
                    }
                } else {
                    let upload_id = upload.upload_id;
                    match client.request(
                        made_remote::protocol::Operation::UploadCommit { upload_id },
                        None,
                    ) {
                        Ok(id) => {
                            if let Some(upload) = remote.upload.as_mut() {
                                upload.commit_id = Some(id);
                            }
                        }
                        Err(_) => {
                            remote.upload = None;
                            failed = true;
                        }
                    }
                }
            }
        }
        if failed {
            self.fail_remote_paste();
        }
    }

    fn fail_remote_paste(&mut self) {
        if let Some(terminal) = self.terminal.as_mut() {
            terminal.fail_remote_image_paste();
        }
    }

    pub fn tick(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        let frame_time = now.saturating_duration_since(self.last_frame);
        self.last_frame = now;
        self.frame_ctx = Some(ctx.clone());
        self.finalize_paint_metrics();

        self.tick_count = self.tick_count.saturating_add(1);
        if self.remote.is_some() {
            self.tick_remote(ctx);
            return;
        }
        let mut active = false;

        let terminal_visible = self.visible && self.left_surface == LeftSurface::Terminal;
        let mut hidden_output_bytes = 0_u64;
        if let Some(terminal) = self.terminal.as_mut() {
            terminal.sync_visibility(ctx, self.diag.log_mut());
            let output_before = terminal.output_bytes();
            if terminal.pump(self.diag.log_mut()) || terminal.has_pending_input() {
                active = true;
                self.last_activity = now;
            }
            terminal.apply_clipboard_store(&self.platform, ctx, self.diag.log_mut());
            if !terminal_visible {
                hidden_output_bytes = terminal.output_bytes().saturating_sub(output_before);
            }
        }
        self.metrics.record_hidden_output(hidden_output_bytes);

        let cwd_change = self
            .terminal
            .as_mut()
            .and_then(TerminalPane::take_cwd_change);
        if let Some((cwd, cwd_observed_at)) = cwd_change {
            if note_terminal_cwd_once(&mut self.last_osc7_cwd, &cwd) {
                let outcome = self
                    .follow
                    .as_mut()
                    .map(|follow| follow.follow_shell_cwd(&cwd));
                match outcome {
                    Some(Ok(outcome)) => {
                        self.shell_cwd_error = None;
                        if outcome.active_session.is_none() {
                            self.shell_root_unavailable = None;
                            if let Some(explorer) = self.explorer.as_mut() {
                                explorer.clear_root_unavailable();
                            }
                        }
                        if let Some(validated) = self
                            .follow
                            .as_ref()
                            .and_then(SessionFollowCoordinator::terminal_cwd)
                        {
                            self.integration.set_terminal_cwd(validated);
                            self.terminal_cwd = validated.to_path_buf();
                        }
                        if outcome.root_switched
                            || self.explorer_generation_mismatch(outcome.generation)
                        {
                            self.instrumentation.cwd_root_started_at = Some(cwd_observed_at);
                            self.switch_root(
                                outcome.root,
                                outcome.generation,
                                RootSwitchOrigin::ShellCwd,
                            );
                            // Completed by the first pass that actually
                            // paints the explorer, using the end-of-pass
                            // timestamp. Recorded in `finalize_paint_metrics`.
                        } else if self.instrumentation.root_switch_origin
                            != Some(RootSwitchOrigin::ShellCwd)
                        {
                            self.instrumentation.cwd_root_started_at = None;
                        }
                    }
                    Some(Err(error)) => {
                        let detail = error.message();
                        self.shell_cwd_error = Some(detail.clone());
                        self.diag.log_mut().record(
                            LogLevel::Warn,
                            format!("shell directory unavailable: {detail}"),
                        );
                        // Shell errors are tracked independently. They mark the
                        // effective root unavailable only while the shell owns
                        // precedence; an authoritative agent root is untouched.
                        let shell_owns_root = self
                            .follow
                            .as_ref()
                            .is_none_or(|follow| !follow.is_agent_owned());
                        if shell_owns_root {
                            self.invalidate_preview_for_unavailable_root(detail);
                        }
                    }
                    None => {}
                }
            }
        }

        if self.drain_bridge_events() {
            active = true;
            self.last_activity = now;
        }

        let fs_activity = if let Some(explorer) = self.explorer.as_mut() {
            explorer.tick(self.diag.log_mut());
            let fs_activity = explorer.take_fs_activity();
            if let Some(latency) = explorer.take_switch_latency() {
                self.metrics.record_session_switch(latency);
                self.last_activity = now;
                active = true;
            }
            fs_activity
        } else {
            false
        };
        if fs_activity {
            self.note_git_fs_activity(now);
        }

        self.poll_shell_root_revalidation(now);
        self.maybe_schedule_shell_root_revalidation(now);
        self.poll_integrations(now);
        // After the integrations applied what the TUI reported before it
        // exited.
        self.replace_cleanly_exited_tui();

        self.try_send_pending_worktree();
        if self.poll_worktree() {
            active = true;
        }
        self.sync_git_status_scope();
        self.try_send_pending_git_status();
        if self.poll_git_status() {
            active = true;
        }
        if self.maybe_debounce_git_status(now) {
            active = true;
        }
        self.push_git_chrome();
        if self.pump_git_diff() {
            active = true;
        }
        // Discards before branches: when both asked in one frame, the discard
        // holds the write gate and the branch write is told it is busy.
        if self.pump_discards(now) {
            active = true;
        }
        if self.pump_branches(now) {
            active = true;
        }

        let bridge_counters = session_bridge(self.integrations, &self.tab_states)
            .map(|bridge| (bridge.dropped_events(), bridge.coalesced_states()));
        if let Some((dropped, coalesced)) = bridge_counters {
            self.metrics.set_bridge_counters(dropped, coalesced);
        }
        if let Some(bridge) = session_bridge(self.integrations, &self.tab_states) {
            let update = self.focus.tick(bridge);
            if update.outcome != FocusOutcome::Idle {
                self.handle_focus_update(update);
            }
        }
        if self.url_open.poll(now) > 0 {
            active = true;
            self.last_activity = now;
            self.note_url_card();
        }

        let explorer_ready = self
            .explorer
            .as_ref()
            .is_none_or(|explorer| explorer.is_root_ready());
        if !self.startup_recorded && self.terminal.is_some() && explorer_ready {
            self.metrics.record_startup(self.started_at.elapsed());
            self.startup_recorded = true;
            self.diag.log_mut().record(
                LogLevel::Info,
                format!(
                    "startup to interactive shell: {:.0}ms",
                    self.started_at.elapsed().as_secs_f64() * 1000.0
                ),
            );
        }

        let recent_activity =
            now.saturating_duration_since(self.last_activity) < Duration::from_millis(250);
        let sampleable = self.last_tick_active;
        if self.benchmark_frames || ((active || recent_activity) && sampleable) {
            self.metrics.record_frame(frame_time);
        }
        self.last_tick_active = active || recent_activity;

        if active || recent_activity {
            ctx.request_repaint_after(crate::metrics::ACTIVE_REPAINT_INTERVAL);
        } else if self.bridge().is_some_and(BridgeHandle::is_connected) {
            ctx.request_repaint_after(Duration::from_millis(50));
        } else {
            ctx.request_repaint_after(Duration::from_millis(150));
        }
    }

    /// Apply a background availability observation for the shell-owned root.
    ///
    /// Results are gated on both authority (no active agent session) and the
    /// exact root generation/path observed. A late result from a replaced root
    /// or from before an agent took precedence is discarded.
    fn poll_shell_root_revalidation(&mut self, now: Instant) {
        let mut latest = None;
        while let Some(result) = self.shell_root_worker.try_recv() {
            latest = Some(result);
        }
        let Some(result) = latest else {
            return;
        };
        self.shell_root_check_in_flight = false;

        let shell_authoritative = self.follow.as_ref().is_some_and(|follow| {
            !follow.is_agent_owned() && follow.generation() == result.generation
        });
        if !shell_authoritative || self.explorer_root() != Some(result.path.as_path()) {
            return;
        }

        match apply_shell_root_availability(
            &mut self.shell_root_unavailable,
            &result.path,
            &result.result,
        ) {
            ShellRootTransition::Unchanged => {}
            ShellRootTransition::BecameUnavailable(detail) => {
                self.diag.log_mut().record(
                    LogLevel::Warn,
                    format!(
                        "shell directory unavailable at {}: {}; keeping the last usable tree",
                        result.path.display(),
                        detail
                    ),
                );
                self.invalidate_preview_for_unavailable_root(detail);
                self.last_activity = now;
            }
            ShellRootTransition::Recovered => {
                self.diag.log_mut().record(
                    LogLevel::Info,
                    format!(
                        "shell directory available again at {}",
                        result.path.display()
                    ),
                );
                if !self
                    .explorer
                    .as_ref()
                    .is_some_and(ExplorerPane::keeps_file_view_across_root_change)
                {
                    self.close_preview();
                }
                if let Some(explorer) = self.explorer.as_mut() {
                    explorer.clear_root_unavailable();
                    // The directory may have a new inode (delete + recreate).
                    // Reinstall the root so the watcher and tree include changes
                    // made while it was absent.
                    explorer.retry();
                }
                self.last_activity = now;
            }
        }
    }

    /// Offer a low-frequency check only while the shell owns the root. The
    /// worker has a bounded one-slot queue and never blocks a frame.
    fn maybe_schedule_shell_root_revalidation(&mut self, now: Instant) {
        if self.shutdown_done || self.shell_root_check_in_flight {
            return;
        }
        let Some(follow) = self.follow.as_ref() else {
            return;
        };
        if follow.is_agent_owned() {
            return;
        }
        if now.saturating_duration_since(self.shell_root_checked_at)
            < self.shell_root_check_interval
        {
            return;
        }
        let Some(root) = self.explorer_root().map(Path::to_path_buf) else {
            return;
        };
        let generation = follow.generation();
        if self.shell_root_worker.request(root, generation) {
            self.shell_root_check_in_flight = true;
            self.shell_root_checked_at = now;
        }
    }

    fn drain_bridge_events(&mut self) -> bool {
        let Some(bridge) = session_bridge(self.integrations, &self.tab_states) else {
            return false;
        };
        let mut events = Vec::new();
        for _ in 0..MAX_BRIDGE_EVENTS_PER_FRAME {
            match bridge.try_recv() {
                Ok(event) => events.push(event),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => break,
            }
        }
        if events.is_empty() {
            return false;
        }
        for event in events {
            self.handle_bridge_event(event);
        }
        true
    }

    fn handle_bridge_event(&mut self, event: BridgeEvent) {
        // Rejected clients can reach the bridge long enough to emit protocol
        // errors and disconnects. Only events owned by the current
        // authenticated connection may affect integration, follow, focus, or
        // session state.
        if !self.integration.accepts_event(&event) {
            self.log_ignored_connection_event(&event);
            return;
        }

        // Focus results are correlated by the focus controller; applying them
        // here first could turn an uncorrelated/stale result into a false
        // integration failure.
        if !matches!(event, BridgeEvent::FocusResult(_)) {
            let change = self.integration.apply_bridge_event(&event);
            if change.changed() {
                self.diag.record_status(&change);
            }
        }

        if !matches!(&event, BridgeEvent::State(_)) {
            let outcome = self
                .follow
                .as_mut()
                .and_then(|follow| follow.apply_bridge_event(&event));
            if let Some(outcome) = outcome {
                if outcome.root_switched || self.explorer_generation_mismatch(outcome.generation) {
                    self.switch_root(
                        outcome.root.clone(),
                        outcome.generation,
                        RootSwitchOrigin::Session,
                    );
                }
                if matches!(outcome.update, SessionFollowUpdate::NoActiveSession) {
                    self.settle_no_active_root(&outcome.root);
                }
            }
        }

        match event {
            BridgeEvent::Connected(info) => {
                self.focus.cancel();
                self.focus.clear_error();
                self.session_map.clear();
                if self.integration.status().is_connected() {
                    self.focus_unavailable = None;
                    self.diag.log_mut().push(
                        LogEntry::new(
                            LogLevel::Info,
                            format!(
                                "OpenCode integration connected (plugin {}, OpenCode {}, protocol {})",
                                info.plugin_version, info.opencode_version, info.protocol_version
                            ),
                        )
                        .with_connection(info.connection_id),
                    );
                } else {
                    self.diag.log_mut().push(
                        LogEntry::new(
                            LogLevel::Warn,
                            format!(
                                "OpenCode integration rejected: {}",
                                self.integration.reason().human()
                            ),
                        )
                        .with_connection(info.connection_id),
                    );
                }
            }
            BridgeEvent::State(snapshot) => self.handle_state(snapshot),
            BridgeEvent::FocusResult(result) => {
                if let Some(bridge) = session_bridge(self.integrations, &self.tab_states) {
                    let update = self.focus.handle_result(bridge, result);
                    self.handle_focus_update(update);
                }
            }
            BridgeEvent::Disconnected(info) => {
                if !info.replaced {
                    self.focus.cancel();
                    self.session_map.clear();
                    self.diag.log_mut().push(
                        LogEntry::new(
                            LogLevel::Warn,
                            format!("integration disconnected: {}", info.reason),
                        )
                        .with_connection(info.connection_id),
                    );
                }
            }
            BridgeEvent::ProtocolError(error) => {
                if error.fatal {
                    self.focus.cancel();
                }
                self.diag.log_mut().push(
                    LogEntry::new(
                        LogLevel::Warn,
                        format!("integration protocol error: {}", error.message),
                    )
                    .with_reason(error.code),
                );
            }
            BridgeEvent::HeartbeatTimeout(timeout) => {
                self.focus.cancel();
                self.session_map.clear();
                self.diag.log_mut().push(
                    LogEntry::new(
                        LogLevel::Warn,
                        format!(
                            "integration heartbeat timed out after {} missed pongs",
                            timeout.missed_pongs
                        ),
                    )
                    .with_connection(timeout.connection_id),
                );
            }
            BridgeEvent::Goodbye(goodbye) => {
                self.focus.cancel();
                self.session_map.clear();
                self.diag.log_mut().push(
                    LogEntry::new(
                        LogLevel::Info,
                        format!("OpenCode integration unloaded: {}", goodbye.reason),
                    )
                    .with_connection(goodbye.connection_id),
                );
            }
        }
    }

    fn handle_state(&mut self, snapshot: SessionSnapshot) {
        let received_at = Instant::now();
        if self.integration.connection().is_none() || self.integration.status().is_unsupported() {
            self.diag.log_mut().record(
                LogLevel::Warn,
                "ignored session state from an unsupported integration",
            );
            return;
        }
        let outcome = self
            .follow
            .as_mut()
            .map(|follow| follow.apply_snapshot(snapshot.clone()));
        let accepted = outcome.as_ref().is_none_or(|outcome| {
            !matches!(
                outcome.update,
                SessionFollowUpdate::StaleRevision { .. }
                    | SessionFollowUpdate::RejectedSnapshot { .. }
            )
        });
        if !accepted {
            if let Some(outcome) = &outcome {
                match &outcome.update {
                    SessionFollowUpdate::StaleRevision {
                        revision,
                        last_accepted,
                    } => {
                        self.diag.log_mut().record(
                            LogLevel::Info,
                            format!(
                                "discarded stale session state revision {revision} (last accepted {last_accepted})"
                            ),
                        );
                    }
                    SessionFollowUpdate::RejectedSnapshot { detail } => {
                        self.diag.log_mut().record(
                            LogLevel::Warn,
                            format!("discarded invalid session state: {detail}"),
                        );
                    }
                    _ => {}
                }
            }
            return;
        }

        let map_update = self.session_map.apply_snapshot(&snapshot);
        let active_changed = map_update.active_changed;
        if !map_update.is_empty() {
            self.last_activity = Instant::now();
        }

        let Some(outcome) = outcome else {
            return;
        };
        match &outcome.update {
            SessionFollowUpdate::ActiveSession => {
                self.shell_root_unavailable = None;
                if let Some(explorer) = self.explorer.as_mut() {
                    explorer.clear_root_unavailable();
                }
                self.integration.note_root(&outcome.root);
                if let Some(active) = &outcome.active_session {
                    self.diag.log_mut().push(
                        LogEntry::new(
                            LogLevel::Info,
                            format!("active session {} ({})", active.session_id, active.title),
                        )
                        .with_session(active.session_id.clone()),
                    );
                }
                if outcome.root_switched || self.explorer_generation_mismatch(outcome.generation) {
                    self.switch_root(
                        outcome.root.clone(),
                        outcome.generation,
                        RootSwitchOrigin::Session,
                    );
                } else if active_changed {
                    // The explorer root did not change; the session map/active
                    // identity updated in this frame.
                    self.metrics.record_session_switch(received_at.elapsed());
                    // The branch may have changed under the same worktree root;
                    // refresh the read-only header metadata.
                    self.request_worktree(outcome.root.clone(), outcome.generation);
                }
            }
            SessionFollowUpdate::ViewDirectory => {
                self.shell_root_unavailable = None;
                if let Some(explorer) = self.explorer.as_mut() {
                    explorer.clear_root_unavailable();
                }
                self.integration.note_root(&outcome.root);
                if outcome.root_switched || self.explorer_generation_mismatch(outcome.generation) {
                    let view = self
                        .follow
                        .as_ref()
                        .and_then(SessionFollowCoordinator::view_directory)
                        .map(|view| view.directory().display().to_string());
                    self.switch_root(
                        outcome.root.clone(),
                        outcome.generation,
                        RootSwitchOrigin::Session,
                    );
                    if let Some(view) = view {
                        self.diag.log_mut().push(LogEntry::new(
                            LogLevel::Info,
                            format!("view directory followed: {view}"),
                        ));
                    }
                }
            }
            SessionFollowUpdate::ViewDirectoryUnavailable { directory, detail } => {
                self.diag.log_mut().push(LogEntry::new(
                    LogLevel::Warn,
                    format!(
                        "view directory unavailable at {}: {detail}",
                        directory.display()
                    ),
                ));
                if outcome.root_switched || self.explorer_generation_mismatch(outcome.generation) {
                    self.switch_root(
                        outcome.root.clone(),
                        outcome.generation,
                        RootSwitchOrigin::Session,
                    );
                }
                // A reported but unusable view directory falls back to the
                // shell root without presenting an unavailable-root tree.
                self.settle_no_active_root(&outcome.root);
            }
            SessionFollowUpdate::ActiveDirectoryUnavailable {
                session_id, detail, ..
            } => {
                self.integration
                    .note_active_directory_unavailable(session_id.clone(), detail.clone());
                self.present_unavailable_root(
                    outcome.root.clone(),
                    outcome.generation,
                    detail.clone(),
                );
                self.diag.log_mut().push(
                    LogEntry::new(
                        LogLevel::Warn,
                        format!("active session directory unavailable: {detail}"),
                    )
                    .with_session(session_id.clone()),
                );
            }
            SessionFollowUpdate::NoActiveSession => {
                if outcome.root_switched || self.explorer_generation_mismatch(outcome.generation) {
                    self.switch_root(
                        outcome.root.clone(),
                        outcome.generation,
                        RootSwitchOrigin::Session,
                    );
                }
                self.settle_no_active_root(&outcome.root);
            }
            _ => {}
        }
    }

    fn explorer_generation_mismatch(&self, generation: RootGeneration) -> bool {
        self.explorer
            .as_ref()
            .is_some_and(|explorer| explorer.generation() != generation)
    }

    /// No active session released the agent root. If the resulting fallback is
    /// itself gone, do not leave the previous preview/tree presented as usable:
    /// clear the preview and return to the explicit unavailable state.
    fn settle_no_active_root(&mut self, root: &Path) {
        if usable_directory(root) {
            self.shell_root_unavailable = None;
            if let Some(explorer) = self.explorer.as_mut() {
                explorer.clear_root_unavailable();
            }
        } else {
            self.invalidate_preview_for_unavailable_root(format!(
                "the effective root {} is unavailable",
                root.display()
            ));
        }
    }

    /// Present the last usable tree under an unavailable marker without
    /// treating the unavailable directory as current.
    ///
    /// When the generation advanced, the explorer is rebuilt at the last usable
    /// root so tree, watcher, and preview work started for the previous root
    /// identity cannot be applied. The preview surface and its pending reads
    /// are closed before the rebuild. If the last usable root itself no longer
    /// exists, the retained pane is kept and marked unavailable.
    fn present_unavailable_root(
        &mut self,
        root: PathBuf,
        generation: RootGeneration,
        detail: String,
    ) {
        // This covers both the rebuilt-tree and `keep_cached_tree` branches,
        // including the case where the last usable root itself was deleted.
        self.invalidate_preview_for_unavailable_root(detail.clone());
        self.shell_root_unavailable = None;
        let needs_rebuild = self
            .explorer
            .as_ref()
            .is_none_or(|explorer| explorer.generation() != generation);
        let keep_cached_tree = self.explorer.is_some() && !usable_directory(&root);
        if needs_rebuild && !keep_cached_tree {
            let retained = self
                .explorer
                .as_mut()
                .and_then(ExplorerPane::detach_retained);
            let mut explorer = local_explorer(&root, generation);
            if let Some(retained) = retained {
                explorer.adopt_retained(retained);
            }
            explorer.mark_root_unavailable(detail);
            self.explorer = Some(explorer);
            self.request_worktree(root, generation);
            self.diag.log_mut().record(
                LogLevel::Info,
                format!(
                    "explorer root invalidated for an unavailable directory (generation {})",
                    generation
                ),
            );
        }
        self.last_activity = Instant::now();
    }

    fn log_ignored_connection_event(&mut self, event: &BridgeEvent) {
        let kind = match event {
            BridgeEvent::ProtocolError(_) => "protocol error",
            BridgeEvent::Disconnected(_) => "disconnect",
            BridgeEvent::HeartbeatTimeout(_) => "heartbeat timeout",
            BridgeEvent::Goodbye(_) => "goodbye",
            _ => "event",
        };
        let connection = event
            .connection_id()
            .map_or_else(|| "unauthenticated".to_owned(), |id| id.to_string());
        let current = self
            .integration
            .connection()
            .map_or_else(|| "none".to_owned(), |info| info.connection_id.to_string());
        let code = match event {
            BridgeEvent::ProtocolError(error) => format!(" ({})", error.code),
            _ => String::new(),
        };
        self.diag.log_mut().record(
            LogLevel::Info,
            format!(
                "ignored {kind}{code} from non-current connection {connection} (current {current})"
            ),
        );
    }

    fn switch_root(&mut self, root: PathBuf, generation: RootGeneration, origin: RootSwitchOrigin) {
        // A document with unsaved edits, or one already kept open, outlives
        // the root change; any other file view is cleared by it.
        let retained = self
            .explorer
            .as_mut()
            .and_then(ExplorerPane::detach_retained);
        if retained.is_none() {
            self.close_preview();
            self.clear_preview_instrumentation();
        }
        if origin != RootSwitchOrigin::ShellCwd {
            self.instrumentation.cwd_root_started_at = None;
        }
        self.instrumentation.root_switch_origin = Some(origin);
        let Some(explorer) = self.explorer.as_mut() else {
            return;
        };
        *explorer = local_explorer(&root, generation);
        if let Some(retained) = retained {
            explorer.adopt_retained(retained);
        }
        explorer.begin_switch_measurement();
        self.diag.log_mut().record(
            LogLevel::Info,
            format!(
                "explorer root switched to {} (generation {})",
                root.display(),
                generation
            ),
        );
        self.request_worktree(root, generation);
        self.last_activity = Instant::now();
    }

    fn request_worktree(&mut self, root: PathBuf, generation: RootGeneration) {
        if self.worktree.generation != generation {
            self.worktree.metadata = None;
        }
        self.worktree.generation = generation;
        self.worktree.loading = true;
        self.pending_worktree.offer(root, generation);
        self.try_send_pending_worktree();
    }

    fn try_send_pending_worktree(&mut self) {
        let worker = &self.worktree_worker;
        if self
            .pending_worktree
            .try_send(|root, generation| worker.request(root.to_path_buf(), generation))
        {
            self.worktree.loading = true;
        }
    }

    fn poll_worktree(&mut self) -> bool {
        let mut changed = false;
        while let Some(result) = self.worktree_worker.try_recv() {
            let current = self
                .follow
                .as_ref()
                .map(SessionFollowCoordinator::generation)
                .unwrap_or(self.worktree.generation);
            if result.generation != current {
                continue;
            }
            self.worktree.generation = result.generation;
            self.worktree.loading = false;
            self.worktree.metadata = Some(result.metadata.clone());
            changed = true;
            let status = result.metadata.status;
            match status {
                MetadataStatus::Known => {
                    self.diag.log_mut().record(
                        LogLevel::Info,
                        format!("worktree metadata: {}", result.metadata.header_label()),
                    );
                }
                MetadataStatus::Unknown => {
                    self.diag.log_mut().record(
                        LogLevel::Info,
                        "worktree metadata unknown (plain folder or non-git root)",
                    );
                }
                MetadataStatus::Unavailable => {
                    self.diag.log_mut().record(
                        LogLevel::Warn,
                        "git metadata unavailable; explorer continues as a plain folder",
                    );
                }
            }
        }
        changed
    }

    fn is_git_repo(&self) -> bool {
        self.worktree
            .metadata
            .as_ref()
            .is_some_and(|metadata| metadata.is_known() && metadata.is_worktree)
    }

    fn note_git_fs_activity(&mut self, now: Instant) {
        if self.is_git_repo() {
            self.git_status.dirty_at = Some(now);
        }
    }

    fn sync_git_status_scope(&mut self) {
        if !self.is_git_repo() {
            self.git_status.clear();
            self.pending_git_status.clear();
            return;
        }
        let generation = self.worktree.generation;
        if self.git_status.generation != generation {
            self.git_status.clear();
            self.git_status.generation = generation;
        }
        if !self.git_status.attempted && !self.git_status.loading {
            self.request_git_status();
        }
    }

    fn request_git_status(&mut self) {
        if !self.is_git_repo() {
            return;
        }
        let Some(root) = self
            .explorer
            .as_ref()
            .and_then(ExplorerPane::root)
            .map(Path::to_path_buf)
        else {
            return;
        };
        let toplevel = self
            .worktree
            .metadata
            .as_ref()
            .and_then(|metadata| metadata.toplevel.clone());
        let generation = self.worktree.generation;
        self.git_status.generation = generation;
        self.git_status.loading = true;
        self.git_status.attempted = true;
        self.git_status.request_started_at = Some(Instant::now());
        self.pending_git_status.offer(GitStatusJob {
            root,
            toplevel,
            generation,
        });
        self.try_send_pending_git_status();
    }

    /// Refresh when the user opens source control and the snapshot is stale.
    pub(crate) fn refresh_git_status_if_stale(&mut self) {
        if !self.is_git_repo() {
            return;
        }
        let stale = self.git_status.snapshot.is_none()
            || self.git_status.failed
            || self.git_status.dirty_at.is_some();
        if !stale {
            return;
        }
        if self.git_status.loading {
            return;
        }
        self.git_status.dirty_at = None;
        self.request_git_status();
    }

    fn try_send_pending_git_status(&mut self) {
        let worker = &self.git_status_worker;
        if self
            .pending_git_status
            .try_send(|job| worker.request(job.clone()))
        {
            self.git_status.loading = true;
        }
    }

    fn poll_git_status(&mut self) -> bool {
        let mut changed = false;
        while let Some(result) = self.git_status_worker.try_recv() {
            if result.generation != self.worktree.generation || !self.is_git_repo() {
                continue;
            }
            self.git_status.loading = false;
            self.git_status.serial += 1;
            changed = true;
            match result.read {
                GitStatusRead::Ready(snapshot) => {
                    let count: usize = snapshot.groups.iter().map(|group| group.rows.len()).sum();
                    self.git_status.snapshot = Some(snapshot);
                    self.git_status.submodules = result.submodules;
                    self.git_status.failed = false;
                    self.diag
                        .log_mut()
                        .record(LogLevel::Info, format!("git status: {count} change(s)"));
                }
                GitStatusRead::Failed { reason } | GitStatusRead::Unavailable { reason } => {
                    if self.git_status.snapshot.is_none() {
                        self.git_status.failed = true;
                    }
                    self.diag.log_mut().record(
                        LogLevel::Warn,
                        format!("git status unavailable; explorer continues ({reason})"),
                    );
                }
            }
            let watch_after_request = self.git_status.dirty_at.is_some_and(|dirty| {
                self.git_status
                    .request_started_at
                    .is_some_and(|started| dirty > started)
            });
            if !watch_after_request {
                self.git_status.dirty_at = None;
            }
        }
        changed
    }

    fn maybe_debounce_git_status(&mut self, now: Instant) -> bool {
        let Some(dirty_at) = self.git_status.dirty_at else {
            return false;
        };
        if !self.is_git_repo() {
            self.git_status.dirty_at = None;
            return false;
        }
        if now.saturating_duration_since(dirty_at) < GIT_STATUS_DEBOUNCE {
            return false;
        }
        if self.git_status.loading {
            if self
                .git_status
                .request_started_at
                .is_some_and(|started| started >= dirty_at)
            {
                self.git_status.dirty_at = None;
            }
            return false;
        }
        self.git_status.dirty_at = None;
        self.request_git_status();
        true
    }

    fn push_git_chrome(&mut self) {
        let Some(explorer) = self.explorer.as_mut() else {
            return;
        };
        let metadata = self.worktree.metadata.as_ref();
        let show_icon =
            metadata.is_some_and(|metadata| metadata.is_known() && metadata.is_worktree);
        let header = GitHeader {
            show_icon,
            branch: metadata.and_then(|metadata| metadata.branch.clone()),
            detached: metadata.is_some_and(|metadata| metadata.detached),
            commit_abbrev: metadata.and_then(|metadata| metadata.commit_abbrev.clone()),
            commit_subject: metadata.and_then(|metadata| metadata.commit_subject.clone()),
            is_linked_worktree: metadata.is_some_and(|metadata| metadata.is_linked_worktree),
            directory_name: metadata.and_then(|metadata| metadata.directory_name.clone()),
        };
        let loading = self.git_status.loading && self.git_status.snapshot.is_none();
        explorer.set_submodules(self.git_status.submodules.clone());
        explorer.apply_git_chrome(ExplorerGitChrome {
            header,
            status: self.git_status.snapshot.clone(),
            failed: self.git_status.failed && self.git_status.snapshot.is_none(),
            loading,
            serial: self.git_status.serial,
        });
    }

    /// Run the branch reads and writes the list asked for and hand it the
    /// answers of the current root. A write that finishes, whatever the root
    /// it started under, makes the head line and the status read again.
    fn pump_branches(&mut self, now: Instant) -> bool {
        let mut active = false;
        if let Some(explorer) = self.explorer.as_mut() {
            if let (Some(root), generation) = (
                explorer.root().map(Path::to_path_buf),
                explorer.generation(),
            ) {
                let gate = GitGate {
                    generation,
                    epoch: 0,
                };
                while let Some(request) = explorer.take_branch_request() {
                    match request {
                        BranchRequest::List => self.branch_ops.request_list(gate, root.clone()),
                        BranchRequest::Write(write) => {
                            // One write at a time in a tab: a discard that
                            // really runs holds the gate too, also one of a
                            // root that was replaced.
                            if explorer.discards().is_busy()
                                || self.discard_ops.is_writing()
                                || self.support_ops.is_removing()
                                || self.branch_ops.write(gate, root.clone(), write).is_err()
                            {
                                explorer.branch_write_busy();
                            }
                        }
                    }
                    active = true;
                }
                for reply in self.branch_ops.poll(gate) {
                    explorer.apply_branch_reply(reply);
                    active = true;
                }
            }
        }
        let writing = self.branch_ops.is_writing();
        if self.branch_writing && !writing {
            // The branch, the files and the changes may all be different now.
            if let Some(root) = self
                .explorer
                .as_ref()
                .and_then(|explorer| explorer.root().map(Path::to_path_buf))
            {
                let generation = self.worktree.generation;
                self.request_worktree(root, generation);
            }
            self.note_git_fs_activity(now);
            active = true;
        }
        self.branch_writing = writing;
        active
    }

    /// Run what the git view's Undo asked for, off the UI thread, and hand it
    /// the answers of the current root: record the state of the files a
    /// question is about, probe the trash, check that a restore is allowed,
    /// and run the steps of a confirmed discard one after the other. The write
    /// gate is shared with the branch writes; a result for a replaced root is
    /// dropped and the state is read again after every discard.
    fn pump_discards(&mut self, now: Instant) -> bool {
        let Some(explorer) = self.explorer.as_mut() else {
            return false;
        };
        let (Some(root), generation) = (
            explorer.root().map(Path::to_path_buf),
            explorer.generation(),
        ) else {
            return false;
        };
        let toplevel = self
            .worktree
            .metadata
            .as_ref()
            .and_then(|metadata| metadata.toplevel.clone());
        let relative = discard_root(&mut self.discard_root, &root, toplevel.as_deref());
        explorer.set_discard_root(toplevel.as_deref().zip(relative));
        let writing = self.discard_ops.is_writing() || self.support_ops.is_removing();
        let branch = self.branch_ops.is_writing();
        explorer.set_write_busy(branch || explorer.branch_switcher().is_running(), writing);
        let gate = GitGate {
            generation,
            epoch: 0,
        };
        let mut active = false;
        // A discard that started under a replaced root no longer holds this
        // tab; git finishes it and its answer is dropped.
        if self
            .discard_step
            .is_some_and(|(started, _)| started != generation)
        {
            explorer.discards_mut().abandon();
            self.discard_step = None;
            self.discard_questions.clear();
            active = true;
        }
        // Where nothing can be asked no effect is run; a step that runs still
        // ends below, and the next one is started where it was confirmed.
        let asking = toplevel.filter(|_| explorer.discards_ready());
        while let Some(effect) = explorer.discards_mut().take_effect() {
            active = true;
            let Some(toplevel) = &asking else {
                continue;
            };
            match effect {
                Effect::Record { ticket, paths } => {
                    let question = self.discard_ops.record(gate, toplevel.clone(), paths);
                    self.discard_questions.insert(ticket, question);
                }
                Effect::ProbeTrash { ticket, paths } => {
                    self.support_ops
                        .probe_trash(gate, ticket, paths, explorer.trash_probe());
                }
                Effect::Checks { ticket } => {
                    self.support_ops
                        .check_restore(gate, ticket, toplevel.clone());
                }
                Effect::Close { ticket } => {
                    if let Some(question) = self.discard_questions.remove(&ticket) {
                        self.discard_ops.close_question(question);
                    }
                }
            }
        }
        for reply in self.discard_ops.poll(gate) {
            active = true;
            match reply {
                DiscardReply::Recorded {
                    question, states, ..
                } => {
                    let ticket = self
                        .discard_questions
                        .iter()
                        .find(|(_, asked)| **asked == question)
                        .map(|(ticket, _)| *ticket);
                    if let Some(ticket) = ticket {
                        explorer.discards_mut().recorded(ticket, states);
                    }
                }
                DiscardReply::Pending { .. } => explorer.discards_mut().still_running(),
                DiscardReply::Write {
                    request, outcome, ..
                } => {
                    self.discard_step = None;
                    match request.kind {
                        DiscardKind::Restore => explorer.discards_mut().restored(outcome),
                        DiscardKind::Unstage => explorer.discards_mut().unstaged(outcome),
                    }
                }
            }
        }
        for reply in self.support_ops.poll(gate) {
            active = true;
            match reply {
                crate::discard_support::SupportReply::Trash { ticket, usable, .. } => {
                    explorer.discards_mut().trash_known(ticket, usable);
                }
                crate::discard_support::SupportReply::Checks { ticket, checks, .. } => {
                    explorer.discards_mut().checks_done(ticket, checks)
                }
                crate::discard_support::SupportReply::Deleted { outcomes, .. } => {
                    self.discard_step = None;
                    explorer.discards_mut().deleted(outcomes);
                }
            }
        }
        // The next step of a confirmed discard, once the one before it
        // answered. It runs where it was confirmed or not at all: nothing is
        // kept for later.
        let confirmed_at = explorer.discards().run_toplevel().map(Path::to_path_buf);
        if let Some(step) = explorer.discards_mut().next_step() {
            active = true;
            self.discard_step = Some((generation, now));
            let moved = asking.is_some() && asking != confirmed_at;
            let started = match confirmed_at.filter(|_| !moved) {
                None => Err("This folder now belongs to another working tree."),
                Some(_) if branch => Err(BUSY_MESSAGE),
                Some(toplevel) => match step {
                    Step::Restore(request) | Step::Unstage(request) => self
                        .discard_ops
                        .write(gate, toplevel, request)
                        .map_err(|_| BUSY_MESSAGE),
                    Step::Delete {
                        request,
                        modes,
                        confirmation,
                    } => explorer
                        .untracked_remover()
                        .ok_or("This folder is not available.")
                        .and_then(|remover| {
                            self.support_ops
                                .remove(gate, toplevel, request, modes, confirmation, remover)
                                .map_err(|_| BUSY_MESSAGE)
                        }),
                },
            };
            if let Err(reason) = started {
                self.discard_step = None;
                explorer.discards_mut().not_started(reason);
            }
        }
        if let Some((_, started)) = self.discard_step {
            if now.saturating_duration_since(started) >= DISCARD_PENDING_AFTER
                && !explorer.discards().is_still_running()
            {
                explorer.discards_mut().still_running();
            }
        }
        let running = explorer.discards().is_busy()
            || self.discard_ops.is_writing()
            || self.support_ops.is_removing();
        let finished = self.discard_running && !running;
        self.discard_running = running;
        if finished {
            // What was written is read again: the rows, the head and the
            // counts may all be different now.
            self.discard_step = None;
            self.note_git_fs_activity(now);
            active = true;
        }
        active
    }

    /// Take the git writes of a tab that closes, when one still runs: it goes on
    /// and only quitting stops it.
    pub fn take_running_writes(&mut self) -> Option<RunningWrites> {
        let writes = RunningWrites {
            branches: std::mem::replace(
                &mut self.branch_ops,
                BranchOps::new(GitRunner::from_env()),
            ),
            discards: std::mem::replace(
                &mut self.discard_ops,
                DiscardOps::new(GitRunner::from_env()),
            ),
            removals: std::mem::replace(
                &mut self.support_ops,
                SupportOps::new(GitRunner::from_env()),
            ),
        };
        writes.is_running().then_some(writes)
    }

    /// The application is quitting: stop a discard that still runs, by
    /// stopping git and all of its child processes, and a removal of
    /// untracked files between two files. Nothing further is reported.
    pub fn abandon_discard_writes(&mut self) {
        self.discard_ops.abandon_on_quit();
        self.support_ops.abandon_on_quit();
    }

    /// Drop what is known of the working tree, for tests of a discard that runs
    /// meanwhile.
    #[doc(hidden)]
    pub fn forget_worktree(&mut self) {
        self.worktree.metadata = None;
    }

    /// Replace the discard worker, for tests that make it fail at a chosen
    /// point.
    #[doc(hidden)]
    pub fn replace_discard_ops(&mut self, ops: DiscardOps) {
        self.discard_ops = ops;
    }

    /// The application is quitting: stop a branch write that still runs by
    /// stopping git and all of its child processes. Nothing else does that;
    /// closing a workspace lets the write finish.
    pub fn abandon_branch_writes(&mut self) {
        self.branch_ops.abandon_on_quit();
    }

    /// Start the diff read the explorer asked for and hand it the answers of
    /// the one that is current. A diff read belongs to the explorer root and
    /// its generation, so an answer for a replaced root is dropped.
    fn pump_git_diff(&mut self) -> bool {
        let Some(explorer) = self.explorer.as_mut() else {
            return false;
        };
        let (Some(root), generation) = (
            explorer.root().map(Path::to_path_buf),
            explorer.generation(),
        ) else {
            return false;
        };
        let gate = GitGate {
            generation,
            epoch: 0,
        };
        if let Some(request) = explorer.take_diff_request() {
            self.git_diff.request(gate, root, request);
        }
        let mut applied = false;
        for reply in self.git_diff.poll(gate) {
            explorer.apply_diff_reply_fingerprinted(&reply.request, reply.read, reply.fingerprint);
            applied = true;
        }
        applied
    }

    /// Terminate the child, stop the bridge, verify config immutability, and
    /// write diagnostics. Idempotent.
    pub fn shutdown(&mut self) {
        if self.shutdown_done {
            return;
        }
        self.shutdown_done = true;
        // Online close is a worker. Dropping the watch does not cancel the Close.
        let _close = self.take_remote_close();
        if let Some(remote) = self.remote.as_mut() {
            remote.cancel.store(true, Ordering::Release);
            if let Some(probe) = remote.probe.as_ref() {
                probe.cancel();
            }
            if let Some(stage) = remote.stage.as_ref() {
                stage.cancel();
            }
            // A close worker may already own the client. Do not disconnect first:
            // that drops Operation::Close before it is written.
            if remote.client.is_some() && remote.attached_once {
                remote.cleanup_unconfirmed = true;
                self.diag.log_mut().record(
                    LogLevel::Warn,
                    "remote cleanup was not confirmed before local release",
                );
            }
        }

        // Preserve the selected workspace's capability/reason before the
        // terminal (the live capability owner) is dropped. The persisted
        // diagnostics are written after termination, so the snapshot must not
        // depend on the terminal still existing.
        self.refresh_shell_capability();
        self.finalize_paint_metrics();
        self.shell_root_worker.shutdown();
        self.shell_root_check_in_flight = false;

        if let Some(mut terminal) = self.terminal.take() {
            terminal.terminate(self.diag.log_mut());
        }
        // Closing the tab deletes its spool.
        self.teardown_tab_states();
        for state in self.tab_states.iter_mut() {
            state.shutdown(self.diag.log_mut());
        }

        self.diag.log_mut().record(
            LogLevel::Info,
            format!(
                "shutting down; {} session row(s), status {}",
                self.session_map.len(),
                self.integration.status().label()
            ),
        );
        let performance = self.metrics.report();
        for line in performance.to_text().lines() {
            self.diag.log_mut().record(LogLevel::Info, line);
        }
        self.write_diagnostics_log();
        for state in self.tab_states.iter_mut() {
            state.after_shutdown();
        }
    }

    fn write_diagnostics_log(&mut self) {
        let Some(path) = self.log_path.clone() else {
            let message = "diagnostics log unavailable: app paths are unavailable (fail-closed)";
            self.log_write_issue = Some(LogIssue::error(message));
            eprintln!("made: {message}");
            return;
        };

        let snapshot = self.diagnostics_snapshot();
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_secs())
            .unwrap_or(0);
        // Build and scan the exact record that is written; no second render.
        let mut record = format!("--- made diagnostics (unix {timestamp}) ---\n");
        record.push_str(&snapshot.to_text());
        if let Some(token) = session_token(self.integrations, &self.tab_states) {
            let secret = token.expose_secret();
            if !secret.is_empty() && record.contains(secret) {
                let message = "refused to write diagnostics containing the bridge secret";
                self.log_write_issue = Some(LogIssue::error(message));
                eprintln!("made: {message}");
                return;
            }
        }

        match made_platform::append_private_log_rotated(
            &path,
            record.as_bytes(),
            MAX_LOG_FILE_BYTES,
        ) {
            Ok(made_platform::LogAppendOutcome::Written { rotated: _, issue }) => {
                self.log_write_issue = issue;
                if let Some(issue) = &self.log_write_issue {
                    eprintln!("made: {}", issue.message);
                }
            }
            Ok(made_platform::LogAppendOutcome::Refused { issue }) => {
                eprintln!("made: {}", issue.message);
                self.log_write_issue = Some(issue);
            }
            Err(error) => {
                let message = format!("diagnostics log write failed: {error}");
                self.log_write_issue = Some(LogIssue::error(message.clone()));
                eprintln!("made: {message}");
            }
        }
    }

    /// Selected-workspace shell/root context for diagnostics.
    ///
    /// This is available even while the optional integration is inactive and
    /// keeps the same field names consumed by the UI.
    pub fn workspace_diagnostics_context(&self) -> WorkspaceDiagnostics {
        let label = self
            .plan
            .as_ref()
            .map(|plan| plan.workspace.display_name().to_owned())
            .unwrap_or_else(|| "Workspace unavailable".to_owned());
        let path = self
            .plan
            .as_ref()
            .map(|plan| plan.workspace.path().to_path_buf());
        let capability = self.shell_cwd_capability();
        let (view_directory, view_directory_available, view_directory_reason) = self
            .follow
            .as_ref()
            .and_then(|follow| follow.view_directory())
            .map(|view| {
                (
                    Some(view.directory().to_path_buf()),
                    Some(view.available),
                    view.reason.clone(),
                )
            })
            .unwrap_or((None, None, None));
        WorkspaceDiagnostics {
            identity: self.pane_id.clone(),
            label,
            path,
            shell_cwd: Some(self.terminal_cwd.clone()),
            cwd_supported: capability.map(made_platform::ShellCwdCapability::is_supported),
            cwd_reason: capability.map(|capability| capability.reason.clone()),
            root_source: Some(self.root_source().to_owned()),
            watcher: self.explorer.as_ref().map(|explorer| {
                if explorer.has_watcher() {
                    "live".to_owned()
                } else if let Some(error) = explorer.watcher_error() {
                    format!("unavailable: {}", sanitize_display(error, 300))
                } else if explorer.watcher_loading() {
                    "starting".to_owned()
                } else {
                    "unavailable".to_owned()
                }
            }),
            view_directory,
            view_directory_available,
            view_directory_reason,
            ssh_authority: self
                .remote
                .as_ref()
                .map(|remote| remote.snapshot.server().metadata().display_name.clone()),
            remote_root: self.remote_path_label(),
            ssh_transport: self.remote.as_ref().map(|remote| {
                match remote.workspace.connection() {
                    crate::remote_workspace::ConnectionState::Connected => "connected",
                    crate::remote_workspace::ConnectionState::Disconnected => "disconnected",
                }
                .to_owned()
            }),
            ssh_integration: self.remote.as_ref().map(|remote| {
                match remote.workspace.integration() {
                    crate::remote_workspace::IntegrationState::Connected => "connected",
                    crate::remote_workspace::IntegrationState::Unavailable => "unavailable",
                    crate::remote_workspace::IntegrationState::Unknown => "unknown",
                }
                .to_owned()
            }),
            remote_version: self.remote.as_ref().and_then(|remote| {
                if matches!(remote.phase, RemotePhase::NeedsUpdate) {
                    return Some(APP_VERSION.to_owned());
                }
                remote
                    .workspace
                    .projection()
                    .sessions
                    .as_ref()
                    .map(|_| APP_VERSION.to_owned())
            }),
            cleanup_unconfirmed: self
                .remote
                .as_ref()
                .map(|remote| remote.cleanup_unconfirmed),
        }
    }

    /// Build the immutable diagnostics view for the selected workspace.
    pub fn diagnostics_snapshot(&self) -> DiagnosticsSnapshot {
        let mut snapshot = self.diag.snapshot(
            &self.integration,
            self.active_session(),
            self.explorer_root(),
            self.worktree(),
        );
        snapshot.attach_workspace(self.workspace_diagnostics_context());
        // A refused focus request is the reason until the channel connects.
        if let (Some(reason), false) = (&self.focus_unavailable, self.is_connected()) {
            snapshot.reason = reason.clone();
        }
        // BEGIN remote-path (AIA-02)
        if let Some(report) = self.remote_opencode_diagnostics() {
            snapshot.set_remote_opencode(report);
        }
        if let Some(remote) = self.remote.as_ref() {
            if remote.claude_supported == Some(false) {
                snapshot.set_remote_claude_detail("older supervisor");
            } else if remote.workspace.claude_hooks_available() == Some(false) {
                snapshot.set_remote_claude_detail("staged package unavailable");
            }
        }
        // END remote-path
        for (key, report) in self.row_reports() {
            snapshot.set_row(key, report);
        }
        snapshot
    }

    // BEGIN remote-path (AIA-02)
    /// The owning remote tab's OpenCode integration for the diagnostics pill.
    /// Transport loss and integration loss stay distinguishable; the
    /// host-local integration state is never claimed for a remote tab.
    pub(crate) fn remote_opencode_diagnostics(
        &self,
    ) -> Option<crate::diagnostics::RemoteOpenCodeReport> {
        let remote = self.remote.as_ref()?;
        let attached = matches!(remote.phase, RemotePhase::Ready);
        let failed = matches!(remote.phase, RemotePhase::Failed | RemotePhase::NeedsUpdate)
            .then(|| remote.detail.as_str());
        Some(crate::diagnostics::remote_opencode_report(
            attached,
            failed,
            remote.workspace.connection(),
            remote.workspace.integration(),
            remote.workspace.projection().integration_error,
            crate::diagnostics::RemoteOpenCodeSignals {
                integration_target: !(remote.grok || remote.claude),
                detected: remote.opencode_detected,
                companion: remote.companion_opencode,
            },
        ))
    }
    // END remote-path

    /// Sanitized and token-redacted log path for the clipboard.
    pub fn sanitized_log_path(&self) -> String {
        sanitize_copy_text(self.diag.copyable_log_path(), self.token(), 2048)
    }

    /// Sanitized and token-redacted full diagnostics text for the clipboard.
    pub fn sanitized_diagnostics_text(&self) -> String {
        let mut text = self.diagnostics_snapshot().to_text();
        text.push_str("performance:\n");
        text.push_str(&self.metrics.report().to_text());
        sanitize_copy_text(&text, self.token(), 1024 * 1024)
    }

    /// Whether the integration is connected.
    pub fn is_connected(&self) -> bool {
        self.integration.status() == IntegrationStatus::Connected
    }

    /// Short smoke summary for the CLI smoke marker. Reports observed state,
    /// never a fabricated success.
    pub fn smoke_summary(&self) -> String {
        let terminal = match &self.terminal {
            Some(pane) => format!(
                "running={} exit={}",
                pane.is_running(),
                pane.exit_status()
                    .map(ToString::to_string)
                    .unwrap_or_else(|| "none".to_owned())
            ),
            None => "absent".to_owned(),
        };
        let explorer = match &self.explorer {
            Some(pane) => format!(
                "root={} error={}",
                pane.root()
                    .map(|root| root.display().to_string())
                    .unwrap_or_else(|| "none".to_owned()),
                pane.root_error().unwrap_or("none")
            ),
            None => "absent".to_owned(),
        };
        format!(
            "status={} reason={} terminal=[{}] explorer=[{}]",
            self.integration.status().label(),
            self.integration.reason().code.code(),
            sanitize_display(&terminal, 240),
            sanitize_display(&explorer, 360)
        )
    }
}

/// The git writes that a closed tab left running.
pub struct RunningWrites {
    branches: BranchOps,
    discards: DiscardOps,
    removals: SupportOps,
}

impl RunningWrites {
    /// Whether one of them still runs.
    pub fn is_running(&self) -> bool {
        self.branches.is_writing() || self.discards.is_writing() || self.removals.is_removing()
    }

    /// The application is quitting: stop them, as those of an open tab.
    pub fn abandon_on_quit(&mut self) {
        self.branches.abandon_on_quit();
        self.discards.abandon_on_quit();
        self.removals.abandon_on_quit();
    }
}

impl Drop for Workbench {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[derive(Default)]
struct PendingWorktreeRequest {
    pending: Option<(PathBuf, RootGeneration)>,
}

impl PendingWorktreeRequest {
    fn offer(&mut self, root: PathBuf, generation: RootGeneration) {
        // Latest request wins; older pending generations are coalesced away.
        self.pending = Some((root, generation));
    }

    #[cfg(test)]
    fn peek(&self) -> Option<&(PathBuf, RootGeneration)> {
        self.pending.as_ref()
    }

    fn try_send(&mut self, mut send: impl FnMut(&Path, RootGeneration) -> bool) -> bool {
        let Some((root, generation)) = self.pending.as_ref() else {
            return false;
        };
        if send(root, *generation) {
            self.pending = None;
            true
        } else {
            false
        }
    }

    #[cfg(test)]
    fn take(&mut self) -> Option<(PathBuf, RootGeneration)> {
        self.pending.take()
    }

    #[cfg(test)]
    fn is_pending(&self) -> bool {
        self.pending.is_some()
    }
}

struct WorktreeRequest {
    root: PathBuf,
    generation: RootGeneration,
}
struct WorktreeResult {
    generation: RootGeneration,
    metadata: WorktreeMetadata,
}

struct WorktreeWorker {
    jobs: SyncSender<WorktreeRequest>,
    results: Receiver<WorktreeResult>,
}

struct GitStatusRuntime {
    generation: RootGeneration,
    snapshot: Option<GitStatusSnapshot>,
    failed: bool,
    loading: bool,
    /// Status reads that finished since the root was installed.
    serial: u64,
    attempted: bool,
    dirty_at: Option<Instant>,
    request_started_at: Option<Instant>,
    submodules: std::collections::BTreeSet<PathBuf>,
}

impl Default for GitStatusRuntime {
    fn default() -> Self {
        Self {
            generation: RootGeneration::INITIAL,
            snapshot: None,
            failed: false,
            loading: false,
            serial: 0,
            attempted: false,
            dirty_at: None,
            request_started_at: None,
            submodules: std::collections::BTreeSet::new(),
        }
    }
}

impl GitStatusRuntime {
    fn clear(&mut self) {
        *self = Self {
            generation: self.generation,
            ..Self::default()
        };
    }
}

/// The explorer root relative to the top level of its working tree, from the
/// two canonical paths; `None` when it cannot be told, so nothing is offered.
/// Kept for as long as both paths stay as they were.
fn discard_root(
    cache: &mut Option<(PathBuf, PathBuf, Option<PathBuf>)>,
    root: &Path,
    toplevel: Option<&Path>,
) -> Option<PathBuf> {
    let toplevel = toplevel?;
    if let Some((cached_root, cached_top, relative)) = cache {
        if cached_root == root && cached_top == toplevel {
            return relative.clone();
        }
    }
    let relative = std::fs::canonicalize(toplevel)
        .ok()
        .zip(std::fs::canonicalize(root).ok())
        .and_then(|(top, root)| root.strip_prefix(&top).ok().map(Path::to_path_buf));
    *cache = Some((root.to_path_buf(), toplevel.to_path_buf(), relative.clone()));
    relative
}

#[derive(Clone)]
struct GitStatusJob {
    root: PathBuf,
    toplevel: Option<PathBuf>,
    generation: RootGeneration,
}

struct GitStatusResult {
    generation: RootGeneration,
    read: GitStatusRead,
    /// The "Changes" rows that are submodules, or may be one for all git says.
    submodules: std::collections::BTreeSet<PathBuf>,
}

struct GitStatusWorker {
    jobs: SyncSender<GitStatusJob>,
    results: Receiver<GitStatusResult>,
}

impl GitStatusWorker {
    fn start() -> Self {
        let (jobs, job_rx) = mpsc::sync_channel::<GitStatusJob>(1);
        let (result_tx, results) = mpsc::sync_channel::<GitStatusResult>(4);
        thread::Builder::new()
            .name("made-git-status".to_owned())
            .spawn(move || {
                let runner = GitRunner::from_env();
                while let Ok(job) = job_rx.recv() {
                    let read = runner.read_status(&job.root, job.toplevel.as_deref());
                    let submodules = match (&read, job.toplevel.as_deref()) {
                        (GitStatusRead::Ready(snapshot), Some(toplevel)) => {
                            let changed: Vec<PathBuf> = snapshot
                                .groups
                                .iter()
                                .filter(|group| group.title == crate::worktree::GROUP_CHANGES)
                                .flat_map(|group| &group.rows)
                                .map(|row| row.path.clone())
                                .collect();
                            crate::discard_support::read_submodules(&runner, toplevel, &changed)
                        }
                        _ => std::collections::BTreeSet::new(),
                    };
                    if result_tx
                        .send(GitStatusResult {
                            generation: job.generation,
                            read,
                            submodules,
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .ok();
        Self { jobs, results }
    }

    fn request(&self, job: GitStatusJob) -> bool {
        self.jobs.try_send(job).is_ok()
    }

    fn try_recv(&self) -> Option<GitStatusResult> {
        self.results.try_recv().ok()
    }
}

#[derive(Default)]
struct PendingGitStatusRequest {
    pending: Option<GitStatusJob>,
}

impl PendingGitStatusRequest {
    fn offer(&mut self, job: GitStatusJob) {
        self.pending = Some(job);
    }

    fn clear(&mut self) {
        self.pending = None;
    }

    fn try_send(&mut self, mut send: impl FnMut(&GitStatusJob) -> bool) -> bool {
        let Some(job) = self.pending.as_ref() else {
            return false;
        };
        if send(job) {
            self.pending = None;
            true
        } else {
            false
        }
    }
}

impl WorktreeWorker {
    fn start() -> Self {
        let (jobs, job_rx) = mpsc::sync_channel::<WorktreeRequest>(4);
        let (result_tx, results) = mpsc::sync_channel::<WorktreeResult>(8);
        thread::Builder::new()
            .name("made-worktree-metadata".to_owned())
            .spawn(move || {
                let runner = GitRunner::from_env();
                while let Ok(job) = job_rx.recv() {
                    let metadata = runner.read_metadata(&job.root);
                    if result_tx
                        .send(WorktreeResult {
                            generation: job.generation,
                            metadata,
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .ok();
        Self { jobs, results }
    }

    fn request(&self, root: PathBuf, generation: RootGeneration) -> bool {
        self.jobs
            .try_send(WorktreeRequest { root, generation })
            .is_ok()
    }

    fn try_recv(&self) -> Option<WorktreeResult> {
        self.results.try_recv().ok()
    }
}

struct ShellRootCheckRequest {
    path: PathBuf,
    generation: RootGeneration,
}

struct ShellRootCheckResult {
    path: PathBuf,
    generation: RootGeneration,
    result: Result<(), String>,
}

/// Private one-slot worker for low-frequency shell-root availability checks.
///
/// The UI thread only offers a path with `try_send` and polls results with
/// `try_recv`; directory canonicalization and `read_dir` never run on the frame
/// path. Dropping the workbench closes the job channel and joins the thread,
/// releasing the check on tab close.
struct ShellRootWorker {
    jobs: Option<SyncSender<ShellRootCheckRequest>>,
    results: Receiver<ShellRootCheckResult>,
    handle: Option<thread::JoinHandle<()>>,
}

impl ShellRootWorker {
    fn start() -> Self {
        let (jobs, job_rx) = mpsc::sync_channel::<ShellRootCheckRequest>(1);
        let (result_tx, results) = mpsc::sync_channel::<ShellRootCheckResult>(4);
        let handle = thread::Builder::new()
            .name("made-shell-root-check".to_owned())
            .spawn(move || {
                while let Ok(job) = job_rx.recv() {
                    let result = probe_directory(&job.path);
                    if result_tx
                        .send(ShellRootCheckResult {
                            path: job.path,
                            generation: job.generation,
                            result,
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .ok();
        Self {
            jobs: Some(jobs),
            results,
            handle,
        }
    }

    fn request(&self, path: PathBuf, generation: RootGeneration) -> bool {
        self.jobs.as_ref().is_some_and(|jobs| {
            jobs.try_send(ShellRootCheckRequest { path, generation })
                .is_ok()
        })
    }

    fn try_recv(&self) -> Option<ShellRootCheckResult> {
        self.results.try_recv().ok()
    }

    fn shutdown(&mut self) {
        self.jobs.take();
        // Drain before joining so a completed check cannot block on a full
        // result channel while shutdown waits for the thread.
        while self.results.try_recv().is_ok() {}
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for ShellRootWorker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// The PTY options of a local terminal launch: `options` at `size` with the
/// integrations' `contributions` and a UTF-8 character type.
fn launch_pty_options(
    platform: &dyn Platform,
    options: made_terminal::PtyOptions,
    size: PtySize,
    contributions: &[EnvContribution],
) -> made_terminal::PtyOptions {
    // A parent script (CI bash -e, for example) exports SHELLOPTS=errexit.
    // An interactive terminal must not inherit that, or the first failed
    // prompt hook exits the shell while the workspace is still open.
    let options = options
        .with_size(size)
        .with_channel_capacity(256)
        .without_env("SHELLOPTS")
        .without_env("BASH_ENV")
        .without_env("ENV");
    with_utf8_ctype(platform, apply_contributions(contributions, options))
}

/// Give a local terminal a UTF-8 `LC_CTYPE` when the environment it would get
/// has no UTF-8 locale. An app started from Finder inherits no `LANG`, and
/// macOS `/bin/bash` 3.2 then drops typed accented characters. Windows consoles
/// do not use POSIX locales and are left as they are.
fn with_utf8_ctype(
    platform: &dyn Platform,
    options: made_terminal::PtyOptions,
) -> made_terminal::PtyOptions {
    if platform.family() == PlatformFamily::Windows {
        return options;
    }
    let env = platform
        .environment(&options.env, &options.env_remove)
        .into_vec();
    match made_platform::locale::local_utf8_ctype(
        &env,
        made_platform::locale::host_installed_locales,
    ) {
        Some(ctype) => options.with_env("LC_CTYPE", ctype),
        None => options,
    }
}

fn diagnostics_log_path(paths: Option<&AppPaths>) -> Option<PathBuf> {
    // If app paths are unavailable, fail closed. A shared $TMPDIR path would be
    // predictable and symlink-attackable.
    paths.map(|paths| paths.log_dir.join(DEFAULT_LOG_FILE))
}

/// An explorer for a local root. Its permanent deletes ask git, with the
/// hardened read-only reads, whether everything they would remove can be
/// restored; a remote explorer is not an [`ExplorerPane`] and installs none.
fn local_explorer(root: &Path, generation: RootGeneration) -> ExplorerPane {
    let mut explorer = ExplorerPane::new(root, generation);
    let runner = GitRunner::from_env();
    explorer
        .file_ops_mut()
        .set_recoverability_probe(Arc::new(move |entry| {
            if runner.read_recoverability(entry).is_recoverable() {
                Recoverability::Recoverable
            } else {
                Recoverability::NotRecoverable
            }
        }));
    explorer
}

fn usable_directory(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|metadata| metadata.is_dir())
}

/// Validate that a path is still a readable, local directory without changing
/// the caller's UI. Used only by the background revalidator.
fn probe_directory(path: &Path) -> Result<(), String> {
    if path.as_os_str().is_empty() || !path.is_absolute() {
        return Err("directory path is empty or not absolute".to_owned());
    }
    let canonical = std::fs::canonicalize(path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            crate::explorer_view::ROOT_GONE.to_owned()
        } else {
            format!("directory cannot be resolved: {error}")
        }
    })?;
    let metadata = std::fs::metadata(&canonical)
        .map_err(|error| format!("directory cannot be inspected: {error}"))?;
    if !metadata.is_dir() {
        return Err("path is not a directory".to_owned());
    }
    let mut entries = std::fs::read_dir(&canonical)
        .map_err(|error| format!("directory cannot be read: {error}"))?;
    if let Some(Err(error)) = entries.next() {
        return Err(format!("directory cannot be read: {error}"));
    }
    Ok(())
}

/// Update the cached OSC 7 cwd and report whether it changed.
pub(crate) fn note_terminal_cwd_once(last: &mut Option<PathBuf>, cwd: &Path) -> bool {
    if last.as_deref() == Some(cwd) {
        return false;
    }
    *last = Some(cwd.to_path_buf());
    true
}

/// Worktree header text, including the unknown/unavailable indicator.
pub fn worktree_indicator(metadata: Option<&WorktreeMetadata>, loading: bool) -> String {
    match metadata {
        Some(metadata) => metadata.header_label(),
        None if loading => "reading git metadata".to_owned(),
        None => "unknown git metadata".to_owned(),
    }
}

/// The platform family is surfaced for diagnostics and smoke evidence without
/// any per-OS UI branch.
pub fn platform_family_label() -> &'static str {
    PlatformFamily::current().name()
}

/// Stable operation name for diagnostics. `Operation` Debug is redacted.
fn operation_name(operation: &made_remote::protocol::Operation) -> &'static str {
    use made_remote::protocol::Operation;
    match operation {
        Operation::Attached => "Attached",
        Operation::Error { .. } => "Error",
        Operation::RootResult { .. } => "RootResult",
        Operation::TerminalOutput { .. } => "TerminalOutput",
        Operation::TerminalExit { .. } => "TerminalExit",
        Operation::SessionSnapshot { .. } => "SessionSnapshot",
        Operation::Changed { .. } => "Changed",
        Operation::Listed { .. } => "Listed",
        Operation::PreviewResult { .. } => "PreviewResult",
        Operation::GitResult { .. } => "GitResult",
        Operation::Ack => "Ack",
        Operation::Closed { .. } => "Closed",
        Operation::FocusResult { .. } => "FocusResult",
        Operation::UploadResult { .. } => "UploadResult",
        Operation::CapabilitiesResult { .. } => "CapabilitiesResult",
        Operation::RootValidate { .. } => "RootValidate",
        Operation::RootSelect { .. } => "RootSelect",
        Operation::List { .. } => "List",
        Operation::Preview { .. } => "Preview",
        Operation::Refresh { .. } => "Refresh",
        Operation::Watch { .. } => "Watch",
        Operation::WatchDir { .. } => "WatchDir",
        Operation::UnwatchDir { .. } => "UnwatchDir",
        Operation::GitChanged => "GitChanged",
        Operation::Rescan { .. } => "Rescan",
        Operation::GitRead { .. } => "GitRead",
        Operation::SessionState => "SessionState",
        Operation::Heartbeat => "Heartbeat",
        Operation::Cancel { .. } => "Cancel",
        Operation::TerminalResize { .. } => "TerminalResize",
        _ => "other",
    }
}

/// What the tests of the application build SSH tabs with.
#[cfg(test)]
pub(crate) use tests::unsolicited_remote_snapshots::{
    client_of, remote_workbench_over, start_attach,
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::integrations::claude_code::diagnostics::ClaudeDiagnosticsPhase;
    use crate::integrations::claude_code::launch::{CLAUDE_CODE_PLUGIN_DIRS_ENV, CLAUDE_SPOOL_ENV};
    use crate::integrations::grok::diagnostics::GrokDiagnosticsRow;
    use crate::integrations::{claude_code, grok, GROK, OPENCODE};

    #[test]
    fn reattach_asks_for_the_previous_pane_size_not_the_default() {
        use crate::remote_session::SessionOpen;
        let mut log = crate::diagnostics::DiagnosticLog::new();
        let mut pane = TerminalPane::open_remote(TerminalTarget::Shell, 40, 160);
        pane.resize(50, 200, &mut log);
        let default = (DEFAULT_ROWS as u16, DEFAULT_COLS as u16);
        assert_eq!(
            remote_open_size(SessionOpen::Reattach, Some(&pane)),
            (50, 200)
        );
        // A new session has no earlier size; a reattach without a pane too.
        assert_eq!(remote_open_size(SessionOpen::New, Some(&pane)), default);
        assert_eq!(remote_open_size(SessionOpen::Reattach, None), default);
    }

    #[test]
    fn the_claude_ops_gate_ignores_pre_release_and_build_suffixes() {
        // A stable own version: this release or newer, suffixes ignored.
        let own = "0.2.1";
        assert!(claude_ops_supported_by(own, own));
        assert!(claude_ops_supported_by(own, &format!("{own}-beta.1")));
        assert!(claude_ops_supported_by(own, &format!("{own}+build.7")));
        assert!(claude_ops_supported_by(own, &format!("{own}-rc.2+sha.1")));
        assert!(claude_ops_supported_by(own, "999.0.0-alpha"));
        assert!(!claude_ops_supported_by(own, "0.0.1"));
        assert!(!claude_ops_supported_by(own, "0.2.0"));
        assert!(!claude_ops_supported_by(own, "0.0.1-beta.9"));
        assert!(!claude_ops_supported_by(own, "probe"));
        assert!(!claude_ops_supported_by(own, "1.2"));
        assert!(!claude_ops_supported_by(own, ""));
    }

    #[test]
    fn a_development_build_trusts_only_a_supervisor_of_exactly_its_own_version() {
        let own = "0.0.0-dev";
        assert!(claude_ops_supported_by(own, own));
        for helper in [
            "0.2.1",
            "999.0.0",
            "0.0.0",
            "0.0.1",
            "0.0.0-dev.2",
            "0.0.0-dev+x",
            "probe",
            "1.2",
            "",
        ] {
            assert!(!claude_ops_supported_by(own, helper), "{helper}");
        }
        // A build suffix on the own version is not a release either.
        assert!(claude_ops_supported_by("0.0.0-dev+7", "0.0.0-dev+7"));
        assert!(!claude_ops_supported_by("0.0.0-dev+7", "0.2.1"));
    }

    #[test]
    fn the_claude_ops_gate_accepts_this_build_whatever_its_version() {
        assert!(claude_ops_supported(APP_VERSION));
        assert!(!claude_ops_supported("0.0.1"));
        assert!(!claude_ops_supported("probe"));
    }

    impl Workbench {
        /// The Claude Code state of this tab.
        fn claude_state_mut(&mut self) -> &mut claude_code::ClaudeTabState {
            claude_code::tab_state_mut(self.integrations, &mut self.tab_states)
                .expect("the product list has Claude Code")
        }

        /// The Claude Code state of this tab, read-only.
        fn claude_state(&self) -> &claude_code::ClaudeTabState {
            claude_code::tab_state(self.integrations, &self.tab_states)
                .expect("the product list has Claude Code")
        }

        /// Claude Code state of this tab, `None` for a tab that does not load
        /// the plugin.
        fn claude_tab(&self) -> Option<&claude_code::follow::ClaudeTab> {
            claude_code::tab(self)
        }

        /// Whether Grok is running in this workspace.
        fn grok_follow_running(&self) -> bool {
            let running = self.terminal.as_ref().is_some_and(TerminalPane::is_running);
            grok::tab_state(self.integrations, &self.tab_states)
                .is_some_and(|state| state.follow_running(self.terminal_target, running))
        }

        /// Grok Build pill and sentence currently kept for this tab.
        fn grok_row(&self) -> GrokDiagnosticsRow {
            grok::tab_state(self.integrations, &self.tab_states).map_or(
                GrokDiagnosticsRow::NOT_ON_PATH,
                grok::GrokTabState::diagnostics,
            )
        }

        /// The Grok state of this tab.
        fn grok_state_mut(&mut self) -> &mut grok::GrokTabState {
            grok::tab_state_mut(self.integrations, &mut self.tab_states)
                .expect("the product list has Grok")
        }
    }

    #[test]
    fn targets_that_do_not_load_the_plugin_strip_an_inherited_spool_binding() {
        if crate::isolated_home::isolated("workbench::tests::targets_that_do_not_load_the_plugin_strip_an_inherited_spool_binding") {
            return;
        }
        let authority = made_remote::protocol::AuthorityId([3; 16]);
        for target in [
            TerminalTarget::Tui(OPENCODE),
            TerminalTarget::Tui(GROK),
            TerminalTarget::RemoteShell { authority },
            TerminalTarget::RemoteOpenCode { authority },
            TerminalTarget::RemoteGrok { authority },
            TerminalTarget::RemoteClaude { authority },
        ] {
            let options = apply_contributions(
                &idle_workbench(target, None).prepare_launches().0,
                made_terminal::PtyOptions::new(std::env::temp_dir()),
            );
            assert!(
                options.env_remove.iter().any(|key| key == CLAUDE_SPOOL_ENV),
                "{target:?} must not inherit another tab's spool"
            );
            assert!(
                options
                    .env
                    .iter()
                    .all(|(key, _)| key != CLAUDE_SPOOL_ENV && key != CLAUDE_CODE_PLUGIN_DIRS_ENV),
                "{target:?} receives neither a spool nor the composed plugin list"
            );
        }
    }

    #[test]
    fn the_diagnostics_row_reads_the_cached_plugin_state_not_the_filesystem() {
        if crate::isolated_home::isolated("workbench::tests::the_diagnostics_row_reads_the_cached_plugin_state_not_the_filesystem") {
            return;
        }
        let mut workbench = idle_workbench(TerminalTarget::Shell, None);
        workbench
            .claude_state_mut()
            .set_phase(ClaudeDiagnosticsPhase::Available);
        let sentence = |workbench: &Workbench| {
            workbench
                .diagnostics_snapshot()
                .row("claude status")
                .map(|row| row.sentence.clone())
                .unwrap()
        };

        assert_eq!(
            sentence(&workbench),
            "Claude Code session-status hooks are unavailable."
        );
        // A path that exists nowhere: only the cached value can say "present".
        workbench
            .claude_state_mut()
            .set_plugin(Some(PathBuf::from("/nonexistent/made/claude-code-made")));
        for _ in 0..3 {
            assert_eq!(sentence(&workbench), "Claude Code is not running.");
        }
    }

    #[test]
    fn shell_root_availability_transitions_once_and_recovers() {
        let mut state = None;
        let path = Path::new("/tmp/made-gone");
        assert_eq!(
            apply_shell_root_availability(&mut state, path, &Ok(())),
            ShellRootTransition::Unchanged
        );
        assert!(state.is_none());

        assert_eq!(
            apply_shell_root_availability(&mut state, path, &Err("removed".to_owned())),
            ShellRootTransition::BecameUnavailable("removed".to_owned())
        );
        assert_eq!(
            apply_shell_root_availability(&mut state, path, &Err("removed again".to_owned())),
            ShellRootTransition::Unchanged,
            "repeated failures at the same path must not log again"
        );
        assert_eq!(
            state.as_ref().map(|state| state.detail.as_str()),
            Some("removed")
        );

        assert_eq!(
            apply_shell_root_availability(&mut state, path, &Ok(())),
            ShellRootTransition::Recovered
        );
        assert!(state.is_none());
        assert_eq!(
            apply_shell_root_availability(&mut state, path, &Ok(())),
            ShellRootTransition::Unchanged
        );
    }

    #[test]
    fn background_shell_root_check_detects_delete_and_recovery_and_stops() {
        // Not beside a test that moves `TMPDIR` to a folder it deletes.
        if crate::isolated_home::isolated(
            "workbench::tests::background_shell_root_check_detects_delete_and_recovery_and_stops",
        ) {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("root");
        std::fs::create_dir(&root).unwrap();

        let mut worker = ShellRootWorker::start();
        assert!(worker.request(root.clone(), RootGeneration::INITIAL));
        let available = wait_for_shell_root_result(&worker);
        assert!(available.result.is_ok(), "{:?}", available.result);

        let renamed = temp.path().join("renamed");
        std::fs::rename(&root, &renamed).unwrap();
        assert!(worker.request(root.clone(), RootGeneration::INITIAL));
        let renamed_away = wait_for_shell_root_result(&worker);
        assert!(renamed_away.result.is_err(), "rename removes the old path");
        std::fs::rename(&renamed, &root).unwrap();
        assert!(worker.request(root.clone(), RootGeneration::INITIAL));
        let back = wait_for_shell_root_result(&worker);
        assert!(back.result.is_ok(), "{:?}", back.result);

        std::fs::remove_dir_all(&root).unwrap();
        assert!(worker.request(root.clone(), RootGeneration::INITIAL));
        let unavailable = wait_for_shell_root_result(&worker);
        assert!(unavailable.result.is_err());

        std::fs::create_dir(&root).unwrap();
        assert!(worker.request(root.clone(), RootGeneration::INITIAL));
        let recovered = wait_for_shell_root_result(&worker);
        assert!(recovered.result.is_ok(), "{:?}", recovered.result);

        worker.shutdown();
        assert!(!worker.request(root, RootGeneration::INITIAL));
    }

    fn wait_for_shell_root_result(worker: &ShellRootWorker) -> ShellRootCheckResult {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if let Some(result) = worker.try_recv() {
                return result;
            }
            thread::sleep(Duration::from_millis(5));
        }
        panic!("background shell-root check did not complete");
    }

    #[test]
    fn pending_worktree_request_keeps_only_the_latest_generation_and_retries() {
        let mut pending = PendingWorktreeRequest::default();
        pending.offer(PathBuf::from("/tmp/a"), RootGeneration::new(1));
        pending.offer(PathBuf::from("/tmp/b"), RootGeneration::new(2));
        assert_eq!(
            pending.peek(),
            Some(&(PathBuf::from("/tmp/b"), RootGeneration::new(2)))
        );
        let mut attempts = 0;
        assert!(!pending.try_send(|_, _| {
            attempts += 1;
            false
        }));
        assert_eq!(attempts, 1);
        assert!(pending.is_pending());
        assert!(pending.try_send(|root, generation| {
            assert_eq!(root, Path::new("/tmp/b"));
            assert_eq!(generation, RootGeneration::new(2));
            true
        }));
        assert!(!pending.is_pending());
        assert_eq!(pending.take(), None);
    }

    #[test]
    fn diagnostics_fail_closed_without_app_paths() {
        assert_eq!(diagnostics_log_path(None), None);
    }

    #[test]
    fn osc7_cwd_is_revalidated_only_when_it_changes() {
        let mut last = None;
        let first = Path::new("/tmp/one");
        assert!(note_terminal_cwd_once(&mut last, first));
        assert!(!note_terminal_cwd_once(&mut last, first));
        assert!(note_terminal_cwd_once(&mut last, Path::new("/tmp/two")));
    }

    #[test]
    fn worktree_unavailable_has_a_visible_indicator() {
        let unavailable = WorktreeMetadata::unavailable("git missing");
        assert_eq!(
            worktree_indicator(Some(&unavailable), false),
            "git unavailable"
        );
        let unknown = WorktreeMetadata::unknown("not a repo");
        assert_eq!(
            worktree_indicator(Some(&unknown), false),
            "unknown git metadata"
        );
        assert_eq!(worktree_indicator(None, false), "unknown git metadata");
    }

    #[test]
    fn optional_integration_starts_inactive_without_a_probe_or_deadline() {
        let integration = IntegrationState::new(Some(PathBuf::from("/tmp")), PathBuf::from("/tmp"));
        assert_eq!(integration.status(), IntegrationStatus::Inactive);
        assert!(!integration.status().is_degraded());
    }

    /// Terminates the stand-in child and skips the diagnostics-log write.
    struct GrokRunningProbe {
        workbench: Workbench,
    }

    impl Drop for GrokRunningProbe {
        fn drop(&mut self) {
            if let Some(mut terminal) = self.workbench.terminal.take() {
                terminal.terminate(self.workbench.diag.log_mut());
            }
            self.workbench.shutdown_done = true;
        }
    }

    impl GrokRunningProbe {
        /// Shell child, not grok. The running check only reads the target and
        /// whether that child is alive.
        fn with_living_shell() -> Self {
            let cwd = std::env::temp_dir();
            let platform = host_platform();
            let terminal = TerminalPane::spawn(&platform, made_terminal::PtyOptions::new(&cwd))
                .expect("stand-in shell");
            Self {
                workbench: idle_workbench(TerminalTarget::Shell, Some(terminal)),
            }
        }
    }

    impl std::ops::Deref for GrokRunningProbe {
        type Target = Workbench;

        fn deref(&self) -> &Workbench {
            &self.workbench
        }
    }

    impl std::ops::DerefMut for GrokRunningProbe {
        fn deref_mut(&mut self) -> &mut Workbench {
            &mut self.workbench
        }
    }

    fn url_test_paths(root: &Path) -> AppPaths {
        AppPaths {
            install_root: root.join("install"),
            resource_dir: root.join("install"),
            data_dir: root.join("data"),
            plugin_root: root.join("plugin"),
            plugin_dir: root.join("plugin").join("opencode-made"),
            shipped_plugins_dir: None,
            plugin_source: made_platform::PluginDirSource::DevelopmentRepository,
            opencode_config_path: root.join("config").join("cli.json"),
            log_dir: root.join("log"),
            temp_dir: root.join("temp"),
        }
    }

    fn launch_env(workbench: &mut Workbench) -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
        let options = apply_contributions(
            &workbench.prepare_launches().0,
            made_terminal::PtyOptions::new(std::env::temp_dir()),
        );
        options.env
    }

    fn env_value(env: &[(std::ffi::OsString, std::ffi::OsString)], key: &str) -> Option<String> {
        env.iter()
            .rev()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.to_string_lossy().into_owned())
    }

    #[test]
    fn prepare_launches_points_local_browser_at_a_present_helper() {
        if crate::isolated_home::isolated(
            "workbench::tests::prepare_launches_points_local_browser_at_a_present_helper",
        ) {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let helper = temp.path().join("made-open");
        for target in [
            TerminalTarget::Shell,
            TerminalTarget::Tui(OPENCODE),
            TerminalTarget::Tui(GROK),
            TerminalTarget::Tui(crate::integrations::CLAUDE_CODE),
        ] {
            let mut workbench = idle_workbench(target, None);
            workbench.paths = Some(url_test_paths(temp.path()));
            workbench.url_open.helper_override = Some(helper.clone());
            let first = launch_env(&mut workbench);
            assert_eq!(
                env_value(&first, "BROWSER").as_deref(),
                helper.to_str(),
                "{target:?}"
            );
            let socket = env_value(&first, "MADE_URL_SOCKET").expect("socket");
            // A Windows endpoint is a named pipe, not a filesystem entry.
            if made_platform::PlatformFamily::current() != made_platform::PlatformFamily::Windows {
                assert!(Path::new(&socket).exists(), "{target:?} endpoint is bound");
            }
            // A relaunch (fallback retry or TUI replaced by its shell) gets a
            // fresh token on the same endpoint.
            let second = launch_env(&mut workbench);
            assert_eq!(env_value(&second, "MADE_URL_SOCKET"), Some(socket));
            assert_ne!(
                env_value(&first, "MADE_URL_TOKEN"),
                env_value(&second, "MADE_URL_TOKEN")
            );
        }
        let authority = made_remote::protocol::AuthorityId([5; 16]);
        let mut remote = idle_workbench(TerminalTarget::RemoteShell { authority }, None);
        remote.paths = Some(url_test_paths(temp.path()));
        remote.url_open.helper_override = Some(helper);
        let env = launch_env(&mut remote);
        for key in ["BROWSER", "MADE_URL_SOCKET", "MADE_URL_TOKEN"] {
            assert!(
                env_value(&env, key).is_none(),
                "remote receives no host {key}"
            );
        }
    }

    #[cfg(unix)]
    fn render_workbench(workbench: &mut Workbench, width: f32) -> egui::FullOutput {
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        // Two passes: the first lays out, the second paints settled sizes.
        workbench_frame(&ctx, workbench, width, Vec::new());
        workbench_frame(&ctx, workbench, width, Vec::new())
    }

    fn workbench_frame(
        ctx: &egui::Context,
        workbench: &mut Workbench,
        width: f32,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        workbench_frame_sized(ctx, workbench, egui::vec2(width, 480.0), events)
    }

    fn workbench_frame_sized(
        ctx: &egui::Context,
        workbench: &mut Workbench,
        size: egui::Vec2,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
            events,
            ..Default::default()
        };
        let mut updates = crate::updates::UpdatePanel::default();
        let mut out = ctx.run_ui(raw, |ui| {
            workbench.ui(ui, &mut false, &mut false, &mut updates, false);
        });
        out.textures_delta.clear();
        out
    }

    /// Where the text shape whose job contains `needle` is painted.
    fn text_rect(output: &egui::FullOutput, needle: &str) -> Option<(egui::Rect, bool)> {
        fn visit(shape: &egui::Shape, needle: &str) -> Option<(egui::Rect, bool)> {
            match shape {
                egui::Shape::Text(text) if text.galley.job.text.contains(needle) => Some((
                    egui::Rect::from_min_size(text.pos, text.galley.size()),
                    text.galley.elided,
                )),
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|shape| visit(shape, needle)),
                _ => None,
            }
        }
        output
            .shapes
            .iter()
            .find_map(|clipped| visit(&clipped.shape, needle))
    }

    #[test]
    #[cfg(unix)]
    fn the_url_card_overlays_the_terminal_without_resizing_it() {
        if crate::isolated_home::isolated(
            "workbench::tests::the_url_card_overlays_the_terminal_without_resizing_it",
        ) {
            return;
        }
        let options = made_terminal::PtyOptions::new(std::env::temp_dir())
            .with_shell("/bin/sh")
            .with_args(["-c", "sleep 10"]);
        let pane = TerminalPane::spawn(&host_platform(), options).expect("pane");
        let mut workbench = idle_workbench(TerminalTarget::Shell, Some(pane));
        workbench.visible = true;
        render_workbench(&mut workbench, 1024.0);
        let size = workbench.terminal.as_ref().unwrap().size();
        let url = made_platform::open_url::validate_url("https://example.com/login").unwrap();
        assert!(workbench
            .url_open
            .offer(url, crate::url_open::UrlOrigin::Local, Instant::now()));
        let shown = render_workbench(&mut workbench, 1024.0);
        assert!(
            ui_text(&shown).contains("example.com"),
            "the card is painted"
        );
        assert!(workbench.url_card().unwrap().painted_at.is_some());
        assert_eq!(
            workbench.terminal.as_ref().unwrap().size(),
            size,
            "showing the card must not resize the terminal grid"
        );
        workbench.act_on_url_card(crate::url_open::UrlCardAction::Dismiss);
        let hidden = render_workbench(&mut workbench, 1024.0);
        assert!(!ui_text(&hidden).contains("example.com"));
        assert_eq!(workbench.terminal.as_ref().unwrap().size(), size);
    }

    #[test]
    fn a_long_host_is_painted_whole_in_a_narrow_card() {
        if crate::isolated_home::isolated(
            "workbench::tests::a_long_host_is_painted_whole_in_a_narrow_card",
        ) {
            return;
        }
        for (address, host) in [
            (
                "https://github.com.login.session-verify.account-security.attacker.example/oauth",
                "github.com.login.session-verify.account-security.attacker.example",
            ),
            (
                "https://paypal.com.evil-really-long-name.co.uk/login",
                "paypal.com.evil-really-long-name.co.uk",
            ),
            (
                "https://accounts.google.com.secure.evil.github.io/signin",
                "accounts.google.com.secure.evil.github.io",
            ),
        ] {
            let mut workbench = idle_workbench(TerminalTarget::Shell, None);
            workbench.visible = true;
            let url = made_platform::open_url::validate_url(address).unwrap();
            workbench
                .url_open
                .offer(url, crate::url_open::UrlOrigin::Local, Instant::now());
            let ctx = egui::Context::default();
            crate::theme::install(&ctx);
            workbench_frame(&ctx, &mut workbench, 420.0, Vec::new());
            let output = workbench_frame(&ctx, &mut workbench, 420.0, Vec::new());
            let (label, elided) = text_rect(&output, host)
                .unwrap_or_else(|| panic!("the whole host is painted: {}", ui_text(&output)));
            assert!(!elided, "{host}: no row is elided");
            assert!(
                !ui_text(&output).contains('\u{2026}'),
                "{host}: nothing is cut from the host"
            );
            for action in ["open", "copy", "dismiss"] {
                let button = ctx
                    .read_response(crate::ui::url_card_action_id(&workbench.pane_id, action))
                    .unwrap_or_else(|| panic!("{action} is laid out"))
                    .rect;
                assert!(
                    !label.intersects(button),
                    "{host}: the text {label:?} must not cover {action} {button:?}"
                );
            }
        }
    }

    struct RecordingTransport {
        writes: std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
    }

    impl made_terminal::TerminalTransport for RecordingTransport {
        fn poll(&mut self) -> Option<made_terminal::PtyEvent> {
            None
        }
        fn write(&mut self, bytes: &[u8]) -> Result<(), made_terminal::PtyError> {
            self.writes.lock().unwrap().extend_from_slice(bytes);
            Ok(())
        }
        fn resize(&mut self, _rows: u16, _cols: u16) -> Result<(), made_terminal::PtyError> {
            Ok(())
        }
        fn status(&self) -> made_terminal::TransportStatus {
            made_terminal::TransportStatus::Connected
        }
        fn detach(&mut self) -> Result<(), made_terminal::PtyError> {
            Ok(())
        }
    }

    fn recording_workbench() -> (Workbench, std::sync::Arc<std::sync::Mutex<Vec<u8>>>) {
        let writes = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut pane = TerminalPane::open_remote(TerminalTarget::Shell, 24, 80);
        pane.attach_remote_transport(Box::new(RecordingTransport {
            writes: writes.clone(),
        }));
        pane.apply_resnapshot(b"\x1b[?1000hready");
        pane.resume_input();
        let mut workbench = idle_workbench(TerminalTarget::Shell, Some(pane));
        workbench.visible = true;
        (workbench, writes)
    }

    fn click_at(pos: egui::Pos2) -> Vec<egui::Event> {
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        vec![egui::Event::PointerMoved(pos), button(true), button(false)]
    }

    #[test]
    fn clicks_on_the_url_card_never_reach_a_mouse_reporting_terminal() {
        if crate::isolated_home::isolated(
            "workbench::tests::clicks_on_the_url_card_never_reach_a_mouse_reporting_terminal",
        ) {
            return;
        }
        for last in ["dismiss", "copy"] {
            let (mut workbench, writes) = recording_workbench();
            let ctx = egui::Context::default();
            crate::theme::install(&ctx);
            workbench_frame(&ctx, &mut workbench, 1024.0, Vec::new());
            workbench_frame(&ctx, &mut workbench, 1024.0, Vec::new());
            assert!(workbench.terminal.as_ref().unwrap().is_focused());
            let url = made_platform::open_url::validate_url("https://example.com/login").unwrap();
            assert!(workbench.url_open.offer(
                url,
                crate::url_open::UrlOrigin::Local,
                Instant::now()
            ));
            workbench_frame(&ctx, &mut workbench, 1024.0, Vec::new());
            workbench_frame(&ctx, &mut workbench, 1024.0, Vec::new());
            // Open stays disarmed for the whole test, so no browser can start.
            workbench
                .url_open
                .prompt_mut()
                .card_mut()
                .unwrap()
                .painted_at = Some(Instant::now() + std::time::Duration::from_secs(3600));
            let rect_of = |action: &str| {
                ctx.read_response(crate::ui::url_card_action_id(&workbench.pane_id, action))
                    .unwrap_or_else(|| panic!("{action} is laid out"))
                    .rect
            };
            let card = rect_of("card");
            let scrim = rect_of("scrim");
            let open = rect_of("open");
            let closing = rect_of(last);
            assert!(scrim.contains_rect(card), "the dialog sits over the pane");
            writes.lock().unwrap().clear();
            // The scrim around the dialog, the dialog background, Open and Copy
            // while they are disarmed, then Dismiss (immediate) or Copy once
            // settled, which removes the dialog.
            let outside = egui::pos2(card.center().x, card.bottom() + 20.0);
            assert!(scrim.contains(outside));
            let background = egui::pos2(card.center().x, card.top() + 4.0);
            let copy = rect_of("copy");
            for (step, pos) in [
                outside,
                background,
                open.center(),
                copy.center(),
                closing.center(),
            ]
            .into_iter()
            .enumerate()
            {
                if step == 4 && last == "copy" {
                    // Settle Copy. Only Copy is clicked from here on, so no
                    // browser can start.
                    workbench
                        .url_open
                        .prompt_mut()
                        .card_mut()
                        .unwrap()
                        .painted_at = Some(Instant::now() - std::time::Duration::from_secs(1));
                }
                if step < 4 {
                    assert!(
                        workbench.url_card().is_some(),
                        "{last}: step {step} keeps it"
                    );
                }
                workbench_frame(&ctx, &mut workbench, 1024.0, click_at(pos));
                workbench_frame(&ctx, &mut workbench, 1024.0, Vec::new());
                assert!(
                    writes.lock().unwrap().is_empty(),
                    "{last}: no mouse report for a click on the dialog: {:?}",
                    writes.lock().unwrap()
                );
                let terminal = workbench.terminal.as_ref().unwrap();
                assert!(!terminal.has_selection(), "no selection from the dialog");
                assert!(terminal.is_focused(), "{last}: the terminal keeps focus");
            }
            assert!(workbench.url_card().is_none(), "{last} removes the dialog");
            // Typing still reaches the child.
            workbench_frame(
                &ctx,
                &mut workbench,
                1024.0,
                vec![egui::Event::Text("x".to_owned())],
            );
            assert_eq!(writes.lock().unwrap().as_slice(), b"x", "{last}");
            // With the dialog gone, the same place reaches the terminal again.
            writes.lock().unwrap().clear();
            workbench_frame(&ctx, &mut workbench, 1024.0, click_at(outside));
            assert!(
                writes.lock().unwrap().starts_with(b"\x1b[M"),
                "{last}: a click is reported once the dialog is gone: {:?}",
                writes.lock().unwrap()
            );
        }
    }

    #[test]
    fn a_long_oauth_url_is_whole_and_reachable_by_scrolling() {
        if crate::isolated_home::isolated(
            "workbench::tests::a_long_oauth_url_is_whole_and_reachable_by_scrolling",
        ) {
            return;
        }
        let query: String = (0..170).map(|i| format!("p{i}=v{i:04}&")).collect();
        let address = format!("https://claude.com/cai/oauth/authorize?{query}end=TAIL");
        assert!(address.len() > 1500 && address.len() <= 2048);
        let (mut workbench, writes) = recording_workbench();
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        workbench_frame(&ctx, &mut workbench, 1024.0, Vec::new());
        let url = made_platform::open_url::validate_url(&address).unwrap();
        assert!(workbench
            .url_open
            .offer(url, crate::url_open::UrlOrigin::Local, Instant::now()));
        workbench_frame(&ctx, &mut workbench, 1024.0, Vec::new());
        let find = |output: &egui::FullOutput| {
            fn visit(
                shape: &egui::Shape,
                clip: egui::Rect,
                needle: &str,
            ) -> Option<(String, egui::Rect, egui::Rect, bool)> {
                match shape {
                    egui::Shape::Text(text) if text.galley.job.text.contains(needle) => Some((
                        text.galley.job.text.clone(),
                        egui::Rect::from_min_size(text.pos, text.galley.size()),
                        clip,
                        text.galley.elided,
                    )),
                    egui::Shape::Vec(shapes) => {
                        shapes.iter().find_map(|shape| visit(shape, clip, needle))
                    }
                    _ => None,
                }
            }
            output
                .shapes
                .iter()
                .find_map(|clipped| visit(&clipped.shape, clipped.clip_rect, "end=TAIL"))
                .expect("the full URL is painted")
        };
        let (text, start, clip, elided) =
            find(&workbench_frame(&ctx, &mut workbench, 1024.0, Vec::new()));
        assert_eq!(text, address, "the URL is painted whole");
        assert!(!elided);
        assert!(start.bottom() > clip.bottom() + 1.0, "a long URL scrolls");
        let over = egui::pos2(clip.center().x, clip.center().y);
        let mut end = start;
        for _ in 0..120 {
            let output = workbench_frame(
                &ctx,
                &mut workbench,
                1024.0,
                vec![
                    egui::Event::PointerMoved(over),
                    egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: egui::vec2(0.0, -400.0),
                        phase: egui::TouchPhase::Move,
                        source: egui::MouseWheelSource::Wheel,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
            end = find(&output).1;
            if end.bottom() <= clip.bottom() + 1.0 {
                break;
            }
        }
        assert!(
            end.bottom() <= clip.bottom() + 1.0,
            "the URL's end is reachable: {end:?} in {clip:?}"
        );
        assert!(
            writes.lock().unwrap().iter().all(|byte| *byte != 0x1b),
            "scrolling the dialog sends nothing to the terminal"
        );
    }

    #[test]
    fn open_stays_disabled_while_a_long_host_cannot_be_shown_whole() {
        if crate::isolated_home::isolated(
            "workbench::tests::open_stays_disabled_while_a_long_host_cannot_be_shown_whole",
        ) {
            return;
        }
        let label = "a".repeat(63);
        let host = format!("{label}.{label}.{label}.{}.example", "b".repeat(55));
        assert_eq!(host.len(), 255);
        let (mut workbench, _writes) = recording_workbench();
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        let short = |workbench: &mut Workbench, events| {
            workbench_frame_sized(&ctx, workbench, egui::vec2(420.0, 100.0), events)
        };
        short(&mut workbench, Vec::new());
        let url = made_platform::open_url::validate_url(&format!("https://{host}/")).unwrap();
        assert!(workbench
            .url_open
            .offer(url, crate::url_open::UrlOrigin::Local, Instant::now()));
        short(&mut workbench, Vec::new());
        let output = short(&mut workbench, Vec::new());
        assert!(
            ui_text(&output).contains("Widen the pane to review this link"),
            "{}",
            ui_text(&output)
        );
        // Long past the arming delay, Open is still disabled.
        workbench
            .url_open
            .prompt_mut()
            .card_mut()
            .unwrap()
            .painted_at = Some(Instant::now() - std::time::Duration::from_secs(3600));
        short(&mut workbench, Vec::new());
        let card = workbench.url_card().unwrap();
        assert!(!card.reviewable && !card.armed(Instant::now()));
        let open = ctx
            .read_response(crate::ui::url_card_action_id(&workbench.pane_id, "open"))
            .expect("Open is laid out");
        short(&mut workbench, click_at(open.rect.center()));
        short(&mut workbench, Vec::new());
        assert!(workbench.url_card().is_some(), "nothing was opened");
        assert_eq!(
            workbench
                .url_open
                .prompt_mut()
                .act(crate::url_open::UrlCardAction::Open, Instant::now()),
            None,
            "the model refuses Open too"
        );
        assert!(workbench.url_card().is_some());
    }

    #[test]
    fn focus_without_a_session_channel_names_opencode() {
        if crate::isolated_home::isolated(
            "workbench::tests::focus_without_a_session_channel_names_opencode",
        ) {
            return;
        }
        let mut workbench = idle_workbench(TerminalTarget::Shell, None);
        let before = workbench.diagnostics_snapshot();
        assert_ne!(
            before.reason,
            "Focus is unavailable: OpenCode is not connected."
        );
        workbench.focus_session("session-a");
        assert_eq!(
            workbench.notice(),
            Some("Focus is unavailable: OpenCode is not connected.")
        );
        // The diagnostics reason (OpenCode's row and the copied report) says
        // the same; the status is unchanged.
        let snapshot = workbench.diagnostics_snapshot();
        assert_eq!(
            snapshot.reason,
            "Focus is unavailable: OpenCode is not connected."
        );
        assert_eq!(snapshot.status, before.status);
        assert!(snapshot
            .to_text()
            .contains("reason: Focus is unavailable: OpenCode is not connected.\n"));
    }

    fn idle_workbench(target: TerminalTarget, terminal: Option<TerminalPane>) -> Workbench {
        let cwd = std::env::temp_dir();
        let now = Instant::now();
        Workbench {
            platform: host_platform(),
            plan: None,
            workspace_error: None,
            terminal_cwd: cwd.clone(),
            terminal_target: target,
            paths: None,
            config_failure: None,
            diag: Diagnostics::unavailable("grok running probe"),
            metrics: Metrics::new(),
            integration: IntegrationState::new(None, cwd),
            follow: None,
            session_map: SessionMap::new(),
            focus: SessionFocusController::new(),
            terminal,
            terminal_error: None,
            shell_cwd_error: None,
            explorer: None,
            worktree: WorktreeState::default(),
            worktree_worker: WorktreeWorker::start(),
            pending_worktree: PendingWorktreeRequest::default(),
            git_status_worker: GitStatusWorker::start(),
            pending_git_status: PendingGitStatusRequest::default(),
            git_status: GitStatusRuntime::default(),
            git_diff: GitDiffReads::new(GitRunner::from_env()),
            branch_ops: BranchOps::new(GitRunner::from_env()),
            branch_writing: false,
            discard_ops: DiscardOps::new(GitRunner::from_env()),
            support_ops: SupportOps::new(GitRunner::from_env()),
            discard_questions: std::collections::HashMap::new(),
            discard_step: None,
            discard_running: false,
            discard_root: None,
            shell_capability: None,
            shell_root_worker: ShellRootWorker::start(),
            shell_root_unavailable: None,
            shell_root_check_in_flight: false,
            shell_root_checked_at: now,
            shell_root_check_interval: SHELL_ROOT_REVALIDATION_INTERVAL,
            integrations: PRODUCT,
            tab_states: Slots::from_list(PRODUCT, |entry| {
                entry.new_tab_state(
                    target,
                    &TabInit {
                        paths: None,
                        remote: false,
                    },
                )
            }),
            instrumentation: RuntimeInstrumentation::new(),
            pane_id: "grok-running-probe".to_owned(),
            visible: false,
            left_surface: LeftSurface::Terminal,
            explorer_visible: false,
            document_card_serial: 0,
            explorer_width: 0.0,
            sessions_visible: false,
            about_diagnostics_visible: false,
            about_open_generation: 0,
            tick_count: 0,
            paint_count: 0,
            last_osc7_cwd: None,
            log_path: None,
            log_write_issue: None,
            started_at: now,
            startup_recorded: false,
            shutdown_done: false,
            frame_ctx: None,
            last_activity: now,
            last_frame: now,
            last_tick_active: false,
            benchmark_frames: false,
            pending_notice: None,
            focus_unavailable: None,
            remote: None,
            remote_preview: RemotePreviewView::default(),
            remote_file: None,
            remote_file_root: None,
            remote_close_tab_ready: false,
            remote_file_ops: crate::explorer_file_ops::ExplorerFileOps::new_remote(),
            remote_ops_pump: crate::explorer_file_ops::RemoteFileOpsPump::default(),
            remote_ops_generation: 0,
            remote_open_after_ops: Vec::new(),
            remote_open_as: None,
            remote_reveal_requested: false,
            remote_diff: None,
            remote_pending_diff: None,
            remote_branches: crate::branch_switcher::BranchSwitcher::new(),
            remote_branch_started: None,
            remote_branch_pending: false,
            remote_branch_generation: 0,
            remote_discards: crate::discard_support::RemoteDiscards::default(),
            remote_explorer_cache: crate::explorer_view::RemoteExplorerCache::default(),
            remote_preview_focus_pending: false,
            url_open: crate::url_open::PaneUrlOpen::default(),
        }
    }

    fn hook_or_inventory_session(
        id: &str,
        opened_at: &str,
    ) -> crate::integrations::grok::tab::GrokLiveSession {
        crate::integrations::grok::tab::GrokLiveSession {
            id: id.to_owned(),
            cwd: PathBuf::from("/tmp/made-grok-other-workspace"),
            opened_at: opened_at.to_owned(),
            activity: SessionActivity::Idle,
            touched: Instant::now(),
        }
    }

    #[test]
    fn unconfirmed_hook_session_does_not_make_grok_follow_running() {
        if crate::isolated_home::isolated(
            "workbench::tests::unconfirmed_hook_session_does_not_make_grok_follow_running",
        ) {
            return;
        }
        // The signal is the living Grok target or an inventory-confirmed
        // session. It does not read the tab label or `workspace_grok_branded`.
        let mut probe = GrokRunningProbe::with_living_shell();
        assert!(
            probe
                .terminal
                .as_ref()
                .is_some_and(TerminalPane::is_running),
            "the stand-in child must be alive"
        );
        assert!(
            !probe.grok_follow_running(),
            "a shell with no Grok session is not running Grok"
        );

        probe.terminal_target = TerminalTarget::Tui(GROK);
        assert!(
            probe.grok_follow_running(),
            "a living Grok target counts regardless of the tab label"
        );

        probe.terminal_target = TerminalTarget::Shell;
        probe
            .grok_state_mut()
            .sessions_mut()
            .push(hook_or_inventory_session("other-workspace", ""));
        assert!(
            !probe.grok_follow_running(),
            "a hook-only session with an empty opened_at is not confirmed for this terminal"
        );

        probe.grok_state_mut().sessions_mut().clear();
        if let Some(mut terminal) = probe.terminal.take() {
            terminal.terminate(probe.diag.log_mut());
        }
        assert!(probe
            .terminal
            .as_ref()
            .and_then(TerminalPane::pid)
            .is_none());
        probe
            .grok_state_mut()
            .sessions_mut()
            .push(hook_or_inventory_session("recorded-without-pid", ""));
        probe.terminal_target = TerminalTarget::Tui(GROK);
        assert!(
            !probe.grok_follow_running(),
            "a hook row recorded while this terminal has no pid must not count as running"
        );

        probe
            .grok_state_mut()
            .sessions_mut()
            .push(hook_or_inventory_session(
                "this-terminal",
                "2024-01-01T00:00:01Z",
            ));
        assert!(
            probe.grok_follow_running(),
            "inventory confirmation is a non-empty opened_at on this terminal's session"
        );

        probe
            .grok_state_mut()
            .sessions_mut()
            .retain(|session| session.opened_at.is_empty());
        probe.terminal_target = TerminalTarget::Shell;
        assert!(
            !probe.grok_follow_running(),
            "dropping the confirmed session must leave the hook-only row not running"
        );
    }

    /// A local tab whose directly launched Claude Code child is `/bin/sh -c
    /// script`, started in `launch` while the explorer follows `followed`.
    #[cfg(unix)]
    fn exiting_tui(launch: &Path, followed: &Path, script: &str) -> GrokRunningProbe {
        use crate::integrations::CLAUDE_CODE;
        let plan = LaunchPlan::open(launch, crate::workspace::WorkspaceSource::Picker).unwrap();
        let mut follow = SessionFollowCoordinator::from_launch_plan(&plan)
            .unwrap()
            .with_integrations(PRODUCT);
        assert!(
            follow
                .follow_directory(CLAUDE_CODE, Some(followed))
                .root_switched
        );
        let target = TerminalTarget::Tui(CLAUDE_CODE);
        let mut workbench = idle_workbench(target, None);
        workbench.terminal_cwd = plan.terminal_cwd().to_path_buf();
        workbench.plan = Some(plan);
        workbench.follow = Some(follow);
        workbench.prepare_launches();
        let options = made_terminal::PtyOptions::new(launch)
            .with_shell("/bin/sh")
            .with_args(["-c", script]);
        let pane = TerminalPane::spawn(&workbench.platform, options)
            .expect("stand-in TUI")
            .with_target(target);
        workbench.notify_spawned(pane.pid());
        workbench.terminal = Some(pane);
        GrokRunningProbe { workbench }
    }

    /// Tick until `done` holds.
    #[cfg(unix)]
    fn tick_until(workbench: &mut Workbench, done: impl Fn(&Workbench) -> bool) {
        let ctx = egui::Context::default();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done(workbench) && Instant::now() < deadline {
            workbench.tick(&ctx);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            done(workbench),
            "the tab did not reach the expected state: target {:?}, terminal {:?}, error {:?}, log {:?}",
            workbench.terminal_target,
            workbench.terminal,
            workbench.terminal_error,
            workbench
                .diag
                .log()
                .entries()
                .map(|entry| entry.message.clone())
                .collect::<Vec<_>>()
        );
    }

    const EXIT_TEST_CHILD_ENV: &str = "MADE_WORKBENCH_EXIT_TEST_CHILD";

    /// Run the test `name` of this module again in a child process with a
    /// temporary home and `TMPDIR` and `/bin/sh` as the shell, so the shell
    /// reads none of the developer's startup files and no sibling test swaps
    /// the environment under it. Returns `true` in the parent after the child
    /// passed.
    #[cfg(unix)]
    fn in_isolated_child(name: &str) -> bool {
        if std::env::var_os(EXIT_TEST_CHILD_ENV).is_some() {
            crate::isolated_home::private_home::require();
            return false;
        }
        // Not under `TMPDIR`: a sibling test may point it at a directory it
        // deletes while the child still runs.
        let home = tempfile::tempdir_in("/tmp").unwrap();
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        crate::isolated_home::private_home::mark(&mut command, home.path());
        let output = command
            .args([
                "--exact",
                &format!("workbench::tests::{name}"),
                "--nocapture",
            ])
            .env(EXIT_TEST_CHILD_ENV, "1")
            .env("HOME", home.path())
            .env("XDG_CONFIG_HOME", home.path().join("config"))
            .env("XDG_DATA_HOME", home.path().join("data"))
            .env("XDG_STATE_HOME", home.path().join("state"))
            .env("XDG_CACHE_HOME", home.path().join("cache"))
            .env("XDG_RUNTIME_DIR", home.path().join("tmp"))
            .env(made_platform::SHELL_ENV, "/bin/sh")
            .env_remove("SHELL")
            .env_remove("ENV")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        true
    }

    #[cfg(unix)]
    fn is_shell_tab(workbench: &Workbench) -> bool {
        workbench.terminal_target == TerminalTarget::Shell
            && workbench
                .terminal
                .as_ref()
                .is_some_and(TerminalPane::is_running)
    }

    #[cfg(unix)]
    fn no_presentation(workbench: &Workbench) -> bool {
        (0..workbench.integrations.len()).all(|index| workbench.presentation_of(index).is_none())
    }

    #[cfg(unix)]
    #[test]
    fn a_tui_that_exits_cleanly_becomes_a_shell_in_the_followed_folder() {
        if in_isolated_child("a_tui_that_exits_cleanly_becomes_a_shell_in_the_followed_folder") {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let launch = temp.path().join("launch");
        let followed = temp.path().join("followed");
        std::fs::create_dir_all(&launch).unwrap();
        std::fs::create_dir_all(&followed).unwrap();
        let followed = followed.canonicalize().unwrap();
        // The TUI prints its last line on the normal screen, then leaves a
        // frame on the alternate screen with bracketed paste on.
        let mut probe = exiting_tui(
            &launch,
            &followed,
            "printf 'resume-hint\\n'; printf '\\033[?1049h\\033[?2004hTUI-FRAME'; sleep 0.3; exit 0",
        );
        let tui_pid = probe.terminal.as_ref().and_then(TerminalPane::pid);
        assert!(!no_presentation(&probe), "the running TUI brands its tab");
        let mut log = crate::diagnostics::DiagnosticLog::new();
        probe.terminal.as_mut().unwrap().resize(30, 100, &mut log);

        tick_until(&mut probe, is_shell_tab);
        let terminal = probe.terminal.as_ref().unwrap();
        assert_ne!(terminal.pid(), tui_pid, "a new child runs");
        assert!(terminal.exit_status().is_none(), "no exit banner");
        assert_eq!(terminal.options().shell, None, "the plain terminal shell");
        assert!(terminal.options().args.is_empty());
        assert_eq!(terminal.options().cwd, followed);
        assert_eq!(
            terminal.options().size,
            made_platform::PtySize {
                rows: 30,
                cols: 100
            },
            "the shell starts at the pane's size"
        );
        assert!(!terminal.alternate_screen(), "the TUI frame is gone");
        let screen = terminal.screen_text();
        assert!(screen.contains("resume-hint"), "{screen}");
        assert!(!screen.contains("TUI-FRAME"), "{screen}");
        assert_eq!(probe.explorer_root(), Some(followed.as_path()));
        assert!(
            no_presentation(&probe),
            "no integration status survives on the shell"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_tui_whose_followed_folder_is_gone_restarts_the_shell_in_the_launch_folder() {
        if in_isolated_child(
            "a_tui_whose_followed_folder_is_gone_restarts_the_shell_in_the_launch_folder",
        ) {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let launch = temp.path().join("launch");
        let followed = temp.path().join("followed");
        std::fs::create_dir_all(&launch).unwrap();
        std::fs::create_dir_all(&followed).unwrap();
        let launch = launch.canonicalize().unwrap();
        let mut probe = exiting_tui(&launch, &followed.canonicalize().unwrap(), "exit 0");
        std::fs::remove_dir(&followed).unwrap();

        tick_until(&mut probe, is_shell_tab);
        let terminal = probe.terminal.as_ref().unwrap();
        assert_eq!(terminal.options().cwd, launch);
        assert_eq!(probe.explorer_root(), Some(launch.as_path()));
    }

    #[cfg(unix)]
    #[test]
    fn a_tui_that_exits_right_after_printing_keeps_that_output_and_no_title() {
        if in_isolated_child("a_tui_that_exits_right_after_printing_keeps_that_output_and_no_title")
        {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let followed = temp.path().join("followed");
        std::fs::create_dir_all(&followed).unwrap();
        // No pause before the exit: the exit may be reported before the
        // reader forwarded the last bytes.
        let mut probe = exiting_tui(
            temp.path(),
            &followed,
            "printf '\\033]2;TUI-TITLE\\007exit-marker\\n'; exit 0",
        );
        tick_until(&mut probe, is_shell_tab);
        // Later pumps read the title back from the emulator.
        let ctx = egui::Context::default();
        for _ in 0..5 {
            probe.tick(&ctx);
            std::thread::sleep(Duration::from_millis(10));
        }
        let terminal = probe.terminal.as_ref().unwrap();
        let screen = terminal.screen_text();
        assert!(screen.contains("exit-marker"), "{screen}");
        assert_eq!(terminal.title(), None, "the TUI's title is cleared");
    }

    /// Tick until the stand-in TUI ran `script` to its end, then once more.
    #[cfg(unix)]
    fn tui_after_exit(script: &str) -> GrokRunningProbe {
        let temp = tempfile::tempdir().unwrap();
        let followed = temp.path().join("followed");
        std::fs::create_dir_all(&followed).unwrap();
        let mut probe = exiting_tui(temp.path(), &followed, script);
        tick_until(&mut probe, |workbench| {
            workbench
                .terminal
                .as_ref()
                .is_some_and(|terminal| terminal.exit_status().is_some())
        });
        probe.tick(&egui::Context::default());
        probe
    }

    #[cfg(unix)]
    #[test]
    fn a_tui_that_exits_non_zero_keeps_its_exit_state() {
        if in_isolated_child("a_tui_that_exits_non_zero_keeps_its_exit_state") {
            return;
        }
        let probe = tui_after_exit("exit 3");
        let terminal = probe.terminal.as_ref().unwrap();
        assert_eq!(terminal.exit_status().map(|status| status.code), Some(3));
        assert!(!terminal.exited_cleanly());
        assert!(matches!(probe.terminal_target, TerminalTarget::Tui(_)));
        assert!(!probe.shell_exited_cleanly());
    }

    #[cfg(unix)]
    #[test]
    fn a_tui_killed_by_a_signal_keeps_its_exit_state() {
        if in_isolated_child("a_tui_killed_by_a_signal_keeps_its_exit_state") {
            return;
        }
        let probe = tui_after_exit("kill -9 $$");
        let terminal = probe.terminal.as_ref().unwrap();
        assert!(terminal.exit_status().is_some());
        assert!(!terminal.exited_cleanly());
        assert!(matches!(probe.terminal_target, TerminalTarget::Tui(_)));
    }

    #[test]
    fn workbench_drains_root_and_listing_ports() {
        if crate::isolated_home::isolated(
            "workbench::tests::workbench_drains_root_and_listing_ports",
        ) {
            return;
        }
        use made_platform::ssh::SshEvent;
        use made_remote::protocol::{
            encode, DirectoryEntry, EntryKind, Identity, Operation, RemotePath, TabCapability,
            WireEnvelope,
        };
        use std::collections::VecDeque;
        use std::sync::{Arc, Mutex};

        #[derive(Clone)]
        struct FakeStream {
            events: Arc<Mutex<VecDeque<SshEvent>>>,
            written: Arc<Mutex<Vec<u8>>>,
        }
        impl made_remote::client::ClientStream for FakeStream {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<()> {
                self.written.lock().unwrap().extend_from_slice(bytes);
                Ok(())
            }
            fn poll(&mut self) -> Option<SshEvent> {
                self.events.lock().unwrap().pop_front()
            }
            fn detach(&mut self) {}
        }
        fn take_frames(buffer: &mut Vec<u8>) -> Vec<WireEnvelope> {
            let mut frames = Vec::new();
            loop {
                if buffer.len() < 4 {
                    break;
                }
                let size = u32::from_be_bytes(buffer[..4].try_into().unwrap()) as usize;
                if buffer.len() < 4 + size {
                    break;
                }
                frames.push(serde_json::from_slice(&buffer[4..4 + size]).unwrap());
                buffer.drain(..4 + size);
            }
            frames
        }

        let directory = std::env::temp_dir().join(format!("made-wb-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new()
                .mode(0o700)
                .create(&directory)
                .unwrap();
        }
        #[cfg(not(unix))]
        std::fs::create_dir_all(&directory).unwrap();
        // Workbench::start refuses the real app log path in unit tests. Point
        // every app path at this temporary directory for the test lifetime.
        struct EnvGuard(Vec<(&'static str, Option<std::ffi::OsString>)>);
        impl Drop for EnvGuard {
            fn drop(&mut self) {
                for (key, value) in self.0.drain(..) {
                    match value {
                        Some(value) => std::env::set_var(key, value),
                        None => std::env::remove_var(key),
                    }
                }
            }
        }
        let home = directory.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let keys = [
            "HOME",
            "XDG_DATA_HOME",
            "XDG_CONFIG_HOME",
            "XDG_STATE_HOME",
            "XDG_CACHE_HOME",
            "USERPROFILE",
            "APPDATA",
            "LOCALAPPDATA",
        ];
        let _env = EnvGuard(
            keys.iter()
                .map(|key| (*key, std::env::var_os(key)))
                .collect(),
        );
        std::env::set_var("HOME", &home);
        std::env::set_var("USERPROFILE", &home);
        std::env::set_var("APPDATA", home.join("AppData").join("Roaming"));
        std::env::set_var("LOCALAPPDATA", home.join("AppData").join("Local"));
        std::env::set_var("XDG_DATA_HOME", home.join(".local/share"));
        std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
        std::env::set_var("XDG_STATE_HOME", home.join(".local/state"));
        std::env::set_var("XDG_CACHE_HOME", home.join(".cache"));
        let mut registry = crate::ssh_servers::ServerRegistry::load(
            // A Windows registry directory must carry the protected owner-only
            // DACL, which the store applies when it creates the directory.
            crate::ssh_servers::PrivateMetadataStorage::new(directory.join("registry")),
        )
        .unwrap();
        let authority = registry
            .add(crate::ssh_servers::ServerMetadata {
                display_name: "test".to_owned(),
                host: "example".to_owned(),
                user: Some("vscode".to_owned()),
                port: None,
                key_file: None,
                initial_directory: None,
            })
            .unwrap();
        let snapshot = registry.snapshot(authority).unwrap();
        let root = RemotePath::new(b"/home/vscode".to_vec()).unwrap();
        let identity = Identity {
            authority,
            tab: TabCapability::random().unwrap(),
            epoch: 1,
            generation: 1,
        };
        let workspace =
            crate::remote_workspace::RemoteWorkspace::new(identity.clone(), root.clone()).unwrap();
        let mut workbench = Workbench::bind_remote_model(
            snapshot,
            workspace,
            TerminalTarget::RemoteShell { authority },
            "test",
        );
        let fake = FakeStream {
            events: Arc::new(Mutex::new(VecDeque::new())),
            written: Arc::new(Mutex::new(Vec::new())),
        };
        let client =
            made_remote::client::RemoteClient::new(fake.clone(), identity.clone(), root.clone())
                .unwrap();
        {
            let remote = workbench.remote.as_mut().unwrap();
            remote.client = Some(client);
            remote.attach_request = None;
            remote.phase = RemotePhase::Ready;
            remote.workspace.begin_resnapshot().unwrap();
        }

        let deadline = Instant::now() + Duration::from_secs(10);
        let mut sent_root = false;
        let mut sent_list = false;
        while Instant::now() < deadline {
            workbench.pump_remote_client();
            let frames = {
                let mut buffer = fake.written.lock().unwrap();
                take_frames(&mut buffer)
            };
            for frame in frames {
                match frame.operation {
                    Operation::RootValidate { path } => {
                        let reply = WireEnvelope::new(
                            frame.identity.clone(),
                            frame.request_id,
                            Operation::RootResult {
                                requested: path.clone(),
                                path,
                                generation: 1,
                            },
                        );
                        fake.events
                            .lock()
                            .unwrap()
                            .push_back(SshEvent::Data(encode(&reply).unwrap()));
                        sent_root = true;
                    }
                    Operation::List { path } => {
                        let entry = DirectoryEntry {
                            path: RemotePath::new(b"/home/vscode/README.md".to_vec()).unwrap(),
                            kind: EntryKind::File,
                        };
                        let reply = WireEnvelope::new(
                            frame.identity.clone(),
                            frame.request_id,
                            Operation::Listed {
                                path,
                                entries: vec![entry],
                                truncated: false,
                                done: true,
                            },
                        );
                        fake.events
                            .lock()
                            .unwrap()
                            .push_back(SshEvent::Data(encode(&reply).unwrap()));
                        sent_list = true;
                    }
                    _ => {}
                }
            }
            if sent_root && sent_list {
                let remote = workbench.remote.as_ref().unwrap();
                let listed = remote
                    .workspace
                    .projection()
                    .directories
                    .get(&root)
                    .is_some_and(|directory| {
                        directory.entries.iter().any(|entry| {
                            entry.path
                                == RemotePath::new(b"/home/vscode/README.md".to_vec()).unwrap()
                        })
                    });
                if listed {
                    let _ = std::fs::remove_dir_all(&directory);
                    return;
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let _ = std::fs::remove_dir_all(&directory);
        panic!(
            "root/list port replies were not applied: sent_root={sent_root} sent_list={sent_list}"
        );
    }

    #[test]
    #[ignore = "requires MADE_E2E_PASSWORD and the local plantsuite fixture"]
    fn real_workbench_populates_the_remote_explorer() {
        use made_remote::protocol::{Identity, RemotePath, TabCapability};
        use std::time::Duration;

        let password = std::env::var("MADE_E2E_PASSWORD").expect("MADE_E2E_PASSWORD");
        let real_home = std::env::var_os("HOME").expect("HOME");
        let real_known = std::path::PathBuf::from(&real_home)
            .join("Library/Application Support/Made/ssh-known-hosts");
        let directory = std::env::temp_dir().join(format!("made-real-wb-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new()
                .mode(0o700)
                .create(&directory)
                .unwrap();
        }
        #[cfg(not(unix))]
        std::fs::create_dir_all(&directory).unwrap();
        let home = directory.join("home");
        let app_support = home.join("Library/Application Support/Made");
        std::fs::create_dir_all(&app_support).unwrap();
        if real_known.exists() {
            std::fs::copy(&real_known, app_support.join("ssh-known-hosts")).unwrap();
        }
        struct EnvGuard(Vec<(&'static str, Option<std::ffi::OsString>)>);
        impl Drop for EnvGuard {
            fn drop(&mut self) {
                for (key, value) in self.0.drain(..) {
                    match value {
                        Some(value) => std::env::set_var(key, value),
                        None => std::env::remove_var(key),
                    }
                }
            }
        }
        let keys = [
            "HOME",
            "XDG_DATA_HOME",
            "XDG_CONFIG_HOME",
            "XDG_STATE_HOME",
            "XDG_CACHE_HOME",
        ];
        let _env = EnvGuard(
            keys.iter()
                .map(|key| (*key, std::env::var_os(key)))
                .collect(),
        );
        std::env::set_var("HOME", &home);
        std::env::set_var("XDG_DATA_HOME", home.join(".local/share"));
        std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
        std::env::set_var("XDG_STATE_HOME", home.join(".local/state"));
        std::env::set_var("XDG_CACHE_HOME", home.join(".cache"));

        let mut registry = crate::ssh_servers::ServerRegistry::load(
            crate::ssh_servers::PrivateMetadataStorage::new(&directory),
        )
        .unwrap();
        let root = RemotePath::new(b"/home/vscode".to_vec()).unwrap();
        let authority = registry
            .add(crate::ssh_servers::ServerMetadata {
                display_name: "e2e".to_owned(),
                host: "plantsuite.container".to_owned(),
                user: Some("vscode".to_owned()),
                port: Some(2222),
                key_file: None,
                initial_directory: Some(root.clone()),
            })
            .unwrap();
        let snapshot = registry.snapshot(authority).unwrap();
        let identity = Identity {
            authority,
            tab: TabCapability::random().unwrap(),
            epoch: 1,
            generation: 1,
        };
        let workspace =
            crate::remote_workspace::RemoteWorkspace::new(identity.clone(), root.clone()).unwrap();
        let mut workbench = Workbench::bind_remote_model(
            snapshot.clone(),
            workspace,
            TerminalTarget::RemoteShell { authority },
            "e2e",
        );
        let session = crate::ssh_servers::connect_companion(
            snapshot.server().metadata(),
            crate::APP_VERSION,
            "aarch64-unknown-linux-gnu",
            identity,
            root.clone(),
        )
        .expect("companion");
        let client = session.client.clone();
        {
            let remote = workbench.remote.as_mut().unwrap();
            remote.client = Some(client.clone());
            remote.failures = session.failures;
        }
        let open = client
            .request(
                crate::remote_session::first_operation(
                    crate::remote_session::SessionOpen::New,
                    root.clone(),
                    made_remote::protocol::LaunchTarget::Shell,
                    24,
                    80,
                ),
                None,
            )
            .unwrap();
        workbench.remote.as_mut().unwrap().attach_request = Some(open);

        let deadline = Instant::now() + Duration::from_secs(20);
        let mut attached = false;
        let mut listed = false;
        while Instant::now() < deadline {
            if let Some(prompt) = client.poll_prompt() {
                let answer =
                    made_platform::ssh_askpass::PromptAnswer::new(password.as_bytes().to_vec())
                        .ok();
                let _ = client.answer_prompt(prompt.id, answer);
            }
            workbench.pump_remote_client();
            workbench.pump_remote_terminal();
            let remote = workbench.remote.as_ref().unwrap();
            attached |= remote.attached_once;
            if attached {
                if let Some(directory) = remote.workspace.projection().directories.get(&root) {
                    if !directory.entries.is_empty() {
                        listed = true;
                        break;
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = client.request(made_remote::protocol::Operation::Close, None);
        std::thread::sleep(Duration::from_millis(100));
        client.disconnect();
        let _ = std::fs::remove_dir_all(&directory);
        assert!(attached, "workbench never attached");
        assert!(listed, "workbench never applied the root listing");
    }

    #[test]
    fn hidden_remote_output_does_not_schedule_a_repaint() {
        assert_eq!(Workbench::remote_output_repaint_delay(false), None);
        assert_eq!(
            Workbench::remote_output_repaint_delay(true),
            Some(crate::metrics::ACTIVE_REPAINT_INTERVAL)
        );
    }

    fn ui_text(output: &egui::FullOutput) -> String {
        fn visit(shape: &egui::Shape, text: &mut String) {
            match shape {
                egui::Shape::Text(text_shape) => {
                    text.push_str(&text_shape.galley.job.text);
                    text.push('\n');
                }
                egui::Shape::Vec(shapes) => {
                    for shape in shapes {
                        visit(shape, text);
                    }
                }
                _ => {}
            }
        }
        let mut text = String::new();
        for clipped in &output.shapes {
            visit(&clipped.shape, &mut text);
        }
        text
    }

    #[test]
    #[ignore = "requires the plantsuite container fixture"]
    fn real_container_remote_ui_uses_local_surfaces() {
        use made_remote::protocol::{Identity, Operation, RemotePath, TabCapability};
        use std::time::Duration;

        let password =
            std::env::var("MADE_FIXTURE_PASSWORD").unwrap_or_else(|_| "plantsuite".to_owned());
        let real_home = std::env::var_os("HOME").expect("HOME");
        let real_known = std::path::PathBuf::from(&real_home)
            .join("Library/Application Support/Made/ssh-known-hosts");
        let directory =
            std::env::temp_dir().join(format!("made-real-remote-ui-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new()
                .mode(0o700)
                .create(&directory)
                .unwrap();
        }
        #[cfg(not(unix))]
        std::fs::create_dir_all(&directory).unwrap();
        let home = directory.join("home");
        let app_support = home.join("Library/Application Support/Made");
        std::fs::create_dir_all(&app_support).unwrap();
        if real_known.exists() {
            std::fs::copy(&real_known, app_support.join("ssh-known-hosts")).unwrap();
        }
        struct EnvGuard(Vec<(&'static str, Option<std::ffi::OsString>)>);
        impl Drop for EnvGuard {
            fn drop(&mut self) {
                for (key, value) in self.0.drain(..) {
                    match value {
                        Some(value) => std::env::set_var(key, value),
                        None => std::env::remove_var(key),
                    }
                }
            }
        }
        let keys = [
            "HOME",
            "XDG_DATA_HOME",
            "XDG_CONFIG_HOME",
            "XDG_STATE_HOME",
            "XDG_CACHE_HOME",
        ];
        let _env = EnvGuard(
            keys.iter()
                .map(|key| (*key, std::env::var_os(key)))
                .collect(),
        );
        std::env::set_var("HOME", &home);
        std::env::set_var("XDG_DATA_HOME", home.join(".local/share"));
        std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
        std::env::set_var("XDG_STATE_HOME", home.join(".local/state"));
        std::env::set_var("XDG_CACHE_HOME", home.join(".cache"));

        let mut registry = crate::ssh_servers::ServerRegistry::load(
            crate::ssh_servers::PrivateMetadataStorage::new(&directory),
        )
        .unwrap();
        let root = RemotePath::new(b"/home/vscode".to_vec()).unwrap();
        let plant = RemotePath::new(b"/workspaces/PlantSuite".to_vec()).unwrap();
        let readme = RemotePath::new(b"/workspaces/PlantSuite/README.md".to_vec()).unwrap();
        let authority = registry
            .add(crate::ssh_servers::ServerMetadata {
                display_name: "e2e".to_owned(),
                host: "plantsuite.container".to_owned(),
                user: Some("vscode".to_owned()),
                port: Some(2222),
                key_file: None,
                initial_directory: Some(root.clone()),
            })
            .unwrap();
        let snapshot = registry.snapshot(authority).unwrap();
        let identity = Identity {
            authority,
            tab: TabCapability::random().unwrap(),
            epoch: 1,
            generation: 1,
        };
        let workspace =
            crate::remote_workspace::RemoteWorkspace::new(identity.clone(), root.clone()).unwrap();
        let mut workbench = Workbench::bind_remote_model(
            snapshot.clone(),
            workspace,
            TerminalTarget::RemoteShell { authority },
            "e2e",
        );
        let session = crate::ssh_servers::connect_companion(
            snapshot.server().metadata(),
            crate::APP_VERSION,
            "aarch64-unknown-linux-gnu",
            identity,
            root.clone(),
        )
        .expect("companion");
        let client = session.client.clone();
        {
            let remote = workbench.remote.as_mut().unwrap();
            remote.client = Some(client.clone());
            remote.failures = session.failures;
        }
        let open = client
            .request(
                crate::remote_session::first_operation(
                    crate::remote_session::SessionOpen::New,
                    root.clone(),
                    made_remote::protocol::LaunchTarget::Shell,
                    24,
                    80,
                ),
                None,
            )
            .unwrap();
        workbench.remote.as_mut().unwrap().attach_request = Some(open);

        let deadline = Instant::now() + Duration::from_secs(30);
        let mut attached = false;
        let mut listed = false;
        while Instant::now() < deadline {
            if let Some(prompt) = client.poll_prompt() {
                let answer =
                    made_platform::ssh_askpass::PromptAnswer::new(password.as_bytes().to_vec())
                        .ok();
                let _ = client.answer_prompt(prompt.id, answer);
            }
            workbench.pump_remote_client();
            workbench.pump_remote_terminal();
            let remote = workbench.remote.as_ref().unwrap();
            attached |= remote.attached_once;
            if attached {
                if let Some(directory) = remote.workspace.projection().directories.get(&root) {
                    if !directory.entries.is_empty() {
                        listed = true;
                        break;
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(attached, "workbench never attached");
        assert!(listed, "workbench never applied the root listing");

        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        let layout = crate::theme::Layout::for_window(1280.0, 800.0);
        let scope = egui::Id::unique("real-remote-explorer");
        let projection = workbench
            .remote
            .as_ref()
            .unwrap()
            .workspace
            .projection()
            .clone();
        let entries = projection
            .directories
            .get(&root)
            .map(|directory| directory.entries.len())
            .unwrap_or(0);
        assert!(
            entries >= 20,
            "expected a populated /home/vscode, observed {entries} entries"
        );
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 800.0),
            )),
            ..Default::default()
        };
        let mut explorer_cache = crate::explorer_view::RemoteExplorerCache::default();
        let mut output = ctx.run_ui(raw, |ui| {
            let _ = crate::explorer_view::remote_explorer_ui(
                ui,
                &root,
                &projection,
                &layout,
                crate::explorer_view::RemoteExplorerOptions {
                    scope,
                    native_backdrop: false,
                    allow_root_retry: true,
                },
                &mut explorer_cache,
            );
        });
        output.textures_delta.clear();
        let text = ui_text(&output);
        assert!(text.contains("EXPLORER"), "missing local explorer title");
        assert!(text.contains("vscode"), "missing root name");
        for forbidden in [
            "SSH connected",
            "SSH disconnected",
            "integration unknown",
            "Files",
            "Source Control",
            "Preview",
        ] {
            assert!(
                !text.contains(forbidden),
                "remote explorer painted SSH chrome {forbidden:?}: {text:?}"
            );
        }
        let painted_rows = (0..entries)
            .filter(|index| {
                ctx.read_response(scope.with(("tree-row", *index)))
                    .is_some()
            })
            .count();
        assert!(
            painted_rows >= 20 && painted_rows <= entries,
            "expected a populated virtual row window, painted {painted_rows} of {entries}"
        );
        eprintln!(
            "real container: explorer root={} entries={entries} painted_rows={painted_rows}",
            root.to_utf8().unwrap_or("<non-utf8>")
        );

        workbench
            .remote
            .as_mut()
            .unwrap()
            .workspace
            .select_root(plant.clone())
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut plant_listed = false;
        let mut git_ready = false;
        while Instant::now() < deadline {
            if let Some(prompt) = client.poll_prompt() {
                let answer =
                    made_platform::ssh_askpass::PromptAnswer::new(password.as_bytes().to_vec())
                        .ok();
                let _ = client.answer_prompt(prompt.id, answer);
            }
            workbench.pump_remote_client();
            workbench.pump_remote_terminal();
            let remote = workbench.remote.as_ref().unwrap();
            plant_listed |= remote
                .workspace
                .projection()
                .directories
                .get(&plant)
                .is_some_and(|directory| !directory.entries.is_empty());
            git_ready |= remote
                .workspace
                .projection()
                .git_view
                .as_ref()
                .is_some_and(|git| git.freshness == crate::remote_workspace::Freshness::Current);
            if plant_listed && git_ready {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            plant_listed,
            "workbench never listed /workspaces/PlantSuite"
        );
        assert!(git_ready, "workbench never read PlantSuite git status");
        let remote = workbench.remote.as_ref().unwrap();
        let git = remote
            .workspace
            .projection()
            .git_view
            .as_ref()
            .expect("git view");
        let branch = git.branch.as_deref().unwrap_or("<detached>");
        assert!(!branch.is_empty(), "git view must show a head line");
        let status = if git.groups.is_empty() {
            "No changes".to_owned()
        } else {
            git.groups
                .iter()
                .map(|group| format!("{} ({})", group.title, group.rows.len()))
                .collect::<Vec<_>>()
                .join(", ")
        };
        eprintln!(
            "real container: git root={} branch={branch} status={status}",
            plant.to_utf8().unwrap_or("<non-utf8>"),
        );
        let mut git_projection = remote.workspace.projection().clone();
        git_projection.mode = crate::remote_workspace::ExplorerMode::Git;
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 800.0),
            )),
            ..Default::default()
        };
        let mut git_explorer_cache = crate::explorer_view::RemoteExplorerCache::default();
        let mut output = ctx.run_ui(raw, |ui| {
            let _ = crate::explorer_view::remote_explorer_ui(
                ui,
                &plant,
                &git_projection,
                &layout,
                crate::explorer_view::RemoteExplorerOptions {
                    scope,
                    native_backdrop: false,
                    allow_root_retry: true,
                },
                &mut git_explorer_cache,
            );
        });
        output.textures_delta.clear();
        let text = ui_text(&output);
        assert!(text.contains("REPOS"), "missing local REPOS title");
        assert!(text.contains(branch), "missing branch line");
        assert!(
            text.contains("No changes") || text.contains("Changes"),
            "missing git status state: {text:?}"
        );
        for forbidden in ["SSH", "integration unknown", "Files", "Source Control"] {
            assert!(
                !text.contains(forbidden),
                "remote source control painted SSH chrome {forbidden:?}: {text:?}"
            );
        }

        workbench.apply_remote_actions(
            &egui::Context::default(),
            vec![crate::explorer_view::RemoteExplorerAction::OpenPreview(
                readme.clone(),
            )],
        );
        assert_eq!(
            workbench.left_surface(),
            LeftSurface::Preview,
            "opening a remote file must use the full-left preview surface"
        );
        assert!(workbench.remote_has_preview());
        assert!(workbench.remote_preview_focus_pending);
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut preview_ready = false;
        while Instant::now() < deadline {
            if let Some(prompt) = client.poll_prompt() {
                let answer =
                    made_platform::ssh_askpass::PromptAnswer::new(password.as_bytes().to_vec())
                        .ok();
                let _ = client.answer_prompt(prompt.id, answer);
            }
            workbench.pump_remote_client();
            workbench.pump_remote_terminal();
            preview_ready |= workbench
                .remote
                .as_ref()
                .unwrap()
                .workspace
                .projection()
                .preview
                .as_ref()
                .is_some_and(|preview| {
                    preview.freshness == crate::remote_workspace::Freshness::Current
                });
            if preview_ready {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(preview_ready, "workbench never loaded README.md preview");
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 800.0),
            )),
            ..Default::default()
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut last_output = None;
        while Instant::now() < deadline {
            let mut output = ctx.run_ui(raw.clone(), |ui| {
                let action = workbench.remote_preview_ui(ui, &layout);
                assert_eq!(action, PreviewUiAction::None);
            });
            output.textures_delta.clear();
            if workbench.remote_preview.document.is_some() {
                last_output = Some(output);
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let output = last_output.expect("remote preview document worker");
        let text = ui_text(&output);
        for expected in ["PREVIEW", "README.md", "read-only", "Copy path", "Close"] {
            assert!(
                text.contains(expected),
                "remote preview missing {expected:?}: {text:?}"
            );
        }
        assert!(!text.contains("SSH"), "remote preview painted SSH chrome");
        assert_eq!(
            workbench.left_surface(),
            LeftSurface::Preview,
            "rendering the preview must keep the left surface"
        );
        let document = workbench
            .remote_preview
            .document
            .as_ref()
            .expect("remote preview document");
        assert_eq!(document.size, Some(7824), "unexpected README.md size");
        let preview_path = workbench
            .remote
            .as_ref()
            .unwrap()
            .workspace
            .projection()
            .preview
            .as_ref()
            .expect("preview")
            .path
            .clone();
        eprintln!(
            "real container: preview path={} bytes={} lines={} surface=full-left",
            preview_path.to_utf8().unwrap_or("<non-utf8>"),
            document.size.unwrap_or(0),
            document.line_count()
        );

        let _ = client.request(Operation::Close, None);
        std::thread::sleep(Duration::from_millis(100));
        client.disconnect();
        let _ = std::fs::remove_dir_all(&directory);
    }
    #[test]
    fn remote_preview_worker_keeps_highlighting_off_the_ui_path() {
        use made_remote::protocol::{PreviewKind, RemotePath};
        use std::time::Duration;

        let path = RemotePath::new(b"/project/large.txt".to_vec()).unwrap();
        let data = b"line of remote preview text\n".repeat(40_000);
        let key = RemotePreviewKey {
            path: path.clone(),
            freshness: crate::remote_workspace::Freshness::Current,
            len: data.len(),
            revision: 1,
        };
        let mut view = RemotePreviewView {
            key: Some(key.clone()),
            ..RemotePreviewView::default()
        };
        assert!(view.request(key, path, PreviewKind::Text, data.clone()));
        assert!(
            view.document.is_none(),
            "requesting a remote preview must not build it on the UI path"
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        while view.document.is_none() && Instant::now() < deadline {
            view.poll(false);
            std::thread::sleep(Duration::from_millis(5));
        }
        let document = view.document.expect("worker document");
        assert_eq!(document.size, Some(data.len() as u64));
        assert!(!document.lines.is_empty());
    }

    #[test]
    fn remote_preview_revision_invalidates_same_length_content_while_hidden() {
        use made_remote::protocol::{PreviewKind, RemotePath};
        use std::time::Duration;

        let path = RemotePath::new(b"/project/file.txt".to_vec()).unwrap();
        let key = |revision| RemotePreviewKey {
            path: path.clone(),
            freshness: crate::remote_workspace::Freshness::Current,
            len: 4,
            revision,
        };
        let mut view = RemotePreviewView {
            key: Some(key(1)),
            ..RemotePreviewView::default()
        };
        assert!(view.request(key(1), path.clone(), PreviewKind::Text, b"aaaa".to_vec()));
        let deadline = Instant::now() + Duration::from_secs(5);
        while view.document.is_none() && Instant::now() < deadline {
            view.poll(false);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            crate::explorer_view::document_text(view.document.as_ref().unwrap()),
            "aaaa"
        );

        // A hidden same-length refresh bumps the revision; the old document
        // stays until the replacement finishes.
        view.key = Some(key(2));
        assert!(view.request(key(2), path, PreviewKind::Text, b"bbbb".to_vec()));
        assert_eq!(
            crate::explorer_view::document_text(view.document.as_ref().unwrap()),
            "aaaa"
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        while view
            .document
            .as_ref()
            .is_some_and(|document| crate::explorer_view::document_text(document) != "bbbb")
            && Instant::now() < deadline
        {
            view.poll(false);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            crate::explorer_view::document_text(view.document.as_ref().unwrap()),
            "bbbb"
        );
    }
    pub(crate) mod unsolicited_remote_snapshots {
        use super::*;
        use crate::remote_workspace::{IntegrationState as RemoteIntegrationState, RootSource};
        use made_platform::ssh::SshEvent;
        use made_remote::protocol::{
            encode, Chunk, DirectoryEntry, EntryKind, ErrorCode, GrokActivity, GrokEventKind,
            GrokSessionEvent, GrokSessionInfo, GrokSessionSnapshot, Identity, LaunchTarget,
            Operation, RemotePath, WireEnvelope,
        };
        use std::collections::VecDeque;

        #[derive(Clone)]
        struct FakeRemoteStream {
            events: Arc<Mutex<VecDeque<SshEvent>>>,
            written: Arc<Mutex<Vec<u8>>>,
            /// Takes nothing for now.
            stalled: Arc<std::sync::atomic::AtomicBool>,
        }

        impl made_remote::client::ClientStream for FakeRemoteStream {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<()> {
                if self.stalled.load(Ordering::Relaxed) {
                    return Err(std::io::ErrorKind::WouldBlock.into());
                }
                self.written.lock().unwrap().extend_from_slice(bytes);
                Ok(())
            }
            fn poll(&mut self) -> Option<SshEvent> {
                self.events.lock().unwrap().pop_front()
            }
            fn detach(&mut self) {}
        }

        struct MemoryServerStorage(Option<Vec<u8>>);

        impl crate::ssh_servers::ServerStorage for MemoryServerStorage {
            fn read(
                &mut self,
                _limit: usize,
            ) -> Result<Option<Vec<u8>>, crate::ssh_servers::StorageError> {
                Ok(self.0.clone())
            }
            fn replace(&mut self, bytes: &[u8]) -> Result<(), crate::ssh_servers::StorageError> {
                self.0 = Some(bytes.to_vec());
                Ok(())
            }
        }

        struct RemoteBench {
            workbench: Workbench,
            stream: FakeRemoteStream,
            identity: Identity,
            root: RemotePath,
            /// Every root the tab asked the companion to select, in order.
            selected: Vec<RemotePath>,
        }

        impl RemoteBench {
            fn send(&self, frame: WireEnvelope) {
                self.stream
                    .events
                    .lock()
                    .unwrap()
                    .push_back(SshEvent::Data(encode(&frame).unwrap()));
            }
            fn reply(&self, request: &WireEnvelope, operation: Operation) {
                self.send(WireEnvelope::new(
                    request.identity.clone(),
                    request.request_id,
                    operation,
                ));
            }
            fn pump(&mut self) {
                self.workbench.pump_remote_client();
                self.workbench.pump_remote_terminal();
            }
            fn take_written(&self) -> Vec<WireEnvelope> {
                let mut buffer = self.stream.written.lock().unwrap();
                let mut frames = Vec::new();
                loop {
                    if buffer.len() < 4 {
                        break;
                    }
                    let size = u32::from_be_bytes(buffer[..4].try_into().unwrap()) as usize;
                    if buffer.len() < 4 + size {
                        break;
                    }
                    frames.push(serde_json::from_slice(&buffer[4..4 + size]).unwrap());
                    buffer.drain(..4 + size);
                }
                frames
            }
            fn attach(&mut self) -> u64 {
                let client = self
                    .workbench
                    .remote
                    .as_ref()
                    .unwrap()
                    .client
                    .clone()
                    .unwrap();
                let id = client
                    .request(
                        Operation::Open {
                            directory: self.root.clone(),
                            target: LaunchTarget::Shell,
                            rows: 24,
                            cols: 80,
                        },
                        None,
                    )
                    .unwrap();
                self.workbench.remote.as_mut().unwrap().attach_request = Some(id);
                id
            }
        }

        fn remote_path(value: &str) -> RemotePath {
            RemotePath::new(value.as_bytes().to_vec()).unwrap()
        }

        fn file_entry(path: &RemotePath) -> DirectoryEntry {
            DirectoryEntry {
                path: path.clone(),
                kind: EntryKind::File,
            }
        }

        fn active_snapshot(revision: u64, directory: &str) -> SessionSnapshot {
            serde_json::from_value(serde_json::json!({
                "revision": revision,
                "activeSessionID": "one",
                "tabsEnabled": true,
                "sessions": [{
                    "sessionID": "one",
                    "title": "Remote",
                    "active": true,
                    "directory": directory
                }]
            }))
            .unwrap()
        }

        fn empty_snapshot(revision: u64) -> SessionSnapshot {
            SessionSnapshot {
                revision,
                active_session_id: None,
                tabs_enabled: true,
                view_directory: None,
                sessions: Vec::new(),
            }
        }

        fn remote_bench() -> RemoteBench {
            remote_bench_at(remote_path("/home/vscode"))
        }

        /// A tab of an SSH workspace at `root` whose client talks to `stream`.
        pub(crate) fn remote_workbench_over(
            stream: impl made_remote::client::ClientStream,
            root: RemotePath,
        ) -> (Workbench, Identity) {
            let mut registry =
                crate::ssh_servers::ServerRegistry::load(MemoryServerStorage(None)).unwrap();
            let authority = registry
                .add(crate::ssh_servers::ServerMetadata {
                    display_name: "test".to_owned(),
                    host: "example".to_owned(),
                    user: Some("vscode".to_owned()),
                    port: None,
                    key_file: None,
                    initial_directory: None,
                })
                .unwrap();
            let snapshot = registry.snapshot(authority).unwrap();
            let identity = Identity {
                authority,
                tab: made_remote::protocol::TabCapability::random().unwrap(),
                epoch: 1,
                generation: 1,
            };
            let workspace =
                crate::remote_workspace::RemoteWorkspace::new(identity.clone(), root.clone())
                    .unwrap();
            let mut workbench = idle_workbench(TerminalTarget::RemoteShell { authority }, None);
            let mut remote = RemoteTab::connecting(snapshot, root.clone()).unwrap();
            remote.workspace = workspace;
            remote.phase = RemotePhase::Ready;
            workbench.remote = Some(remote);
            // A shown tab: a hidden one only marks changes (see
            // `a_hidden_remote_tab_reloads_what_changed_when_shown`).
            workbench.visible = true;
            let client =
                made_remote::client::RemoteClient::new(stream, identity.clone(), root).unwrap();
            workbench.remote.as_mut().unwrap().client = Some(client);
            (workbench, identity)
        }

        /// The client of the tab's connection.
        pub(crate) fn client_of(workbench: &Workbench) -> made_remote::client::RemoteClient {
            let remote = workbench.remote.as_ref().unwrap();
            remote.client.clone().unwrap()
        }

        /// Ask to attach to the tab's session, as a reconnect does.
        pub(crate) fn start_attach(workbench: &mut Workbench) {
            let id = client_of(workbench)
                .request(Operation::Attach { rows: 24, cols: 80 }, None)
                .unwrap();
            workbench.remote.as_mut().unwrap().attach_request = Some(id);
        }

        fn remote_bench_at(root: RemotePath) -> RemoteBench {
            let stream = FakeRemoteStream {
                events: Arc::new(Mutex::new(VecDeque::new())),
                written: Arc::new(Mutex::new(Vec::new())),
                stalled: Arc::default(),
            };
            let (workbench, identity) = remote_workbench_over(stream.clone(), root.clone());
            RemoteBench {
                workbench,
                stream,
                identity,
                root,
                selected: Vec::new(),
            }
        }

        fn pump_until(
            bench: &mut RemoteBench,
            mut handle: impl FnMut(&mut RemoteBench, Option<WireEnvelope>) -> bool,
        ) {
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                bench.pump();
                for frame in bench.take_written() {
                    if handle(bench, Some(frame)) {
                        return;
                    }
                }
                if handle(bench, None) {
                    return;
                }
                thread::sleep(Duration::from_millis(5));
            }
            panic!("remote workbench did not reach the expected state");
        }

        fn listed(path: &RemotePath) -> Operation {
            let child = RemotePath::new([path.as_bytes(), b"/README.md"].concat()).unwrap();
            Operation::Listed {
                path: path.clone(),
                entries: vec![file_entry(&child)],
                truncated: false,
                done: true,
            }
        }

        fn root_result(frame: &WireEnvelope, path: &RemotePath) -> Operation {
            Operation::RootResult {
                requested: path.clone(),
                path: path.clone(),
                generation: frame.identity.generation,
            }
        }

        /// Pump until the attach reply has been processed. Session snapshots
        /// are sent only after this, matching the companion's post-attach
        /// ordering. The bench workspace starts pre-connected, so an event
        /// arriving in the same batch as the attach reply would otherwise be
        /// wiped by the attach resnapshot; a real tab starts disconnected and
        /// rejects pre-attach events outright.
        fn wait_for_attach(bench: &mut RemoteBench) {
            pump_until(bench, |bench, _| {
                bench
                    .workbench
                    .remote
                    .as_ref()
                    .is_some_and(|remote| remote.attach_request.is_none() && remote.attached_once)
            });
        }

        fn assert_terminal_continues(bench: &RemoteBench, output: u64) {
            let remote = bench.workbench.remote.as_ref().unwrap();
            assert!(remote.attached_once, "attach marker must survive a switch");
            assert!(
                matches!(remote.phase, RemotePhase::Ready),
                "remote phase must stay Ready across a switch"
            );
            assert!(
                remote.attach_request.is_none(),
                "switching must not start a new attach"
            );
            assert_eq!(
                bench.workbench.terminal.as_ref().unwrap().output_bytes(),
                output,
                "the attached terminal must retain its output state"
            );
        }

        fn follow_snapshot(
            bench: &mut RemoteBench,
            attach: u64,
            snapshot: SessionSnapshot,
            session_root: &RemotePath,
        ) {
            let identity = bench
                .workbench
                .remote
                .as_ref()
                .unwrap()
                .client
                .as_ref()
                .unwrap()
                .identity();
            bench.send(WireEnvelope::new(
                identity,
                attach,
                Operation::SessionSnapshot { snapshot },
            ));
            let mut selected = false;
            pump_until(bench, |bench, frame| {
                if let Some(frame) = frame {
                    match &frame.operation {
                        Operation::RootSelect { path } => {
                            assert_eq!(path, session_root);
                            selected = true;
                            let mut result = root_result(&frame, path);
                            if let Operation::RootResult { generation, .. } = &mut result {
                                *generation += 1;
                            }
                            bench.reply(&frame, result);
                        }
                        Operation::List { path } if path == session_root => {
                            bench.reply(&frame, listed(path))
                        }
                        _ => {}
                    }
                }
                let remote = bench.workbench.remote.as_ref().unwrap();
                selected
                    && remote.workspace.root() == session_root
                    && remote
                        .workspace
                        .projection()
                        .directories
                        .contains_key(session_root)
            });
        }

        #[test]
        fn unavailable_session_after_attach_reports_remote_opencode_not_running() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::unavailable_session_after_attach_reports_remote_opencode_not_running") {
                return;
            }
            let mut bench = remote_bench();
            bench.workbench.remote.as_mut().unwrap().opencode_detected = true;
            let attach = bench.attach();
            bench.send(WireEnvelope::new(
                bench.identity.clone(),
                attach,
                Operation::Attached,
            ));
            bench.send(WireEnvelope::new(
                bench.identity.clone(),
                attach,
                Operation::TerminalOutput {
                    data: Chunk::new(b"terminal-live".to_vec()).unwrap(),
                    done: true,
                },
            ));

            let mut capabilities = false;
            let mut session_unavailable = false;
            pump_until(&mut bench, |bench, frame| {
                if let Some(frame) = frame {
                    match &frame.operation {
                        Operation::RootValidate { path } => {
                            bench.reply(&frame, root_result(&frame, path))
                        }
                        Operation::List { path } => bench.reply(&frame, listed(path)),
                        Operation::Capabilities => {
                            capabilities = true;
                            bench.reply(
                                &frame,
                                Operation::CapabilitiesResult {
                                    capabilities: made_remote::protocol::Capabilities {
                                        opencode: true,
                                        ..made_remote::protocol::Capabilities::new(
                                            made_remote::protocol::RemoteTarget::LinuxX64,
                                            "test",
                                        )
                                    },
                                },
                            );
                        }
                        Operation::SessionState => {
                            session_unavailable = true;
                            bench.reply(
                                &frame,
                                Operation::Error {
                                    code: ErrorCode::Unavailable,
                                },
                            );
                        }
                        _ => {}
                    }
                }
                let remote = bench.workbench.remote.as_ref().unwrap();
                capabilities
                    && session_unavailable
                    && remote.companion_opencode == Some(true)
                    && remote.workspace.integration() == RemoteIntegrationState::Unavailable
            });

            let report = bench.workbench.remote_opencode_diagnostics().unwrap();
            assert_eq!(report.status, IntegrationStatus::Inactive);
            assert_eq!(report.reason, "OpenCode is not running.");
        }

        #[test]
        fn unsolicited_snapshot_after_unavailable_session_connects_and_follows_session_root() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::unsolicited_snapshot_after_unavailable_session_connects_and_follows_session_root") {
                return;
            }
            let mut bench = remote_bench();
            let attach = bench.attach();
            bench.send(WireEnvelope::new(
                bench.identity.clone(),
                attach,
                Operation::Attached,
            ));
            bench.send(WireEnvelope::new(
                bench.identity.clone(),
                attach,
                Operation::TerminalOutput {
                    data: Chunk::new(b"terminal-live".to_vec()).unwrap(),
                    done: true,
                },
            ));

            let root = bench.root.clone();
            let mut session_unavailable = false;
            pump_until(&mut bench, |bench, frame| {
                if let Some(frame) = frame {
                    match &frame.operation {
                        Operation::RootValidate { path } => {
                            bench.reply(&frame, root_result(&frame, path))
                        }
                        Operation::List { path } => bench.reply(&frame, listed(path)),
                        Operation::SessionState => {
                            session_unavailable = true;
                            bench.reply(
                                &frame,
                                Operation::Error {
                                    code: ErrorCode::Unavailable,
                                },
                            );
                        }
                        _ => {}
                    }
                }
                let remote = bench.workbench.remote.as_ref().unwrap();
                session_unavailable
                    && remote.workspace.integration() == RemoteIntegrationState::Unavailable
                    && remote
                        .workspace
                        .projection()
                        .directories
                        .contains_key(&root)
                    && bench
                        .workbench
                        .terminal
                        .as_ref()
                        .is_some_and(|terminal| terminal.output_bytes() > 0)
            });
            let terminal_output = bench.workbench.terminal.as_ref().unwrap().output_bytes();

            let session_root = remote_path("/session");
            follow_snapshot(
                &mut bench,
                attach,
                active_snapshot(1, "/session"),
                &session_root,
            );

            let remote = bench.workbench.remote.as_ref().unwrap();
            assert_eq!(
                remote.workspace.integration(),
                RemoteIntegrationState::Connected
            );
            assert_eq!(
                remote.workspace.projection().source,
                crate::remote_workspace::RootSource::Session
            );
            assert!(remote.workspace.projection().sessions.is_some());
            assert_eq!(remote.workspace.root(), &session_root);
            assert_terminal_continues(&bench, terminal_output);

            // A later unsolicited snapshot reuses the original attach id even
            // after the first RootSelect advanced the client discard window.
            let switched_root = remote_path("/session-two");
            follow_snapshot(
                &mut bench,
                attach,
                active_snapshot(2, "/session-two"),
                &switched_root,
            );
            let remote = bench.workbench.remote.as_ref().unwrap();
            assert_eq!(remote.workspace.root(), &switched_root);
            assert_eq!(
                remote
                    .workspace
                    .projection()
                    .sessions
                    .as_ref()
                    .unwrap()
                    .revision,
                2
            );
            assert_terminal_continues(&bench, terminal_output);

            let final_root = remote_path("/session-three");
            follow_snapshot(
                &mut bench,
                attach,
                active_snapshot(3, "/session-three"),
                &final_root,
            );
            let remote = bench.workbench.remote.as_ref().unwrap();
            assert_eq!(remote.workspace.root(), &final_root);
            assert_eq!(
                remote
                    .workspace
                    .projection()
                    .sessions
                    .as_ref()
                    .unwrap()
                    .revision,
                3
            );
            assert_terminal_continues(&bench, terminal_output);
        }

        #[test]
        fn shell_cwd_report_moves_the_remote_root_after_cd() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::shell_cwd_report_moves_the_remote_root_after_cd") {
                return;
            }
            let mut bench = remote_bench();
            let attach = bench.attach();
            bench.send(WireEnvelope::new(
                bench.identity.clone(),
                attach,
                Operation::Attached,
            ));
            bench.send(WireEnvelope::new(
                bench.identity.clone(),
                attach,
                Operation::TerminalOutput {
                    data: Chunk::new(b"$ ".to_vec()).unwrap(),
                    done: true,
                },
            ));
            let root = bench.root.clone();
            pump_until(&mut bench, |bench, frame| {
                if let Some(frame) = frame {
                    match &frame.operation {
                        Operation::RootValidate { path } => {
                            bench.reply(&frame, root_result(&frame, path))
                        }
                        Operation::List { path } => bench.reply(&frame, listed(path)),
                        Operation::SessionState => bench.reply(
                            &frame,
                            Operation::Error {
                                code: ErrorCode::Unavailable,
                            },
                        ),
                        _ => {}
                    }
                }
                bench
                    .workbench
                    .remote
                    .as_ref()
                    .unwrap()
                    .workspace
                    .projection()
                    .directories
                    .contains_key(&root)
            });

            // The companion reports the shell's cwd after `cd`, as raw POSIX
            // bytes: spaces and non-ASCII must survive untouched.
            let target = remote_path("/home/vscode/dir com espaço/ação 日本");
            bench.send(WireEnvelope::new(
                bench.identity.clone(),
                attach,
                Operation::ShellCwd {
                    path: target.clone(),
                },
            ));
            let mut validated = false;
            pump_until(&mut bench, |bench, frame| {
                if let Some(frame) = frame {
                    match &frame.operation {
                        Operation::RootValidate { path } | Operation::RootSelect { path } => {
                            assert_eq!(path, &target);
                            validated = true;
                            let mut result = root_result(&frame, path);
                            if let Operation::RootResult { generation, .. } = &mut result {
                                if matches!(frame.operation, Operation::RootSelect { .. }) {
                                    *generation += 1;
                                }
                            }
                            bench.reply(&frame, result);
                        }
                        Operation::List { path } => bench.reply(&frame, listed(path)),
                        _ => {}
                    }
                }
                let remote = bench.workbench.remote.as_ref().unwrap();
                validated
                    && remote.workspace.root() == &target
                    && remote.workspace.projection().source
                        == crate::remote_workspace::RootSource::Shell
                    && remote
                        .workspace
                        .projection()
                        .directories
                        .contains_key(&target)
            });
            // A shell tab is named after the remote cwd; the tooltip path is
            // the full cwd.
            assert_eq!(
                crate::ui::workspace_tab_label(&bench.workbench),
                "ação 日本"
            );
            assert_eq!(
                bench.workbench.remote_cwd_label().as_deref(),
                Some("/home/vscode/dir com espaço/ação 日本")
            );
        }

        #[test]
        fn shell_cwd_riding_the_attach_reply_neither_replaces_it_nor_is_lost() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::shell_cwd_riding_the_attach_reply_neither_replaces_it_nor_is_lost") {
                return;
            }
            let mut bench = remote_bench();
            let attach = bench.attach();
            let target = remote_path("/home/vscode/depois do cd");
            // The companion re-sends the cwd right after a reattach, under the
            // attach request id, possibly in the same read as `Attached`.
            for operation in [
                Operation::Attached,
                Operation::ShellCwd {
                    path: target.clone(),
                },
                Operation::TerminalOutput {
                    data: Chunk::new(b"$ ".to_vec()).unwrap(),
                    done: true,
                },
            ] {
                bench.send(WireEnvelope::new(bench.identity.clone(), attach, operation));
            }
            let mut validated = false;
            pump_until(&mut bench, |bench, frame| {
                if let Some(frame) = frame {
                    match &frame.operation {
                        Operation::RootValidate { path } | Operation::RootSelect { path } => {
                            validated |= path == &target;
                            let mut result = root_result(&frame, path);
                            if let Operation::RootResult { generation, .. } = &mut result {
                                if matches!(frame.operation, Operation::RootSelect { .. }) {
                                    *generation += 1;
                                }
                            }
                            bench.reply(&frame, result);
                        }
                        Operation::List { path } => bench.reply(&frame, listed(path)),
                        Operation::SessionState => bench.reply(
                            &frame,
                            Operation::Error {
                                code: ErrorCode::Unavailable,
                            },
                        ),
                        _ => {}
                    }
                }
                let remote = bench.workbench.remote.as_ref().unwrap();
                validated && remote.workspace.root() == &target
            });
            let remote = bench.workbench.remote.as_ref().unwrap();
            assert!(matches!(remote.phase, RemotePhase::Ready));
        }

        #[test]
        fn deferred_shell_cwd_from_another_epoch_or_a_failed_session_is_not_applied() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::deferred_shell_cwd_from_another_epoch_or_a_failed_session_is_not_applied") {
                return;
            }
            let mut bench = remote_bench();
            let attach = bench.attach();
            let stale = remote_path("/home/vscode/velho");
            // A report held from epoch 99 must fail the identity re-check.
            let mut other = bench.identity.clone();
            other.epoch = 99;
            bench.workbench.remote.as_mut().unwrap().deferred_shell_cwd =
                Some((other, stale.clone()));
            for operation in [
                Operation::Attached,
                Operation::TerminalOutput {
                    data: Chunk::new(b"$ ".to_vec()).unwrap(),
                    done: true,
                },
            ] {
                bench.send(WireEnvelope::new(bench.identity.clone(), attach, operation));
            }
            let mut saw_stale = false;
            let mut attached = false;
            pump_until(&mut bench, |bench, frame| {
                if let Some(frame) = frame {
                    match &frame.operation {
                        Operation::RootValidate { path } | Operation::RootSelect { path } => {
                            saw_stale |= path == &stale;
                            bench.reply(&frame, root_result(&frame, path));
                        }
                        Operation::List { path } => bench.reply(&frame, listed(path)),
                        _ => {}
                    }
                }
                let remote = bench.workbench.remote.as_ref().unwrap();
                attached |= remote.attached_once && remote.attach_request.is_none();
                attached && remote.deferred_shell_cwd.is_none() && !remote.holding_input
            });
            assert!(!saw_stale, "a report from another epoch was applied");

            // A deferral that survives a failed transport must not be applied
            // after the next attach.
            let remote = bench.workbench.remote.as_mut().unwrap();
            remote.deferred_shell_cwd = Some((bench.identity.clone(), stale));
            bench.workbench.fail_remote_transport();
            assert!(bench
                .workbench
                .remote
                .as_ref()
                .unwrap()
                .deferred_shell_cwd
                .is_none());
        }

        #[test]
        fn attach_id_colliding_with_pending_root_validate_is_applied_as_event() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::attach_id_colliding_with_pending_root_validate_is_applied_as_event") {
                return;
            }
            let mut bench = remote_bench();
            let attach = bench.attach();
            bench.send(WireEnvelope::new(
                bench.identity.clone(),
                attach,
                Operation::Attached,
            ));

            let mut root_validate_pending = false;
            pump_until(&mut bench, |bench, frame| {
                if let Some(frame) = frame {
                    root_validate_pending |=
                        matches!(frame.operation, Operation::RootValidate { .. });
                }
                root_validate_pending
                    && bench
                        .workbench
                        .remote
                        .as_ref()
                        .unwrap()
                        .workspace
                        .pending_count()
                        == 1
            });
            assert_eq!(attach, 1, "attach request id");
            assert_eq!(
                bench
                    .workbench
                    .remote
                    .as_ref()
                    .unwrap()
                    .workspace
                    .pending_count(),
                1,
                "RootValidate must still be pending when the event arrives"
            );

            let session_root = remote_path("/session");
            follow_snapshot(
                &mut bench,
                attach,
                active_snapshot(1, "/session"),
                &session_root,
            );

            let remote = bench.workbench.remote.as_ref().unwrap();
            assert_eq!(
                remote.workspace.integration(),
                RemoteIntegrationState::Connected
            );
            assert!(remote.workspace.projection().sessions.is_some());
        }

        #[test]
        fn unsolicited_snapshot_does_not_consume_numeric_equal_pending_request() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::unsolicited_snapshot_does_not_consume_numeric_equal_pending_request") {
                return;
            }
            let mut bench = remote_bench();
            let client = bench
                .workbench
                .remote
                .as_ref()
                .unwrap()
                .client
                .clone()
                .unwrap();
            // Synthetic id alignment: production's first request is Open/Attach.
            // Consume client id 1 here so the attach id can collide with the
            // pending List workspace id in this adversarial test.
            let _ = client.request(Operation::Capabilities, None).unwrap();
            let attach = bench.attach();
            assert_eq!(attach, 2, "attach request id");
            bench.send(WireEnvelope::new(
                bench.identity.clone(),
                attach,
                Operation::Attached,
            ));

            let mut list_request = None;
            pump_until(&mut bench, |bench, frame| {
                if let Some(frame) = frame {
                    match &frame.operation {
                        Operation::RootValidate { path } => {
                            bench.reply(&frame, root_result(&frame, path))
                        }
                        Operation::List { .. } if list_request.is_none() => {
                            list_request = Some(frame.clone());
                        }
                        _ => {}
                    }
                }
                list_request.is_some()
            });
            let list_request = list_request.unwrap();
            let pending_before = bench
                .workbench
                .remote
                .as_ref()
                .unwrap()
                .workspace
                .pending_count();
            assert!(pending_before > 0);

            // The attach id is 2 and the pending List workspace id is also 2.
            bench.send(WireEnvelope::new(
                bench.identity.clone(),
                attach,
                Operation::SessionSnapshot {
                    snapshot: empty_snapshot(1),
                },
            ));
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline {
                bench.pump();
                if bench
                    .workbench
                    .remote
                    .as_ref()
                    .unwrap()
                    .workspace
                    .integration()
                    == RemoteIntegrationState::Connected
                {
                    break;
                }
                thread::sleep(Duration::from_millis(5));
            }
            let remote = bench.workbench.remote.as_ref().unwrap();
            assert_eq!(
                remote.workspace.integration(),
                RemoteIntegrationState::Connected,
                "unsolicited snapshot must be applied as an event"
            );
            assert_eq!(
                remote.workspace.pending_count(),
                pending_before,
                "an event must not consume a numeric-equal pending request"
            );

            bench.reply(&list_request, listed(&bench.root));
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline {
                bench.pump();
                if bench
                    .workbench
                    .remote
                    .as_ref()
                    .unwrap()
                    .workspace
                    .projection()
                    .directories
                    .contains_key(&bench.root)
                {
                    break;
                }
                thread::sleep(Duration::from_millis(5));
            }
            assert!(
                bench
                    .workbench
                    .remote
                    .as_ref()
                    .unwrap()
                    .workspace
                    .projection()
                    .directories
                    .contains_key(&bench.root),
                "the correlated List reply must still apply"
            );
        }

        #[test]
        fn remote_integration_exit_clears_the_shared_session_map() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::remote_integration_exit_clears_the_shared_session_map") {
                return;
            }
            let mut bench = remote_bench();
            let attach = bench.attach();
            bench.send(WireEnvelope::new(
                bench.identity.clone(),
                attach,
                Operation::Attached,
            ));
            bench.send(WireEnvelope::new(
                bench.identity.clone(),
                attach,
                Operation::TerminalOutput {
                    data: Chunk::new(b"terminal-live".to_vec()).unwrap(),
                    done: true,
                },
            ));
            wait_for_attach(&mut bench);
            let session_root = remote_path("/session");
            follow_snapshot(
                &mut bench,
                attach,
                active_snapshot(1, "/session"),
                &session_root,
            );
            assert!(
                !bench.workbench.session_map().rows().is_empty(),
                "the current-attach snapshot populates the shared session map"
            );
            assert_eq!(
                bench.workbench.remote_integration(),
                Some(RemoteIntegrationState::Connected)
            );
            let terminal_output = bench.workbench.terminal.as_ref().unwrap().output_bytes();

            // The remote OpenCode exits: the next session-state poll reports it
            // unavailable while the SSH transport stays healthy.
            bench
                .workbench
                .remote_workspace_mut()
                .unwrap()
                .refresh_sessions()
                .unwrap();
            let mut session_poll_sent = false;
            pump_until(&mut bench, |bench, frame| {
                if let Some(frame) = frame {
                    if matches!(frame.operation, Operation::SessionState) {
                        session_poll_sent = true;
                        bench.reply(
                            &frame,
                            Operation::Error {
                                code: ErrorCode::Unavailable,
                            },
                        );
                    }
                }
                session_poll_sent
                    && bench.workbench.remote_integration()
                        == Some(RemoteIntegrationState::Unavailable)
            });
            assert!(
                bench.workbench.session_map().rows().is_empty(),
                "stale remote session rows must not outlive the remote integration"
            );
            assert!(
                matches!(
                    bench.workbench.remote.as_ref().unwrap().phase,
                    RemotePhase::Ready
                ),
                "an integration-only failure must not fail the attached session"
            );
            assert_eq!(
                bench.workbench.terminal.as_ref().unwrap().output_bytes(),
                terminal_output,
                "the attached terminal must keep its output state"
            );
        }

        #[test]
        fn remote_transport_loss_clears_the_shared_session_map() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::remote_transport_loss_clears_the_shared_session_map") {
                return;
            }
            let mut bench = remote_bench();
            let attach = bench.attach();
            bench.send(WireEnvelope::new(
                bench.identity.clone(),
                attach,
                Operation::Attached,
            ));
            bench.send(WireEnvelope::new(
                bench.identity.clone(),
                attach,
                Operation::TerminalOutput {
                    data: Chunk::new(b"terminal-live".to_vec()).unwrap(),
                    done: true,
                },
            ));
            wait_for_attach(&mut bench);
            let session_root = remote_path("/session");
            follow_snapshot(
                &mut bench,
                attach,
                active_snapshot(1, "/session"),
                &session_root,
            );
            assert!(
                !bench.workbench.session_map().rows().is_empty(),
                "the current-attach snapshot populates the shared session map"
            );
            let terminal_output = bench.workbench.terminal.as_ref().unwrap().output_bytes();

            // The SSH transport drops: the client reports disconnected and the
            // tab gates its remote session state without touching the terminal.
            bench
                .workbench
                .remote
                .as_ref()
                .unwrap()
                .client
                .as_ref()
                .unwrap()
                .disconnect();
            bench.pump();
            assert_eq!(
                bench.workbench.remote_connection(),
                Some(crate::remote_workspace::ConnectionState::Disconnected),
            );
            assert!(
                bench.workbench.session_map().rows().is_empty(),
                "stale remote session rows must not outlive the SSH transport"
            );
            assert!(
                matches!(
                    bench.workbench.remote.as_ref().unwrap().phase,
                    RemotePhase::Failed
                ),
                "the tab must report the transport failure"
            );
            assert_eq!(
                bench.workbench.terminal.as_ref().unwrap().output_bytes(),
                terminal_output,
                "the attached terminal keeps its output state"
            );
        }

        #[test]
        fn remote_diagnostics_report_the_owning_tab_not_the_host() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::remote_diagnostics_report_the_owning_tab_not_the_host") {
                return;
            }
            let mut bench = remote_bench();

            let attach = bench.attach();
            bench.send(WireEnvelope::new(
                bench.identity.clone(),
                attach,
                Operation::Attached,
            ));
            bench.send(WireEnvelope::new(
                bench.identity.clone(),
                attach,
                Operation::TerminalOutput {
                    data: Chunk::new(b"terminal-live".to_vec()).unwrap(),
                    done: true,
                },
            ));
            wait_for_attach(&mut bench);
            let session_root = remote_path("/session");
            follow_snapshot(
                &mut bench,
                attach,
                active_snapshot(1, "/session"),
                &session_root,
            );
            let snapshot = bench.workbench.diagnostics_snapshot();
            assert_eq!(snapshot.status_label, "connected");
            assert_eq!(snapshot.reason_code, "connected");
            assert_eq!(snapshot.reason, "OpenCode session follow is ready.");
            let text = snapshot.to_text();
            assert!(text.contains("status: connected"), "{text}");
            assert!(text.contains("ssh integration: connected"), "{text}");
            assert!(text.contains("ssh transport: connected"), "{text}");

            // Transport loss reports the SSH transport, not an integration
            // failure and not the host-local inactive state.
            bench
                .workbench
                .remote
                .as_ref()
                .unwrap()
                .client
                .as_ref()
                .unwrap()
                .disconnect();
            bench.pump();
            let snapshot = bench.workbench.diagnostics_snapshot();
            assert_eq!(snapshot.status_label, "degraded");
            assert!(
                snapshot.reason.contains("SSH disconnected"),
                "the transport reason must stay honest: {}",
                snapshot.reason
            );
            assert!(
                snapshot.to_text().contains("ssh transport: disconnected"),
                "{}",
                snapshot.to_text()
            );
        }

        fn grok_session(
            id: &str,
            cwd: Option<&str>,
            opened_at: u64,
            activity: GrokActivity,
        ) -> GrokSessionInfo {
            GrokSessionInfo {
                session_id: id.to_owned(),
                cwd: cwd.map(|value| RemotePath::new(value.as_bytes().to_vec()).unwrap()),
                opened_at,
                activity,
            }
        }

        fn grok_snapshot(
            revision: u64,
            running: bool,
            sessions: Vec<GrokSessionInfo>,
        ) -> GrokSessionSnapshot {
            GrokSessionSnapshot {
                revision,
                running,
                hooks_ready: false,
                sessions,
            }
        }

        fn grok_snapshot_envelope(
            identity: &Identity,
            request_id: u64,
            snapshot: GrokSessionSnapshot,
        ) -> WireEnvelope {
            WireEnvelope::new(
                identity.clone(),
                request_id,
                Operation::GrokSnapshot { snapshot },
            )
        }

        fn grok_event_envelope(
            identity: &Identity,
            request_id: u64,
            kind: GrokEventKind,
            session: &str,
            cwd: Option<&str>,
            activity: GrokActivity,
        ) -> WireEnvelope {
            WireEnvelope::new(
                identity.clone(),
                request_id,
                Operation::GrokEvent {
                    event: GrokSessionEvent {
                        kind,
                        session_id: session.to_owned(),
                        cwd: cwd.map(|value| RemotePath::new(value.as_bytes().to_vec()).unwrap()),
                        activity,
                    },
                },
            )
        }

        /// Drive a Grok-established root change to completion: reply RootSelect
        /// with an advanced generation and then serve the new root's List.
        fn settle_grok_root(bench: &mut RemoteBench, target: &RemotePath) {
            let mut selected = false;
            pump_until(bench, |bench, frame| {
                if let Some(frame) = frame {
                    match &frame.operation {
                        Operation::RootSelect { path } => {
                            assert_eq!(path, target, "Grok follow must select the session cwd");
                            selected = true;
                            let mut result = root_result(&frame, path);
                            if let Operation::RootResult { generation, .. } = &mut result {
                                *generation += 1;
                            }
                            bench.reply(&frame, result);
                        }
                        Operation::List { path } if path == target => {
                            bench.reply(&frame, listed(path))
                        }
                        _ => {}
                    }
                }
                let remote = bench.workbench.remote.as_ref().unwrap();
                selected && remote.workspace.root() == target
            });
        }

        fn current_identity(bench: &RemoteBench) -> Identity {
            bench
                .workbench
                .remote
                .as_ref()
                .unwrap()
                .client
                .as_ref()
                .unwrap()
                .identity()
        }

        fn remote_claude_bench() -> (RemoteBench, u64) {
            let mut bench = remote_bench();
            let attach = bench.attach();
            bench.send(WireEnvelope::new(
                bench.identity.clone(),
                attach,
                Operation::Attached,
            ));
            bench.send(WireEnvelope::new(
                bench.identity.clone(),
                attach,
                Operation::TerminalOutput {
                    data: Chunk::new(b"terminal-live".to_vec()).unwrap(),
                    done: true,
                },
            ));
            wait_for_attach(&mut bench);
            for _ in 0..400 {
                bench.pump();
                if !bench.workbench.remote.as_ref().unwrap().holding_input {
                    break;
                }
                thread::sleep(Duration::from_millis(5));
            }
            assert!(
                !bench.workbench.remote.as_ref().unwrap().holding_input,
                "the attach snapshot completes before live output"
            );
            (bench, attach)
        }

        /// Deliver remote terminal bytes through the companion's output frame
        /// and let the tab apply its Claude Code channels once.
        fn remote_terminal_bytes(bench: &mut RemoteBench, attach: u64, bytes: &[u8]) {
            bench.send(WireEnvelope::new(
                current_identity(bench),
                attach,
                Operation::TerminalOutput {
                    data: Chunk::new(bytes.to_vec()).unwrap(),
                    done: false,
                },
            ));
            let before = bench.workbench.terminal.as_ref().unwrap().output_bytes();
            for _ in 0..400 {
                bench.pump();
                if bench.workbench.terminal.as_ref().unwrap().output_bytes() != before {
                    break;
                }
                thread::sleep(Duration::from_millis(5));
            }
            // One more pump flushes a reply the output queued for the transport.
            bench.pump();
            bench.workbench.poll_integrations(Instant::now());
        }

        #[test]
        fn remote_claude_status_arrives_through_the_remote_terminal_only() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::remote_claude_status_arrives_through_the_remote_terminal_only") {
                return;
            }
            use crate::integrations::claude_code::follow::ClaudeActivity;

            let (mut bench, attach) = remote_claude_bench();
            bench.take_written();
            bench.workbench.poll_integrations(Instant::now());
            assert!(
                !bench
                    .workbench
                    .claude_tab()
                    .is_some_and(|tab| tab.present()),
                "a remote tab without emissions has no Claude Code"
            );
            let root = bench
                .workbench
                .remote
                .as_ref()
                .unwrap()
                .workspace
                .root()
                .clone();

            // The probe is answered through the same remote terminal.
            remote_terminal_bytes(&mut bench, attach, b"\x1b]7501;?\x07");
            let mut answered = false;
            for _ in 0..400 {
                answered = bench.take_written().into_iter().any(|frame| {
                    matches!(
                        frame.operation,
                        Operation::TerminalInput { data } if data.as_bytes() == b"\x1b]7501;?\x07"
                    )
                });
                if answered {
                    break;
                }
                bench.pump();
                thread::sleep(Duration::from_millis(5));
            }
            assert!(
                answered,
                "the capability probe is answered over the transport"
            );
            let tab = bench.workbench.claude_tab().unwrap();
            assert!(!tab.protocol_status_seen());
            assert!(!tab.present(), "a probe alone is not presence");

            for (state, expected) in [
                ("working", ClaudeActivity::Busy),
                ("blocked", ClaudeActivity::Attention),
                ("done", ClaudeActivity::Idle),
            ] {
                let bytes = format!("\x1b]7501;state={state}:app=claude-code\x07");
                remote_terminal_bytes(&mut bench, attach, bytes.as_bytes());
                let tab = bench.workbench.claude_tab().unwrap();
                assert!(tab.present() && tab.protocol_status_seen());
                assert_eq!(tab.dots(), vec![expected], "{state}");
            }
            remote_terminal_bytes(&mut bench, attach, b"\x1b]0;Refactor parser\x07");
            let title = bench
                .workbench
                .claude_tab()
                .unwrap()
                .tooltip_title(bench.workbench.terminal().and_then(TerminalPane::title));
            assert_eq!(title, "Refactor parser");
            assert_eq!(
                bench.workbench.remote.as_ref().unwrap().workspace.root(),
                &root,
                "remote Claude Code never moves the explorer"
            );
            assert!(bench.workbench.session_map().rows().is_empty());
            assert!(bench.workbench.remote_grok_activities().is_empty());
        }

        #[test]
        fn remote_claude_presence_ends_on_clear_and_on_remote_exit() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::remote_claude_presence_ends_on_clear_and_on_remote_exit") {
                return;
            }
            let (mut bench, attach) = remote_claude_bench();
            let working = b"\x1b]7501;state=working:app=claude-code\x07";
            remote_terminal_bytes(&mut bench, attach, working);
            assert!(bench.workbench.claude_tab().unwrap().present());
            remote_terminal_bytes(
                &mut bench,
                attach,
                b"\x1b]7501;state=clear:app=claude-code\x07",
            );
            assert!(!bench.workbench.claude_tab().unwrap().present());

            // A remote child that exited ends protocol-only presence.
            remote_terminal_bytes(&mut bench, attach, working);
            assert!(bench.workbench.claude_tab().unwrap().present());
            bench.send(WireEnvelope::new(
                bench.identity.clone(),
                attach,
                Operation::TerminalExit { code: 0 },
            ));
            for _ in 0..400 {
                bench.pump();
                if !bench.workbench.terminal.as_ref().unwrap().is_running() {
                    break;
                }
                thread::sleep(Duration::from_millis(5));
            }
            bench.workbench.poll_integrations(Instant::now());
            assert!(!bench.workbench.claude_tab().unwrap().present());
        }

        #[test]
        fn a_remote_tab_presents_claude_code_before_grok_build() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::a_remote_tab_presents_claude_code_before_grok_build") {
                return;
            }
            // The remote order equals the local order: present Claude Code
            // presents before open Grok Build sessions.
            let (mut bench, attach) = remote_claude_bench();
            let brand = |bench: &RemoteBench| {
                crate::ui::tab_brand(&bench.workbench).map(|(entry, _)| entry.descriptor().key)
            };
            assert_eq!(brand(&bench), None);
            remote_terminal_bytes(
                &mut bench,
                attach,
                b"\x1b]7501;state=working:app=claude-code\x07",
            );
            assert!(bench.workbench.claude_tab().unwrap().present());
            assert_eq!(
                brand(&bench),
                Some("claude-code"),
                "Claude Code brands a remote tab on its own"
            );

            let identity = bench.identity.clone();
            let push = |bench: &mut RemoteBench, snapshot: GrokSessionSnapshot| {
                bench
                    .workbench
                    .remote_workspace_mut()
                    .unwrap()
                    .accept_grok_push(grok_snapshot_envelope(&identity, attach, snapshot))
                    .unwrap();
            };
            push(
                &mut bench,
                grok_snapshot(
                    1,
                    true,
                    vec![grok_session("a", Some("/grok-a"), 1, GrokActivity::Idle)],
                ),
            );
            assert!(bench.workbench.claude_tab().unwrap().present());
            assert_eq!(
                brand(&bench),
                Some("claude-code"),
                "present Claude Code presents before an open Grok Build session"
            );

            // Grok Build presents again once Claude Code is gone.
            remote_terminal_bytes(
                &mut bench,
                attach,
                b"\x1b]7501;state=clear:app=claude-code\x07",
            );
            assert_eq!(brand(&bench), Some("grok"));
        }

        #[test]
        fn remote_claude_status_is_cleared_on_disconnect() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::remote_claude_status_is_cleared_on_disconnect") {
                return;
            }
            let (mut bench, attach) = remote_claude_bench();
            remote_terminal_bytes(
                &mut bench,
                attach,
                b"\x1b]7501;state=working:app=claude-code\x07",
            );
            assert!(bench.workbench.claude_tab().unwrap().present());
            bench
                .workbench
                .remote
                .as_ref()
                .unwrap()
                .client
                .as_ref()
                .unwrap()
                .disconnect();
            bench.pump();
            bench.workbench.poll_integrations(Instant::now());
            assert!(
                !bench
                    .workbench
                    .claude_tab()
                    .is_some_and(|tab| tab.present() || !tab.dots().is_empty()),
                "a disconnected tab shows no stale Claude Code status"
            );
            assert!(
                !bench
                    .workbench
                    .claude_tab()
                    .is_some_and(|tab| tab.protocol_status_seen()),
                "a reconnected tab waits for a fresh emission"
            );
        }

        #[test]
        fn remote_claude_diagnostics_follow_the_tab_detection_and_presence() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::remote_claude_diagnostics_follow_the_tab_detection_and_presence") {
                return;
            }
            use crate::diagnostics::DiagnosticsPill::{Degraded, Inactive};

            let (mut bench, attach) = remote_claude_bench();
            let row = |bench: &RemoteBench| {
                let snapshot = bench.workbench.diagnostics_snapshot();
                let row = snapshot.row("claude status").unwrap();
                (row.pill, row.sentence.clone())
            };
            assert_eq!(row(&bench).1, "Checking for Claude Code.");
            bench.workbench.set_remote_claude_detection(Some(false));
            assert_eq!(
                row(&bench),
                (Inactive, "Claude Code is not on PATH.".to_owned())
            );
            bench.workbench.set_remote_claude_detection(Some(true));
            assert_eq!(
                row(&bench),
                (Inactive, "Claude Code is not running.".to_owned())
            );
            remote_terminal_bytes(
                &mut bench,
                attach,
                b"\x1b]7501;state=working:app=claude-code\x07",
            );
            assert_eq!(
                row(&bench),
                (Inactive, "Claude Code is starting.".to_owned()),
                "an emission without a live owned session is still starting"
            );
            // Past the grace period with no live owned session, the local
            // hooks sentence applies; the over-SSH sentence is retired.
            bench.workbench.claude_state_mut().set_present_since(Some(
                Instant::now() - crate::integrations::claude_code::diagnostics::CLAUDE_GRACE * 2,
            ));
            assert_eq!(
                row(&bench),
                (
                    Degraded,
                    "Claude Code session-status hooks are unavailable.".to_owned()
                )
            );
            let report = bench.workbench.sanitized_diagnostics_text();
            assert!(
                report.contains("claude: Claude Code session-status hooks are unavailable."),
                "{report}"
            );
            assert!(!report.contains("over SSH"), "{report}");
            assert!(
                !report.contains("Claude Code session follow is ready."),
                "{report}"
            );
        }

        /// The Claude Code row of the bench's remote tab, after the tab applied
        /// the owned-session state the server relayed.
        fn remote_claude_row(
            bench: &mut RemoteBench,
        ) -> (crate::diagnostics::DiagnosticsPill, String) {
            settle_claude(bench, |bench| {
                bench.workbench.claude_tab().is_some()
                    && bench
                        .workbench
                        .remote_workspace()
                        .is_some_and(|workspace| workspace.projection().claude.is_some())
            });
            quiet_triggers(bench);
            let snapshot = bench.workbench.diagnostics_snapshot();
            let row = snapshot.row("claude status").unwrap();
            (row.pill, row.sentence.clone())
        }

        const WAITING_FOR_STATUS: &str =
            "Waiting for Claude Code status; it appears after the next interaction.";

        #[test]
        fn remote_claude_reattached_to_a_live_session_waits_for_its_status() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::remote_claude_reattached_to_a_live_session_waits_for_its_status") {
                return;
            }
            use crate::diagnostics::DiagnosticsPill::Inactive;
            use made_remote::protocol::ClaudeActivity as Remote;

            let (mut bench, attach, state) = claude_parity_bench(APP_VERSION);
            bench.workbench.set_remote_claude_detection(Some(true));
            // The attach-time snapshot already holds a live owned session.
            bench.reply(
                &state.unwrap(),
                Operation::ClaudeSnapshot {
                    snapshot: claude_state(
                        1,
                        vec![claude_session("a", 40, Some("/claude-a"), 1, Remote::Idle)],
                    ),
                },
            );
            assert_eq!(
                remote_claude_row(&mut bench),
                (Inactive, WAITING_FOR_STATUS.to_owned())
            );
            // The wait outlasts the starting grace: no emission is not a fault.
            bench.workbench.claude_state_mut().set_present_since(Some(
                Instant::now() - crate::integrations::claude_code::diagnostics::CLAUDE_GRACE * 2,
            ));
            assert_eq!(remote_claude_row(&mut bench).1, WAITING_FOR_STATUS);
            // The next state change emits a status: the row is ready.
            remote_terminal_bytes(
                &mut bench,
                attach,
                b"\x1b]7501;state=working:app=claude-code\x07",
            );
            assert_eq!(
                remote_claude_row(&mut bench).1,
                "Claude Code session follow is ready."
            );
        }

        #[test]
        fn remote_claude_wait_ends_one_grace_after_the_first_hook_event() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::remote_claude_wait_ends_one_grace_after_the_first_hook_event") {
                return;
            }
            use crate::diagnostics::DiagnosticsPill::Degraded;
            use crate::integrations::claude_code::diagnostics::CLAUDE_GRACE;
            use made_remote::protocol::ClaudeActivity as Remote;

            let (mut bench, attach, state) = claude_parity_bench(APP_VERSION);
            bench.workbench.set_remote_claude_detection(Some(true));
            bench.reply(
                &state.unwrap(),
                Operation::ClaudeSnapshot {
                    snapshot: claude_state(
                        1,
                        vec![claude_session("a", 40, Some("/claude-a"), 1, Remote::Idle)],
                    ),
                },
            );
            assert_eq!(remote_claude_row(&mut bench).1, WAITING_FOR_STATUS);
            bench
                .workbench
                .claude_state_mut()
                .set_present_since(Some(Instant::now() - CLAUDE_GRACE * 2));
            // An interaction: a hook-derived event, but no emission yet.
            claude_push(
                &bench,
                attach,
                Operation::ClaudeEvent {
                    snapshot: claude_state(
                        2,
                        vec![claude_session("a", 40, Some("/claude-a"), 2, Remote::Busy)],
                    ),
                },
            );
            settle_claude(&mut bench, |bench| {
                bench
                    .workbench
                    .claude_state()
                    .remote_hook_event_at()
                    .is_some()
            });
            assert_eq!(
                remote_claude_row(&mut bench).1,
                WAITING_FOR_STATUS,
                "the grace runs from the event, not from the attach"
            );
            bench
                .workbench
                .claude_state_mut()
                .set_remote_hook_event_at(Some(Instant::now() - CLAUDE_GRACE * 2));
            assert_eq!(
                remote_claude_row(&mut bench),
                (
                    Degraded,
                    "Claude Code status protocol is unavailable.".to_owned()
                )
            );
            // A late emission still makes the row ready.
            remote_terminal_bytes(
                &mut bench,
                attach,
                b"\x1b]7501;state=working:app=claude-code\x07",
            );
            assert_eq!(
                remote_claude_row(&mut bench).1,
                "Claude Code session follow is ready."
            );
        }

        /// A bench whose attach-time snapshot holds one live idle session.
        fn live_at_attach_bench() -> (RemoteBench, u64) {
            use made_remote::protocol::ClaudeActivity as Remote;

            let (mut bench, attach, state) = claude_parity_bench(APP_VERSION);
            bench.workbench.set_remote_claude_detection(Some(true));
            bench.reply(
                &state.unwrap(),
                Operation::ClaudeSnapshot {
                    snapshot: claude_state(
                        1,
                        vec![claude_session("a", 40, Some("/claude-a"), 1, Remote::Idle)],
                    ),
                },
            );
            assert_eq!(remote_claude_row(&mut bench).1, WAITING_FOR_STATUS);
            assert!(bench.workbench.claude_state_mut().remote_live_at_attach());
            (bench, attach)
        }

        fn hook_event_at(bench: &mut RemoteBench) -> Option<Instant> {
            bench.workbench.claude_state_mut().remote_hook_event_at()
        }

        #[test]
        fn remote_claude_hook_event_time_ignores_pushes_that_change_no_status() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::remote_claude_hook_event_time_ignores_pushes_that_change_no_status") {
                return;
            }
            use made_remote::protocol::ClaudeActivity as Remote;

            let (mut bench, attach) = live_at_attach_bench();
            // A directory and recency change alone is not an interaction.
            claude_push(
                &bench,
                attach,
                Operation::ClaudeEvent {
                    snapshot: claude_state(
                        2,
                        vec![claude_session("a", 40, Some("/claude-b"), 2, Remote::Idle)],
                    ),
                },
            );
            quiet_triggers(&mut bench);
            assert_eq!(hook_event_at(&mut bench), None);
            // A stale revision is rejected whole.
            claude_push(
                &bench,
                attach,
                Operation::ClaudeEvent {
                    snapshot: claude_state(
                        1,
                        vec![claude_session("a", 40, Some("/claude-b"), 3, Remote::Busy)],
                    ),
                },
            );
            quiet_triggers(&mut bench);
            assert_eq!(hook_event_at(&mut bench), None);
            assert_eq!(remote_claude_row(&mut bench).1, WAITING_FOR_STATUS);
            // A real status change starts the grace.
            claude_push(
                &bench,
                attach,
                Operation::ClaudeEvent {
                    snapshot: claude_state(
                        3,
                        vec![claude_session("a", 40, Some("/claude-b"), 3, Remote::Busy)],
                    ),
                },
            );
            settle_claude(&mut bench, |bench| {
                bench
                    .workbench
                    .claude_state()
                    .remote_hook_event_at()
                    .is_some()
            });
        }

        #[test]
        fn remote_claude_nested_session_changes_do_not_start_the_grace() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::remote_claude_nested_session_changes_do_not_start_the_grace") {
                return;
            }
            use made_remote::protocol::ClaudeActivity as Remote;

            let (mut bench, attach) = live_at_attach_bench();
            let parent =
                |recency, activity| claude_session("a", 40, Some("/claude-a"), recency, activity);
            let child = |activity| {
                let mut child = claude_session("n", 41, Some("/claude-a"), 2, activity);
                child.nested = true;
                child
            };
            // A nested session starts, then flips activity.
            for (revision, activity) in [(2, Remote::Idle), (3, Remote::Busy)] {
                claude_push(
                    &bench,
                    attach,
                    Operation::ClaudeEvent {
                        snapshot: claude_state(
                            revision,
                            vec![parent(1, Remote::Idle), child(activity)],
                        ),
                    },
                );
                quiet_triggers(&mut bench);
                assert_eq!(hook_event_at(&mut bench), None);
            }
            // The parent's own activity change does.
            claude_push(
                &bench,
                attach,
                Operation::ClaudeEvent {
                    snapshot: claude_state(4, vec![parent(1, Remote::Busy), child(Remote::Busy)]),
                },
            );
            settle_claude(&mut bench, |bench| {
                bench
                    .workbench
                    .claude_state()
                    .remote_hook_event_at()
                    .is_some()
            });
        }

        #[test]
        fn remote_claude_event_without_sessions_sets_no_event_time() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::remote_claude_event_without_sessions_sets_no_event_time") {
                return;
            }
            // The session ends: an empty event is not an interaction.
            let (mut bench, attach) = live_at_attach_bench();
            claude_push(
                &bench,
                attach,
                Operation::ClaudeEvent {
                    snapshot: claude_state(2, vec![]),
                },
            );
            quiet_triggers(&mut bench);
            assert_eq!(hook_event_at(&mut bench), None);
        }

        #[test]
        fn remote_claude_event_after_an_attach_without_sessions_sets_no_event_time() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::remote_claude_event_after_an_attach_without_sessions_sets_no_event_time") {
                return;
            }
            use made_remote::protocol::ClaudeActivity as Remote;

            let (mut bench, attach, state) = claude_parity_bench(APP_VERSION);
            bench.workbench.set_remote_claude_detection(Some(true));
            bench.reply(
                &state.unwrap(),
                Operation::ClaudeSnapshot {
                    snapshot: claude_state(1, vec![]),
                },
            );
            claude_push(
                &bench,
                attach,
                Operation::ClaudeEvent {
                    snapshot: claude_state(
                        2,
                        vec![claude_session("a", 40, Some("/claude-a"), 1, Remote::Busy)],
                    ),
                },
            );
            quiet_triggers(&mut bench);
            assert_eq!(hook_event_at(&mut bench), None);
            assert!(!bench.workbench.claude_state_mut().remote_live_at_attach());
        }

        #[test]
        fn remote_claude_event_before_the_attach_reply_sets_no_event_time() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::remote_claude_event_before_the_attach_reply_sets_no_event_time") {
                return;
            }
            use made_remote::protocol::ClaudeActivity as Remote;

            let (mut bench, attach, state) = claude_parity_bench(APP_VERSION);
            bench.workbench.set_remote_claude_detection(Some(true));
            claude_push(
                &bench,
                attach,
                Operation::ClaudeEvent {
                    snapshot: claude_state(
                        1,
                        vec![claude_session("a", 40, Some("/claude-a"), 1, Remote::Busy)],
                    ),
                },
            );
            quiet_triggers(&mut bench);
            assert_eq!(hook_event_at(&mut bench), None);
            // The pending request may have been re-armed behind the event.
            let pending = bench
                .workbench
                .remote
                .as_ref()
                .unwrap()
                .claude_state_request
                .expect("the attach-time state request is pending");
            drop(state);
            bench.send(WireEnvelope::new(
                current_identity(&bench),
                pending,
                Operation::ClaudeSnapshot {
                    snapshot: claude_state(
                        2,
                        vec![claude_session("a", 40, Some("/claude-a"), 1, Remote::Busy)],
                    ),
                },
            ));
            quiet_triggers(&mut bench);
            assert!(bench.workbench.claude_state_mut().remote_live_at_attach());
            assert_eq!(hook_event_at(&mut bench), None);
        }

        #[test]
        fn remote_claude_wait_is_cleared_by_a_lost_transport() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::remote_claude_wait_is_cleared_by_a_lost_transport") {
                return;
            }
            use made_remote::protocol::ClaudeActivity as Remote;

            let event = |revision, sessions| Operation::ClaudeEvent {
                snapshot: claude_state(revision, sessions),
            };
            let busy = || vec![claude_session("a", 40, Some("/claude-a"), 2, Remote::Busy)];

            // A lost transport.
            let (mut bench, attach) = live_at_attach_bench();
            claude_push(&bench, attach, event(2, busy()));
            settle_claude(&mut bench, |bench| {
                bench
                    .workbench
                    .claude_state()
                    .remote_hook_event_at()
                    .is_some()
            });
            bench
                .workbench
                .remote
                .as_ref()
                .unwrap()
                .client
                .as_ref()
                .unwrap()
                .disconnect();
            bench.pump();
            bench.workbench.poll_integrations(Instant::now());
            bench.pump();
            assert!(!bench.workbench.claude_state_mut().remote_live_at_attach());
            assert_eq!(hook_event_at(&mut bench), None);
        }

        #[test]
        fn remote_claude_wait_is_cleared_by_a_second_attach() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::remote_claude_wait_is_cleared_by_a_second_attach") {
                return;
            }
            let (mut bench, _) = live_at_attach_bench();
            // Any fresh request id stands in for the second attach's.
            let client = bench
                .workbench
                .remote
                .as_ref()
                .unwrap()
                .client
                .clone()
                .unwrap();
            let second = client.request(Operation::Capabilities, None).unwrap();
            bench.workbench.remote.as_mut().unwrap().attach_request = Some(second);
            bench.send(WireEnvelope::new(
                bench.identity.clone(),
                second,
                Operation::Attached,
            ));
            bench.send(WireEnvelope::new(
                bench.identity.clone(),
                second,
                Operation::TerminalOutput {
                    data: Chunk::new(b"terminal-live".to_vec()).unwrap(),
                    done: true,
                },
            ));
            let deadline = Instant::now() + Duration::from_secs(5);
            while bench.workbench.claude_state_mut().remote_live_at_attach() {
                bench.pump();
                bench.workbench.poll_integrations(Instant::now());
                assert!(Instant::now() < deadline, "the second attach did not apply");
                thread::sleep(Duration::from_millis(5));
            }
        }

        #[test]
        fn remote_claude_wait_is_cleared_when_a_new_claude_starts_in_the_tab() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::remote_claude_wait_is_cleared_when_a_new_claude_starts_in_the_tab") {
                return;
            }
            use made_remote::protocol::ClaudeActivity as Remote;

            let event = |revision, sessions| Operation::ClaudeEvent {
                snapshot: claude_state(revision, sessions),
            };
            let busy = || vec![claude_session("a", 40, Some("/claude-a"), 2, Remote::Busy)];
            let (mut bench, attach) = live_at_attach_bench();
            claude_push(&bench, attach, event(2, busy()));
            settle_claude(&mut bench, |bench| {
                bench
                    .workbench
                    .claude_state()
                    .remote_hook_event_at()
                    .is_some()
            });
            claude_push(&bench, attach, event(3, vec![]));
            settle_claude(&mut bench, |bench| {
                !bench.workbench.claude_state().remote_live_at_attach()
            });
            assert_eq!(hook_event_at(&mut bench), None);
            claude_push(&bench, attach, event(4, busy()));
            quiet_triggers(&mut bench);
            assert!(!bench.workbench.claude_state_mut().remote_live_at_attach());
            assert_ne!(remote_claude_row(&mut bench).1, WAITING_FOR_STATUS);
        }

        #[test]
        fn remote_claude_started_after_the_attach_keeps_the_unavailable_state() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::remote_claude_started_after_the_attach_keeps_the_unavailable_state") {
                return;
            }
            use crate::diagnostics::DiagnosticsPill::{Degraded, Inactive};
            use crate::integrations::claude_code::diagnostics::CLAUDE_GRACE;
            use made_remote::protocol::ClaudeActivity as Remote;

            let (mut bench, attach, state) = claude_parity_bench(APP_VERSION);
            bench.workbench.set_remote_claude_detection(Some(true));
            // No session at the attach; one starts afterwards.
            bench.reply(
                &state.unwrap(),
                Operation::ClaudeSnapshot {
                    snapshot: claude_state(1, vec![]),
                },
            );
            claude_push(
                &bench,
                attach,
                Operation::ClaudeEvent {
                    snapshot: claude_state(
                        2,
                        vec![claude_session("a", 40, Some("/claude-a"), 1, Remote::Idle)],
                    ),
                },
            );
            settle_claude(&mut bench, |bench| {
                bench
                    .workbench
                    .claude_tab()
                    .is_some_and(|tab| tab.session_count() == 1)
            });
            assert_eq!(
                remote_claude_row(&mut bench),
                (Inactive, "Claude Code is starting.".to_owned())
            );
            bench
                .workbench
                .claude_state_mut()
                .set_present_since(Some(Instant::now() - CLAUDE_GRACE * 2));
            assert_eq!(
                remote_claude_row(&mut bench),
                (
                    Degraded,
                    "Claude Code status protocol is unavailable.".to_owned()
                )
            );
        }

        fn direct_claude_bench() -> (RemoteBench, u64) {
            let mut bench = remote_bench();
            let authority = bench.identity.authority;
            bench.workbench.terminal_target = TerminalTarget::RemoteClaude { authority };
            bench.workbench.remote.as_mut().unwrap().claude = true;
            let attach = bench.attach();
            bench.send(WireEnvelope::new(
                bench.identity.clone(),
                attach,
                Operation::Attached,
            ));
            bench.send(WireEnvelope::new(
                bench.identity.clone(),
                attach,
                Operation::TerminalOutput {
                    data: Chunk::new(b"claude-live".to_vec()).unwrap(),
                    done: true,
                },
            ));
            wait_for_attach(&mut bench);
            for _ in 0..400 {
                bench.pump();
                if !bench.workbench.remote.as_ref().unwrap().holding_input {
                    break;
                }
                thread::sleep(Duration::from_millis(5));
            }
            bench.workbench.poll_integrations(Instant::now());
            (bench, attach)
        }

        #[test]
        fn remote_claude_launch_sends_the_claude_open_with_no_shell_first() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::remote_claude_launch_sends_the_claude_open_with_no_shell_first") {
                return;
            }
            let mut bench = remote_bench();
            let authority = bench.identity.authority;
            bench.workbench.terminal_target = TerminalTarget::RemoteClaude { authority };
            bench.workbench.remote.as_mut().unwrap().claude = true;
            bench.workbench.remote.as_mut().unwrap().client = None;
            bench.workbench.remote.as_mut().unwrap().attach_request = None;
            let client = made_remote::client::RemoteClient::new(
                bench.stream.clone(),
                bench.identity.clone(),
                bench.root.clone(),
            )
            .unwrap();
            bench.workbench.arm_remote_client(client);
            let mut open_frame = None;
            pump_until(&mut bench, |_bench, frame| {
                if let Some(frame) = frame {
                    if matches!(frame.operation, Operation::Open { .. }) {
                        open_frame = Some(frame.operation.clone());
                    }
                }
                open_frame.is_some()
            });
            match open_frame.expect("the first authenticated frame") {
                Operation::Open {
                    target, directory, ..
                } => {
                    assert_eq!(target, LaunchTarget::Claude);
                    assert_eq!(directory, bench.root);
                }
                other => panic!("expected an Open frame, got {other:?}"),
            }
        }

        #[test]
        fn direct_remote_claude_is_present_until_it_exits_and_reports_honest_diagnostics() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::direct_remote_claude_is_present_until_it_exits_and_reports_honest_diagnostics") {
                return;
            }
            use crate::diagnostics::DiagnosticsPill::{Degraded, Inactive};

            let (mut bench, attach) = direct_claude_bench();
            bench.workbench.set_remote_claude_detection(Some(true));
            let row = |bench: &RemoteBench| {
                let snapshot = bench.workbench.diagnostics_snapshot();
                let row = snapshot.row("claude status").unwrap();
                (row.pill, row.sentence.clone())
            };
            // Present as soon as the remote claude runs, before any emission.
            let tab = bench.workbench.claude_tab().unwrap();
            assert!(tab.present() && !tab.protocol_status_seen());
            assert!(tab.dots().is_empty(), "no dot without a protocol status");
            assert_eq!(
                row(&bench),
                (Inactive, "Claude Code is starting.".to_owned())
            );
            // Past the grace period with no live owned session: the local
            // hooks sentence.
            bench.workbench.claude_state_mut().set_present_since(Some(
                Instant::now() - crate::integrations::claude_code::diagnostics::CLAUDE_GRACE * 2,
            ));
            assert_eq!(
                row(&bench),
                (
                    Degraded,
                    "Claude Code session-status hooks are unavailable.".to_owned()
                )
            );
            remote_terminal_bytes(
                &mut bench,
                attach,
                b"\x1b]7501;state=working:app=claude-code\x07",
            );
            assert_eq!(
                row(&bench).1,
                "Claude Code session-status hooks are unavailable.",
                "an emission without a live owned session past the grace period"
            );
            // The remote claude exits: not present, so the tab returns to the
            // server-name label and terminal glyph.
            bench.send(WireEnvelope::new(
                current_identity(&bench),
                attach,
                Operation::TerminalExit { code: 0 },
            ));
            for _ in 0..400 {
                bench.pump();
                if !bench.workbench.terminal.as_ref().unwrap().is_running() {
                    break;
                }
                thread::sleep(Duration::from_millis(5));
            }
            bench.workbench.poll_integrations(Instant::now());
            assert!(!bench.workbench.claude_tab().unwrap().present());
            assert_eq!(row(&bench).1, "Claude Code is not running.");
        }

        fn claude_session(
            id: &str,
            pid: u32,
            cwd: Option<&str>,
            recency: u64,
            activity: made_remote::protocol::ClaudeActivity,
        ) -> made_remote::protocol::ClaudeSessionInfo {
            made_remote::protocol::ClaudeSessionInfo {
                session_id: id.to_owned(),
                pid,
                cwd: cwd.map(remote_path),
                activity,
                title: String::new(),
                recency,
                nested: false,
            }
        }

        fn claude_state(
            revision: u64,
            sessions: Vec<made_remote::protocol::ClaudeSessionInfo>,
        ) -> made_remote::protocol::ClaudeSessionSnapshot {
            made_remote::protocol::ClaudeSessionSnapshot {
                revision,
                hooks_available: true,
                sessions,
            }
        }

        fn capabilities(helper: &str) -> Operation {
            Operation::CapabilitiesResult {
                capabilities: made_remote::protocol::Capabilities {
                    // A supervisor of this release subscribes per directory.
                    watch_dirs: helper == APP_VERSION,
                    ..made_remote::protocol::Capabilities::new(
                        made_remote::protocol::RemoteTarget::LinuxX64,
                        helper,
                    )
                },
            }
        }

        /// Answer what a remote tab sends while it attaches and follows: root
        /// checks and selections, listings, watches, Git and OpenCode reads,
        /// Capabilities from `helper`, and trigger acknowledgements. Returns
        /// whether the frame was answered.
        fn serve(bench: &RemoteBench, frame: &WireEnvelope, helper: &str) -> bool {
            let answer = match &frame.operation {
                Operation::RootValidate { path } => root_result(frame, path),
                Operation::RootSelect { path } => {
                    let mut result = root_result(frame, path);
                    if let Operation::RootResult { generation, .. } = &mut result {
                        *generation += 1;
                    }
                    result
                }
                Operation::List { path } => listed(path),
                Operation::Watch { path } | Operation::WatchDir { path } => {
                    Operation::Changed { path: path.clone() }
                }
                Operation::UnwatchDir { .. } => Operation::Ack,
                // A repository, so Git is worth asking about.
                Operation::GitRead {
                    command: made_remote::protocol::GitRead::ShowToplevel,
                } => Operation::GitResult {
                    command: made_remote::protocol::GitRead::ShowToplevel,
                    offset: 0,
                    data: Chunk::new(b"/home/vscode\n".to_vec()).unwrap(),
                    done: true,
                },
                Operation::GitRead { .. } | Operation::SessionState | Operation::GrokState => {
                    Operation::Error {
                        code: ErrorCode::Unavailable,
                    }
                }
                Operation::Capabilities => capabilities(helper),
                Operation::ClaudeTrigger => Operation::Ack,
                _ => return false,
            };
            bench.reply(frame, answer);
            true
        }

        /// A remote shell tab attached to a supervisor of `helper`, served
        /// until its Claude Code state request (when it sends one).
        fn claude_parity_bench(helper: &str) -> (RemoteBench, u64, Option<WireEnvelope>) {
            let mut bench = remote_bench();
            let attach = bench.attach();
            bench.send(WireEnvelope::new(
                bench.identity.clone(),
                attach,
                Operation::Attached,
            ));
            bench.send(WireEnvelope::new(
                bench.identity.clone(),
                attach,
                Operation::TerminalOutput {
                    data: Chunk::new(b"terminal-live".to_vec()).unwrap(),
                    done: true,
                },
            ));
            let mut state = None;
            let mut answered = None;
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                bench.pump();
                bench.workbench.poll_integrations(Instant::now());
                for frame in bench.take_written() {
                    if matches!(frame.operation, Operation::Capabilities) {
                        answered = Some(Instant::now());
                    }
                    if matches!(frame.operation, Operation::ClaudeState) {
                        state = Some(frame);
                    } else {
                        serve(&bench, &frame, helper);
                    }
                }
                let remote = bench.workbench.remote.as_ref().unwrap();
                let settled = remote.attached_once && !remote.holding_input;
                // A supervisor that is not asked gets a quiet window to prove it.
                if settled
                    && (state.is_some()
                        || answered.is_some_and(|at| at.elapsed() > Duration::from_millis(200)))
                {
                    break;
                }
                assert!(Instant::now() < deadline, "the remote tab did not attach");
                thread::sleep(Duration::from_millis(5));
            }
            assert!(
                answered.is_some(),
                "the per-attach Capabilities request was sent"
            );
            (bench, attach, state)
        }

        /// Pump, poll and serve until `done`, collecting the triggers sent.
        fn settle_claude(
            bench: &mut RemoteBench,
            mut done: impl FnMut(&RemoteBench) -> bool,
        ) -> usize {
            let mut triggers = 0;
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                bench.pump();
                bench.workbench.poll_integrations(Instant::now());
                bench.pump();
                for frame in bench.take_written() {
                    triggers += usize::from(matches!(frame.operation, Operation::ClaudeTrigger));
                    serve(bench, &frame, APP_VERSION);
                }
                if done(bench) {
                    return triggers;
                }
                assert!(Instant::now() < deadline, "the remote tab did not settle");
                thread::sleep(Duration::from_millis(5));
            }
        }

        /// Pump a fixed number of rounds and count the triggers sent.
        fn quiet_triggers(bench: &mut RemoteBench) -> usize {
            let mut rounds = 0;
            settle_claude(bench, |_| {
                rounds += 1;
                rounds > 20
            })
        }

        fn claude_push(bench: &RemoteBench, attach: u64, operation: Operation) {
            bench.send(WireEnvelope::new(
                current_identity(bench),
                attach,
                operation,
            ));
        }

        fn remote_root(bench: &RemoteBench) -> (RemotePath, RootSource) {
            let workspace = &bench.workbench.remote.as_ref().unwrap().workspace;
            (workspace.root().clone(), workspace.projection().source)
        }

        fn root_current(bench: &RemoteBench) -> bool {
            bench
                .workbench
                .remote_workspace()
                .unwrap()
                .projection()
                .root_state
                == crate::remote_workspace::Freshness::Current
        }

        fn brand_key(bench: &RemoteBench) -> Option<&'static str> {
            crate::ui::tab_brand(&bench.workbench).map(|(entry, _)| entry.descriptor().key)
        }

        #[test]
        fn remote_claude_root_and_presentation_follow_the_local_order() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::remote_claude_root_and_presentation_follow_the_local_order") {
                return;
            }
            use made_remote::protocol::ClaudeActivity as Remote;

            let (mut bench, attach, state) = claude_parity_bench(APP_VERSION);
            let state = state.expect("a current supervisor is asked for Claude Code state");
            // The deferred reply carries one owned busy session.
            bench.reply(
                &state,
                Operation::ClaudeSnapshot {
                    snapshot: claude_state(
                        1,
                        vec![claude_session("a", 40, Some("/claude-a"), 1, Remote::Busy)],
                    ),
                },
            );
            settle_claude(&mut bench, |bench| {
                remote_root(bench) == (remote_path("/claude-a"), RootSource::Claude)
            });
            assert_eq!(brand_key(&bench), Some("claude-code"));
            assert_eq!(
                bench.workbench.claude_tab().unwrap().dots(),
                vec![crate::integrations::claude_code::follow::ClaudeActivity::Busy]
            );

            // An open Grok session is retained under Claude Code.
            let identity = current_identity(&bench);
            bench
                .workbench
                .remote_workspace_mut()
                .unwrap()
                .accept_grok_push(grok_snapshot_envelope(
                    &identity,
                    attach,
                    grok_snapshot(
                        1,
                        true,
                        vec![grok_session("g", Some("/grok-a"), 1, GrokActivity::Idle)],
                    ),
                ))
                .unwrap();
            settle_claude(&mut bench, root_current);
            assert_eq!(
                remote_root(&bench),
                (remote_path("/claude-a"), RootSource::Claude)
            );
            assert_eq!(brand_key(&bench), Some("claude-code"));

            // The session ends: Grok gets the root and the tab back.
            claude_push(
                &bench,
                attach,
                Operation::ClaudeEvent {
                    snapshot: claude_state(2, vec![]),
                },
            );
            settle_claude(&mut bench, |bench| {
                remote_root(bench) == (remote_path("/grok-a"), RootSource::Grok)
            });
            assert_eq!(brand_key(&bench), Some("grok"));

            // Protocol-only presence brands the tab but holds no root.
            remote_terminal_bytes(
                &mut bench,
                attach,
                b"\x1b]7501;state=working:app=claude-code\x07",
            );
            settle_claude(&mut bench, |bench| brand_key(bench) == Some("claude-code"));
            assert_eq!(remote_root(&bench).1, RootSource::Grok);

            // OpenCode outranks Claude Code, whose directory is retained.
            claude_push(
                &bench,
                attach,
                Operation::SessionSnapshot {
                    snapshot: active_snapshot(1, "/opencode"),
                },
            );
            settle_claude(&mut bench, |bench| {
                remote_root(bench) == (remote_path("/opencode"), RootSource::Session)
            });
            assert_eq!(brand_key(&bench), Some("opencode"));
            claude_push(
                &bench,
                attach,
                Operation::ClaudeEvent {
                    snapshot: claude_state(
                        3,
                        vec![claude_session("b", 41, Some("/claude-b"), 2, Remote::Idle)],
                    ),
                },
            );
            settle_claude(&mut bench, |bench| {
                bench.workbench.claude_tab().unwrap().session_count() == 1
            });
            assert_eq!(remote_root(&bench).0, remote_path("/opencode"));
            assert_eq!(brand_key(&bench), Some("opencode"));
            claude_push(
                &bench,
                attach,
                Operation::SessionSnapshot {
                    snapshot: empty_snapshot(2),
                },
            );
            settle_claude(&mut bench, |bench| {
                remote_root(bench) == (remote_path("/claude-b"), RootSource::Claude)
            });
            // A connected OpenCode keeps the tab's presentation.
            assert_eq!(brand_key(&bench), Some("opencode"));
        }

        // A host temp directory is a valid remote path only on a Unix host.
        #[test]
        #[cfg(unix)]
        fn remote_claude_directories_are_validated_on_the_remote_authority_only() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::remote_claude_directories_are_validated_on_the_remote_authority_only") {
                return;
            }
            use made_remote::protocol::ClaudeActivity as Remote;

            let (mut bench, _attach, state) = claude_parity_bench(APP_VERSION);
            let state = state.expect("Claude Code state is requested");
            settle_claude(&mut bench, root_current);
            let before = remote_root(&bench);
            // A path that exists only on the host must be checked by the
            // server; the server rejects it and the explorer stays.
            let host_only = std::env::temp_dir();
            let host_only = host_only.to_str().unwrap().trim_end_matches('/');
            bench.reply(
                &state,
                Operation::ClaudeSnapshot {
                    snapshot: claude_state(
                        1,
                        vec![claude_session("a", 40, Some(host_only), 1, Remote::Idle)],
                    ),
                },
            );
            let mut selected = false;
            let deadline = Instant::now() + Duration::from_secs(5);
            while !selected {
                assert!(Instant::now() < deadline, "the server was not asked");
                bench.pump();
                bench.workbench.poll_integrations(Instant::now());
                bench.pump();
                for frame in bench.take_written() {
                    match &frame.operation {
                        Operation::RootSelect { path }
                            if path.as_bytes() == host_only.as_bytes() =>
                        {
                            selected = true;
                            bench.reply(
                                &frame,
                                Operation::Error {
                                    code: ErrorCode::Unavailable,
                                },
                            );
                        }
                        _ => {
                            serve(&bench, &frame, APP_VERSION);
                        }
                    }
                }
                thread::sleep(Duration::from_millis(5));
            }
            settle_claude(&mut bench, root_current);
            assert_eq!(remote_root(&bench), before);
        }

        #[test]
        fn remote_claude_disconnect_clears_status_dots_title_and_root() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::remote_claude_disconnect_clears_status_dots_title_and_root") {
                return;
            }
            use made_remote::protocol::ClaudeActivity as Remote;

            let (mut bench, attach, state) = claude_parity_bench(APP_VERSION);
            let mut session = claude_session("b", 40, Some("/claude-b"), 1, Remote::Busy);
            session.title = "Session B".to_owned();
            bench.reply(
                &state.unwrap(),
                Operation::ClaudeSnapshot {
                    snapshot: claude_state(1, vec![session]),
                },
            );
            settle_claude(&mut bench, |bench| {
                remote_root(bench) == (remote_path("/claude-b"), RootSource::Claude)
            });
            assert_eq!(
                bench.workbench.claude_tab().unwrap().tooltip_title(None),
                "Session B"
            );
            // Another epoch's item never applies to this attachment.
            let mut old = current_identity(&bench);
            old.epoch += 1;
            assert!(bench
                .workbench
                .remote_workspace_mut()
                .unwrap()
                .accept_claude(WireEnvelope::new(
                    old,
                    attach,
                    Operation::ClaudeEvent {
                        snapshot: claude_state(5, vec![]),
                    },
                ))
                .is_err());
            quiet_triggers(&mut bench);
            assert_eq!(bench.workbench.claude_tab().unwrap().session_count(), 1);

            bench
                .workbench
                .remote
                .as_ref()
                .unwrap()
                .client
                .as_ref()
                .unwrap()
                .disconnect();
            bench.pump();
            bench.workbench.poll_integrations(Instant::now());
            bench.pump();
            assert!(!bench
                .workbench
                .claude_tab()
                .is_some_and(|tab| tab.present() || !tab.dots().is_empty()));
            let workspace = bench.workbench.remote_workspace().unwrap();
            assert!(workspace.projection().claude.is_none());
            assert!(
                bench
                    .workbench
                    .claude_tab()
                    .and_then(|tab| tab.directory())
                    .is_none(),
                "no session-driven root survives the transport"
            );
            assert_eq!(brand_key(&bench), None);
        }

        #[test]
        fn an_older_supervisor_is_never_sent_claude_code_operations() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::an_older_supervisor_is_never_sent_claude_code_operations") {
                return;
            }
            use crate::diagnostics::DiagnosticsPill::Degraded;

            let (mut bench, attach, state) = claude_parity_bench("0.0.1");
            assert!(
                state.is_none(),
                "an older supervisor cannot decode ClaudeState"
            );
            bench.workbench.set_remote_claude_detection(Some(true));
            remote_terminal_bytes(
                &mut bench,
                attach,
                b"\x1b]7501;state=working:app=claude-code\x07",
            );
            {
                let workbench = &mut bench.workbench;
                workbench.terminal.as_mut().unwrap().send_key(
                    made_terminal::Key::Enter,
                    made_terminal::Modifiers::default(),
                    workbench.diag.log_mut(),
                );
            }
            let mut sent = Vec::new();
            for _ in 0..20 {
                bench.pump();
                bench.workbench.poll_integrations(Instant::now());
                bench.pump();
                sent.extend(bench.take_written());
                thread::sleep(Duration::from_millis(5));
            }
            assert!(!sent.iter().any(|frame| matches!(
                frame.operation,
                Operation::ClaudeState | Operation::ClaudeTrigger
            )));
            let snapshot = bench.workbench.diagnostics_snapshot();
            let row = snapshot.row("claude status").unwrap();
            assert_eq!(
                (row.pill, row.sentence.as_str()),
                (
                    Degraded,
                    "Claude Code session-status hooks are unavailable."
                )
            );
            let text = snapshot.to_text();
            assert!(text.contains("ssh claude code: older supervisor"), "{text}");
        }

        /// One poll can drain the deferred state reply (generic queue) before
        /// the pushes that preceded it (session queue): event 1, listing 2 and
        /// the reply 3 arrive together. No listing may be lost to that order.
        #[test]
        fn a_listing_drained_after_a_newer_state_reply_still_applies() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::a_listing_drained_after_a_newer_state_reply_still_applies") {
                return;
            }
            use made_remote::protocol::ClaudeActivity as Remote;

            let (mut bench, attach, state) = claude_parity_bench(APP_VERSION);
            let state = state.expect("Claude Code state is requested");
            remote_terminal_bytes(
                &mut bench,
                attach,
                b"\x1b]7501;state=working:app=claude-code\x07\x1b]0;\xe2\x9c\xb3 Spec task\x07",
            );
            let session = || claude_session("a", 40, Some("/claude-a"), 1, Remote::Idle);
            claude_push(
                &bench,
                attach,
                Operation::ClaudeEvent {
                    snapshot: claude_state(1, vec![session()]),
                },
            );
            claude_push(
                &bench,
                attach,
                Operation::ClaudeListing {
                    listing: made_remote::protocol::ClaudeListingResult {
                        revision: 2,
                        background: vec![made_remote::protocol::ClaudeBackgroundEntry {
                            name: "Spec task".to_owned(),
                            cwd: remote_path("/bg-spec"),
                        }],
                    },
                },
            );
            bench.reply(
                &state,
                Operation::ClaudeSnapshot {
                    snapshot: claude_state(3, vec![session()]),
                },
            );
            // Let the transport queue all three before the tab drains them.
            thread::sleep(Duration::from_millis(100));
            settle_claude(&mut bench, |bench| {
                remote_root(bench) == (remote_path("/bg-spec"), RootSource::Claude)
            });
        }

        #[test]
        fn remote_claude_triggers_carry_nothing_and_follow_the_local_trigger_set() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::remote_claude_triggers_carry_nothing_and_follow_the_local_trigger_set") {
                return;
            }
            use made_remote::protocol::ClaudeActivity as Remote;

            let (mut bench, attach, state) = claude_parity_bench(APP_VERSION);
            // No owned session: neither input nor a title sends a trigger.
            {
                let workbench = &mut bench.workbench;
                workbench.terminal.as_mut().unwrap().send_key(
                    made_terminal::Key::Enter,
                    made_terminal::Modifiers::default(),
                    workbench.diag.log_mut(),
                );
            }
            assert_eq!(quiet_triggers(&mut bench), 0);

            // The tab starts owning a session: one trigger.
            bench.reply(
                &state.unwrap(),
                Operation::ClaudeSnapshot {
                    snapshot: claude_state(
                        1,
                        vec![claude_session("a", 40, Some("/claude-a"), 1, Remote::Idle)],
                    ),
                },
            );
            let mut triggers = settle_claude(&mut bench, |bench| {
                remote_root(bench) == (remote_path("/claude-a"), RootSource::Claude)
            });
            triggers += quiet_triggers(&mut bench);
            assert_eq!(triggers, 1, "a session starting to be owned triggers once");

            // An idle session sends none.
            assert_eq!(quiet_triggers(&mut bench), 0);

            // A submitted line sends one; typed text without a newline none.
            {
                let workbench = &mut bench.workbench;
                let log = workbench.diag.log_mut();
                let terminal = workbench.terminal.as_mut().unwrap();
                terminal.send_key(
                    made_terminal::Key::Char('x'),
                    made_terminal::Modifiers::default(),
                    log,
                );
            }
            assert_eq!(quiet_triggers(&mut bench), 0);
            {
                let workbench = &mut bench.workbench;
                workbench.terminal.as_mut().unwrap().send_key(
                    made_terminal::Key::Enter,
                    made_terminal::Modifiers::default(),
                    workbench.diag.log_mut(),
                );
            }
            assert_eq!(quiet_triggers(&mut bench), 1);

            // A title change counts only while a protocol status is live.
            remote_terminal_bytes(&mut bench, attach, b"\x1b]0;Other title\x07");
            assert_eq!(quiet_triggers(&mut bench), 0);
            remote_terminal_bytes(
                &mut bench,
                attach,
                b"\x1b]7501;state=working:app=claude-code\x07",
            );
            let first = quiet_triggers(&mut bench);
            remote_terminal_bytes(&mut bench, attach, b"\x1b]0;\xe2\x9c\xb3 Spec task\x07");
            assert_eq!(first + quiet_triggers(&mut bench), 2);

            // The agent-view listing selects the background entry the title
            // names, and the explorer returns once the title changes.
            claude_push(
                &bench,
                attach,
                Operation::ClaudeListing {
                    listing: made_remote::protocol::ClaudeListingResult {
                        revision: 2,
                        background: vec![made_remote::protocol::ClaudeBackgroundEntry {
                            name: "Spec task".to_owned(),
                            cwd: remote_path("/bg-spec"),
                        }],
                    },
                },
            );
            settle_claude(&mut bench, |bench| {
                remote_root(bench) == (remote_path("/bg-spec"), RootSource::Claude)
            });
            remote_terminal_bytes(&mut bench, attach, b"\x1b]0;\xe2\x9c\xb3 Claude Code\x07");
            settle_claude(&mut bench, |bench| {
                remote_root(bench) == (remote_path("/claude-a"), RootSource::Claude)
            });
        }

        #[test]
        fn remote_grok_launch_sends_the_grok_dashboard_open() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::remote_grok_launch_sends_the_grok_dashboard_open") {
                return;
            }
            use made_remote::protocol::LaunchTarget;

            let mut bench = remote_bench();
            // The Grok SSH launch target routes the first frame through
            // LaunchTarget::Grok; the companion then starts the detected
            // absolute grok with the single argument `dashboard`.
            bench.workbench.remote.as_mut().unwrap().grok = true;
            bench.workbench.remote.as_mut().unwrap().client = None;
            bench.workbench.remote.as_mut().unwrap().attach_request = None;
            let stream = bench.stream.clone();
            let client = made_remote::client::RemoteClient::new(
                stream,
                bench.identity.clone(),
                bench.root.clone(),
            )
            .unwrap();
            bench.workbench.arm_remote_client(client);
            let mut open_frame = None;
            pump_until(&mut bench, |_bench, frame| {
                if let Some(frame) = frame {
                    if matches!(frame.operation, Operation::Open { .. }) {
                        open_frame = Some(frame.operation.clone());
                    }
                }
                open_frame.is_some()
            });
            match open_frame.expect("the first authenticated frame") {
                Operation::Open {
                    target, directory, ..
                } => {
                    assert_eq!(target, LaunchTarget::Grok);
                    assert_eq!(directory, bench.root);
                }
                other => panic!("expected an Open frame, got {other:?}"),
            }
        }

        #[test]
        fn remote_grok_state_reply_is_correlated_and_refreshes_after_attach() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::remote_grok_state_reply_is_correlated_and_refreshes_after_attach") {
                return;
            }
            let mut bench = remote_bench();
            let attach = bench.attach();
            bench.send(WireEnvelope::new(
                bench.identity.clone(),
                attach,
                Operation::Attached,
            ));
            bench.send(WireEnvelope::new(
                bench.identity.clone(),
                attach,
                Operation::TerminalOutput {
                    data: Chunk::new(b"terminal-live".to_vec()).unwrap(),
                    done: true,
                },
            ));
            wait_for_attach(&mut bench);

            // Completing the resnapshot's RootValidate is what asks the
            // companion for a fresh Grok snapshot on the attached root.
            let mut grok_request = None;
            pump_until(&mut bench, |bench, frame| {
                if let Some(frame) = frame {
                    match &frame.operation {
                        Operation::RootValidate { path } => {
                            bench.reply(&frame, root_result(&frame, path))
                        }
                        Operation::GrokState => grok_request = Some(frame.clone()),
                        _ => {}
                    }
                }
                grok_request.is_some()
            });
            let grok_request = grok_request.unwrap();

            // The correlated reply carries the same client request id and the
            // current identity; the projection and the root follow from it.
            let inventory = grok_snapshot(
                1,
                true,
                vec![grok_session("a", Some("/grok-a"), 1, GrokActivity::Idle)],
            );
            bench.send(grok_snapshot_envelope(
                &current_identity(&bench),
                grok_request.request_id,
                inventory,
            ));
            settle_grok_root(&mut bench, &remote_path("/grok-a"));
            let remote = bench.workbench.remote.as_ref().unwrap();
            let snapshot = remote.workspace.projection().grok.clone().unwrap();
            assert_eq!(snapshot.revision, 1);
            assert!(snapshot.running);
            assert_eq!(remote.workspace.projection().source, RootSource::Grok);
        }

        #[test]
        fn remote_grok_pushes_follow_sessions_and_keep_terminal_identity() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::remote_grok_pushes_follow_sessions_and_keep_terminal_identity") {
                return;
            }
            let mut bench = remote_bench();
            let attach = bench.attach();
            bench.send(WireEnvelope::new(
                bench.identity.clone(),
                attach,
                Operation::Attached,
            ));
            bench.send(WireEnvelope::new(
                bench.identity.clone(),
                attach,
                Operation::TerminalOutput {
                    data: Chunk::new(b"terminal-live".to_vec()).unwrap(),
                    done: true,
                },
            ));
            wait_for_attach(&mut bench);
            let output = bench.workbench.terminal.as_ref().unwrap().output_bytes();

            // A genuine current-attach snapshot rides the attach id with no
            // workspace mapping; it must still apply and move the root.
            let identity = current_identity(&bench);
            bench.send(grok_snapshot_envelope(
                &identity,
                attach,
                grok_snapshot(
                    1,
                    true,
                    vec![grok_session("a", Some("/grok-a"), 1, GrokActivity::Idle)],
                ),
            ));
            settle_grok_root(&mut bench, &remote_path("/grok-a"));
            assert_terminal_continues(&bench, output);

            // A prompt event moves immediately, without waiting for the next
            // inventory refresh.
            bench.send(grok_event_envelope(
                &current_identity(&bench),
                attach,
                GrokEventKind::Prompt,
                "b",
                Some("/grok-b"),
                GrokActivity::Working,
            ));
            settle_grok_root(&mut bench, &remote_path("/grok-b"));
            assert_terminal_continues(&bench, output);

            // Repeated A→B→C switches land on the newest owned attachment and
            // never lose the terminal's accumulated output.
            bench.send(grok_snapshot_envelope(
                &current_identity(&bench),
                attach,
                grok_snapshot(
                    2,
                    true,
                    vec![
                        grok_session("a", Some("/grok-a"), 1, GrokActivity::Idle),
                        grok_session("b", Some("/grok-b"), 2, GrokActivity::Working),
                        grok_session("c", Some("/grok-c"), 3, GrokActivity::Attention),
                        grok_session("d", Some("/grok-d"), 4, GrokActivity::Error),
                    ],
                ),
            ));
            settle_grok_root(&mut bench, &remote_path("/grok-d"));
            assert_terminal_continues(&bench, output);

            let activities = bench
                .workbench
                .remote
                .as_ref()
                .unwrap()
                .workspace
                .projection()
                .grok
                .as_ref()
                .unwrap()
                .sessions
                .iter()
                .map(|session| session.activity)
                .collect::<Vec<_>>();
            assert_eq!(
                activities,
                vec![
                    GrokActivity::Idle,
                    GrokActivity::Working,
                    GrokActivity::Attention,
                    GrokActivity::Error
                ],
                "inventory order must stay attachment order"
            );
            let dots = bench.workbench.remote_grok_activities();
            assert_eq!(
                dots,
                vec![
                    SessionActivity::Idle,
                    SessionActivity::Busy,
                    SessionActivity::Attention,
                    SessionActivity::Attention
                ],
                "remote dots must map with the local idle/working/attention treatment"
            );

            // When no owned session remains the shell fallback returns.
            bench.send(grok_snapshot_envelope(
                &current_identity(&bench),
                attach,
                grok_snapshot(3, true, vec![]),
            ));
            let launch_root = bench.root.clone();
            settle_grok_root(&mut bench, &launch_root);
            assert_terminal_continues(&bench, output);
        }

        #[test]
        fn idle_remote_hook_marks_diagnostics_ready_without_install_consent() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::idle_remote_hook_marks_diagnostics_ready_without_install_consent") {
                return;
            }
            let mut bench = remote_bench();
            let attach = bench.attach();
            bench.send(WireEnvelope::new(
                bench.identity.clone(),
                attach,
                Operation::Attached,
            ));
            bench.send(WireEnvelope::new(
                bench.identity.clone(),
                attach,
                Operation::TerminalOutput {
                    data: Chunk::new(b"terminal-live".to_vec()).unwrap(),
                    done: true,
                },
            ));
            wait_for_attach(&mut bench);
            bench.send(grok_snapshot_envelope(
                &current_identity(&bench),
                attach,
                grok_snapshot(
                    1,
                    true,
                    vec![grok_session("idle", None, 1, GrokActivity::Idle)],
                ),
            ));
            pump_until(&mut bench, |bench, _| {
                bench
                    .workbench
                    .remote
                    .as_ref()
                    .unwrap()
                    .workspace
                    .projection()
                    .grok
                    .is_some()
            });
            let revision = bench
                .workbench
                .remote
                .as_ref()
                .unwrap()
                .workspace
                .projection()
                .revision;
            bench.send(grok_event_envelope(
                &current_identity(&bench),
                attach,
                GrokEventKind::SessionStart,
                "idle",
                None,
                GrokActivity::Idle,
            ));
            pump_until(&mut bench, |bench, _| {
                bench
                    .workbench
                    .remote
                    .as_ref()
                    .unwrap()
                    .workspace
                    .projection()
                    .revision
                    > revision
            });

            bench
                .workbench
                .set_remote_grok_row(GrokDiagnosticsRow::REMOTE_INSTALL_PENDING);
            assert_eq!(bench.workbench.grok_row(), GrokDiagnosticsRow::READY);
            assert_eq!(
                bench
                    .workbench
                    .diagnostics_snapshot()
                    .row("grok status")
                    .unwrap()
                    .sentence,
                GrokDiagnosticsRow::READY.sentence
            );
        }

        #[test]
        fn remote_snapshot_hook_tier_drives_sessionless_and_idle_diagnostics() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::remote_snapshot_hook_tier_drives_sessionless_and_idle_diagnostics") {
                return;
            }
            let mut bench = remote_bench();
            let push = |bench: &mut RemoteBench, snapshot: GrokSessionSnapshot| {
                let identity = bench.identity.clone();
                bench
                    .workbench
                    .remote_workspace_mut()
                    .unwrap()
                    .accept_grok_push(WireEnvelope::new(
                        identity,
                        1,
                        Operation::GrokSnapshot { snapshot },
                    ))
                    .unwrap();
            };

            // A user-self-installed equal/newer plugin is ready from the first
            // snapshot, without an install attempt, sessions or dots.
            let mut ready = grok_snapshot(1, true, vec![]);
            ready.hooks_ready = true;
            push(&mut bench, ready);
            bench
                .workbench
                .set_remote_grok_row(GrokDiagnosticsRow::REMOTE_INSTALL_PENDING);
            assert_eq!(
                bench
                    .workbench
                    .diagnostics_snapshot()
                    .row("grok status")
                    .unwrap()
                    .sentence,
                GrokDiagnosticsRow::READY.sentence
            );
            assert_eq!(
                bench.workbench.grok_row(),
                GrokDiagnosticsRow::READY,
                "an install is unnecessary when hooks are already armed"
            );
            bench
                .workbench
                .set_remote_grok_row(GrokDiagnosticsRow::REMOTE_TRANSPORT_DOWN);
            assert_eq!(
                bench.workbench.grok_row(),
                GrokDiagnosticsRow::REMOTE_TRANSPORT_DOWN
            );

            // An explicit inventory-only tier keeps a pending or failed
            // install honest instead of inferring readiness from `running`.
            push(&mut bench, grok_snapshot(2, true, vec![]));
            for row in [
                GrokDiagnosticsRow::REMOTE_INSTALL_PENDING,
                GrokDiagnosticsRow::REMOTE_INSTALL_FAILED,
            ] {
                bench.workbench.set_remote_grok_row(row.clone());
                assert_eq!(bench.workbench.grok_row(), row);
            }

            // Idle inventory is sufficient to report an explicitly ready tier.
            let mut idle = grok_snapshot(
                3,
                false,
                vec![grok_session("idle", None, 1, GrokActivity::Idle)],
            );
            idle.hooks_ready = true;
            push(&mut bench, idle);
            bench
                .workbench
                .set_remote_grok_row(GrokDiagnosticsRow::REMOTE_INSTALL_PENDING);
            assert_eq!(bench.workbench.grok_row(), GrokDiagnosticsRow::READY);
        }

        #[test]
        fn remote_grok_push_never_consumes_a_numeric_equal_pending_request() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::remote_grok_push_never_consumes_a_numeric_equal_pending_request") {
                return;
            }
            let mut bench = remote_bench();
            let client = bench
                .workbench
                .remote
                .as_ref()
                .unwrap()
                .client
                .clone()
                .unwrap();
            // Synthetic id alignment: production's first request is Open/Attach.
            // Consume client id 1 here so the attach id can collide with the
            // pending List workspace id in this adversarial test.
            let _ = client.request(Operation::Capabilities, None).unwrap();
            let attach = bench.attach();
            assert_eq!(attach, 2, "attach request id");
            bench.send(WireEnvelope::new(
                bench.identity.clone(),
                attach,
                Operation::Attached,
            ));

            let mut list_request = None;
            pump_until(&mut bench, |bench, frame| {
                if let Some(frame) = frame {
                    match &frame.operation {
                        Operation::RootValidate { path } => {
                            bench.reply(&frame, root_result(&frame, path))
                        }
                        Operation::List { .. } if list_request.is_none() => {
                            list_request = Some(frame.clone());
                        }
                        _ => {}
                    }
                }
                list_request.is_some()
            });
            let list_request = list_request.unwrap();
            let pending_before = bench
                .workbench
                .remote
                .as_ref()
                .unwrap()
                .workspace
                .pending_count();
            assert!(pending_before > 0);

            // The push rides the attach id, whose number equals the pending
            // List workspace id. It must be applied as an event and must not
            // complete, poison, or remove that pending request.
            bench.send(grok_snapshot_envelope(
                &bench.identity.clone(),
                attach,
                grok_snapshot(1, true, vec![]),
            ));
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline {
                bench.pump();
                if bench
                    .workbench
                    .remote
                    .as_ref()
                    .unwrap()
                    .workspace
                    .projection()
                    .grok
                    .is_some()
                {
                    break;
                }
                thread::sleep(Duration::from_millis(5));
            }
            let remote = bench.workbench.remote.as_ref().unwrap();
            assert!(
                remote.workspace.projection().grok.is_some(),
                "the current-attach Grok snapshot must apply without a workspace mapping"
            );
            assert_eq!(
                remote.workspace.pending_count(),
                pending_before,
                "a Grok push must not consume a numeric-equal pending request"
            );

            // The real correlated reply must still apply afterwards.
            bench.reply(&list_request, listed(&bench.root));
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline {
                bench.pump();
                if bench
                    .workbench
                    .remote
                    .as_ref()
                    .unwrap()
                    .workspace
                    .projection()
                    .directories
                    .contains_key(&bench.root)
                {
                    break;
                }
                thread::sleep(Duration::from_millis(5));
            }
            assert!(
                bench
                    .workbench
                    .remote
                    .as_ref()
                    .unwrap()
                    .workspace
                    .projection()
                    .directories
                    .contains_key(&bench.root),
                "the correlated List reply must still apply"
            );
        }

        #[test]
        fn late_grok_state_reply_after_a_root_transition_is_discarded() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::late_grok_state_reply_after_a_root_transition_is_discarded") {
                return;
            }
            let mut bench = remote_bench();
            let attach = bench.attach();
            bench.send(WireEnvelope::new(
                bench.identity.clone(),
                attach,
                Operation::Attached,
            ));
            wait_for_attach(&mut bench);

            // Complete the resnapshot so a correlated GrokState request is in
            // flight before the transition.
            let mut grok_request = None;
            pump_until(&mut bench, |bench, frame| {
                if let Some(frame) = frame {
                    match &frame.operation {
                        Operation::RootValidate { path } => {
                            bench.reply(&frame, root_result(&frame, path))
                        }
                        Operation::GrokState => grok_request = Some(frame.clone()),
                        _ => {}
                    }
                }
                grok_request.is_some()
            });
            let grok_request = grok_request.unwrap();

            // A session-root transition resets the client's bounded queues and
            // discards every old-root request id.
            let session_root = remote_path("/session");
            follow_snapshot(
                &mut bench,
                attach,
                active_snapshot(1, "/session"),
                &session_root,
            );

            // The late correlated reply from before the transition arrives on
            // the old request id. It must stay discarded: no stale Grok state
            // may repopulate the projection and no forged-reply disconnect.
            bench.send(grok_snapshot_envelope(
                &bench.identity.clone(),
                grok_request.request_id,
                grok_snapshot(
                    1,
                    true,
                    vec![grok_session("a", Some("/grok-a"), 1, GrokActivity::Idle)],
                ),
            ));
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline {
                bench.pump();
                thread::sleep(Duration::from_millis(5));
            }
            let remote = bench.workbench.remote.as_ref().unwrap();
            assert!(
                remote.workspace.projection().grok.is_none(),
                "a late pre-transition Grok reply must stay discarded"
            );
            assert!(
                remote.client.as_ref().unwrap().is_connected(),
                "a discarded late reply is not a forged reply"
            );
            assert_eq!(remote.workspace.root(), &session_root);
        }

        fn ready_bench() -> RemoteBench {
            let mut bench = remote_bench();
            let attach = bench.attach();
            bench.send(WireEnvelope::new(
                bench.identity.clone(),
                attach,
                Operation::Attached,
            ));
            bench.send(WireEnvelope::new(
                bench.identity.clone(),
                attach,
                Operation::TerminalOutput {
                    data: Chunk::new(b"live".to_vec()).unwrap(),
                    done: true,
                },
            ));
            // The attach resnapshot queued its own reads; let them go. They are
            // written by another thread, so they are waited for: one that was
            // still on its way would be left for the test to answer or not.
            let mut validated = false;
            pump_until(&mut bench, |bench, frame| {
                validated |= frame
                    .is_some_and(|frame| matches!(frame.operation, Operation::RootValidate { .. }));
                let remote = bench.workbench.remote.as_ref().unwrap();
                validated && remote.attach_request.is_none() && remote.attached_once
            });
            bench
                .workbench
                .remote
                .as_mut()
                .unwrap()
                .workspace
                .set_features(crate::remote_workspace::RemoteFeatures {
                    editing: true,
                    media: true,
                    file_ops: true,
                    git_diff: true,
                    git_branches: true,
                    git_discard: true,
                    ..crate::remote_workspace::RemoteFeatures::default()
                });
            bench
        }

        #[test]
        fn a_remote_file_opens_editable_and_saves_through_the_real_pump() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::a_remote_file_opens_editable_and_saves_through_the_real_pump") {
                return;
            }
            use made_remote::protocol::{FileVersionWire, PreviewKind, SaveWire};
            let mut bench = ready_bench();
            let path = remote_path("/home/vscode/notes.txt");
            let original = "one\r\ntwo\r\n";
            let version = FileVersionWire::from_version(
                &made_explorer::save::FileVersion::of_contents(original.as_bytes(), None),
            );
            bench.workbench.start_remote_file(path.clone());
            assert!(bench.workbench.remote_file.is_some());
            let mut saved = false;
            let mut sent = Vec::new();
            let mut typed = false;
            pump_until(&mut bench, |bench, frame| {
                bench.workbench.process_remote_file();
                if let Some(frame) = frame {
                    match &frame.operation {
                        Operation::Preview { path } | Operation::Refresh { path } => bench.reply(
                            &frame,
                            Operation::PreviewResult {
                                path: path.clone(),
                                kind: PreviewKind::Text,
                                offset: 0,
                                data: Chunk::new(original.as_bytes().to_vec()).unwrap(),
                                done: true,
                            },
                        ),
                        Operation::DocumentOpen { path } => bench.reply(
                            &frame,
                            Operation::DocumentResult {
                                path: path.clone(),
                                kind: PreviewKind::Text,
                                version: Some(version),
                                writable: true,
                                offset: 0,
                                data: Chunk::new(original.as_bytes().to_vec()).unwrap(),
                                done: true,
                            },
                        ),
                        Operation::SaveBegin {
                            expected, total, ..
                        } => {
                            assert_eq!(*expected, version);
                            assert_eq!(*total as usize, original.len() + "three\r\n".len());
                            bench.reply(&frame, Operation::Ack);
                        }
                        Operation::SaveChunk { data, .. } => {
                            sent.extend_from_slice(data.as_bytes());
                            bench.reply(&frame, Operation::Ack);
                        }
                        Operation::SaveCommit { save_id } => {
                            let version = FileVersionWire::from_version(
                                &made_explorer::save::FileVersion::of_contents(&sent, None),
                            );
                            bench.reply(
                                &frame,
                                Operation::SaveResult {
                                    save_id: *save_id,
                                    outcome: SaveWire::Saved {
                                        version,
                                        recreated: false,
                                    },
                                },
                            );
                            saved = true;
                        }
                        _ => {}
                    }
                }
                let editing = bench
                    .workbench
                    .remote_file
                    .as_ref()
                    .is_some_and(|file| file.is_editing());
                if editing && !typed {
                    typed = true;
                    let file = bench.workbench.remote_file.as_mut().unwrap();
                    let editor = file.editor_mut().unwrap();
                    editor.document_mut().text_mut().push_str("three\n");
                    editor.note_document_changed();
                    let outcome = file.save_requested();
                    bench.workbench.drive_remote_file(outcome);
                }
                saved
                    && bench
                        .workbench
                        .remote_file
                        .as_ref()
                        .is_some_and(|file| !file.is_dirty() && !file.is_saving())
            });
            assert_eq!(
                sent, b"one\r\ntwo\r\nthree\r\n",
                "CRLF kept, nothing on the host"
            );
            assert!(bench
                .workbench
                .remote
                .as_ref()
                .unwrap()
                .client
                .as_ref()
                .unwrap()
                .is_connected());
        }

        /// An open image whose folder nothing watches says over its picture
        /// that it may be out of date, until it is read again.
        #[test]
        fn a_remote_image_nothing_would_tell_of_a_change_to_says_it_is_stale() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::a_remote_image_nothing_would_tell_of_a_change_to_says_it_is_stale") {
                return;
            }
            use crate::remote_workspace::Freshness;
            let mut bench = ready_bench();
            // The safety net runs over a root that was read.
            bench
                .workbench
                .remote_workspace_mut()
                .unwrap()
                .begin_resnapshot()
                .unwrap();
            let pic = remote_path("/home/vscode/deep/pic.png");
            bench.workbench.start_remote_file(pic.clone());
            let png = made_platform::ClipboardImage::new(37, 23, vec![0x7F; 37 * 23 * 4])
                .unwrap()
                .to_png()
                .unwrap();
            let mut media = 0;
            let read = |bench: &mut RemoteBench, media: &mut u32| {
                let wanted = *media + 1;
                pump_until(bench, |bench, frame| {
                    bench.workbench.process_remote_file();
                    let Some(frame) = frame else {
                        let projection = bench.workbench.remote_workspace().unwrap().projection();
                        let preview = projection.preview.as_ref().unwrap();
                        return *media == wanted
                            && projection.root_state == Freshness::Current
                            && preview.freshness == Freshness::Current;
                    };
                    let answer = match &frame.operation {
                        Operation::RootValidate { path } => Some(root_result(&frame, path)),
                        Operation::Preview { path } | Operation::Refresh { path } => {
                            Some(Operation::PreviewResult {
                                path: path.clone(),
                                kind: made_remote::protocol::PreviewKind::Binary,
                                offset: 0,
                                data: Chunk::new(Vec::new()).unwrap(),
                                done: true,
                            })
                        }
                        Operation::MediaRead { path } => {
                            *media += 1;
                            Some(Operation::MediaResult {
                                path: path.clone(),
                                state: made_remote::protocol::MediaState::Loaded,
                                size: png.len() as u64,
                                offset: 0,
                                data: Chunk::new(png.clone()).unwrap(),
                                done: true,
                            })
                        }
                        _ => None,
                    };
                    if let Some(answer) = answer {
                        bench.reply(&frame, answer);
                    }
                    false
                });
            };
            read(&mut bench, &mut media);
            let ctx = egui::Context::default();
            crate::theme::install(&ctx);
            let shown = |bench: &mut RemoteBench| {
                let raw = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(900.0, 600.0),
                    )),
                    ..Default::default()
                };
                let layout = crate::theme::Layout::for_window(900.0, 600.0);
                let mut output = ctx.run_ui(raw, |ui| {
                    bench.workbench.remote_preview_ui(ui, &layout);
                });
                output.textures_delta.clear();
                let text = rendered_text(&output);
                // The picture as it is painted: its texture and its size.
                let textures = ctx.tex_manager();
                let painted: Vec<_> = output
                    .shapes
                    .iter()
                    .filter_map(|clipped| match &clipped.shape {
                        egui::Shape::Rect(rect) => Some((rect.fill_texture_id(), rect.rect.size())),
                        _ => None,
                    })
                    .filter(|(texture, _)| {
                        let textures = textures.read();
                        let meta = textures.meta(*texture);
                        meta.is_some_and(|meta| meta.name == "media-image")
                    })
                    .collect();
                (text.contains(PREVIEW_STALE), painted)
            };
            // Its picture shows: what is stale without one says so anyway.
            let deadline = Instant::now() + Duration::from_secs(5);
            while bench.workbench.remote_preview.document.is_none()
                || shown(&mut bench).1.is_empty()
            {
                assert!(Instant::now() < deadline, "the picture was never shown");
                shown(&mut bench);
                thread::sleep(Duration::from_millis(5));
            }
            let (stale, picture) = shown(&mut bench);
            assert!(!stale);
            assert_eq!(picture.len(), 1);
            assert_eq!(picture[0].1, egui::vec2(37.0, 23.0));
            let start = Instant::now();
            for seconds in [0, 3] {
                bench
                    .workbench
                    .remote_workspace_mut()
                    .unwrap()
                    .refresh_safety_net(start + Duration::from_secs(seconds));
            }
            // Stale, and the same picture under it, as long as it is.
            for _ in 0..20 {
                bench.pump();
                bench.workbench.process_remote_file();
                assert_eq!(shown(&mut bench), (true, picture.clone()));
                thread::sleep(Duration::from_millis(5));
            }
            bench
                .workbench
                .remote_workspace_mut()
                .unwrap()
                .refresh_preview()
                .unwrap();
            read(&mut bench, &mut media);
            assert!(!shown(&mut bench).0);
        }

        #[test]
        fn an_older_helper_is_never_sent_the_new_operations_through_the_real_pump() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::an_older_helper_is_never_sent_the_new_operations_through_the_real_pump") {
                return;
            }
            let mut bench = ready_bench();
            bench
                .workbench
                .remote
                .as_mut()
                .unwrap()
                .workspace
                .set_features(crate::remote_workspace::RemoteFeatures::default());
            bench
                .workbench
                .start_remote_file(remote_path("/home/vscode/pic.png"));
            bench.workbench.remote_branches.open();
            let deadline = Instant::now() + Duration::from_millis(600);
            let mut seen = Vec::new();
            while Instant::now() < deadline {
                bench.pump();
                bench.workbench.process_remote_file();
                bench.workbench.sync_remote_branches();
                seen.extend(
                    bench
                        .take_written()
                        .into_iter()
                        .map(|frame| frame.operation),
                );
                thread::sleep(Duration::from_millis(5));
            }
            assert!(
                seen.iter()
                    .any(|operation| matches!(operation, Operation::Preview { .. })),
                "the read-only preview still works: {seen:?}"
            );
            assert!(
                !seen.iter().any(|operation| matches!(
                    operation,
                    Operation::DocumentOpen { .. }
                        | Operation::MediaRead { .. }
                        | Operation::BranchRead
                        | Operation::BranchWriteStart { .. }
                )),
                "no operation the helper cannot decode was sent: {seen:?}"
            );
            assert!(bench.workbench.remote_branches.is_unavailable());
            assert!(bench
                .workbench
                .remote
                .as_ref()
                .unwrap()
                .client
                .as_ref()
                .unwrap()
                .is_connected());
        }

        fn rendered_text(output: &egui::FullOutput) -> String {
            fn visit(shape: &egui::Shape, text: &mut String) {
                match shape {
                    egui::Shape::Text(shape) => {
                        text.push_str(&shape.galley.job.text);
                        text.push('\n');
                    }
                    egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| visit(shape, text)),
                    _ => {}
                }
            }
            let mut text = String::new();
            for clipped in &output.shapes {
                visit(&clipped.shape, &mut text);
            }
            text
        }

        #[test]
        fn a_remote_file_operation_runs_through_the_real_pump_and_opens_what_it_created() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::a_remote_file_operation_runs_through_the_real_pump_and_opens_what_it_created") {
                return;
            }
            use crate::explorer_file_ops::OpsEnv;
            let mut bench = ready_bench();
            let root = bench.root.clone();
            bench
                .workbench
                .remote
                .as_mut()
                .unwrap()
                .workspace
                .load_directory(root.clone())
                .unwrap();
            pump_until(&mut bench, |bench, frame| {
                if let Some(frame) = frame {
                    if let Operation::List { path } = &frame.operation {
                        bench.reply(&frame, listed(path));
                    }
                }
                bench
                    .workbench
                    .remote
                    .as_ref()
                    .unwrap()
                    .workspace
                    .projection()
                    .directories
                    .get(&root)
                    .is_some_and(|directory| {
                        directory.freshness == crate::remote_workspace::Freshness::Current
                    })
            });
            // The explorer paints once, so the rows and the root are known.
            let ctx = egui::Context::default();
            crate::theme::install(&ctx);
            let layout = crate::theme::Layout::for_window(900.0, 600.0);
            let raw = || egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(420.0, 600.0),
                )),
                ..Default::default()
            };
            let mut painted = ctx.run_ui(raw(), |ui| {
                bench.workbench.remote_explorer_ui(
                    ui,
                    &root,
                    &layout,
                    egui::Id::unique("bench-explorer"),
                    false,
                );
            });
            painted.textures_delta.clear();
            let env = OpsEnv::for_remote().unwrap();
            let ops = &mut bench.workbench.remote_file_ops;
            ops.begin_new(
                std::path::PathBuf::from("/home/vscode"),
                made_explorer::tree::EntryKind::File,
            );
            ops.set_inline_text("fresh.txt");
            ops.submit_inline(&env);
            let created = remote_path("/home/vscode/fresh.txt");
            let mut asked = false;
            pump_until(&mut bench, |bench, frame| {
                bench.workbench.process_remote_file();
                if let Some(frame) = frame {
                    match &frame.operation {
                        Operation::FileCreate {
                            folder,
                            name,
                            directory,
                        } => {
                            assert_eq!(
                                (folder, name.as_str(), *directory),
                                (&bench.root, "fresh.txt", false)
                            );
                            asked = true;
                            bench.reply(
                                &frame,
                                Operation::FileOpResult {
                                    reply: made_remote::protocol::FileOpReply::Done {
                                        done: made_remote::protocol::FileOpWire::Created {
                                            path: created.clone(),
                                            directory: false,
                                        },
                                    },
                                },
                            );
                        }
                        Operation::Preview { path } => bench.reply(
                            &frame,
                            Operation::PreviewResult {
                                path: path.clone(),
                                kind: made_remote::protocol::PreviewKind::Text,
                                offset: 0,
                                data: Chunk::new(Vec::new()).unwrap(),
                                done: true,
                            },
                        ),
                        _ => {}
                    }
                }
                asked && !bench.workbench.remote_open_after_ops.is_empty()
            });
            // The new file opens in the file view, as a local create does.
            bench.workbench.apply_remote_actions(&ctx, Vec::new());
            assert_eq!(
                bench
                    .workbench
                    .remote_file
                    .as_ref()
                    .map(|file| file.path().clone()),
                Some(created)
            );
        }

        #[test]
        fn tree_effects_select_open_and_retarget_the_exact_remote_path_of_a_non_utf8_name() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::tree_effects_select_open_and_retarget_the_exact_remote_path_of_a_non_utf8_name") {
                return;
            }
            use crate::explorer_file_ops::{remote_display_path, TreeEffect};
            let mut bench = ready_bench();
            let old = RemotePath::new(b"/home/vscode/d\xff/old\xfe.txt".to_vec()).unwrap();
            let new = RemotePath::new(b"/home/vscode/d\xff/new\xfe.txt".to_vec()).unwrap();
            let lookalike = RemotePath::new(b"/home/vscode/d\xfd/new\xfe.txt".to_vec()).unwrap();
            // Created: selected and queued to open as exactly that path.
            bench
                .workbench
                .apply_remote_tree_effects(vec![TreeEffect::Created {
                    path: remote_display_path(&new),
                    kind: made_explorer::tree::EntryKind::File,
                }]);
            assert_eq!(
                bench.workbench.remote_open_after_ops,
                std::slice::from_ref(&new)
            );
            assert_eq!(
                bench
                    .workbench
                    .remote
                    .as_ref()
                    .unwrap()
                    .workspace
                    .projection()
                    .selected,
                Some(new.clone())
            );
            // Moved: the open file follows to the exact new path, in the file
            // view and in the workspace.
            bench.workbench.start_remote_file(old.clone());
            bench
                .workbench
                .apply_remote_tree_effects(vec![TreeEffect::Moved {
                    from: remote_display_path(&old),
                    to: remote_display_path(&new),
                }]);
            assert_eq!(
                bench
                    .workbench
                    .remote_file
                    .as_ref()
                    .map(|file| file.path().clone()),
                Some(new.clone())
            );
            assert_eq!(
                bench
                    .workbench
                    .remote
                    .as_ref()
                    .unwrap()
                    .workspace
                    .open_file_path(),
                Some(&new)
            );
            assert_ne!(new, lookalike);
            // A deleted look-alike never closes the open file.
            bench
                .workbench
                .apply_remote_tree_effects(vec![TreeEffect::Deleted {
                    path: remote_display_path(&lookalike),
                }]);
            assert!(bench.workbench.remote_file.is_some());
        }

        #[test]
        fn a_document_kept_across_a_root_change_declares_its_root_and_closing_releases_it() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::a_document_kept_across_a_root_change_declares_its_root_and_closing_releases_it") {
                return;
            }
            use made_remote::protocol::{FileVersionWire, PreviewKind};
            let mut bench = ready_bench();
            let path = remote_path("/home/vscode/notes.txt");
            let version = FileVersionWire::from_version(
                &made_explorer::save::FileVersion::of_contents(b"one\n", None),
            );
            bench.workbench.start_remote_file(path.clone());
            let mut typed = false;
            let mut retained = None;
            let mut released = false;
            let mut selected = false;
            pump_until(&mut bench, |bench, frame| {
                bench.workbench.process_remote_file();
                if let Some(frame) = frame {
                    match &frame.operation {
                        Operation::DocumentOpen { path } => bench.reply(
                            &frame,
                            Operation::DocumentResult {
                                path: path.clone(),
                                kind: PreviewKind::Text,
                                version: Some(version),
                                writable: true,
                                offset: 0,
                                data: Chunk::new(b"one\n".to_vec()).unwrap(),
                                done: true,
                            },
                        ),
                        Operation::RootSelect { path } => {
                            let mut result = root_result(&frame, path);
                            if let Operation::RootResult { generation, .. } = &mut result {
                                *generation += 1;
                            }
                            bench.reply(&frame, result);
                        }
                        Operation::List { path } => bench.reply(&frame, listed(path)),
                        Operation::RetainRoot { owner } => {
                            retained = Some(owner.clone());
                            bench.reply(&frame, Operation::Ack);
                        }
                        Operation::ReleaseRoot => {
                            released = true;
                            bench.reply(&frame, Operation::Ack);
                        }
                        _ => {}
                    }
                }
                if bench
                    .workbench
                    .remote_file
                    .as_ref()
                    .is_some_and(|file| file.is_editing())
                    && !typed
                {
                    typed = true;
                    let file = bench.workbench.remote_file.as_mut().unwrap();
                    let editor = file.editor_mut().unwrap();
                    editor.document_mut().text_mut().push_str("two\n");
                    editor.note_document_changed();
                }
                if typed && !selected {
                    selected = true;
                    bench
                        .workbench
                        .remote
                        .as_mut()
                        .unwrap()
                        .workspace
                        .select_root(remote_path("/home/vscode/other"))
                        .unwrap();
                }
                retained.is_some()
            });
            assert_eq!(
                retained,
                Some(made_remote::protocol::OwningRoot {
                    generation: 1,
                    path: remote_path("/home/vscode"),
                }),
                "the root the document came from is declared once the root changed"
            );
            assert!(!released);
            // Closing the kept document lets the server drop the root.
            bench.workbench.close_preview();
            pump_until(&mut bench, |bench, frame| {
                if let Some(frame) = frame {
                    if matches!(frame.operation, Operation::ReleaseRoot) {
                        released = true;
                        bench.reply(&frame, Operation::Ack);
                    }
                }
                released
            });
        }

        /// A document with unsaved edits is open and the root changes. Returns
        /// the order in which the server saw the root operations. With
        /// `settled` the edits are noticed by a tick before the root changes;
        /// `retain_reply` is the server's answer to a declared root.
        fn kept_document_session(
            settled: bool,
            retain_reply: Operation,
        ) -> (RemoteBench, Vec<String>) {
            use made_remote::protocol::{FileVersionWire, PreviewKind};
            let mut bench = ready_bench();
            let path = remote_path("/home/vscode/notes.txt");
            let version = FileVersionWire::from_version(
                &made_explorer::save::FileVersion::of_contents(b"one\n", None),
            );
            bench.workbench.start_remote_file(path);
            let mut log: Vec<String> = Vec::new();
            let mut typed = false;
            let mut idle_ticks = 0;
            let mut selected = false;
            pump_until(&mut bench, |bench, frame| {
                let frame_is_none = frame.is_none();
                bench.workbench.process_remote_file();
                if let Some(frame) = frame {
                    match &frame.operation {
                        Operation::DocumentOpen { path } => bench.reply(
                            &frame,
                            Operation::DocumentResult {
                                path: path.clone(),
                                kind: PreviewKind::Text,
                                version: Some(version),
                                writable: true,
                                offset: 0,
                                data: Chunk::new(b"one\n".to_vec()).unwrap(),
                                done: true,
                            },
                        ),
                        Operation::RootSelect { path } => {
                            log.push(format!("select@{}", frame.identity.generation));
                            let mut result = root_result(&frame, path);
                            if let Operation::RootResult { generation, .. } = &mut result {
                                *generation += 1;
                            }
                            bench.reply(&frame, result);
                        }
                        Operation::List { path } => bench.reply(&frame, listed(path)),
                        Operation::RetainRoot { owner } => {
                            log.push(format!(
                                "retain@{}:{}",
                                frame.identity.generation, owner.generation
                            ));
                            bench.reply(&frame, retain_reply.clone());
                        }
                        _ => {}
                    }
                }
                if typed && frame_is_none {
                    idle_ticks += 1;
                }
                if bench
                    .workbench
                    .remote_file
                    .as_ref()
                    .is_some_and(|file| file.is_editing())
                    && !typed
                {
                    typed = true;
                    let file = bench.workbench.remote_file.as_mut().unwrap();
                    let editor = file.editor_mut().unwrap();
                    editor.document_mut().text_mut().push_str("two\n");
                    editor.note_document_changed();
                }
                if typed && (idle_ticks >= 3 || !settled) && !selected {
                    selected = true;
                    bench
                        .workbench
                        .remote
                        .as_mut()
                        .unwrap()
                        .workspace
                        .select_root(remote_path("/home/vscode/other"))
                        .unwrap();
                }
                log.iter().any(|entry| entry.starts_with("retain"))
                    && log.iter().any(|entry| entry.starts_with("select"))
            });
            // Let the answers to the declaration reach the file.
            let mut settling = 0;
            pump_until(&mut bench, |bench, _| {
                bench.workbench.process_remote_file();
                settling += 1;
                settling >= 40
            });
            (bench, log)
        }

        #[test]
        fn a_dirty_documents_root_is_declared_before_the_root_changes() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::a_dirty_documents_root_is_declared_before_the_root_changes") {
                return;
            }
            let (_bench, log) = kept_document_session(true, Operation::Ack);

            assert_eq!(
                log,
                ["retain@1:1", "select@1"],
                "the root is declared while it is still the current one"
            );
        }

        /// What a link that takes nothing for a while does to a declaration: it
        /// goes out once, whatever root changes follow it meanwhile.
        #[test]
        fn a_declared_root_reaches_the_server_once_over_a_stalled_link() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::a_declared_root_reaches_the_server_once_over_a_stalled_link") {
                return;
            }
            for (reply, kept) in [
                (Operation::Ack, true),
                (
                    Operation::Error {
                        code: ErrorCode::Unauthorized,
                    },
                    false,
                ),
            ] {
                let mut bench = ready_bench();
                let workspace = bench.workbench.remote_workspace_mut().unwrap();
                let owner = workspace.owning_root();
                workspace.keep_document_root(Some(owner.clone()));
                bench.stream.stalled.store(true, Ordering::Relaxed);
                // What is being sent when the link stalls.
                let workspace = bench.workbench.remote_workspace_mut().unwrap();
                workspace
                    .load_directory(remote_path("/home/vscode"))
                    .unwrap();
                for _ in 0..3 {
                    bench.pump();
                    thread::sleep(Duration::from_millis(5));
                }
                for root in ["/home/vscode/next", "/home/vscode/third"] {
                    let workspace = bench.workbench.remote_workspace_mut().unwrap();
                    workspace.select_root(remote_path(root)).unwrap();
                    for _ in 0..5 {
                        bench.pump();
                        thread::sleep(Duration::from_millis(5));
                    }
                }
                bench.stream.stalled.store(false, Ordering::Relaxed);
                let mut log = Vec::new();
                pump_until(&mut bench, |bench, frame| {
                    let Some(frame) = frame else {
                        let workspace = bench.workbench.remote_workspace().unwrap();
                        return workspace.root() == &remote_path("/home/vscode/third");
                    };
                    match &frame.operation {
                        Operation::RetainRoot { .. } => {
                            log.push("retain".to_owned());
                            bench.reply(&frame, reply.clone());
                        }
                        Operation::RootSelect { path } => {
                            let mut answer = root_result(&frame, path);
                            if let Operation::RootResult { generation, .. } = &mut answer {
                                *generation += 1;
                            }
                            bench.reply(&frame, answer);
                            log.push(format!(
                                "select {}",
                                String::from_utf8_lossy(path.as_bytes())
                            ));
                        }
                        _ => {}
                    }
                    false
                });
                // Answered: it does not run out of time later.
                let workspace = bench.workbench.remote_workspace_mut().unwrap();
                workspace
                    .expire(Instant::now() + made_remote::protocol::RPC_BOUND)
                    .unwrap();
                assert!(!workspace
                    .take_lost()
                    .iter()
                    .any(|lost| lost.kind == crate::remote_workspace::ActionKind::Retain));
                let workspace = bench.workbench.remote_workspace().unwrap();
                assert_eq!(workspace.root_declared(&owner), kept);
                assert_eq!(
                    log.iter().filter(|entry| *entry == "retain").count(),
                    1,
                    "{log:?}"
                );
                assert_eq!(log[0], "retain", "{log:?}");
            }
        }

        /// A tab is closed with every request slot taken by what was said about
        /// the kept root, none of it answered: the close goes out at once.
        #[test]
        fn unanswered_kept_roots_neither_delay_nor_block_the_close_of_a_tab() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::unanswered_kept_roots_neither_delay_nor_block_the_close_of_a_tab") {
                return;
            }
            use made_remote::protocol::MAX_IN_FLIGHT;
            let mut bench = ready_bench();
            let owner = bench.workbench.remote_workspace().unwrap().owning_root();
            let client = client_of(&bench.workbench);
            while client
                .request(
                    Operation::RetainRoot {
                        owner: owner.clone(),
                    },
                    None,
                )
                .is_ok()
            {}
            // A root change does not free the slots: they are still waited for.
            client.reset_pending().unwrap();
            let mut taken = 0;
            while client.request(Operation::ReleaseRoot, None).is_ok() {
                taken += 1;
            }
            assert!(taken < MAX_IN_FLIGHT);
            // Nor do they take the room of a write that waits.
            let workspace = bench.workbench.remote_workspace_mut().unwrap();
            workspace
                .create_entry(&remote_path("/home/vscode"), "new", false)
                .unwrap();
            let mut created = 0;
            let report = bench.workbench.take_remote_close().unwrap();
            drop(client);
            let started = Instant::now();
            let close = loop {
                let sent = bench.take_written();
                let is_close = |frame: &&WireEnvelope| matches!(frame.operation, Operation::Close);
                created += sent
                    .iter()
                    .filter(|frame| matches!(frame.operation, Operation::FileCreate { .. }))
                    .count();
                if let Some(close) = sent.iter().find(is_close) {
                    break close.clone();
                }
                assert!(
                    started.elapsed() < crate::remote_session::CLOSE_TIMEOUT,
                    "the close was never sent"
                );
                thread::sleep(Duration::from_millis(1));
            };
            assert_eq!(created, 1, "the write went first");
            bench.reply(
                &close,
                Operation::Closed {
                    confirmed: true,
                    write_continues: false,
                },
            );
            assert_eq!(
                report.recv_timeout(crate::remote_session::CLOSE_TIMEOUT),
                Ok(crate::remote_session::CloseReport::Confirmed)
            );
        }

        #[test]
        fn a_refused_declaration_of_the_kept_root_is_shown_and_saving_is_refused() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::a_refused_declaration_of_the_kept_root_is_shown_and_saving_is_refused") {
                return;
            }
            use made_remote::protocol::ErrorCode;
            let (bench, _log) = kept_document_session(
                false,
                Operation::Error {
                    code: ErrorCode::Unauthorized,
                },
            );
            let file = bench.workbench.remote_file.as_ref().expect("kept open");
            assert!(file.is_dirty(), "the edits are kept");
            assert_eq!(
                file.notice(),
                Some(&crate::unsaved::Notice::KeptRootUnavailable)
            );
        }

        #[test]
        fn a_branch_write_result_for_a_previous_root_is_not_applied_to_the_new_one() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::a_branch_write_result_for_a_previous_root_is_not_applied_to_the_new_one") {
                return;
            }
            use made_remote::git_branch::{BranchOutcome, BranchWrite};
            use made_remote::protocol::WriteState;
            let mut bench = ready_bench();
            bench.workbench.remote_branches.open();
            let mut asked = false;
            let mut changed = false;
            let mut answered = false;
            pump_until(&mut bench, |bench, frame| {
                bench.workbench.sync_remote_branches();
                if let Some(frame) = frame {
                    match &frame.operation {
                        Operation::BranchRead => {
                            let read = made_remote::git_branch::BranchListRead::Ready(
                                made_remote::git_branch::BranchList {
                                    current: Some("main".into()),
                                    locals: vec![made_remote::git_branch::LocalBranch {
                                        name: "main".into(),
                                        upstream: None,
                                    }],
                                    remotes: vec![],
                                },
                            );
                            bench.reply(
                                &frame,
                                Operation::BranchListResult {
                                    offset: 0,
                                    data: Chunk::new(serde_json::to_vec(&read).unwrap()).unwrap(),
                                    done: true,
                                },
                            );
                            if !asked {
                                asked = true;
                                // The switcher's own write, through the list.
                                bench
                                    .workbench
                                    .remote_branches
                                    .start_write(BranchWrite::Switch { name: "dev".into() });
                            }
                        }
                        Operation::BranchWriteStart { .. } => bench.reply(
                            &frame,
                            Operation::BranchWriteStarted {
                                write_id: 4,
                                fresh: true,
                            },
                        ),
                        Operation::RootSelect { path } => {
                            let mut result = root_result(&frame, path);
                            if let Operation::RootResult { generation, .. } = &mut result {
                                *generation += 1;
                            }
                            bench.reply(&frame, result);
                        }
                        Operation::List { path } => bench.reply(&frame, listed(path)),
                        Operation::BranchWriteStatus { .. } if changed => {
                            answered = true;
                            bench.reply(
                                &frame,
                                Operation::BranchWriteState {
                                    write_id: 4,
                                    state: WriteState::Finished {
                                        outcome: BranchOutcome::Refused {
                                            message: "old root refusal".into(),
                                        },
                                    },
                                },
                            );
                        }
                        _ => {}
                    }
                }
                if !changed
                    && bench
                        .workbench
                        .remote
                        .as_ref()
                        .unwrap()
                        .workspace
                        .projection()
                        .branch_write
                        .as_ref()
                        .is_some_and(|view| {
                            matches!(
                                view.phase,
                                crate::remote_workspace::BranchWritePhase::Running { .. }
                            )
                        })
                {
                    changed = true;
                    bench
                        .workbench
                        .remote
                        .as_mut()
                        .unwrap()
                        .workspace
                        .select_root(remote_path("/home/vscode/other"))
                        .unwrap();
                }
                answered
            });
            for _ in 0..20 {
                bench.pump();
                bench.workbench.sync_remote_branches();
                thread::sleep(Duration::from_millis(5));
            }
            assert!(
                bench.workbench.remote_branches.notice().is_none(),
                "the old root's refusal is not shown for the new root"
            );
            assert!(
                !bench.workbench.remote_branches.is_running(),
                "the write of the old root no longer holds the list"
            );
        }

        #[test]
        fn a_root_change_fails_the_file_operation_in_flight_with_a_notice() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::a_root_change_fails_the_file_operation_in_flight_with_a_notice") {
                return;
            }
            use crate::explorer_file_ops::OpsEnv;
            let mut bench = ready_bench();
            let root = bench.root.clone();
            bench
                .workbench
                .remote
                .as_mut()
                .unwrap()
                .workspace
                .load_directory(root.clone())
                .unwrap();
            pump_until(&mut bench, |bench, frame| {
                if let Some(frame) = frame {
                    if let Operation::List { path } = &frame.operation {
                        bench.reply(&frame, listed(path));
                    }
                }
                bench
                    .workbench
                    .remote
                    .as_ref()
                    .unwrap()
                    .workspace
                    .projection()
                    .directories
                    .get(&root)
                    .is_some_and(|directory| {
                        directory.freshness == crate::remote_workspace::Freshness::Current
                    })
            });
            let ctx = egui::Context::default();
            crate::theme::install(&ctx);
            let layout = crate::theme::Layout::for_window(900.0, 600.0);
            let mut painted = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(420.0, 600.0),
                    )),
                    ..Default::default()
                },
                |ui| {
                    bench.workbench.remote_explorer_ui(
                        ui,
                        &root,
                        &layout,
                        egui::Id::unique("bench-explorer"),
                        false,
                    );
                },
            );
            painted.textures_delta.clear();
            let env = OpsEnv::for_remote().unwrap();
            let ops = &mut bench.workbench.remote_file_ops;
            ops.begin_new(
                std::path::PathBuf::from("/home/vscode"),
                made_explorer::tree::EntryKind::File,
            );
            ops.set_inline_text("late.txt");
            ops.submit_inline(&env);
            bench.workbench.process_remote_file();
            bench
                .workbench
                .remote
                .as_mut()
                .unwrap()
                .workspace
                .select_root(remote_path("/home/vscode/other"))
                .unwrap();
            pump_until(&mut bench, |bench, frame| {
                if let Some(frame) = frame {
                    if let Operation::RootSelect { path } = &frame.operation {
                        let mut result = root_result(&frame, path);
                        if let Operation::RootResult { generation, .. } = &mut result {
                            *generation += 1;
                        }
                        bench.reply(&frame, result);
                    }
                }
                bench.workbench.process_remote_file();
                bench.workbench.remote_file_ops.notice().is_some()
            });
            let notice = bench.workbench.remote_file_ops.notice().unwrap().to_owned();
            assert!(
                notice.contains("changed before the server answered"),
                "{notice}"
            );
            assert!(bench.workbench.remote_file_ops.inline().is_none());
        }

        #[test]
        fn a_text_file_on_an_older_helper_says_saving_needs_the_updated_server_helper() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::a_text_file_on_an_older_helper_says_saving_needs_the_updated_server_helper") {
                return;
            }
            use made_remote::protocol::PreviewKind;
            let mut bench = ready_bench();
            bench
                .workbench
                .remote
                .as_mut()
                .unwrap()
                .workspace
                .set_features(crate::remote_workspace::RemoteFeatures::default());
            bench
                .workbench
                .start_remote_file(remote_path("/home/vscode/notes.txt"));
            pump_until(&mut bench, |bench, frame| {
                if let Some(frame) = frame {
                    if let Operation::Preview { path } | Operation::Refresh { path } =
                        &frame.operation
                    {
                        bench.reply(
                            &frame,
                            Operation::PreviewResult {
                                path: path.clone(),
                                kind: PreviewKind::Text,
                                offset: 0,
                                data: Chunk::new(b"hello\n".to_vec()).unwrap(),
                                done: true,
                            },
                        );
                    }
                }
                bench
                    .workbench
                    .remote
                    .as_ref()
                    .unwrap()
                    .workspace
                    .projection()
                    .preview
                    .as_ref()
                    .is_some_and(|preview| preview.kind.is_some())
            });
            let ctx = egui::Context::default();
            crate::theme::install(&ctx);
            let layout = crate::theme::Layout::for_window(900.0, 600.0);
            let mut text = String::new();
            let deadline = Instant::now() + Duration::from_secs(5);
            while !text.contains("hello") && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(5));
                let raw = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(900.0, 600.0),
                    )),
                    ..Default::default()
                };
                let mut output = ctx.run_ui(raw, |ui| {
                    bench.workbench.remote_preview_ui(ui, &layout);
                });
                output.textures_delta.clear();
                text = rendered_text(&output);
                bench.pump();
            }
            assert!(
                text.contains("updated server helper"),
                "the file view says why it cannot save: {text}"
            );
            assert!(text.contains("hello"), "the text still reads: {text}");
            for program in ["OpenCode", "Grok", "Claude"] {
                assert!(!text.contains(program), "{text}");
            }
            // With a helper that can edit, the reason is not there.
            bench
                .workbench
                .remote
                .as_mut()
                .unwrap()
                .workspace
                .set_features(crate::remote_workspace::RemoteFeatures {
                    editing: true,
                    ..Default::default()
                });
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(900.0, 600.0),
                )),
                ..Default::default()
            };
            let output = ctx.run_ui(raw, |ui| {
                bench.workbench.remote_preview_ui(ui, &layout);
            });
            assert!(!rendered_text(&output).contains("updated server helper"));
        }

        fn change_action(side_title: &'static str) -> crate::explorer_view::RemoteExplorerAction {
            crate::explorer_view::RemoteExplorerAction::OpenChange {
                path: remote_path("/home/vscode/src/lib.rs"),
                title: side_title,
                original: None,
                deleted: false,
            }
        }

        #[test]
        fn a_remote_change_opens_as_a_diff_read_on_the_server_and_follows_the_status() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::a_remote_change_opens_as_a_diff_read_on_the_server_and_follows_the_status") {
                return;
            }
            use crate::diff_view::DiffBody;
            use made_remote::protocol::{DiffState, GitRead};
            let mut bench = ready_bench();
            let ctx = egui::Context::default();
            bench
                .workbench
                .apply_remote_actions(&ctx, vec![change_action(crate::worktree::GROUP_CHANGES)]);
            assert!(bench.workbench.remote_diff.is_some());
            let text = "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1 +1,2 @@\n fn a() {}\n+fn b() {}\n";
            let mut reads = 0;
            let answer =
                |bench: &mut RemoteBench, frame: &WireEnvelope, reads: &mut u32| match &frame
                    .operation
                {
                    Operation::DiffRead {
                        side,
                        path,
                        original,
                    } => {
                        *reads += 1;
                        assert_eq!(*side, made_remote::git_diff::DiffSide::WorkingTree);
                        assert_eq!(path, &remote_path("/home/vscode/src/lib.rs"));
                        assert!(original.is_none());
                        bench.reply(
                            frame,
                            Operation::DiffResult {
                                state: DiffState::Text,
                                offset: 0,
                                data: Chunk::new(text.as_bytes().to_vec()).unwrap(),
                                done: true,
                            },
                        );
                    }
                    Operation::GitRead { command } => bench.reply(
                        frame,
                        Operation::GitResult {
                            command: *command,
                            offset: 0,
                            data: Chunk::new(if *command == GitRead::Status {
                                b" M src/lib.rs\0".to_vec()
                            } else {
                                Vec::new()
                            })
                            .unwrap(),
                            done: true,
                        },
                    ),
                    _ => {}
                };
            pump_until(&mut bench, |bench, frame| {
                bench.workbench.process_remote_file();
                if let Some(frame) = frame {
                    answer(bench, &frame, &mut reads);
                }
                matches!(
                    bench
                        .workbench
                        .remote_diff
                        .as_ref()
                        .map(|diff| diff.view.body()),
                    Some(DiffBody::Ready(_))
                )
            });
            assert_eq!(reads, 1);
            // The status read now says something else: the diff is read again.
            bench
                .workbench
                .remote
                .as_mut()
                .unwrap()
                .workspace
                .refresh_git()
                .unwrap();
            pump_until(&mut bench, |bench, frame| {
                bench.workbench.process_remote_file();
                if let Some(frame) = frame {
                    answer(bench, &frame, &mut reads);
                }
                reads >= 2
            });
            assert!(bench.workbench.remote_diff.is_some());
        }

        const DIFF_TEXT: &str = "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1 +1,2 @@\n fn a() {}\n+fn b() {}\n";

        /// Answer Git with `status` and a diff read with its text, counting the
        /// latter. Anything else is left unanswered.
        fn answer_diff(
            bench: &mut RemoteBench,
            frame: &WireEnvelope,
            status: &[u8],
            reads: &mut u32,
        ) {
            match &frame.operation {
                Operation::DiffRead { .. } => {
                    *reads += 1;
                    bench.reply(
                        frame,
                        Operation::DiffResult {
                            state: made_remote::protocol::DiffState::Text,
                            offset: 0,
                            data: Chunk::new(DIFF_TEXT.as_bytes().to_vec()).unwrap(),
                            done: true,
                        },
                    );
                }
                Operation::GitRead { command } => bench.reply(
                    frame,
                    Operation::GitResult {
                        command: *command,
                        offset: 0,
                        data: Chunk::new(match command {
                            made_remote::protocol::GitRead::Status => status.to_vec(),
                            made_remote::protocol::GitRead::ShowToplevel => {
                                b"/home/vscode\n".to_vec()
                            }
                            _ => Vec::new(),
                        })
                        .unwrap(),
                        done: true,
                    },
                ),
                _ => {}
            }
        }

        /// Git's status is read, with no refresh of it under way.
        fn status_is_current(bench: &RemoteBench) -> bool {
            let projection = bench.workbench.remote_workspace().unwrap().projection();
            projection.git.iter().any(|git| {
                git.command == made_remote::protocol::GitRead::Status
                    && git.freshness == crate::remote_workspace::Freshness::Current
            })
        }

        /// Pump until Git is read and the diff shown under it, with nothing
        /// left to read. Whether it was marked out of date on the way.
        fn settle_diff(bench: &mut RemoteBench, status: &[u8], reads: &mut u32) -> bool {
            let mut marked = false;
            pump_until(bench, |bench, frame| {
                bench.workbench.process_remote_file();
                if let Some(frame) = frame {
                    answer_diff(bench, &frame, status, reads);
                    return false;
                }
                let current = status_is_current(bench);
                let diff = bench.workbench.remote_diff.as_ref().unwrap();
                marked |= diff.view.is_refreshing();
                current && diff.reading.is_none() && diff.due.is_none()
            });
            marked
        }

        /// Reading the status again empties it meanwhile: that is no change.
        #[test]
        fn a_remote_diff_is_marked_and_reread_only_when_something_changed() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::a_remote_diff_is_marked_and_reread_only_when_something_changed") {
                return;
            }
            let mut bench = ready_bench();
            let ctx = egui::Context::default();
            bench
                .workbench
                .apply_remote_actions(&ctx, vec![change_action(crate::worktree::GROUP_CHANGES)]);
            let git = |bench: &mut RemoteBench| {
                bench
                    .workbench
                    .remote_workspace_mut()
                    .unwrap()
                    .refresh_git()
                    .unwrap();
            };
            let mut reads = 0;
            let before = b" M src/lib.rs\0";
            git(&mut bench);
            assert!(!settle_diff(&mut bench, before, &mut reads));
            let settled = reads;
            assert!((1..=2).contains(&settled), "{settled} reads to open it");
            for _ in 0..5 {
                git(&mut bench);
                assert!(
                    !settle_diff(&mut bench, before, &mut reads),
                    "nothing changed"
                );
            }
            assert_eq!(reads, settled);
            // A status Git could not read says nothing either.
            git(&mut bench);
            pump_until(&mut bench, |bench, frame| {
                bench.workbench.process_remote_file();
                if let Some(frame) = &frame {
                    if matches!(frame.operation, Operation::GitRead { .. }) {
                        bench.reply(
                            frame,
                            Operation::Error {
                                code: ErrorCode::Unavailable,
                            },
                        );
                    }
                }
                let projection = bench.workbench.remote_workspace().unwrap().projection();
                projection.git.iter().all(|git| {
                    matches!(
                        git.freshness,
                        crate::remote_workspace::Freshness::Unavailable(_)
                    )
                })
            });
            git(&mut bench);
            assert!(!settle_diff(&mut bench, before, &mut reads));
            assert_eq!(reads, settled);
            // What may have changed is checked without saying it did.
            bench
                .workbench
                .remote_workspace_mut()
                .unwrap()
                .note_written()
                .unwrap();
            git(&mut bench);
            assert!(!settle_diff(&mut bench, before, &mut reads));
            assert_eq!(reads, settled + 1);
            // A status that differs marks it until it is read again.
            git(&mut bench);
            assert!(settle_diff(&mut bench, b"MM src/lib.rs\0", &mut reads));
            assert_eq!(reads, settled + 2);
            let diff = bench.workbench.remote_diff.as_ref().unwrap();
            assert!(!diff.view.is_refreshing());
        }

        /// A reread that cannot be sent, or whose answer never comes, is asked
        /// for again: the diff does not stay marked out of date.
        #[test]
        fn a_refused_or_lost_reread_of_a_remote_diff_is_tried_again() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::a_refused_or_lost_reread_of_a_remote_diff_is_tried_again") {
                return;
            }
            let mut bench = ready_bench();
            let ctx = egui::Context::default();
            bench
                .workbench
                .apply_remote_actions(&ctx, vec![change_action(crate::worktree::GROUP_CHANGES)]);
            let mut reads = 0;
            let status = b" M src/lib.rs\0";
            bench
                .workbench
                .remote_workspace_mut()
                .unwrap()
                .refresh_git()
                .unwrap();
            settle_diff(&mut bench, status, &mut reads);
            let settled = reads;

            // The request budget is spent when the change is seen.
            let mut held = Vec::new();
            let workspace = bench.workbench.remote_workspace_mut().unwrap();
            for n in 0.. {
                match workspace.load_directory(remote_path(&format!("/home/vscode/d{n}"))) {
                    Ok(id) => held.push(id),
                    Err(error) => {
                        assert_eq!(error, made_remote::protocol::ProtocolError::Limit);
                        break;
                    }
                }
            }
            bench.workbench.remote_diff.as_mut().unwrap().status = Some(0);
            for _ in 0..3 {
                bench.workbench.process_remote_file();
                let diff = bench.workbench.remote_diff.as_ref().unwrap();
                assert!(diff.view.is_refreshing(), "marked out of date");
                assert!(diff.reading.is_none(), "there is no room to ask");
            }
            let workspace = bench.workbench.remote_workspace_mut().unwrap();
            for id in held {
                workspace.cancel(id);
            }
            settle_diff(&mut bench, status, &mut reads);
            let diff = bench.workbench.remote_diff.as_ref().unwrap();
            assert!(!diff.view.is_refreshing());
            assert_eq!(reads, settled + 1);

            // Sent, and never answered.
            bench.workbench.remote_diff.as_mut().unwrap().status = Some(0);
            bench.workbench.process_remote_file();
            let diff = bench.workbench.remote_diff.as_ref().unwrap();
            let lost = diff.reading.expect("asked for");
            assert!(diff.view.is_refreshing());
            assert!(bench.workbench.remote_workspace_mut().unwrap().cancel(lost));
            settle_diff(&mut bench, status, &mut reads);
            let diff = bench.workbench.remote_diff.as_ref().unwrap();
            assert!(!diff.view.is_refreshing());
            assert_eq!(reads, settled + 2);
        }

        /// An open diff that is settled over `status`, and the reads it took.
        fn settled_diff(status: &[u8]) -> (RemoteBench, u32) {
            let mut bench = ready_bench();
            let ctx = egui::Context::default();
            bench
                .workbench
                .apply_remote_actions(&ctx, vec![change_action(crate::worktree::GROUP_CHANGES)]);
            let mut reads = 0;
            refresh_status(&mut bench);
            settle_diff(&mut bench, status, &mut reads);
            (bench, reads)
        }

        /// Why the open diff shows nothing.
        fn unread_diff(bench: &RemoteBench) -> Option<&str> {
            match bench.workbench.remote_diff.as_ref().unwrap().view.body() {
                crate::diff_view::DiffBody::Unavailable(reason) => Some(reason),
                _ => None,
            }
        }

        fn refresh_status(bench: &mut RemoteBench) {
            let workspace = bench.workbench.remote_workspace_mut().unwrap();
            workspace.refresh_git().unwrap();
        }

        /// What is due to a tab that is not shown is kept, not asked for: shown
        /// again, it asks once, marked out of date from its first frame on.
        #[test]
        fn a_remote_diff_of_a_hidden_tab_is_read_once_when_it_is_shown() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::a_remote_diff_of_a_hidden_tab_is_read_once_when_it_is_shown") {
                return;
            }
            let (before, after) = (b" M src/lib.rs\0", b"MM src/lib.rs\0");
            let (mut bench, mut reads) = settled_diff(before);
            let settled = reads;
            let write = |bench: &mut RemoteBench| {
                let workspace = bench.workbench.remote_workspace_mut().unwrap();
                workspace.note_written().unwrap();
            };
            let idle = |bench: &mut RemoteBench, status: &[u8], reads: &mut u32| {
                for _ in 0..10 {
                    bench.pump();
                    bench.workbench.process_remote_file();
                    for frame in bench.take_written() {
                        answer_diff(bench, &frame, status, reads);
                    }
                    thread::sleep(Duration::from_millis(5));
                }
            };
            let refreshing = |bench: &RemoteBench| {
                let diff = bench.workbench.remote_diff.as_ref().unwrap();
                diff.view.is_refreshing()
            };
            // What may have changed is read once, and is not said to have.
            bench.workbench.set_visible(false);
            for _ in 0..10 {
                write(&mut bench);
                idle(&mut bench, before, &mut reads);
                assert_eq!(reads, settled);
                assert!(!refreshing(&bench));
            }
            bench.workbench.set_visible(true);
            assert!(!settle_diff(&mut bench, before, &mut reads));
            idle(&mut bench, before, &mut reads);
            assert_eq!(reads, settled + 1);

            // What changed is marked before it is shown, until it is read.
            bench.workbench.set_visible(false);
            refresh_status(&mut bench);
            let deadline = Instant::now() + Duration::from_secs(5);
            while !refreshing(&bench) {
                assert!(Instant::now() < deadline);
                idle(&mut bench, after, &mut reads);
            }
            idle(&mut bench, after, &mut reads);
            assert_eq!(reads, settled + 1);
            bench.workbench.set_visible(true);
            assert!(refreshing(&bench));
            settle_diff(&mut bench, after, &mut reads);
            idle(&mut bench, after, &mut reads);
            assert!(!refreshing(&bench));
            assert_eq!(reads, settled + 2);

            // A status that is only read when the tab is shown is part of it.
            bench.workbench.set_visible(false);
            write(&mut bench);
            idle(&mut bench, before, &mut reads);
            bench.workbench.set_visible(true);
            assert!(settle_diff(&mut bench, before, &mut reads));
            idle(&mut bench, before, &mut reads);
            assert_eq!(reads, settled + 3);

            // A repository that changes all the time does not hold it up: one
            // read of it is enough.
            bench.workbench.set_visible(false);
            bench.workbench.process_remote_file();
            write(&mut bench);
            bench.workbench.set_visible(true);
            refresh_status(&mut bench);
            bench.workbench.process_remote_file();
            let diff = bench.workbench.remote_diff.as_ref().unwrap();
            assert!(diff.awaits_git.is_some());
            pump_until(&mut bench, |bench, frame| {
                write(bench);
                bench.workbench.process_remote_file();
                if let Some(frame) = frame {
                    answer_diff(bench, &frame, before, &mut reads);
                }
                reads > settled + 3
            });
        }

        /// A read the server does not answer in time is a failure, and is not
        /// asked for over and over: the safety net waits, longer each time, and
        /// after two in a row so does a change. A lost connection is no timeout.
        #[test]
        fn a_remote_diff_that_times_out_fails_and_rests() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::a_remote_diff_that_times_out_fails_and_rests") {
                return;
            }
            use crate::remote_workspace::DiffDue;
            let (mut bench, mut reads) = settled_diff(b" M src/lib.rs\0");
            // Whether a read is asked for now, for this reason.
            let asks = |bench: &mut RemoteBench, due: DiffDue| {
                bench.workbench.remote_diff.as_mut().unwrap().due = Some(due);
                bench.workbench.process_remote_file();
                let diff = bench.workbench.remote_diff.as_ref().unwrap();
                diff.reading.is_some()
            };
            let time_out = |bench: &mut RemoteBench| {
                // What came up while it was read waits too.
                bench.workbench.remote_diff.as_mut().unwrap().due = Some(DiffDue::Changed);
                let workspace = bench.workbench.remote_workspace_mut().unwrap();
                workspace
                    .expire(Instant::now() + made_remote::protocol::RPC_BOUND)
                    .unwrap();
                for _ in 0..3 {
                    bench.workbench.process_remote_file();
                    let diff = bench.workbench.remote_diff.as_ref().unwrap();
                    assert!(diff.reading.is_none(), "not asked again by itself");
                    assert!(!diff.view.is_refreshing());
                }
            };
            let rest = |bench: &RemoteBench| {
                let diff = bench.workbench.remote_diff.as_ref().unwrap();
                let until = diff.rest_until.unwrap();
                until.saturating_duration_since(Instant::now())
            };
            let rested = |bench: &mut RemoteBench| {
                let diff = bench.workbench.remote_diff.as_mut().unwrap();
                diff.rest_until = Some(Instant::now());
            };
            assert_eq!(unread_diff(&bench), None);
            assert!(asks(&mut bench, DiffDue::Changed));
            time_out(&mut bench);
            assert_eq!(unread_diff(&bench), Some(DIFF_UNREAD));
            assert!(rest(&bench) > Duration::from_secs(25));
            assert!(!asks(&mut bench, DiffDue::Routine), "the net waits");
            // A change reads it at once ...
            assert!(asks(&mut bench, DiffDue::Check));
            time_out(&mut bench);
            // ... once: after that it waits like the safety net, not forever.
            assert!(rest(&bench) > Duration::from_secs(55));
            for due in [DiffDue::Routine, DiffDue::Check, DiffDue::Changed] {
                assert!(!asks(&mut bench, due));
            }
            let diff = bench.workbench.remote_diff.as_ref().unwrap();
            assert!(!diff.view.is_refreshing());
            rested(&mut bench);
            assert!(asks(&mut bench, DiffDue::Routine));
            for _ in 0..20 {
                time_out(&mut bench);
                rested(&mut bench);
                assert!(asks(&mut bench, DiffDue::Routine));
            }
            time_out(&mut bench);
            assert!(rest(&bench) <= DIFF_REST_MAX);
            assert!(!asks(&mut bench, DiffDue::Check));

            // An answer ends it.
            rested(&mut bench);
            assert!(asks(&mut bench, DiffDue::Check));
            refresh_status(&mut bench);
            settle_diff(&mut bench, b" M src/lib.rs\0", &mut reads);
            assert_eq!(unread_diff(&bench), None);
            assert!(asks(&mut bench, DiffDue::Routine));
            time_out(&mut bench);
            assert!(asks(&mut bench, DiffDue::Changed));
            time_out(&mut bench);
            assert!(!asks(&mut bench, DiffDue::Changed));

            // A new connection asks at once, also for a read it was lost with.
            let features = bench
                .workbench
                .remote_workspace()
                .unwrap()
                .features()
                .unwrap();
            // What it shows stays meanwhile.
            let diff = bench.workbench.remote_diff.as_mut().unwrap();
            diff.view
                .apply(made_remote::git_diff::GitDiffRead::TooLarge);
            for epoch in [98, 99] {
                let workspace = bench.workbench.remote_workspace_mut().unwrap();
                workspace.disconnect();
                for _ in 0..3 {
                    bench.workbench.process_remote_file();
                }
                assert_eq!(unread_diff(&bench), None);
                let workspace = bench.workbench.remote_workspace_mut().unwrap();
                workspace.reattach(epoch).unwrap();
                workspace.set_features(features);
                bench.workbench.process_remote_file();
                let diff = bench.workbench.remote_diff.as_ref().unwrap();
                assert!(diff.reading.is_some(), "epoch {epoch}");
            }
        }

        /// Select `root` as the tab's and answer it, with every Git and diff
        /// read. Answers how many diff reads were sent.
        fn move_root(bench: &mut RemoteBench, root: &RemotePath) -> u32 {
            let workspace = bench.workbench.remote_workspace_mut().unwrap();
            workspace.select_root(root.clone()).unwrap();
            let mut reads = 0;
            // Asked for with the answer pending: it would be dropped with it.
            for _ in 0..3 {
                bench.workbench.process_remote_file();
            }
            pump_until(bench, |bench, frame| {
                bench.workbench.process_remote_file();
                if let Some(frame) = frame {
                    if matches!(frame.operation, Operation::RootSelect { .. }) {
                        assert_eq!(reads, 0, "the root is being changed");
                        let mut answer = root_result(&frame, root);
                        if let Operation::RootResult { generation, .. } = &mut answer {
                            *generation += 1;
                        }
                        bench.reply(&frame, answer);
                    } else {
                        answer_diff(bench, &frame, b" M src/lib.rs\0", &mut reads);
                    }
                    return false;
                }
                let workspace = bench.workbench.remote_workspace().unwrap();
                workspace.root_settled() && status_is_current(bench)
            });
            for _ in 0..20 {
                bench.pump();
                bench.workbench.process_remote_file();
                for frame in bench.take_written() {
                    answer_diff(bench, &frame, b" M src/lib.rs\0", &mut reads);
                }
                thread::sleep(Duration::from_millis(5));
            }
            reads
        }

        /// A root change closes an open diff, as it does locally: nothing of it
        /// is kept, read or applied under the new root, whether the file is in
        /// it or not, nor when the old one is back.
        #[test]
        fn a_root_change_clears_a_remote_diff_and_drops_its_late_answer() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::a_root_change_clears_a_remote_diff_and_drops_its_late_answer") {
                return;
            }
            let home = remote_path("/home/vscode");
            let outside = remote_path("/home/other");
            let inside = remote_path("/home/vscode/src");
            let (mut bench, _) = settled_diff(b" M src/lib.rs\0");
            let ctx = egui::Context::default();
            crate::theme::install(&ctx);
            for other in [outside, inside] {
                assert!(bench.workbench.remote_has_preview());
                // A read is in flight, and one after it is due, and rests.
                let diff = bench.workbench.remote_diff.as_mut().unwrap();
                diff.timeouts = 5;
                diff.due = Some(crate::remote_workspace::DiffDue::Changed);
                bench.workbench.process_remote_file();
                let mut late = None;
                pump_until(&mut bench, |_, frame| {
                    late = frame.filter(|f| matches!(f.operation, Operation::DiffRead { .. }));
                    late.is_some()
                });
                let late = late.unwrap();
                let workspace = bench.workbench.remote_workspace_mut().unwrap();
                workspace.note_written().unwrap();

                assert_eq!(move_root(&mut bench, &other), 0);
                assert!(bench.workbench.remote_diff.is_none());
                assert!(!bench.workbench.remote_has_preview());
                let mut surface = PreviewUiAction::None;
                let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                    let layout = crate::theme::Layout::for_window(900.0, 600.0);
                    surface = bench.workbench.remote_preview_ui(ui, &layout);
                });
                output.textures_delta.clear();
                assert_eq!(surface, PreviewUiAction::Close);
                // The late answer names a request nobody waits for.
                let workspace = bench.workbench.remote_workspace_mut().unwrap();
                assert!(workspace
                    .accept(WireEnvelope::new(
                        late.identity.clone(),
                        late.request_id,
                        Operation::DiffResult {
                            state: made_remote::protocol::DiffState::Text,
                            offset: 0,
                            data: Chunk::new(DIFF_TEXT.as_bytes().to_vec()).unwrap(),
                            done: true,
                        },
                    ))
                    .is_err());
                assert_eq!(workspace.take_diff_due(), None);
                // Nor does a change of the file it showed say anything.
                workspace.note_written().unwrap();
                assert_eq!(workspace.take_diff_due(), None);

                // The old root is back, and the diff is when it is opened.
                assert_eq!(move_root(&mut bench, &home), 0);
                assert!(bench.workbench.remote_diff.is_none());
                bench.workbench.apply_remote_actions(
                    &ctx,
                    vec![change_action(crate::worktree::GROUP_CHANGES)],
                );
                let mut reads = 0;
                settle_diff(&mut bench, b" M src/lib.rs\0", &mut reads);
                assert!(reads >= 1);
                let diff = bench.workbench.remote_diff.as_ref().unwrap();
                assert_eq!((diff.timeouts, diff.rest_until), (0, None));
                assert!(matches!(
                    diff.view.body(),
                    crate::diff_view::DiffBody::Ready(_)
                ));
            }
            // The same folder selected again is no change: what it shows is
            // read again.
            assert!(move_root(&mut bench, &home) >= 1);
            let diff = bench.workbench.remote_diff.as_ref().unwrap();
            assert!(!diff.view.is_refreshing());
            assert_eq!(unread_diff(&bench), None);
        }

        #[test]
        fn a_diff_on_an_older_helper_says_it_needs_the_updated_server_helper() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::a_diff_on_an_older_helper_says_it_needs_the_updated_server_helper") {
                return;
            }
            use crate::diff_view::DiffBody;
            let mut bench = ready_bench();
            bench
                .workbench
                .remote
                .as_mut()
                .unwrap()
                .workspace
                .set_features(crate::remote_workspace::RemoteFeatures::default());
            let ctx = egui::Context::default();
            bench
                .workbench
                .apply_remote_actions(&ctx, vec![change_action(crate::worktree::GROUP_STAGED)]);
            let diff = bench
                .workbench
                .remote_diff
                .as_ref()
                .expect("the diff card opens");
            assert!(matches!(
                diff.view.body(),
                DiffBody::Unavailable(reason) if reason == crate::remote_workspace::NEEDS_UPDATED_HELPER
            ));
            bench.pump();
            assert!(!bench
                .take_written()
                .iter()
                .any(|frame| matches!(frame.operation, Operation::DiffRead { .. })));
        }

        #[test]
        fn a_branch_write_is_followed_by_status_reads_until_git_finishes_and_the_list_is_read_again(
        ) {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::a_branch_write_is_followed_by_status_reads_until_git_finishes_and_the_list_is_read_again") {
                return;
            }
            use made_remote::git_branch::{BranchOutcome, BranchWrite};
            use made_remote::protocol::WriteState;
            let mut bench = ready_bench();
            bench.workbench.remote_branches.open();
            let mut statuses = 0;
            let mut listed = 0;
            let mut started = false;
            pump_until(&mut bench, |bench, frame| {
                bench.workbench.sync_remote_branches();
                if let Some(frame) = frame {
                    match &frame.operation {
                        Operation::BranchRead => {
                            listed += 1;
                            let read = made_remote::git_branch::BranchListRead::Ready(
                                made_remote::git_branch::BranchList {
                                    current: Some("main".into()),
                                    locals: vec![made_remote::git_branch::LocalBranch {
                                        name: "main".into(),
                                        upstream: None,
                                    }],
                                    remotes: vec![],
                                },
                            );
                            bench.reply(
                                &frame,
                                Operation::BranchListResult {
                                    offset: 0,
                                    data: Chunk::new(serde_json::to_vec(&read).unwrap()).unwrap(),
                                    done: true,
                                },
                            );
                            if !started {
                                started = true;
                                bench
                                    .workbench
                                    .remote
                                    .as_mut()
                                    .unwrap()
                                    .workspace
                                    .start_branch_write(BranchWrite::Switch { name: "dev".into() })
                                    .unwrap();
                            }
                        }
                        Operation::BranchWriteStart { .. } => bench.reply(
                            &frame,
                            Operation::BranchWriteStarted {
                                write_id: 4,
                                fresh: true,
                            },
                        ),
                        Operation::BranchWriteStatus { write_id } => {
                            statuses += 1;
                            assert_eq!(*write_id, 4);
                            let state = if statuses < 2 {
                                WriteState::Running
                            } else {
                                WriteState::Finished {
                                    outcome: BranchOutcome::Done,
                                }
                            };
                            bench.reply(&frame, Operation::BranchWriteState { write_id: 4, state });
                        }
                        _ => {}
                    }
                }
                // Done, and the branches were read again after it.
                statuses >= 2 && listed >= 2
            });
            assert!(bench
                .workbench
                .remote
                .as_ref()
                .unwrap()
                .client
                .as_ref()
                .unwrap()
                .is_connected());
            assert!(bench
                .workbench
                .remote
                .as_ref()
                .unwrap()
                .workspace
                .projection()
                .branch_write
                .is_none());
        }

        /// Scenario `Older companion without branch support`, the branch list: it
        /// opens from the head line, says in words that name no program why it
        /// is empty, and the server is asked nothing it cannot decode.
        #[test]
        fn the_branch_list_of_an_older_helper_says_it_needs_the_updated_server_helper() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::the_branch_list_of_an_older_helper_says_it_needs_the_updated_server_helper") {
                return;
            }
            use made_remote::protocol::GitRead;
            let mut bench = remote_bench();
            let attach = bench.attach();
            bench.send(WireEnvelope::new(
                bench.identity.clone(),
                attach,
                Operation::Attached,
            ));
            bench.send(WireEnvelope::new(
                bench.identity.clone(),
                attach,
                Operation::TerminalOutput {
                    data: Chunk::new(b"live".to_vec()).unwrap(),
                    done: true,
                },
            ));
            let root = bench.root.clone();
            let scope = egui::Id::unique("bench-explorer");
            let head = crate::branch_switcher::BranchIds::new(scope).head();
            let ctx = egui::Context::default();
            crate::theme::install(&ctx);
            let layout = crate::theme::Layout::for_window(900.0, 600.0);
            let mut seen = Vec::new();
            let mut tick = |bench: &mut RemoteBench| {
                bench.workbench.tick_remote(&ctx);
                for frame in bench.take_written() {
                    seen.push(frame.operation.clone());
                    let reply = match &frame.operation {
                        Operation::GitRead { command } => Operation::GitResult {
                            command: *command,
                            offset: 0,
                            data: Chunk::new(
                                match command {
                                    GitRead::ShowToplevel => &b"/home/vscode\n"[..],
                                    GitRead::Branch => b"main\n",
                                    GitRead::GitDir | GitRead::CommonDir => b"/home/vscode/.git\n",
                                    GitRead::Status => b" M a.txt\0",
                                    _ => b"x\n",
                                }
                                .to_vec(),
                            )
                            .unwrap(),
                            done: true,
                        },
                        Operation::RootValidate { path } => {
                            bench.reply(&frame, root_result(&frame, path));
                            continue;
                        }
                        Operation::List { path } => {
                            bench.reply(&frame, listed(path));
                            continue;
                        }
                        Operation::Watch { path } => Operation::Changed { path: path.clone() },
                        Operation::SessionState | Operation::GrokState => Operation::Error {
                            code: ErrorCode::Unavailable,
                        },
                        // What an older helper says of itself: no flag at all.
                        Operation::Capabilities => Operation::CapabilitiesResult {
                            capabilities: serde_json::from_value(serde_json::json!({
                                "target": "LinuxX64",
                                "tmux": false,
                                "opencode": false,
                                "shell_cwd": false,
                                "helper_version": "0.1.0",
                            }))
                            .unwrap(),
                        },
                        _ => continue,
                    };
                    bench.reply(&frame, reply);
                }
                thread::sleep(Duration::from_millis(5));
            };
            for _ in 0..600 {
                tick(&mut bench);
                let workspace = &bench.workbench.remote.as_ref().unwrap().workspace;
                if workspace.features().is_some() && workspace.projection().git_view.is_some() {
                    break;
                }
            }
            let workspace = &mut bench.workbench.remote.as_mut().unwrap().workspace;
            assert_eq!(
                workspace.features(),
                Some(crate::remote_workspace::RemoteFeatures::default())
            );
            workspace.set_mode(crate::remote_workspace::ExplorerMode::Git);
            let mut time = 1.0;
            let mut paint = |bench: &mut RemoteBench, events: Vec<egui::Event>| {
                time += 0.05;
                let raw = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(420.0, 600.0),
                    )),
                    time: Some(time),
                    events,
                    ..Default::default()
                };
                let mut painted = ctx.run_ui(raw, |ui| {
                    bench
                        .workbench
                        .remote_explorer_ui(ui, &root, &layout, scope, false);
                });
                painted.textures_delta.clear();
                rendered_text(&painted)
            };
            let text = paint(&mut bench, vec![]);
            assert!(text.contains("a.txt"), "the git view works: {text}");
            assert!(!text.contains(crate::remote_workspace::NEEDS_UPDATED_HELPER));
            let at = ctx
                .read_response(head)
                .expect("the head line")
                .rect
                .center();
            let button = |pressed| egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            paint(&mut bench, vec![egui::Event::PointerMoved(at)]);
            paint(&mut bench, vec![button(true)]);
            paint(&mut bench, vec![button(false)]);
            for _ in 0..20 {
                tick(&mut bench);
            }
            paint(&mut bench, vec![]);
            let text = paint(&mut bench, vec![]);
            assert!(bench.workbench.remote_branches.is_open());
            assert!(
                text.contains("This needs the updated server helper."),
                "{text}"
            );
            for _ in 0..20 {
                tick(&mut bench);
            }
            assert!(
                !seen.iter().any(|operation| matches!(
                    operation,
                    Operation::BranchRead
                        | Operation::BranchWriteStart { .. }
                        | Operation::BranchWriteStatus { .. }
                        | Operation::WriteQuery
                        | Operation::DiscardBegin { .. }
                )),
                "an operation the helper cannot decode was sent: {seen:?}"
            );
        }

        /// Undo in the remote git view, through the real pump and client: it is
        /// painted, asked, recorded and confirmed, it holds the branch list, a
        /// key typed meanwhile goes out beside it, and its effect is read again.
        #[test]
        fn undo_of_a_remote_row_is_painted_confirmed_and_shares_the_write_gate() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::undo_of_a_remote_row_is_painted_confirmed_and_shares_the_write_gate") {
                return;
            }
            use crate::git_discard_view::{DiscardIds, Section, UNDO_ALL_LABEL};
            use made_remote::protocol::{
                discard_part, discard_parts, DiscardAnswer, DiscardJobState, DiscardVerb, GitPath,
                GitRead, OutcomeWire, PathAnswer,
            };
            use made_terminal::TerminalTransport as _;

            #[derive(Default)]
            struct Server {
                job: u64,
                verb: Option<DiscardVerb>,
                answers: std::collections::HashMap<u64, Option<Vec<u8>>>,
                restored: bool,
                held: bool,
                statuses: usize,
                typed: bool,
                begun: Vec<DiscardVerb>,
            }
            impl Server {
                fn answer(&mut self, bench: &RemoteBench, frame: &WireEnvelope) {
                    let reply = match &frame.operation {
                        Operation::GitRead { command } => {
                            let data: &[u8] = match command {
                                GitRead::ShowToplevel => b"/home/vscode\n",
                                GitRead::Branch => b"main\n",
                                GitRead::GitDir | GitRead::CommonDir => b"/home/vscode/.git\n",
                                GitRead::Status if self.restored => b"?? n.txt\0",
                                GitRead::Status => b" M a.txt\0?? n.txt\0",
                                _ => b"x\n",
                            };
                            self.statuses += usize::from(*command == GitRead::Status);
                            Operation::GitResult {
                                command: *command,
                                offset: 0,
                                data: Chunk::new(data.to_vec()).unwrap(),
                                done: true,
                            }
                        }
                        Operation::RootValidate { path } => {
                            bench.reply(frame, root_result(frame, path));
                            return;
                        }
                        Operation::List { path } => {
                            bench.reply(frame, listed(path));
                            return;
                        }
                        Operation::SessionState | Operation::GrokState => Operation::Error {
                            code: ErrorCode::Unavailable,
                        },
                        Operation::WriteQuery => Operation::WriteRunning { running: None },
                        Operation::Capabilities => Operation::CapabilitiesResult {
                            capabilities: made_remote::protocol::Capabilities {
                                editing: true,
                                media: true,
                                file_ops: true,
                                git_diff: true,
                                git_branches: true,
                                git_discard: true,
                                ..made_remote::protocol::Capabilities::new(
                                    made_remote::protocol::RemoteTarget::LinuxX64,
                                    "test",
                                )
                            },
                        },
                        Operation::Watch { path } => Operation::Changed { path: path.clone() },
                        Operation::DiscardBegin { verb, .. } => {
                            self.verb = Some(*verb);
                            self.begun.push(*verb);
                            Operation::Ack
                        }
                        Operation::DiscardChunk { .. } => Operation::Ack,
                        Operation::DiscardStart { .. } => {
                            self.job += 1;
                            let path = GitPath::new(b"a.txt".to_vec()).unwrap();
                            let answer = match self.verb.take().unwrap() {
                                DiscardVerb::Submodules => {
                                    DiscardAnswer::Submodules { paths: vec![] }
                                }
                                DiscardVerb::Record => DiscardAnswer::Recorded {
                                    records: vec![serde_json::from_value(serde_json::json!({
                                        "s": crate::worktree::RecordedState::unreadable(),
                                        "k": String::from(
                                            GitPath::new(b"0123456789abcdef".to_vec()).unwrap()
                                        ),
                                    }))
                                    .unwrap()],
                                },
                                DiscardVerb::Restore => {
                                    self.held = true;
                                    DiscardAnswer::Written {
                                        results: vec![PathAnswer {
                                            path,
                                            result: OutcomeWire::Done,
                                        }],
                                        message: None,
                                    }
                                }
                                other => panic!("{other:?}"),
                            };
                            let bytes = (!self.held).then(|| answer.encode().unwrap());
                            if self.held {
                                self.answers.insert(0, Some(answer.encode().unwrap()));
                            }
                            self.answers.insert(self.job, bytes);
                            Operation::DiscardStarted {
                                job_id: self.job,
                                fresh: true,
                            }
                        }
                        Operation::DiscardStatus { job_id } => Operation::DiscardState {
                            job_id: *job_id,
                            state: match &self.answers[job_id] {
                                Some(bytes) => DiscardJobState::Finished {
                                    parts: discard_parts(bytes.len() as u64),
                                    total: bytes.len() as u64,
                                },
                                None => DiscardJobState::Running,
                            },
                        },
                        Operation::DiscardRead { job_id, part } => Operation::DiscardPart {
                            job_id: *job_id,
                            part: *part,
                            data: discard_part(self.answers[job_id].as_ref().unwrap(), *part)
                                .unwrap(),
                        },
                        Operation::TerminalInput { data } => {
                            self.typed |= data.as_bytes() == b"k";
                            return;
                        }
                        _ => return,
                    };
                    bench.reply(frame, reply);
                }

                /// Write nothing any more: what is held is answered.
                fn release(&mut self) {
                    let answer = self.answers.remove(&0).unwrap();
                    self.answers.insert(self.job, answer);
                    self.restored = true;
                }
            }

            let mut bench = remote_bench();
            let attach = bench.attach();
            bench.send(WireEnvelope::new(
                bench.identity.clone(),
                attach,
                Operation::Attached,
            ));
            bench.send(WireEnvelope::new(
                bench.identity.clone(),
                attach,
                Operation::TerminalOutput {
                    data: Chunk::new(b"live".to_vec()).unwrap(),
                    done: true,
                },
            ));
            let mut server = Server::default();
            let root = bench.root.clone();
            let scope = egui::Id::unique("bench-explorer");
            let ids = DiscardIds::new(scope);
            let ctx = egui::Context::default();
            crate::theme::install(&ctx);
            let layout = crate::theme::Layout::for_window(900.0, 600.0);
            let mut time = 1.0;
            let mut frame = |bench: &mut RemoteBench, events: Vec<egui::Event>| {
                time += 0.05;
                let raw = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(420.0, 600.0),
                    )),
                    time: Some(time),
                    events,
                    ..Default::default()
                };
                let mut painted = ctx.run_ui(raw, |ui| {
                    bench
                        .workbench
                        .remote_explorer_ui(ui, &root, &layout, scope, false);
                    let body = ui.max_rect();
                    bench
                        .workbench
                        .remote_discard_dialog_ui(ui, body, &layout, scope);
                });
                painted.textures_delta.clear();
                rendered_text(&painted)
            };
            let run = |bench: &mut RemoteBench, server: &mut Server| {
                for _ in 0..40 {
                    bench.workbench.tick_remote(&ctx);
                    for frame in bench.take_written() {
                        server.answer(bench, &frame);
                    }
                    thread::sleep(Duration::from_millis(5));
                }
            };
            let button = |at: egui::Pos2, pressed: bool| egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            for _ in 0..20 {
                run(&mut bench, &mut server);
                if bench
                    .workbench
                    .remote_discards
                    .rows()
                    .iter()
                    .any(|row| row.section == Section::Changes && row.offers_undo())
                {
                    break;
                }
            }
            bench
                .workbench
                .remote
                .as_mut()
                .unwrap()
                .workspace
                .set_mode(crate::remote_workspace::ExplorerMode::Git);
            let row = bench
                .workbench
                .remote_discards
                .rows()
                .iter()
                .find(|row| row.section == Section::Changes)
                .expect("the row of a.txt")
                .clone();
            assert!(row.offers_undo());
            let text = frame(&mut bench, vec![]);
            assert!(text.contains("a.txt"), "{text}");
            assert!(
                ctx.read_response(ids.undo_all()).is_some(),
                "{UNDO_ALL_LABEL}"
            );
            assert!(
                ctx.read_response(ids.undo(&row.row_ref())).is_none(),
                "only on hover or focus"
            );
            let row_rect = ctx
                .read_response(scope.with((Section::Changes.title(), 0_usize)))
                .unwrap()
                .rect;
            let hover = egui::pos2(row_rect.left() + 60.0, row_rect.center().y);
            frame(&mut bench, vec![egui::Event::PointerMoved(hover)]);
            frame(&mut bench, vec![]);
            let undo = ctx.read_response(ids.undo(&row.row_ref())).unwrap().rect;
            frame(&mut bench, vec![egui::Event::PointerMoved(undo.center())]);
            frame(&mut bench, vec![button(undo.center(), true)]);
            frame(&mut bench, vec![button(undo.center(), false)]);
            let text = frame(&mut bench, vec![]);
            assert!(text.contains("Discard changes to a.txt?"), "{text}");
            assert!(
                bench.workbench.remote_diff.is_none(),
                "the row was not activated"
            );
            let confirm = ids.confirm(&row.row_ref());
            let at = ctx.read_response(confirm).unwrap().rect.center();
            let press = |bench: &mut RemoteBench,
                         frame: &mut dyn FnMut(&mut RemoteBench, Vec<egui::Event>) -> String| {
                frame(bench, vec![egui::Event::PointerMoved(at)]);
                frame(bench, vec![button(at, true)]);
                frame(bench, vec![button(at, false)]);
            };
            // Before the server recorded the file there is nothing to confirm.
            for _ in 0..20 {
                frame(&mut bench, vec![]);
            }
            press(&mut bench, &mut frame);
            assert!(!bench.workbench.remote_discards.model().is_busy());
            run(&mut bench, &mut server);
            assert!(!server.begun.contains(&DiscardVerb::Restore));
            // Right after the answer it does not act yet.
            press(&mut bench, &mut frame);
            assert!(!bench.workbench.remote_discards.model().is_busy());
            for _ in 0..20 {
                frame(&mut bench, vec![]);
            }
            press(&mut bench, &mut frame);
            assert!(bench.workbench.remote_discards.model().is_busy());

            // A key goes out while the write is sent and runs.
            let mut terminal = bench
                .workbench
                .remote
                .as_ref()
                .unwrap()
                .client
                .as_ref()
                .unwrap()
                .terminal_transport();
            terminal.write(b"k").unwrap();
            run(&mut bench, &mut server);
            assert!(server.held && server.typed);
            assert!(bench.workbench.remote_branches.is_shared_busy());
            let text = frame(&mut bench, vec![]);
            assert!(text.contains(crate::git_discard_view::WORKING), "{text}");
            let read = server.statuses;
            server.release();
            run(&mut bench, &mut server);
            for _ in 0..200 {
                if server.statuses > read && bench.workbench.remote_discards.rows().len() == 1 {
                    break;
                }
                run(&mut bench, &mut server);
            }
            assert!(!bench.workbench.remote_discards.model().is_busy());
            assert!(!bench.workbench.remote_branches.is_shared_busy());
            assert_eq!(
                bench.workbench.remote_discards.rows().len(),
                1,
                "the changes were read again"
            );
            assert_eq!(
                server
                    .begun
                    .iter()
                    .filter(|verb| verb.write().is_some())
                    .count(),
                1
            );

            // Undo all opens the dialog over the workspace; Escape cancels it.
            let all = ctx.read_response(ids.undo_all()).unwrap().rect.center();
            frame(&mut bench, vec![egui::Event::PointerMoved(all)]);
            frame(&mut bench, vec![button(all, true)]);
            frame(&mut bench, vec![button(all, false)]);
            frame(&mut bench, vec![]);
            let text = frame(&mut bench, vec![]);
            assert!(
                text.contains("Untracked: 1 file deleted permanently on the server"),
                "{text}"
            );
            frame(
                &mut bench,
                vec![egui::Event::Key {
                    key: egui::Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
            assert!(!bench.workbench.remote_discards.model().dialog_open());
            run(&mut bench, &mut server);
            assert!(!server.begun.contains(&DiscardVerb::Delete));
        }

        /// The rendered Markdown and HTML view of a remote tab, through the
        /// tab's real pump and its whole workspace surface.
        mod rendered_documents {
            use super::*;
            use crate::remote_workspace::{NEEDS_UPDATED_HELPER, REASON_CONNECTION_LOST};
            use crate::rendered_view::DocMode;
            use crate::url_open::{CardSurface, UrlCardAction};
            use made_remote::protocol::{
                Capabilities, FileVersionWire, LinkAnswer, MediaState, OwningRoot, PreviewKind,
                RemoteTarget, RPC_BOUND,
            };
            use std::collections::BTreeMap;

            const ROOT: &str = "/home/vscode";

            fn at(relative: &str) -> RemotePath {
                remote_path(&format!("{ROOT}/{relative}"))
            }

            /// A tab with a server that holds `files` and answers links with
            /// `links`, one each, or with nothing.
            struct Docs {
                bench: RemoteBench,
                ctx: egui::Context,
                files: BTreeMap<String, String>,
                read_only: bool,
                capabilities: Capabilities,
                answers_links: bool,
                answers_images: bool,
                links: VecDeque<LinkAnswer>,
                images: BTreeMap<String, Vec<u8>>,
                /// Root checks, and questions what the helper can do, that are
                /// not answered yet.
                held_roots: Option<Vec<WireEnvelope>>,
                asked: Vec<WireEnvelope>,
                sent: Vec<Operation>,
                output: egui::FullOutput,
            }

            fn everything() -> Capabilities {
                Capabilities {
                    editing: true,
                    media: true,
                    file_ops: true,
                    git_diff: true,
                    git_branches: true,
                    git_discard: true,
                    document_image: true,
                    link_resolve: true,
                    ..Capabilities::new(RemoteTarget::LinuxX64, "test")
                }
            }

            impl Docs {
                fn new(files: &[(&str, &str)]) -> Self {
                    let mut bench = ready_bench();
                    bench.workbench.visible = true;
                    let ctx = egui::Context::default();
                    crate::theme::install(&ctx);
                    let mut docs = Self {
                        bench,
                        ctx,
                        files: files
                            .iter()
                            .map(|(name, text)| ((*name).to_owned(), (*text).to_owned()))
                            .collect(),
                        read_only: false,
                        capabilities: everything(),
                        answers_links: true,
                        answers_images: true,
                        links: VecDeque::new(),
                        images: BTreeMap::new(),
                        held_roots: None,
                        asked: Vec::new(),
                        sent: Vec::new(),
                        output: egui::FullOutput::default(),
                    };
                    docs.can(everything());
                    docs
                }

                /// What the helper says it can do.
                fn can(&mut self, capabilities: Capabilities) {
                    self.capabilities = capabilities.clone();
                    self.workspace().set_features(
                        crate::remote_workspace::RemoteFeatures::from_capabilities(&capabilities),
                    );
                }

                fn workspace(&mut self) -> &mut crate::remote_workspace::RemoteWorkspace {
                    &mut self.bench.workbench.remote.as_mut().unwrap().workspace
                }

                fn file(&mut self) -> &mut crate::remote_file_view::RemoteFileView {
                    self.bench.workbench.remote_file.as_mut().unwrap()
                }

                fn answer(&mut self, frame: &WireEnvelope) {
                    let text = |path: &RemotePath, files: &BTreeMap<String, String>| {
                        let relative = path.to_utf8().unwrap().strip_prefix("/home/vscode/");
                        relative.and_then(|name| files.get(name).cloned())
                    };
                    let operation = match &frame.operation {
                        Operation::Preview { path } | Operation::Refresh { path } => {
                            let found = text(path, &self.files);
                            Operation::PreviewResult {
                                path: path.clone(),
                                kind: match found {
                                    Some(_) => PreviewKind::Text,
                                    None => PreviewKind::Missing,
                                },
                                offset: 0,
                                data: Chunk::new(found.unwrap_or_default().into_bytes()).unwrap(),
                                done: true,
                            }
                        }
                        Operation::DocumentOpen { path } => {
                            let found = text(path, &self.files);
                            Operation::DocumentResult {
                                path: path.clone(),
                                kind: match found {
                                    Some(_) => PreviewKind::Text,
                                    None => PreviewKind::Missing,
                                },
                                version: found.as_ref().map(|text| {
                                    FileVersionWire::from_version(
                                        &made_explorer::save::FileVersion::of_contents(
                                            text.as_bytes(),
                                            None,
                                        ),
                                    )
                                }),
                                writable: found.is_some() && !self.read_only,
                                offset: 0,
                                data: Chunk::new(found.unwrap_or_default().into_bytes()).unwrap(),
                                done: true,
                            }
                        }
                        Operation::List { path } => {
                            let mut entries = BTreeMap::new();
                            for name in self.files.keys() {
                                let full = format!("{ROOT}/{name}");
                                let inside = full
                                    .strip_prefix(path.to_utf8().unwrap())
                                    .and_then(|rest| rest.strip_prefix('/'));
                                if let Some(rest) = inside {
                                    let (child, kind) = match rest.split_once('/') {
                                        Some((folder, _)) => (folder, EntryKind::Directory),
                                        None => (rest, EntryKind::File),
                                    };
                                    entries.insert(
                                        format!("{}/{child}", path.to_utf8().unwrap()),
                                        kind,
                                    );
                                }
                            }
                            Operation::Listed {
                                path: path.clone(),
                                entries: entries
                                    .into_iter()
                                    .map(|(path, kind)| DirectoryEntry {
                                        path: remote_path(&path),
                                        kind,
                                    })
                                    .collect(),
                                truncated: false,
                                done: true,
                            }
                        }
                        Operation::LinkResolve {
                            document, target, ..
                        } => {
                            self.asked.push(frame.clone());
                            let Some(answer) =
                                self.links.pop_front().filter(|_| self.answers_links)
                            else {
                                return;
                            };
                            Operation::LinkResolved {
                                document: document.clone(),
                                target: target.clone(),
                                answer,
                            }
                        }
                        Operation::DocumentImageRead {
                            document, target, ..
                        } => {
                            if !self.answers_images {
                                return;
                            }
                            let name = std::str::from_utf8(target.as_bytes()).unwrap();
                            let Some(found) = self.images.get(name) else {
                                let missing = Operation::DocumentImageResult {
                                    document: document.clone(),
                                    target: target.clone(),
                                    state: MediaState::Missing,
                                    size: 0,
                                    offset: 0,
                                    data: Chunk::new(Vec::new()).unwrap(),
                                    done: true,
                                };
                                self.bench.reply(frame, missing);
                                return;
                            };
                            // In parts, as a large one is.
                            let half = found.len() / 2;
                            for (offset, part) in [(0, &found[..half]), (half, &found[half..])] {
                                let part = Operation::DocumentImageResult {
                                    document: document.clone(),
                                    target: target.clone(),
                                    state: MediaState::Loaded,
                                    size: found.len() as u64,
                                    offset: offset as u64,
                                    data: Chunk::new(part.to_vec()).unwrap(),
                                    done: offset > 0,
                                };
                                self.bench.reply(frame, part);
                            }
                            return;
                        }
                        Operation::RootValidate { .. } | Operation::Capabilities
                            if self.held_roots.is_some() =>
                        {
                            self.held_roots.as_mut().unwrap().push(frame.clone());
                            return;
                        }
                        Operation::RootValidate { path } => root_result(frame, path),
                        Operation::RootSelect { path } => Operation::RootResult {
                            requested: path.clone(),
                            path: path.clone(),
                            generation: frame.identity.generation + 1,
                        },
                        Operation::Capabilities => Operation::CapabilitiesResult {
                            capabilities: self.capabilities.clone(),
                        },
                        // Answered where the tab attaches.
                        Operation::Attach { .. } | Operation::Open { .. } => return,
                        Operation::Watch { path } => Operation::Changed { path: path.clone() },
                        Operation::RetainRoot { .. }
                        | Operation::ReleaseRoot
                        | Operation::SaveBegin { .. }
                        | Operation::TerminalInput { .. }
                        | Operation::TerminalResize { .. }
                        | Operation::Heartbeat
                        | Operation::Cancel { .. } => Operation::Ack,
                        Operation::SaveChunk { data, .. } => {
                            let saved = String::from_utf8(data.as_bytes().to_vec()).unwrap();
                            self.files.insert("saved".to_owned(), saved);
                            Operation::Ack
                        }
                        Operation::SaveCommit { save_id } => {
                            let saved = self.files["saved"].clone();
                            Operation::SaveResult {
                                save_id: *save_id,
                                outcome: made_remote::protocol::SaveWire::Saved {
                                    version: FileVersionWire::from_version(
                                        &made_explorer::save::FileVersion::of_contents(
                                            saved.as_bytes(),
                                            None,
                                        ),
                                    ),
                                    recreated: false,
                                },
                            }
                        }
                        Operation::WriteQuery => Operation::WriteRunning { running: None },
                        _ => Operation::Error {
                            code: ErrorCode::Unavailable,
                        },
                    };
                    self.bench.reply(frame, operation);
                }

                /// One tick and one painted frame.
                fn frame(&mut self, events: Vec<egui::Event>) {
                    self.bench.workbench.tick_remote(&self.ctx.clone());
                    for frame in self.bench.take_written() {
                        self.sent.push(frame.operation.clone());
                        self.answer(&frame);
                    }
                    self.output = workbench_frame_sized(
                        &self.ctx,
                        &mut self.bench.workbench,
                        egui::vec2(1280.0, 800.0),
                        events,
                    );
                }

                fn until(&mut self, what: &str, mut done: impl FnMut(&mut Self) -> bool) {
                    let deadline = Instant::now() + Duration::from_secs(20);
                    while !done(self) {
                        assert!(
                            Instant::now() < deadline,
                            "{what}: {:?} {}",
                            self.bench.workbench.notice(),
                            self.text()
                        );
                        thread::sleep(Duration::from_millis(2));
                        self.frame(Vec::new());
                    }
                }

                /// Some frames in which nothing is to happen.
                fn rest(&mut self) {
                    for _ in 0..30 {
                        thread::sleep(Duration::from_millis(2));
                        self.frame(Vec::new());
                    }
                }

                fn text(&self) -> String {
                    rendered_text(&self.output)
                }

                fn act(&mut self, action: crate::explorer_view::RemoteExplorerAction) {
                    self.bench
                        .workbench
                        .apply_remote_actions(&self.ctx.clone(), vec![action]);
                }

                fn open(&mut self, name: &str) {
                    self.act(crate::explorer_view::RemoteExplorerAction::OpenPreview(at(
                        name,
                    )));
                    self.shown(name);
                }

                /// Until the file view shows `name`, loaded.
                fn shown(&mut self, name: &str) {
                    self.until(name, |docs| {
                        let loaded = docs.bench.workbench.remote_preview.document.is_some();
                        let can_edit = docs.workspace().features().is_none_or(|f| f.editing);
                        docs.bench
                            .workbench
                            .remote_file
                            .as_ref()
                            .is_some_and(|file| {
                                file.path() == &at(name)
                                    && loaded
                                    && (file.is_editing() || !can_edit || file.doc_mode().is_none())
                                    && file.rendered_view().is_none_or(|view| {
                                        file.doc_mode() != Some(DocMode::Rendered)
                                            || (view.document().is_some() && !view.is_parsing())
                                    })
                            })
                    });
                    self.rest();
                }

                fn path(&self) -> String {
                    let file = self.bench.workbench.remote_file.as_ref().unwrap();
                    file.path().to_utf8().unwrap().to_owned()
                }

                /// Click the link written as `raw`.
                fn click_link(&mut self, raw: &str) {
                    let at = self
                        .file()
                        .rendered_view()
                        .unwrap()
                        .hits()
                        .iter()
                        .find(|hit| hit.raw.as_ref() == raw)
                        .unwrap_or_else(|| panic!("no link {raw}"))
                        .rect
                        .center();
                    self.click(at);
                }

                fn click(&mut self, at: egui::Pos2) {
                    for event in click_at(at) {
                        self.frame(vec![event]);
                    }
                }

                fn click_text(&mut self, label: &str) {
                    let (rect, _) = text_rect(&self.output, label)
                        .unwrap_or_else(|| panic!("no {label}: {}", self.text()));
                    self.click(rect.center());
                }

                fn key(&mut self, key: egui::Key) {
                    self.press(key, egui::Modifiers::NONE);
                }

                fn press(&mut self, key: egui::Key, modifiers: egui::Modifiers) {
                    for pressed in [true, false] {
                        self.frame(vec![egui::Event::Key {
                            key,
                            physical_key: None,
                            pressed,
                            repeat: false,
                            modifiers,
                        }]);
                    }
                }

                fn edit(&mut self, text: &str) {
                    let editor = self.file().editor_mut().unwrap();
                    editor.document_mut().text_mut().push_str(text);
                    editor.note_document_changed();
                    // The frame that shows it starts the parse.
                    self.frame(Vec::new());
                    self.until("the edit", |docs| {
                        docs.file().is_dirty()
                            && docs
                                .file()
                                .rendered_view()
                                .is_some_and(|view| !view.is_parsing())
                    });
                    self.frame(Vec::new());
                }

                fn notice(&mut self, expected: &str) {
                    let expected = expected.to_owned();
                    self.until(&expected, |docs| {
                        docs.bench.workbench.notice() == Some(expected.as_str())
                    });
                    self.bench.workbench.pending_notice = None;
                }

                fn card(&self) -> Option<&crate::url_open::UrlCard> {
                    self.bench.workbench.document_url_card()
                }
            }

            fn isolated(name: &str) -> bool {
                crate::isolated_home::isolated(&format!(
                    "workbench::tests::unsolicited_remote_snapshots::rendered_documents::{name}"
                ))
            }

            /// Scenario `Markdown opens rendered with a source toggle`, the
            /// rendered states of `Header label per mode`, and `Conflicted
            /// Markdown opens as source`.
            #[test]
            fn markdown_and_html_open_rendered_and_a_conflicted_file_as_source() {
                if isolated("markdown_and_html_open_rendered_and_a_conflicted_file_as_source") {
                    return;
                }
                let mut docs = Docs::new(&[
                    ("notes.md", "# Heading\n\nBody *text*\n"),
                    (
                        "page.html",
                        "<h1>Page</h1><script>evil()</script><p>Para</p>",
                    ),
                    ("plain.txt", "plain\n"),
                ]);
                for (name, heading) in [("notes.md", "Heading"), ("page.html", "Page")] {
                    docs.open(name);
                    assert_eq!(docs.file().doc_mode(), Some(DocMode::Rendered));
                    let text = docs.text();
                    for label in ["PREVIEW", "Rendered", "Source", heading, "Save"] {
                        assert!(text.contains(label), "{label}: {text}");
                    }
                    assert!(!text.contains("EDITOR") && !text.contains("evil"), "{text}");
                    docs.click_text("Source");
                    docs.rest();
                    assert_eq!(docs.file().doc_mode(), Some(DocMode::Source));
                    assert!(docs.text().contains("EDITOR"), "{}", docs.text());
                    docs.click_text("Rendered");
                    docs.rest();
                    assert!(docs.text().contains("PREVIEW"));
                }
                // Each newly opened file starts rendered, whatever the last did.
                docs.click_text("Source");
                docs.open("notes.md");
                assert_eq!(docs.file().doc_mode(), Some(DocMode::Rendered));
                docs.open("plain.txt");
                assert_eq!(docs.file().doc_mode(), None);
                assert!(!docs.text().contains("Rendered"));
                // Where its conflict markers are.
                docs.act(crate::explorer_view::RemoteExplorerAction::OpenConflicted(
                    at("notes.md"),
                ));
                docs.shown("notes.md");
                assert_eq!(docs.file().doc_mode(), Some(DocMode::Source));
                assert!(docs.text().contains("EDITOR"));
                docs.click_text("Rendered");
                docs.rest();
                assert!(docs.text().contains("PREVIEW"));
                // Also one that is open with edits.
                docs.edit("more\n");
                docs.act(crate::explorer_view::RemoteExplorerAction::OpenConflicted(
                    at("notes.md"),
                ));
                docs.rest();
                assert_eq!(docs.file().doc_mode(), Some(DocMode::Source));
                assert!(docs.file().is_dirty());
            }

            #[test]
            fn a_read_only_document_is_rendered_from_its_text() {
                if isolated("a_read_only_document_is_rendered_from_its_text") {
                    return;
                }
                let mut docs = Docs::new(&[("notes.md", "# Heading\n")]);
                docs.read_only = true;
                docs.open("notes.md");
                assert!(docs.text().contains("PREVIEW") && docs.text().contains("Heading"));
            }

            /// Scenario `Unsaved Markdown edits are protected in rendered mode`
            /// and the saving half of `Markdown opens rendered`.
            #[test]
            fn unsaved_edits_show_rendered_are_saved_from_it_and_prompt_before_they_go() {
                if isolated(
                    "unsaved_edits_show_rendered_are_saved_from_it_and_prompt_before_they_go",
                ) {
                    return;
                }
                let mut docs = Docs::new(&[
                    ("notes.md", "# Heading\n\n[other](other.md)\n"),
                    ("other.md", "# Other\n"),
                ]);
                docs.open("notes.md");
                docs.edit("\n# Added\n");
                docs.rest();
                assert_eq!(docs.file().doc_mode(), Some(DocMode::Rendered));
                let text = docs.text();
                assert!(text.contains("Added") && text.contains("PREVIEW"), "{text}");
                assert!(text.contains("Save"));
                assert!(
                    docs.ctx
                        .read_response(
                            egui::Id::unique((
                                "made-remote-preview",
                                docs.bench.workbench.pane_id()
                            ))
                            .with("unsaved")
                        )
                        .is_some(),
                    "the unsaved dot"
                );
                assert!(!docs.files["notes.md"].contains("Added"));
                // A server-side change does not replace the edits.
                docs.files
                    .insert("notes.md".to_owned(), "# Theirs\n".to_owned());
                let _ = docs.workspace().refresh_preview();
                docs.until("the notice", |docs| {
                    docs.file().notice() == Some(&crate::unsaved::Notice::DiskChanged)
                });
                assert!(docs.text().contains("Added"));
                docs.files.insert(
                    "notes.md".to_owned(),
                    "# Heading\n\n[other](other.md)\n".to_owned(),
                );
                let _ = docs.workspace().refresh_preview();
                docs.until("the match", |docs| docs.file().notice().is_none());
                // Another file, closing, and a link ask first; Cancel keeps it.
                docs.act(crate::explorer_view::RemoteExplorerAction::OpenPreview(at(
                    "other.md",
                )));
                docs.rest();
                assert!(docs.bench.workbench.remote_file_prompt_view().is_some());
                docs.bench
                    .workbench
                    .answer_remote_file_prompt(crate::unsaved::Choice::Cancel);
                docs.rest();
                docs.links.push_back(LinkAnswer::File {
                    path: at("other.md"),
                });
                docs.click_link("other.md");
                docs.until("the prompt", |docs| {
                    docs.bench.workbench.remote_file_prompt_view().is_some()
                });
                docs.bench
                    .workbench
                    .answer_remote_file_prompt(crate::unsaved::Choice::Cancel);
                docs.rest();
                assert!(docs.path().ends_with("notes.md") && docs.file().is_dirty());
                docs.click_text("Close");
                docs.rest();
                assert!(docs.bench.workbench.remote_file_prompt_view().is_some());
                docs.bench
                    .workbench
                    .answer_remote_file_prompt(crate::unsaved::Choice::Cancel);
                docs.rest();
                assert!(docs.path().ends_with("notes.md") && docs.file().is_dirty());
                // Save from the rendered face.
                docs.press(egui::Key::S, egui::Modifiers::COMMAND);
                docs.until("the save", |docs| !docs.file().is_dirty());
                assert!(docs.files["saved"].ends_with("# Added\n"));
                assert_eq!(docs.file().doc_mode(), Some(DocMode::Rendered));
                // Don't Save follows the link.
                docs.files
                    .insert("notes.md".to_owned(), docs.files["saved"].clone());
                docs.edit("gone\n");
                docs.links.push_back(LinkAnswer::File {
                    path: at("other.md"),
                });
                docs.click_link("other.md");
                docs.until("the prompt", |docs| {
                    docs.bench.workbench.remote_file_prompt_view().is_some()
                });
                docs.bench
                    .workbench
                    .answer_remote_file_prompt(crate::unsaved::Choice::DontSave);
                docs.shown("other.md");
                assert_eq!(docs.file().doc_mode(), Some(DocMode::Rendered));
            }

            #[test]
            fn a_change_on_the_server_refreshes_the_rendering_without_taking_it_away() {
                if isolated("a_change_on_the_server_refreshes_the_rendering_without_taking_it_away")
                {
                    return;
                }
                let mut docs = Docs::new(&[("notes.md", "# Before\n")]);
                docs.open("notes.md");
                docs.files
                    .insert("notes.md".to_owned(), "# After\n".to_owned());
                let _ = docs.workspace().refresh_preview();
                let deadline = Instant::now() + Duration::from_secs(20);
                while !docs.text().contains("After") {
                    docs.frame(Vec::new());
                    let text = docs.text();
                    assert!(text.contains("Rendered"), "{text}");
                    assert!(!text.contains("Loading preview"), "{text}");
                    assert!(Instant::now() < deadline, "{text}");
                    thread::sleep(Duration::from_millis(1));
                }
                assert!(!docs.text().contains("Before"));
            }

            /// Scenario `Link to the web asks first` and, for a remote tab,
            /// `A document link card is keyboard operable`.
            #[test]
            fn a_web_link_asks_on_a_card_over_the_file_view_that_names_the_server() {
                if isolated("a_web_link_asks_on_a_card_over_the_file_view_that_names_the_server") {
                    return;
                }
                let mut docs = Docs::new(&[(
                    "notes.md",
                    &format!(
                        "[web](https://example.com/docs)\n\n[two](https://two.example/)\n\n{}",
                        "filler\n\n".repeat(200)
                    ),
                )]);
                docs.open("notes.md");
                let before = docs.sent.len();
                docs.click_link("https://example.com/docs");
                docs.rest();
                let card = docs.card().expect("the card");
                assert_eq!(card.url.as_str(), "https://example.com/docs");
                let text = docs.text();
                assert!(text.contains("Open link in browser?"), "{text}");
                assert!(text.contains("from test"), "{text}");
                assert!(text.contains("example.com"));
                let focus = |docs: &Docs| docs.bench.workbench.document_card_focus();
                assert_eq!(focus(&docs), Some(UrlCardAction::Dismiss));
                docs.key(egui::Key::Tab);
                assert_ne!(focus(&docs), Some(UrlCardAction::Dismiss));
                docs.press(egui::Key::Tab, egui::Modifiers::SHIFT);
                assert_eq!(focus(&docs), Some(UrlCardAction::Dismiss));
                // The document under it takes no key and no click.
                let view = docs.file().rendered_view().unwrap().focus_id();
                docs.ctx.memory_mut(|memory| memory.request_focus(view));
                docs.key(egui::Key::End);
                docs.rest();
                assert_eq!(docs.file().rendered_view().unwrap().scroll_offset(), 0.0);
                docs.click_link("https://two.example/");
                assert_eq!(
                    docs.card().map(|card| card.url.as_str()),
                    Some("https://example.com/docs")
                );
                docs.key(egui::Key::Escape);
                docs.rest();
                assert!(docs.card().is_none(), "nothing opened");
                // Focus returns to the file view.
                let focus =
                    egui::Id::unique(("made-remote-preview", docs.bench.workbench.pane_id()))
                        .with("preview-focus");
                assert!(docs.ctx.memory(|memory| memory.has_focus(focus)));
                // A card that appears again is armed again.
                docs.click_link("https://example.com/docs");
                let card = docs.card().expect("the card");
                // Enter on Open acts only once armed; asked of the prompt itself,
                // so that no browser starts.
                let painted = card.painted_at.expect("painted");
                docs.rest();
                let prompt = docs.bench.workbench.url_open.prompt_mut();
                while prompt.document_focus() != Some(UrlCardAction::Open) {
                    prompt.move_document_focus(false);
                }
                assert_eq!(prompt.activate_document_focus(painted), None);
                let armed = prompt
                    .card_of(CardSurface::Document)
                    .and_then(|card| card.arming_left(painted))
                    .expect("a delay");
                assert!(matches!(
                    prompt.activate_document_focus(painted + armed),
                    Some(crate::url_open::UrlEffect::Open(url))
                        if url.as_str() == "https://example.com/docs"
                ));
                docs.rest();
                assert!(docs.card().is_none());
                // By the keyboard, from the rendered view.
                let view = docs.file().rendered_view().unwrap().focus_id();
                docs.ctx.memory_mut(|memory| memory.request_focus(view));
                docs.frame(Vec::new());
                docs.key(egui::Key::Tab);
                docs.key(egui::Key::Enter);
                docs.rest();
                assert_eq!(
                    docs.card().map(|card| card.url.as_str()),
                    Some("https://example.com/docs")
                );
                // Closing the file view drops it.
                docs.bench.workbench.close_preview();
                docs.rest();
                assert!(docs.card().is_none());
                let sent = &docs.sent[before..];
                for operation in sent {
                    let wire = serde_json::to_string(operation).unwrap();
                    assert!(!wire.contains("example"), "the server learns no web link");
                }
            }

            /// Scenarios `One visible card per pane` and `Document link while a
            /// terminal card is pending`, on a remote tab.
            #[test]
            fn one_card_shows_at_a_time_and_each_for_its_own_surface() {
                if isolated("one_card_shows_at_a_time_and_each_for_its_own_surface") {
                    return;
                }
                let mut docs = Docs::new(&[(
                    "notes.md",
                    "[web](https://example.com/a)\n\n[rel](other.md)\n",
                )]);
                docs.open("notes.md");
                let login =
                    made_platform::open_url::validate_url("https://login.example/").unwrap();
                docs.bench.workbench.url_open.offer(
                    login,
                    crate::url_open::UrlOrigin::Remote("test".to_owned()),
                    Instant::now(),
                );
                docs.rest();
                assert!(!docs.text().contains("login.example"), "unseen");
                docs.click_link("https://example.com/a");
                docs.rest();
                assert!(docs.text().contains("example.com/a"));
                assert!(!docs.text().contains("login.example"));
                assert_eq!(docs.text().matches("Open link in browser?").count(), 1);
                // Another document in the file view drops its card.
                docs.files
                    .insert("other.md".to_owned(), "# Other\n".to_owned());
                docs.open("other.md");
                assert!(docs.card().is_none());
                docs.bench.workbench.close_preview();
                docs.rest();
                let terminal = docs
                    .bench
                    .workbench
                    .url_open
                    .prompt()
                    .card_of(CardSurface::Terminal);
                assert!(
                    terminal.is_some_and(
                        |card| !card.settled(Instant::now()) || card.painted_at.is_some()
                    )
                );
                assert!(docs.text().contains("login.example"), "{}", docs.text());
            }

            /// Scenario `Relative and fragment links`, on a remote tab.
            #[test]
            fn relative_links_open_reveal_and_scroll_and_refused_ones_say_why() {
                if isolated("relative_links_open_reveal_and_scroll_and_refused_ones_say_why") {
                    return;
                }
                let mut long = String::from("# Top\n\n");
                for line in 0..200 {
                    long.push_str(&format!("line {line}\n\n"));
                }
                long.push_str("## Errors\n\nthe end\n");
                let guide = format!(
                    "[up](../README.md)\n\n[api](api.md#errors)\n\n[img](images/)\n\n\
                     [frag](#install)\n\n[out](../../outside.md)\n\n[gone](missing.md)\n\n\
                     [file](file:///etc/passwd)\n\n[mail](mailto:a@example.com)\n\n\
                     [odd](caf%E9.md)\n\n[nul](a%00b)\n\n{}\n## Install\n\nhere\n",
                    "filler\n\n".repeat(200)
                );
                let mut docs = Docs::new(&[
                    ("docs/guide.md", &guide),
                    ("docs/api.md", &long),
                    ("docs/images/a.png", ""),
                    ("README.md", "# Readme\n"),
                ]);
                docs.open("docs/guide.md");
                let asked = |docs: &Docs| {
                    let Some(Operation::LinkResolve {
                        document, target, ..
                    }) = docs.asked.last().map(|frame| frame.operation.clone())
                    else {
                        panic!("nothing was asked")
                    };
                    assert_eq!(document, at("docs/guide.md"));
                    target.as_bytes().to_vec()
                };
                // A fragment scrolls, and asks the server nothing.
                docs.click_link("#install");
                docs.until("the scroll", |docs| {
                    docs.file().rendered_view().unwrap().scroll_offset() > 0.0
                });
                assert!(docs.asked.is_empty());
                docs.open("docs/guide.md");
                // Refused by the server, and by what they are.
                for (raw, answer, said) in [
                    (
                        "../../outside.md",
                        Some(LinkAnswer::OutsideRoot),
                        "This link points outside the workspace and was not opened.",
                    ),
                    (
                        "missing.md",
                        Some(LinkAnswer::Missing),
                        "The linked file does not exist.",
                    ),
                    (
                        "caf%E9.md",
                        Some(LinkAnswer::Unsupported),
                        "The linked file could not be read.",
                    ),
                    (
                        "file:///etc/passwd",
                        None,
                        "Links that start with file: are never opened.",
                    ),
                    (
                        "mailto:a@example.com",
                        None,
                        "Links that start with mailto: are never opened.",
                    ),
                    ("a%00b", None, "This link target is not valid."),
                ] {
                    let before = docs.asked.len();
                    docs.links.extend(answer.clone());
                    docs.click_link(raw);
                    docs.notice(said);
                    assert_eq!(docs.asked.len() - before, usize::from(answer.is_some()));
                    assert!(docs.path().ends_with("docs/guide.md"));
                }
                assert_eq!(asked(&docs), b"caf\xe9.md");
                // A folder is revealed in the explorer, the document stays.
                docs.bench.workbench.set_explorer_visible(false);
                docs.links.push_back(LinkAnswer::Folder {
                    path: at("docs/images"),
                });
                docs.click_link("images/");
                docs.until("the reveal", |docs| {
                    docs.workspace().projection().selected == Some(at("docs/images"))
                });
                docs.rest();
                assert_eq!(asked(&docs), b"images/");
                assert!(docs.bench.workbench.explorer_visible());
                assert!(docs.workspace().projection().expanded.contains(&at("docs")));
                assert!(docs.path().ends_with("docs/guide.md"));
                // A file opens, at its heading.
                docs.links.push_back(LinkAnswer::File {
                    path: at("docs/api.md"),
                });
                docs.click_link("api.md#errors");
                docs.shown("docs/api.md");
                assert_eq!(asked(&docs), b"api.md");
                docs.until("the heading", |docs| {
                    docs.file().rendered_view().unwrap().scroll_offset() > 1000.0
                });
                // The next file opens at its top.
                docs.open("docs/guide.md");
                docs.links.push_back(LinkAnswer::File {
                    path: at("README.md"),
                });
                docs.click_link("../README.md");
                docs.shown("README.md");
                assert_eq!(asked(&docs), b"../README.md");
                assert_eq!(docs.file().rendered_view().unwrap().scroll_offset(), 0.0);
                assert_eq!(docs.file().doc_mode(), Some(DocMode::Rendered));
                assert!(docs.bench.workbench.notice().is_none());
            }

            /// Scenario `Remote links that cannot be followed`.
            #[test]
            fn links_that_cannot_be_followed_say_so_and_open_nothing_later() {
                if isolated("links_that_cannot_be_followed_say_so_and_open_nothing_later") {
                    return;
                }
                let mut docs = Docs::new(&[
                    ("notes.md", "[a](a.md)\n\n[b](b.md)\n\n# Kept\n"),
                    ("a.md", "a\n"),
                    ("b.md", "b\n"),
                ]);
                docs.open("notes.md");
                // An answer for another document or target, and one outside the
                // root: a notice, and nothing is opened or revealed. The
                // connection stays.
                let selected = docs.workspace().projection().selected.clone();
                docs.answers_links = false;
                for forge in [
                    |_: &Operation| Operation::LinkResolved {
                        document: at("notes.md"),
                        target: made_remote::protocol::LinkBytes::new("b.md").unwrap(),
                        answer: LinkAnswer::File { path: at("b.md") },
                    },
                    |_: &Operation| Operation::LinkResolved {
                        document: at("b.md"),
                        target: made_remote::protocol::LinkBytes::new("a.md").unwrap(),
                        answer: LinkAnswer::File { path: at("a.md") },
                    },
                    |_: &Operation| Operation::LinkResolved {
                        document: at("notes.md"),
                        target: made_remote::protocol::LinkBytes::new("a.md").unwrap(),
                        answer: LinkAnswer::File {
                            path: remote_path("/etc/passwd"),
                        },
                    },
                    |_: &Operation| Operation::LinkResolved {
                        document: at("notes.md"),
                        target: made_remote::protocol::LinkBytes::new("a.md").unwrap(),
                        answer: LinkAnswer::Folder {
                            path: remote_path("/home"),
                        },
                    },
                ] {
                    let before = docs.asked.len();
                    docs.click_link("a.md");
                    docs.until("the request", |docs| docs.asked.len() > before);
                    let request = docs.asked.last().unwrap().clone();
                    docs.bench.reply(&request, forge(&request.operation));
                    docs.notice(
                        "The server's answer to this link was not valid, so it was not opened.",
                    );
                    docs.rest();
                    assert!(docs.path().ends_with("notes.md"));
                    assert_eq!(docs.workspace().projection().selected, selected);
                    assert!(docs
                        .bench
                        .workbench
                        .remote
                        .as_ref()
                        .unwrap()
                        .client
                        .as_ref()
                        .unwrap()
                        .is_connected());
                }
                // Not answered within the bound, without blocking a frame. It is
                // on its way before it runs out of time: one that was not sent
                // is not sent any more, and has no late answer.
                let before = docs.asked.len();
                docs.click_link("a.md");
                docs.until("the request", |docs| docs.asked.len() > before);
                assert!(docs.workspace().link_pending());
                let began = Instant::now();
                docs.frame(Vec::new());
                assert!(began.elapsed() < RPC_BOUND / 2, "no frame waits for it");
                docs.workspace().expire(Instant::now() + RPC_BOUND).unwrap();
                docs.notice(REASON_CONNECTION_LOST);
                // Its late answer opens nothing.
                let request = docs.asked.last().unwrap().clone();
                docs.bench.reply(
                    &request,
                    Operation::LinkResolved {
                        document: at("notes.md"),
                        target: made_remote::protocol::LinkBytes::new("a.md").unwrap(),
                        answer: LinkAnswer::File { path: at("a.md") },
                    },
                );
                docs.rest();
                assert!(docs.path().ends_with("notes.md"));
                assert!(docs.bench.workbench.notice().is_none());
                // Lost while it is asked, and lost before it is.
                docs.click_link("a.md");
                docs.until("the request", |docs| docs.workspace().link_pending());
                docs.bench.workbench.fail_remote_transport();
                docs.notice(REASON_CONNECTION_LOST);
                assert!(docs.text().contains("Kept"), "{}", docs.text());
                docs.click_link("b.md");
                docs.notice(REASON_CONNECTION_LOST);
                assert!(docs.text().contains("Kept"));
                docs.answers_links = true;
                let asked = docs.asked.len();
                reattach(&mut docs);
                docs.rest();
                assert_eq!(docs.asked.len(), asked, "nothing is sent again");
                assert!(docs
                    .bench
                    .workbench
                    .remote_file
                    .as_ref()
                    .is_none_or(|file| file.path() == &at("notes.md")));
            }

            /// Attach the tab again, on a new connection.
            fn reattach(docs: &mut Docs) {
                reattach_begun(docs);
                attached(docs);
            }

            fn attached(docs: &mut Docs) {
                let epoch = docs.bench.identity.epoch;
                docs.until("the attach", |docs| {
                    docs.workspace().identity().epoch == epoch
                        && docs.workspace().features().is_some()
                        && docs.workspace().projection().root_state
                            == crate::remote_workspace::Freshness::Current
                });
            }

            fn reattach_begun(docs: &mut Docs) {
                let identity = Identity {
                    epoch: docs.bench.identity.epoch + 1,
                    ..docs.bench.identity.clone()
                };
                docs.bench.stream = FakeRemoteStream {
                    events: Arc::new(Mutex::new(VecDeque::new())),
                    written: Arc::new(Mutex::new(Vec::new())),
                    stalled: Arc::default(),
                };
                docs.bench.identity = identity.clone();
                let client = made_remote::client::RemoteClient::new(
                    docs.bench.stream.clone(),
                    identity.clone(),
                    docs.bench.root.clone(),
                )
                .unwrap();
                let id = client
                    .request(Operation::Attach { rows: 24, cols: 80 }, None)
                    .unwrap();
                {
                    let remote = docs.bench.workbench.remote.as_mut().unwrap();
                    remote.id_map.clear();
                    remote.client = Some(client);
                    remote.session_open = crate::remote_session::SessionOpen::Reattach;
                    remote.attach_request = Some(id);
                }
                let envelope = |operation| WireEnvelope::new(identity.clone(), id, operation);
                docs.bench.send(envelope(Operation::Attached));
                docs.bench.send(envelope(Operation::TerminalOutput {
                    data: Chunk::new(b"live".to_vec()).unwrap(),
                    done: true,
                }));
            }

            /// Edits survive a lost connection and the one after it, rendered.
            #[test]
            fn a_lost_connection_keeps_the_rendered_edits_and_the_document_follows_again() {
                if isolated(
                    "a_lost_connection_keeps_the_rendered_edits_and_the_document_follows_again",
                ) {
                    return;
                }
                let mut docs = Docs::new(&[("notes.md", "# Heading\n\n[a](a.md)\n")]);
                docs.open("notes.md");
                docs.edit("\n# Added\n");
                docs.bench.workbench.fail_remote_transport();
                docs.rest();
                for kept in ["Heading", "Added", "PREVIEW", "Save"] {
                    assert!(docs.text().contains(kept), "{kept}: {}", docs.text());
                }
                reattach(&mut docs);
                docs.until("the file again", |docs| {
                    docs.workspace()
                        .projection()
                        .preview
                        .as_ref()
                        .is_some_and(|preview| preview.kind.is_some())
                });
                docs.rest();
                assert!(docs.file().is_dirty());
                for kept in ["Heading", "Added"] {
                    assert!(docs.text().contains(kept), "{kept}: {}", docs.text());
                }
                assert!(docs.file().notice().is_none(), "unchanged on the server");
                // What changes there meanwhile is told.
                docs.files
                    .insert("notes.md".to_owned(), "# Theirs\n".to_owned());
                let _ = docs.workspace().refresh_preview();
                docs.until("the notice", |docs| {
                    docs.file().notice() == Some(&crate::unsaved::Notice::DiskChanged)
                });
                assert!(docs.text().contains("Added"));
                // And when it is gone, the edits stay shown.
                docs.files.remove("notes.md");
                let _ = docs.workspace().refresh_preview();
                docs.until("the notice", |docs| {
                    docs.file().notice() == Some(&crate::unsaved::Notice::Deleted)
                });
                docs.rest();
                assert!(docs.text().contains("Added"), "{}", docs.text());
                docs.file().set_doc_mode(DocMode::Source);
                docs.rest();
                assert!(docs.text().contains("EDITOR"), "{}", docs.text());
                assert!(docs.file().is_dirty());
            }

            /// A document kept open across a root change stays rendered, and its
            /// links are asked for its owning root.
            #[test]
            fn a_retained_document_stays_rendered_and_asks_for_its_owning_root() {
                if isolated("a_retained_document_stays_rendered_and_asks_for_its_owning_root") {
                    return;
                }
                let mut docs = Docs::new(&[
                    ("notes.md", "# Heading\n\n[a](a.md)\n\n[n](n.md)\n"),
                    ("next/a.md", "a\n"),
                ]);
                docs.open("notes.md");
                docs.edit("\n# Added\n");
                docs.workspace().select_root(at("next")).unwrap();
                docs.until("the root", |docs| {
                    docs.workspace().root() == &at("next") && docs.file().owner().is_some()
                });
                docs.rest();
                for kept in ["Heading", "Added", "PREVIEW"] {
                    assert!(docs.text().contains(kept), "{kept}: {}", docs.text());
                }
                // Inside its own root, which is not the current one: told, not
                // opened.
                docs.links.push_back(LinkAnswer::File { path: at("a.md") });
                docs.click_link("a.md");
                docs.notice("This link points outside the current folder and was not opened.");
                let Some(Operation::LinkResolve { owner, .. }) =
                    docs.asked.last().map(|frame| frame.operation.clone())
                else {
                    panic!("nothing was asked")
                };
                assert_eq!(
                    owner,
                    Some(OwningRoot {
                        generation: 1,
                        path: remote_path(ROOT),
                    })
                );
                // Inside both, it opens after the prompt.
                docs.links.push_back(LinkAnswer::File {
                    path: at("next/a.md"),
                });
                docs.click_link("n.md");
                docs.until("the prompt", |docs| {
                    docs.bench.workbench.remote_file_prompt_view().is_some()
                });
                assert!(docs.file().is_dirty());
            }

            /// Late answers: another document, another root.
            #[test]
            fn an_answer_for_a_document_or_root_that_is_gone_is_dropped() {
                if isolated("an_answer_for_a_document_or_root_that_is_gone_is_dropped") {
                    return;
                }
                let mut docs = Docs::new(&[
                    ("notes.md", "[a](a.md)\n"),
                    ("a.md", "a\n"),
                    ("b.md", "# B\n"),
                    ("next/c.md", "c\n"),
                ]);
                docs.answers_links = false;
                let late = |docs: &mut Docs| {
                    let request = docs.asked.last().unwrap().clone();
                    docs.bench.reply(
                        &request,
                        Operation::LinkResolved {
                            document: at("notes.md"),
                            target: made_remote::protocol::LinkBytes::new("a.md").unwrap(),
                            answer: LinkAnswer::File { path: at("a.md") },
                        },
                    );
                    docs.rest();
                };
                docs.open("notes.md");
                docs.click_link("a.md");
                docs.until("the request", |docs| docs.asked.len() == 1);
                docs.open("b.md");
                late(&mut docs);
                assert!(docs.path().ends_with("b.md"));
                // The same document, opened again.
                docs.open("notes.md");
                docs.click_link("a.md");
                docs.until("the request", |docs| docs.asked.len() == 2);
                docs.open("b.md");
                docs.open("notes.md");
                late(&mut docs);
                assert!(docs.path().ends_with("notes.md"));
                // Closed.
                docs.click_link("a.md");
                docs.until("the request", |docs| docs.asked.len() == 3);
                docs.bench.workbench.close_preview();
                late(&mut docs);
                assert!(docs.bench.workbench.remote_file.is_none());
                // Moved by the explorer meanwhile.
                docs.open("notes.md");
                docs.click_link("a.md");
                docs.until("the request", |docs| docs.asked.len() == 4);
                docs.file().retarget(&at("notes.md"), &at("moved.md"));
                late(&mut docs);
                assert!(docs.path().ends_with("moved.md"));
                // Another root.
                docs.open("notes.md");
                docs.click_link("a.md");
                docs.until("the request", |docs| docs.asked.len() == 5);
                docs.workspace().select_root(at("next")).unwrap();
                docs.until("the root", |docs| docs.workspace().root() == &at("next"));
                late(&mut docs);
                assert!(docs.bench.workbench.remote_file.is_none());
                assert!(docs.bench.workbench.notice().is_none());
            }

            /// Scenario `Server helper without link resolution`.
            #[test]
            fn an_older_helper_renders_from_the_text_and_keeps_web_links_and_fragments() {
                if isolated(
                    "an_older_helper_renders_from_the_text_and_keeps_web_links_and_fragments",
                ) {
                    return;
                }
                let older = |editing: bool| Capabilities {
                    editing,
                    media: editing,
                    ..Capabilities::new(RemoteTarget::LinuxX64, "older")
                };
                for editing in [false, true] {
                    let text = format!(
                        "# Heading\n\n[a](a.md)\n\n[w](https://example.com/)\n\n[f](#end)\n\n\
                         ![logo](logo.png)\n\n{}\n# End\n",
                        "filler\n\n".repeat(200)
                    );
                    let mut docs = Docs::new(&[("notes.md", &text), ("a.md", "a\n")]);
                    docs.can(older(editing));
                    docs.open("notes.md");
                    let painted = docs.text();
                    assert!(painted.contains("Heading") && painted.contains("PREVIEW"));
                    assert_eq!(docs.file().is_editing(), editing);
                    assert!(
                        painted.contains(&format!(
                            "Some images were not loaded. {NEEDS_UPDATED_HELPER}"
                        )),
                        "{painted}"
                    );
                    assert!(painted.contains("logo"), "its alternative text");
                    docs.click_link("a.md");
                    docs.notice(NEEDS_UPDATED_HELPER);
                    docs.click_link("https://example.com/");
                    docs.rest();
                    assert!(docs.card().is_some());
                    docs.key(egui::Key::Escape);
                    docs.rest();
                    docs.click_link("#end");
                    docs.until("the scroll", |docs| {
                        docs.file().rendered_view().unwrap().scroll_offset() > 0.0
                    });
                    docs.click_text("Source");
                    docs.rest();
                    let label = if editing { "EDITOR" } else { "PREVIEW" };
                    assert!(docs.text().contains(label), "{}", docs.text());
                    assert!(
                        !docs.sent.iter().any(|operation| matches!(
                            operation,
                            Operation::LinkResolve { .. } | Operation::DocumentImageRead { .. }
                        )),
                        "nothing it cannot decode was sent"
                    );
                    assert!(docs.path().ends_with("notes.md"));
                    for program in ["OpenCode", "Grok", "Claude"] {
                        assert!(!painted.contains(program));
                    }
                }
            }

            /// Scenario `Rendered view is keyboard operable`, on a remote tab.
            #[test]
            fn the_rendered_view_is_operated_by_the_keyboard() {
                if isolated("the_rendered_view_is_operated_by_the_keyboard") {
                    return;
                }
                let text = format!(
                    "[a](a.md)\n\n<details><summary>More</summary>hidden</details>\n\n{}",
                    "filler\n\n".repeat(200)
                );
                let mut docs = Docs::new(&[("notes.md", &text), ("a.md", "# A\n")]);
                docs.open("notes.md");
                let view = docs.file().rendered_view().unwrap().focus_id();
                docs.ctx.memory_mut(|memory| memory.request_focus(view));
                docs.frame(Vec::new());
                let mut rings = Vec::new();
                for _ in 0..2 {
                    docs.key(egui::Key::Tab);
                    let rects = docs.file().rendered_view().unwrap().focused_rects();
                    assert!(!rects.is_empty());
                    rings.push(rects);
                }
                assert_ne!(rings[0], rings[1], "the link, then the summary");
                docs.key(egui::Key::PageDown);
                docs.rest();
                let down = docs.file().rendered_view().unwrap().scroll_offset();
                assert!(down > 0.0);
                docs.key(egui::Key::End);
                docs.rest();
                assert!(docs.file().rendered_view().unwrap().scroll_offset() > down);
                docs.key(egui::Key::Escape);
                docs.rest();
                let card =
                    egui::Id::unique(("made-remote-preview", docs.bench.workbench.pane_id()))
                        .with("preview-focus");
                assert!(docs.ctx.memory(|memory| memory.has_focus(card)));
                assert!(docs.path().ends_with("notes.md"), "it stays open");
                // A link by Enter.
                docs.ctx.memory_mut(|memory| memory.request_focus(view));
                docs.frame(Vec::new());
                docs.links.push_back(LinkAnswer::File { path: at("a.md") });
                docs.key(egui::Key::Home);
                docs.key(egui::Key::Tab);
                docs.key(egui::Key::Enter);
                docs.shown("a.md");
            }

            /// Scenario `Remote workspace images`, through the tab's real pump.
            #[test]
            fn the_places_of_local_images_are_filled_by_the_server_and_web_ones_never_reach_it() {
                if isolated(
                    "the_places_of_local_images_are_filled_by_the_server_and_web_ones_never_reach_it",
                ) {
                    return;
                }
                use crate::rendered_view::ImageLook;
                let png = |side: u32| {
                    let pixels = vec![0; (side * side * 4) as usize];
                    made_platform::ClipboardImage::new(side, side, pixels)
                        .unwrap()
                        .to_png()
                        .unwrap()
                };
                let mut docs = Docs::new(&[(
                    "docs/notes.md",
                    "![a](a.png)\n\n![b](/b)\n\n![c](../../c.png)\n\n![d](gone.png)\n\n\
                     ![web](https://example.com/web.png)\n",
                )]);
                docs.images.insert("a.png".to_owned(), png(7));
                docs.images.insert("/b".to_owned(), png(9));
                docs.open("docs/notes.md");
                docs.until("the images", |docs| {
                    let view = docs.file().rendered_view().unwrap();
                    let looks = view.painted_images();
                    looks.len() == 5 && looks.iter().all(|image| image.look != ImageLook::Waiting)
                });
                let view = docs.file().rendered_view().unwrap();
                let shown: Vec<bool> = view
                    .painted_images()
                    .iter()
                    .map(|image| matches!(image.look, ImageLook::Shown(_)))
                    .collect();
                assert_eq!(shown, [true, true, false, false, false]);
                assert_eq!(view.images().unwrap().retained_sizes(), [[7, 7], [9, 9]]);
                let reads: Vec<String> = docs
                    .sent
                    .iter()
                    .filter_map(|operation| match operation {
                        Operation::DocumentImageRead {
                            document,
                            owner: None,
                            ..
                        } => Some(document.to_utf8().unwrap().to_owned()),
                        _ => None,
                    })
                    .collect();
                assert_eq!(reads.len(), 4, "{reads:?}");
                assert!(reads.iter().all(|path| path.ends_with("docs/notes.md")));
                for operation in &docs.sent {
                    let wire = serde_json::to_string(operation).unwrap();
                    assert!(!wire.contains("example.com"));
                }
                assert!(!docs.text().contains(NEEDS_UPDATED_HELPER));
                // Refresh reads what failed again.
                docs.images.insert("gone.png".to_owned(), png(5));
                docs.click_text("Refresh");
                docs.until("the image", |docs| {
                    let view = docs.file().rendered_view().unwrap();
                    view.images().unwrap().retained_sizes() == [[7, 7], [9, 9], [5, 5]]
                });
                // A server that lets one go unanswered is asked for no other.
                docs.answers_images = false;
                docs.file().rendered_view_mut().unwrap().read_images_again();
                let reads = |docs: &Docs| {
                    docs.sent
                        .iter()
                        .filter(|operation| {
                            matches!(operation, Operation::DocumentImageRead { .. })
                        })
                        .count()
                };
                let before = reads(&docs);
                docs.until("a read", |docs| reads(docs) > before);
                docs.workspace().expire(Instant::now() + RPC_BOUND).unwrap();
                docs.until("the end", |docs| {
                    let view = docs.file().rendered_view().unwrap();
                    !view.images().unwrap().is_loading()
                });
                docs.rest();
                assert_eq!(reads(&docs), before + 1);
            }

            fn reads(sent: &[Operation]) -> usize {
                sent.iter()
                    .filter(|operation| {
                        matches!(
                            operation,
                            Operation::Preview { .. }
                                | Operation::Refresh { .. }
                                | Operation::DocumentOpen { .. }
                        )
                    })
                    .count()
            }

            /// Only a file whose preview went with unsaved edits is read again.
            #[test]
            fn a_clean_file_is_not_read_again_after_the_connection_nor_a_retained_one() {
                if isolated(
                    "a_clean_file_is_not_read_again_after_the_connection_nor_a_retained_one",
                ) {
                    return;
                }
                let mut docs = Docs::new(&[("next/notes.md", "# Heading\n")]);
                docs.open("next/notes.md");
                docs.bench.workbench.fail_remote_transport();
                docs.rest();
                assert!(docs.text().contains("Heading"));
                let sent = docs.sent.len();
                reattach(&mut docs);
                docs.rest();
                assert_eq!(reads(&docs.sent[sent..]), 0);
                assert!(docs.bench.workbench.remote_file.is_none(), "it went");
                // Nor in a tab that is not shown, where it is still open.
                docs.open("next/notes.md");
                docs.bench.workbench.visible = false;
                docs.bench.workbench.fail_remote_transport();
                let sent = docs.sent.len();
                reattach(&mut docs);
                docs.rest();
                assert_eq!(reads(&docs.sent[sent..]), 0);
                docs.bench.workbench.visible = true;
                docs.rest();
                assert!(docs.bench.workbench.remote_file.is_none());
                // Retained, also when its path is inside the new root.
                docs.open("next/notes.md");
                docs.edit("more\n");
                docs.workspace().select_root(at("next")).unwrap();
                docs.until("the root", |docs| {
                    docs.workspace().root() == &at("next") && docs.file().owner().is_some()
                });
                let sent = docs.sent.len();
                docs.rest();
                assert_eq!(reads(&docs.sent[sent..]), 0);
                assert!(docs.text().contains("Heading"));
            }

            /// What keeps the file view open without a preview is not undone by
            /// the edits going: undo and Reload lead back to the file.
            #[test]
            fn a_file_kept_without_its_preview_stays_when_its_edits_go() {
                if isolated("a_file_kept_without_its_preview_stays_when_its_edits_go") {
                    return;
                }
                let mut docs = Docs::new(&[("notes.md", "# Heading\n")]);
                for reload in [false, true] {
                    docs.open("notes.md");
                    docs.edit("\n# Added\n");
                    docs.bench.workbench.fail_remote_transport();
                    // Attached again, and the root not answered yet.
                    docs.held_roots = Some(Vec::new());
                    reattach_begun(&mut docs);
                    docs.until("the preview to go", |docs| {
                        docs.workspace().projection().preview.is_none()
                    });
                    docs.rest();
                    assert!(docs.file().is_kept() && docs.text().contains("Added"));
                    if reload {
                        let outcome = docs.file().request(crate::unsaved::Intent::Refresh);
                        docs.bench.workbench.drive_remote_file(outcome);
                        docs.bench
                            .workbench
                            .answer_remote_file_prompt(crate::unsaved::Choice::DontSave);
                    } else {
                        let editor = docs.file().editor_mut().unwrap();
                        editor.document_mut().discard_edits();
                        editor.note_document_changed();
                    }
                    assert!(!docs.file().is_dirty());
                    docs.rest();
                    assert!(docs.path().ends_with("notes.md"), "it stays open");
                    assert!(docs.text().contains("Heading"));
                    // What the helper can do is known last: until then it is not
                    // asked for the document.
                    let (roots, rest): (Vec<_>, Vec<_>) = docs
                        .held_roots
                        .take()
                        .unwrap()
                        .into_iter()
                        .partition(|frame| {
                            matches!(frame.operation, Operation::RootValidate { .. })
                        });
                    assert!(!rest.is_empty());
                    let sent = docs.sent.len();
                    roots.iter().for_each(|frame| docs.answer(frame));
                    docs.rest();
                    assert_eq!(reads(&docs.sent[sent..]), 0);
                    rest.iter().for_each(|frame| docs.answer(frame));
                    attached(&mut docs);
                    docs.until("the preview", |docs| !docs.file().is_kept());
                    docs.until("the document", |docs| !docs.text().contains("Added"));
                    assert!(docs.text().contains("Heading"));
                    docs.bench.workbench.close_preview();
                    docs.rest();
                }
                // Closing is the user's, kept or not.
                docs.open("notes.md");
                docs.edit("\n# Added\n");
                docs.bench.workbench.close_preview();
                docs.rest();
                assert!(docs.bench.workbench.remote_file.is_none());
            }

            /// A clean document that is gone from the server says so.
            #[test]
            fn a_clean_document_that_is_gone_is_not_shown_any_more() {
                if isolated("a_clean_document_that_is_gone_is_not_shown_any_more") {
                    return;
                }
                let mut docs = Docs::new(&[("notes.md", "# Heading\n")]);
                docs.open("notes.md");
                docs.files.remove("notes.md");
                let _ = docs.workspace().refresh_preview();
                docs.until("the message", |docs| !docs.text().contains("Heading"));
                assert!(docs.file().doc_mode().is_some() && !docs.file().is_editing());
            }

            /// How a file was to be opened does not outlive the answer that kept
            /// the one before it.
            #[test]
            fn a_cancelled_open_leaves_nothing_for_the_next_one() {
                if isolated("a_cancelled_open_leaves_nothing_for_the_next_one") {
                    return;
                }
                let mut docs = Docs::new(&[("notes.md", "# Notes\n"), ("other.md", "# Other\n")]);
                docs.open("notes.md");
                docs.edit("more\n");
                docs.act(crate::explorer_view::RemoteExplorerAction::OpenConflicted(
                    at("other.md"),
                ));
                docs.rest();
                docs.bench
                    .workbench
                    .answer_remote_file_prompt(crate::unsaved::Choice::Cancel);
                docs.file().request(crate::unsaved::Intent::Close);
                docs.bench
                    .workbench
                    .answer_remote_file_prompt(crate::unsaved::Choice::DontSave);
                docs.rest();
                docs.act(crate::explorer_view::RemoteExplorerAction::OpenChange {
                    path: at("other.md"),
                    title: crate::worktree::GROUP_CHANGES,
                    original: None,
                    deleted: false,
                });
                docs.rest();
                docs.click_text("Open file");
                docs.shown("other.md");
                assert_eq!(docs.file().doc_mode(), Some(DocMode::Rendered));
            }

            /// A cancelled request is named to the server as it knows it: the
            /// watch of the root, whose own id the tab's request has, stays.
            #[test]
            fn a_cancel_names_the_request_the_server_knows() {
                if isolated("a_cancel_names_the_request_the_server_knows") {
                    return;
                }
                let mut docs = Docs::new(&[("a.md", "a\n"), ("b.md", "b\n")]);
                docs.rest();
                docs.workspace().select_root(remote_path(ROOT)).unwrap();
                let mut frames: Vec<WireEnvelope> = Vec::new();
                let mut pump = |docs: &mut Docs, hold: bool| {
                    docs.bench.workbench.tick_remote(&docs.ctx.clone());
                    for frame in docs.bench.take_written() {
                        let held = hold
                            && matches!(
                                frame.operation,
                                Operation::Preview { .. } | Operation::DocumentOpen { .. }
                            );
                        if !held {
                            docs.answer(&frame);
                        }
                        frames.push(frame);
                    }
                    thread::sleep(Duration::from_millis(3));
                };
                for _ in 0..60 {
                    pump(&mut docs, false);
                }
                docs.bench.workbench.start_remote_file(at("a.md"));
                for _ in 0..20 {
                    pump(&mut docs, true);
                }
                docs.bench.workbench.start_remote_file(at("b.md"));
                for _ in 0..40 {
                    pump(&mut docs, true);
                }
                let id_of = |wanted: &dyn Fn(&Operation) -> bool| {
                    frames
                        .iter()
                        .filter(|frame| wanted(&frame.operation))
                        .map(|frame| frame.request_id)
                        .collect::<Vec<_>>()
                };
                let of_a = id_of(
                    &|operation| matches!(operation, Operation::Preview { path } | Operation::DocumentOpen { path } if path == &at("a.md")),
                );
                assert_eq!(of_a.len(), 2);
                let watches = id_of(&|operation| matches!(operation, Operation::Watch { .. }));
                assert!(!watches.is_empty());
                let mut cancelled = Vec::new();
                for frame in &frames {
                    if let Operation::Cancel { request_id } = frame.operation {
                        assert!(!watches.contains(&request_id), "the watch stays");
                        cancelled.push(request_id);
                    }
                }
                for id in &of_a {
                    assert!(cancelled.contains(id), "{of_a:?} {cancelled:?}");
                }
                // Their late answers are drained, and the tab goes on.
                for frame in frames.clone() {
                    if of_a.contains(&frame.request_id) {
                        docs.answer(&frame);
                    }
                }
                docs.rest();
                let remote = docs.bench.workbench.remote.as_ref().unwrap();
                assert!(remote.client.as_ref().unwrap().is_connected());
                // Nothing is left of them to map a later answer to.
                assert!(of_a.iter().all(|id| !remote.id_map.contains_key(id)));
            }

            /// How another file was to be opened is nothing to this one.
            #[test]
            fn a_file_is_not_opened_as_another_one_was_to_be() {
                if isolated("a_file_is_not_opened_as_another_one_was_to_be") {
                    return;
                }
                let text = format!("# Top\n\n{}\n# End\n", "filler\n\n".repeat(200));
                let mut docs = Docs::new(&[("a.md", &text), ("b.md", &text)]);
                let hint = |path: &str, mode| RemoteOpenAs {
                    path: at(path),
                    mode,
                    anchor: Some("end".to_owned()),
                };
                docs.open("a.md");
                for mode in [DocMode::Source, DocMode::Rendered] {
                    docs.bench.workbench.remote_open_as = Some(hint("a.md", mode));
                    docs.bench.workbench.start_remote_file(at("b.md"));
                    docs.shown("b.md");
                    assert_eq!(docs.file().doc_mode(), Some(DocMode::Rendered));
                    assert_eq!(docs.file().rendered_view().unwrap().scroll_offset(), 0.0);
                }
                // Its own is.
                docs.bench.workbench.remote_open_as = Some(hint("b.md", DocMode::Rendered));
                docs.bench.workbench.start_remote_file(at("b.md"));
                docs.until("the heading", |docs| {
                    docs.file().rendered_view().unwrap().scroll_offset() > 1000.0
                });
            }

            /// The remote file view reads nothing of this machine.
            #[test]
            fn the_remote_document_has_no_way_to_a_host_path() {
                let source = include_str!("remote_file_view.rs");
                for host in [
                    "std::fs",
                    "resolve_file",
                    "root_reader",
                    "PathGuard",
                    "File::",
                ] {
                    assert!(!source.contains(host), "{host}");
                }
            }
        }

        // ---- Remote TUI exit (SSH-05) ----

        /// Output a TUI leaves behind: a last line on the primary screen, then
        /// the alternate screen, mouse reporting and bracketed paste, none of
        /// which it leaves again.
        const TUI_SCREEN: &[u8] = b"last line\r\n\x1b[?1049h\x1b[?1000h\x1b[?2004hinside";
        /// What the companion relays when it starts the shell: the modes the
        /// TUI set are left, in the data lane behind the TUI's own output.
        const LEFT_MODES: &[u8] = b"\x1b[?1049l\x1b[?1000l\x1b[?2004l";

        /// An attached remote tab launched as `kind` ("shell", "opencode",
        /// "grok" or "claude") whose supervisor decodes the newest operations,
        /// as its `Capabilities.helper_version` would have said.
        fn attached_bench(kind: &str) -> (RemoteBench, u64) {
            let mut bench = remote_bench();
            let authority = bench.identity.authority;
            {
                let remote = bench.workbench.remote.as_mut().unwrap();
                remote.opencode = kind == "opencode";
                remote.grok = kind == "grok";
                remote.claude = kind == "claude";
            }
            bench.workbench.terminal_target = match kind {
                "shell" => TerminalTarget::RemoteShell { authority },
                "opencode" => TerminalTarget::RemoteOpenCode { authority },
                "grok" => TerminalTarget::RemoteGrok { authority },
                _ => TerminalTarget::RemoteClaude { authority },
            };
            let attach = bench.attach();
            bench.send(WireEnvelope::new(
                bench.identity.clone(),
                attach,
                Operation::Attached,
            ));
            bench.send(WireEnvelope::new(
                bench.identity.clone(),
                attach,
                Operation::TerminalOutput {
                    data: Chunk::new(b"terminal-live".to_vec()).unwrap(),
                    done: true,
                },
            ));
            wait_for_attach(&mut bench);
            for _ in 0..400 {
                bench.pump();
                if !bench.workbench.remote.as_ref().unwrap().holding_input {
                    break;
                }
                thread::sleep(Duration::from_millis(5));
            }
            bench.workbench.remote.as_mut().unwrap().start_shell = Some(true);
            (bench, attach)
        }

        /// What the companion answers to the tab's root traffic.
        fn answer_roots(bench: &mut RemoteBench, frame: &WireEnvelope) {
            match &frame.operation {
                Operation::RootValidate { path } => bench.reply(frame, root_result(frame, path)),
                Operation::RootSelect { path } => {
                    bench.selected.push(path.clone());
                    let mut result = root_result(frame, path);
                    if let Operation::RootResult { generation, .. } = &mut result {
                        *generation += 1;
                    }
                    bench.reply(frame, result);
                }
                Operation::List { path } => bench.reply(frame, listed(path)),
                _ => {}
            }
        }

        /// Run the tab's real remote tick until `handle` stops it.
        fn tick_until(
            bench: &mut RemoteBench,
            mut handle: impl FnMut(&mut RemoteBench, Option<WireEnvelope>) -> bool,
        ) {
            let ctx = egui::Context::default();
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                bench.workbench.tick_remote(&ctx);
                for frame in bench.take_written() {
                    if handle(bench, Some(frame)) {
                        return;
                    }
                }
                if handle(bench, None) {
                    return;
                }
                thread::sleep(Duration::from_millis(5));
            }
            panic!("remote workbench did not reach the expected state");
        }

        /// Tick for `ticks` rounds, answering root traffic, and return what
        /// the tab wrote.
        fn tick_collect(bench: &mut RemoteBench, ticks: usize) -> Vec<WireEnvelope> {
            let ctx = egui::Context::default();
            let mut written = Vec::new();
            for _ in 0..ticks {
                bench.workbench.tick_remote(&ctx);
                for frame in bench.take_written() {
                    answer_roots(bench, &frame);
                    written.push(frame);
                }
                thread::sleep(Duration::from_millis(5));
            }
            written
        }

        fn remote_exit(bench: &RemoteBench, attach: u64, code: u32) {
            bench.send(WireEnvelope::new(
                current_identity(bench),
                attach,
                Operation::TerminalExit { code },
            ));
        }

        fn is_start_shell(frame: &WireEnvelope) -> bool {
            matches!(frame.operation, Operation::StartShell { .. })
        }

        /// Tick until the tab asked the companion to start its shell.
        fn await_start_shell(bench: &mut RemoteBench) -> (WireEnvelope, RemotePath, RemotePath) {
            let mut start = None;
            tick_until(bench, |bench, frame| {
                if let Some(frame) = frame {
                    answer_roots(bench, &frame);
                    if is_start_shell(&frame) {
                        start = Some(frame);
                    }
                }
                start.is_some()
            });
            let frame = start.unwrap();
            let Operation::StartShell {
                directory,
                fallback,
            } = frame.operation.clone()
            else {
                unreachable!()
            };
            (frame, directory, fallback)
        }

        fn banner(bench: &RemoteBench) -> Option<String> {
            bench
                .workbench
                .terminal
                .as_ref()
                .and_then(TerminalPane::exit_banner_message)
        }

        /// Answer the start the way the companion does, relay the modes it
        /// leaves, and wait for the tab to present as the plain remote shell
        /// started in `path` with its explorer there.
        fn finish_start_shell(
            bench: &mut RemoteBench,
            attach: u64,
            start: &WireEnvelope,
            path: &RemotePath,
        ) {
            bench.reply(start, Operation::ShellStarted { path: path.clone() });
            bench.send(WireEnvelope::new(
                current_identity(bench),
                attach,
                Operation::TerminalOutput {
                    data: Chunk::new(LEFT_MODES.to_vec()).unwrap(),
                    done: false,
                },
            ));
            tick_until(bench, |bench, frame| {
                if let Some(frame) = frame {
                    answer_roots(bench, &frame);
                }
                let remote = bench.workbench.remote.as_ref().unwrap();
                matches!(
                    bench.workbench.terminal_target,
                    TerminalTarget::RemoteShell { .. }
                ) && remote.workspace.root() == path
                    && remote.workspace.shell_cwd() == Some(path)
                    && !bench
                        .workbench
                        .terminal
                        .as_ref()
                        .unwrap()
                        .alternate_screen()
            });
        }

        /// Spec `Remote TUI exits cleanly`: the same pane, still attached to
        /// the same server, gets the remote shell in the followed folder with
        /// the screen kept, no banner and no new login.
        #[test]
        fn a_clean_remote_tui_exit_starts_the_remote_shell_in_the_followed_folder() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::a_clean_remote_tui_exit_starts_the_remote_shell_in_the_followed_folder") {
                return;
            }
            let (mut bench, attach) = attached_bench("grok");
            let followed = remote_path("/grok-a");
            remote_terminal_bytes(&mut bench, attach, TUI_SCREEN);
            bench.send(grok_snapshot_envelope(
                &current_identity(&bench),
                attach,
                grok_snapshot(
                    1,
                    true,
                    vec![grok_session("a", Some("/grok-a"), 1, GrokActivity::Idle)],
                ),
            ));
            settle_grok_root(&mut bench, &followed);
            assert!(bench.workbench.remote_grok_running());
            let identity = current_identity(&bench);

            remote_exit(&bench, attach, 0);
            let (start, _, _) = await_start_shell(&mut bench);
            // The companion's tracker then reports the TUI gone, which on its
            // own would hand the explorer back to the launch folder.
            bench.send(grok_snapshot_envelope(
                &current_identity(&bench),
                attach,
                grok_snapshot(2, false, vec![]),
            ));
            match &start.operation {
                Operation::StartShell {
                    directory,
                    fallback,
                } => {
                    assert_eq!(directory, &followed, "the tab's current explorer root");
                    assert_eq!(fallback, &bench.root, "the tab's launch folder");
                }
                other => panic!("expected StartShell, got {other:?}"),
            }
            assert_eq!(banner(&bench), None, "no banner while the shell starts");
            assert!(bench
                .workbench
                .terminal
                .as_ref()
                .unwrap()
                .exit_status()
                .is_some());

            finish_start_shell(&mut bench, attach, &start, &followed);
            let written = tick_collect(&mut bench, 10);
            assert!(
                written.iter().all(|frame| !matches!(
                    frame.operation,
                    Operation::Open { .. }
                        | Operation::Attach { .. }
                        | Operation::StartShell { .. }
                )),
                "nothing reopens or restarts anything: {written:?}"
            );
            assert!(
                bench.selected.is_empty(),
                "the explorer never left the followed folder after the exit: {:?}",
                bench.selected
            );
            let remote = bench.workbench.remote.as_ref().unwrap();
            assert!(
                !remote.opencode && !remote.grok && !remote.claude,
                "no TUI launch target is left on the tab"
            );
            assert!(matches!(remote.phase, RemotePhase::Ready));
            assert!(remote.prompt.is_none(), "no authentication or trust prompt");
            assert_eq!(
                remote.client.as_ref().map(|client| client.identity()),
                Some(identity),
                "the same attachment"
            );
            let terminal = bench.workbench.terminal.as_ref().unwrap();
            assert_eq!(banner(&bench), None);
            assert!(terminal.exit_status().is_none());
            assert!(terminal.is_running() && !terminal.input_paused());
            assert_eq!(terminal.pid(), None, "nothing runs on this host");
            assert!(!terminal.alternate_screen());
            assert!(
                terminal.screen_text().contains("last line"),
                "{}",
                terminal.screen_text()
            );
            assert!(!bench.workbench.remote_grok_running());
            assert!(bench.workbench.remote_grok_activities().is_empty());
            assert!(
                crate::ui::tab_brand(&bench.workbench).is_none(),
                "the tab presents as a plain remote terminal"
            );
            assert_eq!(
                bench.workbench.terminal_target().program_label(),
                "Terminal SSH"
            );
            assert!(
                bench.workbench.remote_host().is_some(),
                "the SSH host badge stays"
            );

            // The shell started after a TUI exit closes the tab like any other.
            assert!(!bench.workbench.shell_exited_cleanly());
            remote_exit(&bench, attach, 0);
            tick_collect(&mut bench, 3);
            assert!(bench.workbench.shell_exited_cleanly());
        }

        /// The companion reports the TUI's session gone in the same moment as
        /// its exit, and that report can reach the tab first. The shell still
        /// starts in the folder the TUI had the tab in, and the explorer ends
        /// there.
        #[test]
        fn a_tui_release_that_precedes_its_exit_does_not_change_the_shell_folder() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::a_tui_release_that_precedes_its_exit_does_not_change_the_shell_folder") {
                return;
            }
            let (mut bench, attach) = attached_bench("grok");
            let followed = remote_path("/grok-a");
            bench.send(grok_snapshot_envelope(
                &current_identity(&bench),
                attach,
                grok_snapshot(
                    1,
                    true,
                    vec![grok_session("a", Some("/grok-a"), 1, GrokActivity::Idle)],
                ),
            ));
            settle_grok_root(&mut bench, &followed);
            bench.send(grok_snapshot_envelope(
                &current_identity(&bench),
                attach,
                grok_snapshot(2, false, vec![]),
            ));
            remote_exit(&bench, attach, 0);
            let (start, directory, fallback) = await_start_shell(&mut bench);
            assert_eq!(directory, followed, "where the TUI had the tab");
            assert_eq!(fallback, bench.root);
            assert_eq!(banner(&bench), None);
            finish_start_shell(&mut bench, attach, &start, &followed);
            assert_eq!(
                bench.workbench.remote.as_ref().unwrap().workspace.root(),
                &followed
            );
        }

        /// The same for remote OpenCode and Claude Code, which follow no
        /// folder of their own here.
        #[test]
        fn a_clean_exit_of_remote_opencode_and_claude_code_starts_the_shell_too() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::a_clean_exit_of_remote_opencode_and_claude_code_starts_the_shell_too") {
                return;
            }
            for kind in ["opencode", "claude"] {
                let (mut bench, attach) = attached_bench(kind);
                remote_terminal_bytes(&mut bench, attach, TUI_SCREEN);
                remote_exit(&bench, attach, 0);
                let (start, directory, fallback) = await_start_shell(&mut bench);
                assert_eq!(directory, bench.root, "{kind}");
                assert_eq!(fallback, bench.root, "{kind}");
                assert_eq!(banner(&bench), None, "{kind}");
                let root = bench.root.clone();
                finish_start_shell(&mut bench, attach, &start, &root);
                assert!(crate::ui::tab_brand(&bench.workbench).is_none(), "{kind}");
                assert!(!bench.workbench.remote_opencode_active(), "{kind}");
                if kind == "claude" {
                    assert!(!bench.workbench.claude_tab().unwrap().present());
                }
                assert!(bench.workbench.terminal.as_ref().unwrap().is_running());
            }
        }

        /// Spec `Remote TUI exits cleanly`, second run: the followed folder is
        /// gone on the server, the companion starts the shell in the launch
        /// folder and the explorer follows it there.
        #[test]
        fn a_remote_tui_exit_with_a_removed_root_starts_the_shell_in_the_launch_folder() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::a_remote_tui_exit_with_a_removed_root_starts_the_shell_in_the_launch_folder") {
                return;
            }
            let (mut bench, attach) = attached_bench("grok");
            let followed = remote_path("/grok-a");
            bench.send(grok_snapshot_envelope(
                &current_identity(&bench),
                attach,
                grok_snapshot(
                    1,
                    true,
                    vec![grok_session("a", Some("/grok-a"), 1, GrokActivity::Idle)],
                ),
            ));
            settle_grok_root(&mut bench, &followed);
            remote_exit(&bench, attach, 0);
            let (start, directory, fallback) = await_start_shell(&mut bench);
            assert_eq!(directory, followed);
            assert_eq!(fallback, bench.root);
            // `directory` is not a usable directory on the server any more:
            // the companion reports the launch folder it started in.
            let launch = bench.root.clone();
            finish_start_shell(&mut bench, attach, &start, &launch);
            let remote = bench.workbench.remote.as_ref().unwrap();
            assert_eq!(remote.workspace.root(), &launch);
            assert_eq!(banner(&bench), None);
        }

        /// Spec `Remote shell exits cleanly`: a clean exit of Terminal SSH
        /// closes the tab; a TUI's does not.
        #[test]
        fn a_clean_remote_shell_exit_closes_the_tab_but_a_tui_exit_does_not() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::a_clean_remote_shell_exit_closes_the_tab_but_a_tui_exit_does_not") {
                return;
            }
            let (mut bench, attach) = attached_bench("shell");
            assert!(!bench.workbench.shell_exited_cleanly());
            remote_exit(&bench, attach, 0);
            tick_collect(&mut bench, 3);
            assert!(
                bench.workbench.shell_exited_cleanly(),
                "the app closes such a tab as its close action does"
            );
            assert_eq!(banner(&bench), None, "no banner on the way out");

            let (mut bench, attach) = attached_bench("grok");
            remote_exit(&bench, attach, 0);
            tick_collect(&mut bench, 3);
            assert!(
                !bench.workbench.shell_exited_cleanly(),
                "a TUI's clean exit starts the shell instead of closing the tab"
            );
        }

        /// Spec `Unclean remote end offers Open shell while connected` for the
        /// shell: non-zero, signal and a lost transport keep the tab.
        #[test]
        fn an_unclean_remote_shell_end_keeps_the_tab_and_the_banner() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::an_unclean_remote_shell_end_keeps_the_tab_and_the_banner") {
                return;
            }
            for code in [3, 1] {
                let (mut bench, attach) = attached_bench("shell");
                remote_exit(&bench, attach, code);
                tick_collect(&mut bench, 3);
                assert!(!bench.workbench.shell_exited_cleanly(), "code {code}");
                assert_eq!(
                    banner(&bench),
                    Some(format!("Terminal SSH exited (exit code {code})."))
                );
                assert_eq!(action_label(&bench), "Open shell");
            }
            let (mut bench, attach) = attached_bench("shell");
            bench
                .workbench
                .remote
                .as_ref()
                .unwrap()
                .client
                .as_ref()
                .unwrap()
                .disconnect();
            remote_exit(&bench, attach, 0);
            tick_collect(&mut bench, 3);
            assert!(
                !bench.workbench.shell_exited_cleanly(),
                "a lost transport is not a clean exit"
            );
            assert!(bench.workbench.remote_can_reconnect());
        }

        /// Spec `Unclean remote end offers Open shell while connected` for a TUI:
        /// no shell is started, nothing runs locally.
        #[test]
        fn an_unclean_remote_tui_end_keeps_the_banner_and_starts_no_shell() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::an_unclean_remote_tui_end_keeps_the_banner_and_starts_no_shell") {
                return;
            }
            for code in [3, 1] {
                let (mut bench, attach) = attached_bench("grok");
                remote_exit(&bench, attach, code);
                let written = tick_collect(&mut bench, 40);
                assert!(!written.iter().any(is_start_shell), "code {code}");
                assert_eq!(
                    banner(&bench),
                    Some(format!("Grok SSH exited (exit code {code})."))
                );
                assert_eq!(action_label(&bench), "Open shell");
                assert!(matches!(
                    bench.workbench.terminal_target,
                    TerminalTarget::RemoteGrok { .. }
                ));
                assert_eq!(bench.workbench.terminal.as_ref().unwrap().pid(), None);
            }
            // The transport dropped with the exit: not a TUI exit.
            let (mut bench, attach) = attached_bench("claude");
            bench
                .workbench
                .remote
                .as_ref()
                .unwrap()
                .client
                .as_ref()
                .unwrap()
                .disconnect();
            remote_exit(&bench, attach, 0);
            let written = tick_collect(&mut bench, 40);
            assert!(!written.iter().any(is_start_shell));
            assert!(
                bench.workbench.remote_can_reconnect(),
                "the tab offers Reconnect on its transport card"
            );
        }

        /// Spec `Unclean remote end offers Open shell while connected`: the
        /// companion cannot start the shell (it refuses, or is too old to
        /// know the request), so the user keeps the banner, once, with no retry.
        #[test]
        fn a_failed_shell_start_keeps_the_banner_and_the_open_shell_action() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::a_failed_shell_start_keeps_the_banner_and_the_open_shell_action") {
                return;
            }
            // The companion refuses.
            let (mut bench, attach) = attached_bench("grok");
            remote_terminal_bytes(&mut bench, attach, TUI_SCREEN);
            remote_exit(&bench, attach, 0);
            let (start, _, _) = await_start_shell(&mut bench);
            bench.reply(
                &start,
                Operation::Error {
                    code: ErrorCode::Unavailable,
                },
            );
            let written = tick_collect(&mut bench, 40);
            assert!(!written.iter().any(is_start_shell), "never retried");
            assert!(banner(&bench)
                .is_some_and(|text| text.starts_with("Grok SSH exited (exit code 0).")
                    && text.contains("Could not open a shell")));
            assert!(matches!(
                bench.workbench.terminal_target,
                TerminalTarget::RemoteGrok { .. }
            ));
            assert_eq!(bench.workbench.terminal.as_ref().unwrap().pid(), None);
            assert!(!bench.workbench.shell_exited_cleanly());

            // A companion from before the request existed is never sent it,
            // and a companion whose abilities never arrived is not called old.
            for (supported, request, reason) in
                [(Some(false), true, "older"), (None, false, "not known yet")]
            {
                let (mut bench, attach) = attached_bench("grok");
                let remote = bench.workbench.remote.as_mut().unwrap();
                remote.start_shell = supported;
                if !request {
                    remote.capabilities_request = None;
                }
                remote_exit(&bench, attach, 0);
                let written = tick_collect(&mut bench, 40);
                assert!(!written.iter().any(is_start_shell), "{supported:?}");
                let text = banner(&bench).unwrap();
                assert!(
                    text.starts_with("Grok SSH exited (exit code 0).") && text.contains(reason),
                    "{supported:?}: {text}"
                );
                assert_eq!(text.contains("older"), reason == "older", "{text}");
            }
        }

        /// The abilities reply of the companion is still on its way when the
        /// TUI exits: the tab waits for it, a moment at most, rather than call
        /// the companion old; the banner stays off meanwhile.
        #[test]
        fn a_clean_exit_waits_for_the_companions_abilities() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::a_clean_exit_waits_for_the_companions_abilities") {
                return;
            }
            let (mut bench, attach) = attached_bench("grok");
            bench.workbench.remote.as_mut().unwrap().start_shell = None;
            remote_exit(&bench, attach, 0);
            let written = tick_collect(&mut bench, 20);
            assert!(!written.iter().any(is_start_shell));
            assert_eq!(banner(&bench), None, "no banner while it waits");
            // The reply arrives.
            bench.workbench.remote.as_mut().unwrap().start_shell = Some(true);
            let (start, _, _) = await_start_shell(&mut bench);
            let root = bench.root.clone();
            finish_start_shell(&mut bench, attach, &start, &root);
            assert_eq!(banner(&bench), None);
        }

        /// A root transition resets the client and drops the pending start
        /// request with its answer: the tab asks again, and the answer to the
        /// second request is the one it takes.
        #[test]
        fn a_root_transition_does_not_lose_the_start_request() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::a_root_transition_does_not_lose_the_start_request") {
                return;
            }
            let (mut bench, attach) = attached_bench("grok");
            remote_exit(&bench, attach, 0);
            let (first, _, _) = await_start_shell(&mut bench);
            bench.send(grok_snapshot_envelope(
                &current_identity(&bench),
                attach,
                grok_snapshot(
                    9,
                    true,
                    vec![grok_session("b", Some("/grok-b"), 1, GrokActivity::Idle)],
                ),
            ));
            let mut second = None;
            tick_until(&mut bench, |bench, frame| {
                if let Some(frame) = frame {
                    answer_roots(bench, &frame);
                    if is_start_shell(&frame) {
                        second = Some(frame);
                    }
                }
                second.is_some()
            });
            let second = second.unwrap();
            assert_ne!(second.request_id, first.request_id);
            // Asked again once, after the transition, with the new root.
            match &second.operation {
                Operation::StartShell { directory, .. } => {
                    assert_eq!(directory, &remote_path("/grok-b"));
                }
                other => panic!("expected StartShell, got {other:?}"),
            }
            let more = tick_collect(&mut bench, 20);
            assert!(!more.iter().any(is_start_shell), "asked once: {more:?}");
            let root = remote_path("/grok-b");
            finish_start_shell(&mut bench, attach, &second, &root);
            assert_eq!(banner(&bench), None);
        }

        /// A client reset can discard the `ShellStarted` that resets the
        /// client's terminal; the tab that then adopts the shell (its second
        /// request answered `InvalidRequest`) resets it itself, so the shell
        /// takes input and resizes.
        #[test]
        fn an_adopted_shell_takes_input_after_a_reset_discarded_the_answer() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::an_adopted_shell_takes_input_after_a_reset_discarded_the_answer") {
                return;
            }
            use made_terminal::TerminalTransport;
            let (mut bench, attach) = attached_bench("grok");
            remote_exit(&bench, attach, 0);
            let (_first, _, _) = await_start_shell(&mut bench);
            // The exit made the client's terminal read as ended.
            let mut transport = bench
                .workbench
                .remote
                .as_ref()
                .unwrap()
                .client
                .as_ref()
                .unwrap()
                .terminal_transport();
            assert!(transport.write(b"x").is_err());
            bench.send(grok_snapshot_envelope(
                &current_identity(&bench),
                attach,
                grok_snapshot(
                    9,
                    true,
                    vec![grok_session("b", Some("/grok-b"), 1, GrokActivity::Idle)],
                ),
            ));
            let mut second = None;
            tick_until(&mut bench, |bench, frame| {
                if let Some(frame) = frame {
                    answer_roots(bench, &frame);
                    if is_start_shell(&frame) {
                        second = Some(frame);
                    }
                }
                second.is_some()
            });
            // The companion had started the shell already.
            bench.reply(
                &second.unwrap(),
                Operation::Error {
                    code: ErrorCode::InvalidRequest,
                },
            );
            tick_collect(&mut bench, 10);
            assert!(matches!(
                bench.workbench.terminal_target,
                TerminalTarget::RemoteShell { .. }
            ));
            assert_eq!(
                transport.status(),
                made_terminal::TransportStatus::Connected
            );
            assert!(transport.write(b"x").is_ok(), "input reaches the shell");
            assert!(transport.resize(30, 100).is_ok(), "and so does a resize");
        }

        /// The companion refuses a start while the child's state is unknown
        /// (its monitor failed, the pane has no exit): the tab keeps its
        /// program and says why; it does not adopt a shell.
        #[test]
        fn a_refusal_without_an_ended_program_is_a_reason_not_an_adoption() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::a_refusal_without_an_ended_program_is_a_reason_not_an_adoption") {
                return;
            }
            let (mut bench, attach) = attached_bench("grok");
            bench.workbench.remote.as_mut().unwrap().shell_start =
                ShellStart::Requested(1, Instant::now());
            bench.workbench.finish_follow_up_shell(WireEnvelope::new(
                current_identity(&bench),
                1,
                Operation::Error {
                    code: ErrorCode::InvalidRequest,
                },
            ));
            let _ = attach;
            assert!(matches!(
                bench.workbench.terminal_target,
                TerminalTarget::RemoteGrok { .. }
            ));
            assert_eq!(
                bench.workbench.remote.as_ref().unwrap().shell_start,
                ShellStart::Failed
            );
        }

        /// A reattach after the companion started the shell, whose answer the
        /// tab never saw: the capabilities say a shell runs, and the tab takes
        /// it, so that shell's exit closes the tab instead of starting another.
        #[test]
        fn a_reattach_that_finds_the_started_shell_takes_it() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::a_reattach_that_finds_the_started_shell_takes_it") {
                return;
            }
            let (mut bench, attach) = attached_bench("grok");
            let request = bench
                .workbench
                .remote
                .as_ref()
                .unwrap()
                .capabilities_request
                .expect("the abilities are asked for after the attach");
            bench.send(WireEnvelope::new(
                current_identity(&bench),
                request,
                Operation::CapabilitiesResult {
                    capabilities: made_remote::protocol::Capabilities {
                        shell_cwd: true,
                        start_shell: true,
                        ..made_remote::protocol::Capabilities::new(
                            made_remote::protocol::RemoteTarget::LinuxX64,
                            env!("CARGO_PKG_VERSION"),
                        )
                    },
                },
            ));
            tick_collect(&mut bench, 10);
            assert!(matches!(
                bench.workbench.terminal_target,
                TerminalTarget::RemoteShell { .. }
            ));
            remote_exit(&bench, attach, 0);
            let written = tick_collect(&mut bench, 10);
            assert!(!written.iter().any(is_start_shell), "no second shell");
            assert!(bench.workbench.shell_exited_cleanly(), "its exit closes");
        }

        /// The companion still has a child running: a tab that saw its
        /// program end takes the shell that runs there; a tab that did not
        /// keeps its banner with the reason.
        #[test]
        fn a_refused_start_over_a_running_child_resyncs_or_says_why() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::a_refused_start_over_a_running_child_resyncs_or_says_why") {
                return;
            }
            let (mut bench, attach) = attached_bench("grok");
            remote_exit(&bench, attach, 3);
            tick_collect(&mut bench, 3);
            bench.workbench.restart_terminal();
            let (start, _, _) = await_start_shell(&mut bench);
            bench.reply(
                &start,
                Operation::Error {
                    code: ErrorCode::InvalidRequest,
                },
            );
            tick_collect(&mut bench, 10);
            assert!(matches!(
                bench.workbench.terminal_target,
                TerminalTarget::RemoteShell { .. }
            ));
            let terminal = bench.workbench.terminal.as_ref().unwrap();
            assert!(terminal.exit_status().is_none() && terminal.is_running());
            assert_eq!(banner(&bench), None);
        }

        /// The banner action of an exited remote pane never runs a program on
        /// this host.
        #[test]
        fn the_banner_action_of_an_exited_remote_pane_runs_nothing_locally() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::the_banner_action_of_an_exited_remote_pane_runs_nothing_locally") {
                return;
            }
            let (mut bench, attach) = attached_bench("grok");
            remote_exit(&bench, attach, 3);
            tick_collect(&mut bench, 3);
            assert_eq!(bench.workbench.terminal.as_ref().unwrap().pid(), None);
            bench.workbench.restart_terminal();
            assert_eq!(
                bench.workbench.terminal.as_ref().unwrap().pid(),
                None,
                "no local process was started in the remote pane"
            );
            assert!(bench
                .workbench
                .terminal
                .as_ref()
                .unwrap()
                .exit_status()
                .is_some());
        }

        // ---- `Open shell`: the banner action of a connected remote tab ----

        fn action_label(bench: &RemoteBench) -> String {
            bench
                .workbench
                .terminal
                .as_ref()
                .unwrap()
                .banner_action_label()
        }

        /// Spec `Unclean remote end offers Open shell while connected`: every
        /// unclean end of every kind of remote tab, and a follow-up shell that
        /// could not start, show the banner with `Open shell` and no
        /// Reconnect.
        #[test]
        fn an_unclean_remote_end_offers_open_shell_while_the_transport_is_connected() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::an_unclean_remote_end_offers_open_shell_while_the_transport_is_connected") {
                return;
            }
            for kind in ["shell", "opencode", "grok", "claude"] {
                for code in [3, 1] {
                    let (mut bench, attach) = attached_bench(kind);
                    remote_exit(&bench, attach, code);
                    tick_collect(&mut bench, 3);
                    assert!(banner(&bench).is_some(), "{kind} {code}");
                    assert_eq!(action_label(&bench), "Open shell", "{kind} {code}");
                }
            }
            // A clean TUI exit whose shell the companion refused to start.
            let (mut bench, attach) = attached_bench("grok");
            remote_exit(&bench, attach, 0);
            let (start, _, _) = await_start_shell(&mut bench);
            bench.reply(
                &start,
                Operation::Error {
                    code: ErrorCode::Unavailable,
                },
            );
            tick_collect(&mut bench, 5);
            assert!(banner(&bench).is_some());
            assert_eq!(action_label(&bench), "Open shell");
            // A companion that cannot decode the request.
            let (mut bench, attach) = attached_bench("claude");
            bench.workbench.remote.as_mut().unwrap().start_shell = Some(false);
            remote_exit(&bench, attach, 0);
            tick_collect(&mut bench, 5);
            assert!(banner(&bench).is_some());
            assert_eq!(action_label(&bench), "Open shell");
        }

        /// Spec `Unclean remote end offers Open shell while connected`:
        /// activating it starts the shell in the explorer root with the screen
        /// kept and the ended program released.
        #[test]
        fn open_shell_starts_the_remote_shell_after_an_unclean_end() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::open_shell_starts_the_remote_shell_after_an_unclean_end") {
                return;
            }
            let (mut bench, attach) = attached_bench("grok");
            let followed = remote_path("/grok-a");
            remote_terminal_bytes(&mut bench, attach, TUI_SCREEN);
            bench.send(grok_snapshot_envelope(
                &current_identity(&bench),
                attach,
                grok_snapshot(
                    1,
                    true,
                    vec![grok_session("a", Some("/grok-a"), 1, GrokActivity::Idle)],
                ),
            ));
            settle_grok_root(&mut bench, &followed);
            let identity = current_identity(&bench);
            remote_exit(&bench, attach, 3);
            let written = tick_collect(&mut bench, 5);
            assert!(
                !written.iter().any(is_start_shell),
                "nothing starts by itself"
            );
            assert_eq!(
                banner(&bench),
                Some("Grok SSH exited (exit code 3).".to_owned())
            );

            bench.workbench.restart_terminal();
            let (start, directory, fallback) = await_start_shell(&mut bench);
            assert_eq!(directory, followed, "the tab's current explorer root");
            assert_eq!(fallback, bench.root, "the tab's launch folder");
            finish_start_shell(&mut bench, attach, &start, &followed);
            let written = tick_collect(&mut bench, 10);
            assert!(
                written.iter().all(|frame| !matches!(
                    frame.operation,
                    Operation::Open { .. }
                        | Operation::Attach { .. }
                        | Operation::TerminalInput { .. }
                )),
                "no reopen, no replayed input: {written:?}"
            );
            let remote = bench.workbench.remote.as_ref().unwrap();
            assert!(matches!(remote.phase, RemotePhase::Ready));
            assert!(remote.prompt.is_none(), "no authentication or trust prompt");
            assert_eq!(
                remote.client.as_ref().map(|client| client.identity()),
                Some(identity)
            );
            assert!(!remote.opencode && !remote.grok && !remote.claude);
            let terminal = bench.workbench.terminal.as_ref().unwrap();
            assert_eq!(banner(&bench), None);
            assert!(terminal.exit_status().is_none() && terminal.is_running());
            assert_eq!(terminal.pid(), None, "nothing runs on this host");
            assert!(terminal.screen_text().contains("last line"));
            assert!(!bench.workbench.remote_grok_running());
            assert!(crate::ui::tab_brand(&bench.workbench).is_none());
            assert!(bench.workbench.remote_host().is_some());
            assert_eq!(
                bench.workbench.terminal_target().program_label(),
                "Terminal SSH"
            );
        }

        /// The same for a remote shell that ended unclean, and in the launch
        /// folder when the explorer root is not usable.
        #[test]
        fn open_shell_restarts_a_remote_shell_and_falls_back_to_the_launch_folder() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::open_shell_restarts_a_remote_shell_and_falls_back_to_the_launch_folder") {
                return;
            }
            let (mut bench, attach) = attached_bench("shell");
            remote_exit(&bench, attach, 3);
            tick_collect(&mut bench, 3);
            bench.workbench.restart_terminal();
            let (start, directory, fallback) = await_start_shell(&mut bench);
            assert_eq!(
                (directory, fallback),
                (bench.root.clone(), bench.root.clone())
            );
            let root = bench.root.clone();
            finish_start_shell(&mut bench, attach, &start, &root);
            // A shell tab is a shell tab before and after: wait for the pane
            // to take the new child.
            tick_collect(&mut bench, 10);
            let terminal = bench.workbench.terminal.as_ref().unwrap();
            assert!(terminal.exit_status().is_none() && terminal.is_running());
            assert_eq!(banner(&bench), None);

            // The followed folder is gone: the companion started in the launch
            // folder and the explorer follows it there.
            let (mut bench, attach) = attached_bench("grok");
            let followed = remote_path("/grok-a");
            bench.send(grok_snapshot_envelope(
                &current_identity(&bench),
                attach,
                grok_snapshot(
                    1,
                    true,
                    vec![grok_session("a", Some("/grok-a"), 1, GrokActivity::Idle)],
                ),
            ));
            settle_grok_root(&mut bench, &followed);
            remote_exit(&bench, attach, 3);
            tick_collect(&mut bench, 3);
            bench.workbench.restart_terminal();
            let (start, _, _) = await_start_shell(&mut bench);
            let launch = bench.root.clone();
            finish_start_shell(&mut bench, attach, &start, &launch);
            assert_eq!(
                bench.workbench.remote.as_ref().unwrap().workspace.root(),
                &launch
            );
        }

        /// Spec `Unclean remote end offers Open shell while connected`: a
        /// refused start keeps the banner with an actionable reason, and the
        /// action can be tried again.
        #[test]
        fn a_failed_open_shell_keeps_the_banner_with_a_reason_and_can_be_retried() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::a_failed_open_shell_keeps_the_banner_with_a_reason_and_can_be_retried") {
                return;
            }
            let (mut bench, attach) = attached_bench("grok");
            remote_exit(&bench, attach, 3);
            tick_collect(&mut bench, 3);
            bench.workbench.restart_terminal();
            let (start, _, _) = await_start_shell(&mut bench);
            bench.reply(
                &start,
                Operation::Error {
                    code: ErrorCode::Unavailable,
                },
            );
            tick_collect(&mut bench, 5);
            let text = banner(&bench).unwrap();
            assert!(text.starts_with("Grok SSH exited (exit code 3)."), "{text}");
            assert!(text.contains("Could not open a shell"), "{text}");
            assert_eq!(action_label(&bench), "Open shell");
            assert!(matches!(
                bench.workbench.terminal_target,
                TerminalTarget::RemoteGrok { .. }
            ));
            assert_eq!(bench.workbench.terminal.as_ref().unwrap().pid(), None);

            bench.workbench.restart_terminal();
            let (start, _, _) = await_start_shell(&mut bench);
            let root = bench.root.clone();
            finish_start_shell(&mut bench, attach, &start, &root);
            assert_eq!(banner(&bench), None);
        }

        /// An older companion cannot decode the request: `Open shell` fails at
        /// once with the reason, without sending it and without waiting.
        #[test]
        fn open_shell_against_an_older_companion_fails_at_once_with_the_reason() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::open_shell_against_an_older_companion_fails_at_once_with_the_reason") {
                return;
            }
            for (supported, request, reason) in
                [(Some(false), true, "older"), (None, false, "not known yet")]
            {
                let (mut bench, attach) = attached_bench("grok");
                let remote = bench.workbench.remote.as_mut().unwrap();
                remote.start_shell = supported;
                if !request {
                    remote.capabilities_request = None;
                }
                remote_exit(&bench, attach, 3);
                tick_collect(&mut bench, 3);
                bench.workbench.restart_terminal();
                let written = tick_collect(&mut bench, 40);
                assert!(!written.iter().any(is_start_shell), "{supported:?}");
                let text = banner(&bench).unwrap();
                assert!(text.contains("Could not open a shell"), "{text}");
                assert!(text.contains(reason), "{text}");
                assert_eq!(text.contains("older"), reason == "older", "{text}");
                assert_eq!(action_label(&bench), "Open shell");
            }
        }

        /// Spec `Lost transport keeps Reconnect and nothing runs locally`: a
        /// lost transport offers Reconnect and no `Open shell`; nothing is
        /// started locally and no input is replayed.
        #[test]
        fn a_lost_transport_keeps_reconnect_and_offers_no_open_shell() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::a_lost_transport_keeps_reconnect_and_offers_no_open_shell") {
                return;
            }
            let (mut bench, attach) = attached_bench("grok");
            remote_exit(&bench, attach, 3);
            tick_collect(&mut bench, 3);
            assert_eq!(action_label(&bench), "Open shell");
            bench
                .workbench
                .remote
                .as_ref()
                .unwrap()
                .client
                .as_ref()
                .unwrap()
                .disconnect();
            let written = tick_collect(&mut bench, 5);
            assert!(bench.workbench.remote_can_reconnect());
            assert_eq!(action_label(&bench), "Reconnect Grok SSH");
            assert!(!written.iter().any(is_start_shell));
            assert!(
                !written
                    .iter()
                    .any(|frame| matches!(frame.operation, Operation::TerminalInput { .. })),
                "no input is replayed"
            );
            assert_eq!(bench.workbench.terminal.as_ref().unwrap().pid(), None);
        }

        /// Attach a remote tab to a supervisor of `helper` and serve its
        /// snapshot until the root listing is current and the root watch is
        /// acknowledged. Returns every frame the tab sent while settling.
        fn watched_bench(helper: &str) -> (RemoteBench, Vec<WireEnvelope>) {
            let mut bench = remote_bench();
            let attach = bench.attach();
            for operation in [
                Operation::Attached,
                Operation::TerminalOutput {
                    data: Chunk::new(b"terminal-live".to_vec()).unwrap(),
                    done: true,
                },
            ] {
                bench.send(WireEnvelope::new(bench.identity.clone(), attach, operation));
            }
            let mut sent = Vec::new();
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                bench.pump();
                bench.workbench.poll_integrations(Instant::now());
                for frame in bench.take_written() {
                    serve(&bench, &frame, helper);
                    sent.push(frame);
                }
                bench.pump();
                let watched = sent.iter().any(|frame| {
                    matches!(
                        frame.operation,
                        Operation::Watch { .. } | Operation::WatchDir { .. }
                    )
                });
                let remote = bench.workbench.remote.as_ref().unwrap();
                let listed = remote
                    .workspace
                    .projection()
                    .directories
                    .get(&bench.root)
                    .is_some_and(|d| d.freshness == crate::remote_workspace::Freshness::Current);
                if remote.attached_once && !remote.holding_input && watched && listed {
                    return (bench, sent);
                }
                assert!(Instant::now() < deadline, "the remote tab did not settle");
                thread::sleep(Duration::from_millis(5));
            }
        }

        /// Pump and serve for `rounds` rounds, returning the frames sent.
        fn drive(bench: &mut RemoteBench, helper: &str, rounds: usize) -> Vec<WireEnvelope> {
            let mut sent = Vec::new();
            for _ in 0..rounds {
                bench.pump();
                for frame in bench.take_written() {
                    serve(bench, &frame, helper);
                    sent.push(frame);
                }
                thread::sleep(Duration::from_millis(5));
            }
            bench.pump();
            sent
        }

        /// Pump and serve until nothing is sent for a while, then past the
        /// minimum gap between Git refreshes, so a test starts from rest.
        fn quiesce(bench: &mut RemoteBench, helper: &str) -> Vec<WireEnvelope> {
            // These tests count what a push causes: the periodic backstop
            // stays out of the way.
            bench
                .workbench
                .remote_workspace_mut()
                .unwrap()
                .set_safety_net(Duration::from_secs(3600), Duration::from_secs(3600));
            let mut all = Vec::new();
            for _ in 0..2 {
                loop {
                    let frames = drive(bench, helper, 12);
                    if frames.is_empty() {
                        break;
                    }
                    all.extend(frames);
                }
                thread::sleep(Duration::from_millis(600));
            }
            all
        }

        /// D1: the companion keeps pushing `Changed` under the Watch request
        /// id after it acknowledged. The workbench used to reject every one
        /// of them (the pending entry was gone), so a remote create, delete or
        /// rename never reloaded the Explorer or the Git view.
        #[test]
        fn pushed_changed_after_the_watch_ack_reloads_the_listing() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::pushed_changed_after_the_watch_ack_reloads_the_listing") {
                return;
            }
            let helper = "0.0.1";
            let (mut bench, sent) = watched_bench(helper);
            let watch = sent
                .iter()
                .find(|frame| matches!(frame.operation, Operation::Watch { .. }))
                .expect("the root watch was requested");
            let root = bench.root.clone();
            // Nothing is outstanding once the snapshot settled.
            quiesce(&mut bench, helper);

            bench.send(WireEnvelope::new(
                current_identity(&bench),
                watch.request_id,
                Operation::Changed { path: root.clone() },
            ));
            let after = drive(&mut bench, helper, 20);
            assert!(
                after.iter().any(
                    |frame| matches!(&frame.operation, Operation::List { path } if path == &root)
                ),
                "a pushed Changed reloads the watched directory"
            );
            assert!(
                after
                    .iter()
                    .any(|frame| matches!(frame.operation, Operation::GitRead { .. })),
                "a pushed Changed refreshes Git from the remote authority"
            );
        }

        // ---- the real supervisor, the real client and the real tab ----

        /// The SSH stream of a client, here a loopback socket to the
        /// supervisor (the transport the SSH frontend relays).
        #[cfg(unix)]
        struct LoopbackStream {
            stream: std::net::TcpStream,
            received: std::sync::mpsc::Receiver<Vec<u8>>,
        }

        #[cfg(unix)]
        impl made_remote::client::ClientStream for LoopbackStream {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<()> {
                use std::io::Write;
                self.stream.write_all(bytes)
            }
            fn poll(&mut self) -> Option<SshEvent> {
                self.received.try_recv().ok().map(SshEvent::Data)
            }
            fn detach(&mut self) {
                let _ = self.stream.shutdown(std::net::Shutdown::Both);
            }
        }

        #[cfg(unix)]
        struct RealBench {
            bench: RemoteBench,
            ctx: egui::Context,
            _temp: tempfile::TempDir,
            runner: Option<thread::JoinHandle<Result<(), ErrorCode>>>,
        }

        /// A remote tab launched as `kind` ("shell", "opencode", "grok" or
        /// "claude") attached to a real supervisor over a loopback socket. The
        /// launch child runs `script`; the shell that takes its place is bash.
        /// A small script stands in for the companion's `--child` wrapper.
        #[cfg(unix)]
        fn real_bench(kind: &str, script: &str) -> RealBench {
            use std::io::Write;
            use std::os::unix::fs::PermissionsExt;
            let temp = tempfile::tempdir().unwrap();
            let base = std::fs::canonicalize(temp.path()).unwrap();
            let workspace = base.join("work");
            std::fs::create_dir_all(&workspace).unwrap();
            let runtime = base.join("remote/runtime/sha256-0123456789abcdef");
            made_platform::ensure_private_directory(&runtime).unwrap();
            std::fs::write(base.join("tui.sh"), script).unwrap();
            let wrapper = base.join("companion.sh");
            let body = if kind == "shell" {
                "#!/bin/sh\nexec /bin/bash --noprofile --norc\n"
            } else {
                "#!/bin/sh\ncase \"$(basename \"$2\")\" in\n  child.json) exec /bin/sh \"$(dirname \"$0\")/tui.sh\" ;;\n  *) exec /bin/bash --noprofile --norc ;;\nesac\n"
            };
            std::fs::write(&wrapper, body).unwrap();
            std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();

            let root = RemotePath::new(workspace.as_os_str().as_encoded_bytes().to_vec()).unwrap();
            let mut bench = remote_bench_at(root.clone());
            let authority = bench.identity.authority;
            let (target, launch) = match kind {
                "shell" => (
                    TerminalTarget::RemoteShell { authority },
                    LaunchTarget::Shell,
                ),
                "opencode" => (
                    TerminalTarget::RemoteOpenCode { authority },
                    LaunchTarget::OpenCode,
                ),
                "grok" => (TerminalTarget::RemoteGrok { authority }, LaunchTarget::Grok),
                _ => (
                    TerminalTarget::RemoteClaude { authority },
                    LaunchTarget::Claude,
                ),
            };
            bench.workbench.terminal_target = target;
            {
                let remote = bench.workbench.remote.as_mut().unwrap();
                remote.opencode = kind == "opencode";
                remote.grok = kind == "grok";
                remote.claude = kind == "claude";
                remote.client = None;
                remote.attach_request = None;
                remote.phase = RemotePhase::Connecting;
            }
            let first = WireEnvelope::new(
                bench.identity.clone(),
                1,
                Operation::Open {
                    directory: root.clone(),
                    target: launch,
                    rows: 24,
                    cols: 80,
                },
            );
            let mut supervisor = made_remote::supervisor::Supervisor::create(
                &first,
                runtime.clone(),
                &base,
                &wrapper,
                made_remote::supervisor::ChildLaunch {
                    program: "/bin/sh".into(),
                    args: Vec::new(),
                    cwd: workspace.clone(),
                    env: vec![
                        ("HOME".into(), base.clone().into_os_string()),
                        ("PATH".into(), "/usr/bin:/bin".into()),
                        ("TERM".into(), "xterm-256color".into()),
                        ("PS1".into(), "$ ".into()),
                    ],
                },
                None,
            )
            .expect("supervisor create");
            supervisor = supervisor.with_follow_up_shell(made_remote::supervisor::FollowUpShell {
                program: "/bin/bash".into(),
                args: vec!["--noprofile".into(), "--norc".into()],
                env: Vec::new(),
                integration: None,
            });
            let runner = thread::spawn(move || supervisor.run());
            let limit = Instant::now() + Duration::from_secs(20);
            let endpoint: made_remote::supervisor::Endpoint = loop {
                assert!(Instant::now() < limit, "endpoint.json was never published");
                if let Ok(bytes) = std::fs::read(runtime.join("endpoint.json")) {
                    break serde_json::from_slice(&bytes).expect("endpoint");
                }
                thread::sleep(Duration::from_millis(20));
            };
            let mut stream = std::net::TcpStream::connect(endpoint.addr).expect("connect");
            stream.set_nodelay(true).unwrap();
            stream
                .write_all(&made_remote::supervisor::capability_bytes(&first.identity).unwrap())
                .unwrap();
            stream.write_all(&first.identity.authority.0).unwrap();
            stream
                .write_all(&first.identity.epoch.to_be_bytes())
                .unwrap();
            let (tx, received) = std::sync::mpsc::channel();
            let mut reader = stream.try_clone().unwrap();
            thread::spawn(move || {
                use std::io::Read;
                let mut buffer = vec![0; 64 * 1024];
                while let Ok(read) = reader.read(&mut buffer) {
                    if read == 0 || tx.send(buffer[..read].to_vec()).is_err() {
                        break;
                    }
                }
            });
            let client = made_remote::client::RemoteClient::new(
                LoopbackStream { stream, received },
                bench.identity.clone(),
                root,
            )
            .unwrap();
            bench.workbench.arm_remote_client(client);
            let mut real = RealBench {
                bench,
                ctx: egui::Context::default(),
                _temp: temp,
                runner: Some(runner),
            };
            real.until("the tab attaches", |bench| {
                let remote = bench.workbench.remote.as_ref().unwrap();
                remote.attached_once && !remote.holding_input && bench.workbench.terminal.is_some()
            });
            real
        }

        #[cfg(unix)]
        impl RealBench {
            fn tick(&mut self) {
                self.bench.workbench.tick_remote(&self.ctx);
                // Root traffic goes to the real supervisor; nothing to answer.
            }

            fn until(&mut self, what: &str, mut ready: impl FnMut(&RemoteBench) -> bool) {
                let limit = Instant::now() + Duration::from_secs(20);
                loop {
                    self.tick();
                    if ready(&self.bench) {
                        return;
                    }
                    assert!(
                        Instant::now() < limit,
                        "deadline: {what}; supervisor ended {:?}; target {:?}, banner {:?}, shell start {:?}, abilities {:?}",
                        self.runner.as_ref().map(|runner| runner.is_finished()),
                        self.bench.workbench.terminal_target,
                        banner(&self.bench),
                        self.bench.workbench.remote.as_ref().map(|remote| remote.shell_start),
                        self.bench.workbench.remote.as_ref().map(|remote| remote.start_shell),
                    );
                    thread::sleep(Duration::from_millis(5));
                }
            }

            fn settle(&mut self, ms: u64) {
                let end = Instant::now() + Duration::from_millis(ms);
                while Instant::now() < end {
                    self.tick();
                    thread::sleep(Duration::from_millis(5));
                }
            }

            fn type_line(&mut self, text: &str) {
                let workbench = &mut self.bench.workbench;
                let terminal = workbench.terminal.as_mut().unwrap();
                for ch in text.chars() {
                    terminal.send_key(
                        made_terminal::Key::Char(ch),
                        made_terminal::Modifiers::default(),
                        workbench.diag.log_mut(),
                    );
                }
                terminal.send_key(
                    made_terminal::Key::Enter,
                    made_terminal::Modifiers::default(),
                    workbench.diag.log_mut(),
                );
            }

            fn screen_has(&mut self, needle: &str) {
                self.until(needle, |bench| {
                    bench
                        .workbench
                        .terminal
                        .as_ref()
                        .unwrap()
                        .screen_text()
                        .contains(needle)
                });
            }

            fn is_plain_shell_running(bench: &RemoteBench) -> bool {
                matches!(
                    bench.workbench.terminal_target,
                    TerminalTarget::RemoteShell { .. }
                ) && bench.workbench.terminal.as_ref().is_some_and(|terminal| {
                    terminal.exit_status().is_none() && terminal.is_running()
                })
            }

            fn finish(mut self) {
                if let Some(client) = self
                    .bench
                    .workbench
                    .remote
                    .as_ref()
                    .and_then(|remote| remote.client.clone())
                {
                    let _ = client.request(Operation::Close, None);
                }
                self.settle(300);
                if let Some(runner) = self.runner.take() {
                    let _ = runner.join();
                }
            }
        }

        /// Spec `Remote TUI exits cleanly` and `Remote shell exits cleanly`,
        /// through the real supervisor, client and tab: the shell that takes
        /// the TUI's place takes input and resizes, the tab stays open, and
        /// `exit` in it closes the tab.
        #[cfg(unix)]
        #[test]
        fn a_real_tui_exit_gives_a_shell_that_works_and_whose_exit_closes_the_tab() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::a_real_tui_exit_gives_a_shell_that_works_and_whose_exit_closes_the_tab") {
                return;
            }
            let mut real = real_bench(
                "grok",
                "printf 'last line\\r\\n\\033[?1049h\\033[?1000h'; exit 0",
            );
            real.until("the shell takes the TUI's place", |bench| {
                RealBench::is_plain_shell_running(bench)
                    && !bench
                        .workbench
                        .terminal
                        .as_ref()
                        .unwrap()
                        .alternate_screen()
            });
            // No stale exit follows the new shell.
            real.settle(1_500);
            assert!(RealBench::is_plain_shell_running(&real.bench));
            assert!(!real.bench.workbench.shell_exited_cleanly());
            assert_eq!(banner(&real.bench), None);
            assert!(real
                .bench
                .workbench
                .terminal
                .as_ref()
                .unwrap()
                .screen_text()
                .contains("last line"));
            real.type_line("echo hi$((1+1))");
            real.screen_has("hi2");
            let workbench = &mut real.bench.workbench;
            workbench
                .terminal
                .as_mut()
                .unwrap()
                .resize(30, 100, workbench.diag.log_mut());
            real.type_line("stty size");
            real.screen_has("30 100");
            assert!(RealBench::is_plain_shell_running(&real.bench));
            assert!(!real.bench.workbench.shell_exited_cleanly());

            real.type_line("exit");
            real.until("the tab closes", |bench| {
                bench.workbench.shell_exited_cleanly()
            });
            real.finish();
        }

        /// `Open shell` after an unclean end, and after a plain `Terminal SSH`
        /// shell ended, through the real supervisor: typing then works.
        #[cfg(unix)]
        #[test]
        fn a_real_open_shell_after_an_unclean_end_takes_input() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::a_real_open_shell_after_an_unclean_end_takes_input") {
                return;
            }
            for (kind, script) in [("claude", "exit 3"), ("shell", "")] {
                let mut real = real_bench(kind, script);
                if kind == "shell" {
                    real.until("the shell prompt", |bench| {
                        RealBench::is_plain_shell_running(bench)
                    });
                    real.type_line("exit 3");
                }
                real.until("the banner", |bench| banner(bench).is_some());
                assert_eq!(
                    action_label(&real.bench),
                    "Open shell",
                    "{kind}: the transport is connected"
                );
                real.bench.workbench.restart_terminal();
                real.until("the shell runs", |bench| {
                    RealBench::is_plain_shell_running(bench) && banner(bench).is_none()
                });
                real.type_line("echo back$((2+2))");
                real.screen_has("back4");
                real.settle(1_000);
                assert!(
                    RealBench::is_plain_shell_running(&real.bench),
                    "{kind}: no stale exit"
                );
                assert!(!real.bench.workbench.shell_exited_cleanly(), "{kind}");
                real.finish();
            }
        }

        fn watch_frame<'a>(
            frames: &'a [WireEnvelope],
            wanted: &RemotePath,
        ) -> Option<&'a WireEnvelope> {
            frames.iter().find(
                |frame| matches!(&frame.operation, Operation::WatchDir { path } if path == wanted),
            )
        }

        fn lists(frames: &[WireEnvelope], wanted: &RemotePath) -> bool {
            frames
                .iter()
                .any(|frame| matches!(&frame.operation, Operation::List { path } if path == wanted))
        }

        fn git_reads(frames: &[WireEnvelope]) -> bool {
            frames
                .iter()
                .any(|frame| matches!(frame.operation, Operation::GitRead { .. }))
        }

        /// A current companion: one subscription per shown directory, pushes
        /// that name the changed entry, and `GitChanged` for the repository.
        /// Only what a push names is reloaded, `.git/index` included (it
        /// reaches the tab as `GitChanged`, never as a listing change).
        #[test]
        fn pushed_notifications_reload_only_what_changed() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::pushed_notifications_reload_only_what_changed") {
                return;
            }
            let helper = APP_VERSION;
            let (mut bench, mut sent) = watched_bench(helper);
            sent.extend(quiesce(&mut bench, helper));
            let root = bench.root.clone();
            let src = remote_path("/home/vscode/src");
            let root_watch = watch_frame(&sent, &root)
                .expect("the root is subscribed per directory")
                .request_id;

            // Expanding a folder subscribes to it.
            bench
                .workbench
                .remote_workspace_mut()
                .unwrap()
                .expand(src.clone())
                .unwrap();
            let expanded = drive(&mut bench, helper, 10);
            let src_watch = watch_frame(&expanded, &src)
                .expect("an expanded folder is subscribed")
                .request_id;
            quiesce(&mut bench, helper);

            // A nested entry changes: that folder and Git reload, nothing else.
            bench.send(WireEnvelope::new(
                current_identity(&bench),
                src_watch,
                Operation::Changed {
                    path: remote_path("/home/vscode/src/new.txt"),
                },
            ));
            let after = drive(&mut bench, helper, 20);
            assert!(lists(&after, &src), "the folder that changed reloads");
            assert!(!lists(&after, &root), "no other folder reloads");
            assert!(git_reads(&after), "Git is refreshed");

            // `.git/index` moved: Git reloads, no listing does.
            quiesce(&mut bench, helper);
            bench.send(WireEnvelope::new(
                current_identity(&bench),
                root_watch,
                Operation::GitChanged,
            ));
            let after = drive(&mut bench, helper, 20);
            assert!(git_reads(&after), "GitChanged refreshes Git");
            assert!(
                !after
                    .iter()
                    .any(|frame| matches!(frame.operation, Operation::List { .. })),
                "GitChanged reloads no listing"
            );

            // A path the subscription cannot name is refused, not applied.
            quiesce(&mut bench, helper);
            bench.send(WireEnvelope::new(
                current_identity(&bench),
                src_watch,
                Operation::Changed {
                    path: remote_path("/home/vscode/elsewhere/x"),
                },
            ));
            let after = drive(&mut bench, helper, 15);
            assert!(!lists(&after, &src) && !git_reads(&after));

            // Collapsing releases the subscription and its pushes stop counting.
            bench
                .workbench
                .remote_workspace_mut()
                .unwrap()
                .collapse(&src);
            let after = drive(&mut bench, helper, 10);
            assert!(
                after.iter().any(|frame| matches!(
                    &frame.operation,
                    Operation::UnwatchDir { path } if path == &src
                )),
                "a collapsed folder is unsubscribed"
            );
            bench.send(WireEnvelope::new(
                current_identity(&bench),
                src_watch,
                Operation::Changed {
                    path: remote_path("/home/vscode/src/late.txt"),
                },
            ));
            let after = drive(&mut bench, helper, 15);
            assert!(!lists(&after, &src) && !git_reads(&after));
        }

        /// M5: a hidden remote tab only marks what changed; it reloads on
        /// being shown, so a background tab costs the server nothing per push.
        #[test]
        fn a_hidden_remote_tab_reloads_what_changed_when_shown() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::a_hidden_remote_tab_reloads_what_changed_when_shown") {
                return;
            }
            let helper = APP_VERSION;
            let (mut bench, mut sent) = watched_bench(helper);
            sent.extend(quiesce(&mut bench, helper));
            let root = bench.root.clone();
            let root_watch = watch_frame(&sent, &root).unwrap().request_id;
            bench.workbench.visible = false;
            bench.send(WireEnvelope::new(
                current_identity(&bench),
                root_watch,
                Operation::Changed {
                    path: remote_path("/home/vscode/new.txt"),
                },
            ));
            let hidden = drive(&mut bench, helper, 15);
            assert!(!lists(&hidden, &root) && !git_reads(&hidden));
            bench.workbench.visible = true;
            let shown = drive(&mut bench, helper, 15);
            assert!(lists(&shown, &root), "the listing reloads once shown");
            assert!(git_reads(&shown), "and so does Git");
        }

        /// M4: the client's in-flight window being full is back-pressure. The
        /// command waits for the next pump instead of the link being treated
        /// as broken.
        #[test]
        fn a_full_client_window_holds_a_command_back_instead_of_disconnecting() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::a_full_client_window_holds_a_command_back_instead_of_disconnecting") {
                return;
            }
            let helper = APP_VERSION;
            let (mut bench, _) = watched_bench(helper);
            quiesce(&mut bench, helper);
            let client = bench
                .workbench
                .remote
                .as_ref()
                .unwrap()
                .client
                .clone()
                .unwrap();
            // Fill the window as a burst of other traffic (heartbeats) would.
            let mut filled = 0;
            while client.request(Operation::Heartbeat, None).is_ok() {
                filled += 1;
            }
            assert!(filled > 0);
            // The client's writer thread sends them on its own schedule: wait
            // for all of them rather than for a fixed time.
            let mut beats = Vec::new();
            let deadline = Instant::now() + Duration::from_secs(30);
            while beats.len() < filled {
                assert!(
                    Instant::now() < deadline,
                    "only {} of {filled} heartbeats were sent",
                    beats.len()
                );
                bench.pump();
                beats.extend(
                    bench
                        .take_written()
                        .into_iter()
                        .filter(|frame| matches!(frame.operation, Operation::Heartbeat)),
                );
                thread::sleep(Duration::from_millis(2));
            }
            // And no more than the window admitted.
            bench.pump();
            assert!(bench
                .take_written()
                .iter()
                .all(|frame| !matches!(frame.operation, Operation::Heartbeat)));
            assert_eq!(beats.len(), filled);

            let src = remote_path("/home/vscode/src");
            bench
                .workbench
                .remote_workspace_mut()
                .unwrap()
                .expand(src.clone())
                .unwrap();
            let held = drive(&mut bench, helper, 10);
            assert!(!lists(&held, &src), "the window is full: nothing is sent");
            assert_eq!(
                bench.workbench.remote_connection(),
                Some(crate::remote_workspace::ConnectionState::Connected),
                "back-pressure is not a disconnect"
            );
            // The window opens: the held command goes out, in order.
            for beat in &beats {
                bench.reply(beat, Operation::Ack);
            }
            let released = drive(&mut bench, helper, 10);
            assert!(lists(&released, &src), "the held command is sent");
            assert_eq!(
                bench.workbench.remote_connection(),
                Some(crate::remote_workspace::ConnectionState::Connected)
            );
        }

        /// m2: a notification under an id this tab does not map is dropped, not
        /// handed to the workspace as if it were one of its own request ids.
        #[test]
        fn a_notification_under_an_unmapped_id_is_dropped() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::a_notification_under_an_unmapped_id_is_dropped") {
                return;
            }
            let helper = APP_VERSION;
            let (mut bench, _) = watched_bench(helper);
            quiesce(&mut bench, helper);
            let root = bench.root.clone();
            bench.send(WireEnvelope::new(
                current_identity(&bench),
                987_654,
                Operation::Changed { path: root.clone() },
            ));
            bench.send(WireEnvelope::new(
                current_identity(&bench),
                987_655,
                Operation::GitChanged,
            ));
            let after = drive(&mut bench, helper, 15);
            assert!(!lists(&after, &root) && !git_reads(&after));
        }

        /// A real companion supervisor on a loopback socket, behind the tab's
        /// real client: the bench's fake stream is relayed to it and back.
        /// Nothing here reaches a remote host. The supervisor's launch child is
        /// an idle script, so no terminal program is needed.
        #[cfg(unix)]
        struct LoopbackCompanion {
            stop: Arc<std::sync::atomic::AtomicBool>,
            relay: Option<thread::JoinHandle<()>>,
            runner: Option<thread::JoinHandle<Result<(), ErrorCode>>>,
            _temp: tempfile::TempDir,
        }

        #[cfg(unix)]
        impl Drop for LoopbackCompanion {
            fn drop(&mut self) {
                self.stop.store(true, Ordering::Relaxed);
                if let Some(relay) = self.relay.take() {
                    let _ = relay.join();
                }
                // The supervisor ends with its lease or when the test exits;
                // its thread is not waited for.
                self.runner.take();
            }
        }

        #[cfg(unix)]
        fn loopback_companion(
            bench: &RemoteBench,
            workspace: &std::path::Path,
        ) -> LoopbackCompanion {
            use made_remote::supervisor::{capability_bytes, ChildLaunch, Endpoint, Supervisor};
            use std::io::{Read, Write};
            use std::os::unix::fs::PermissionsExt;

            let temp = tempfile::tempdir().unwrap();
            let runtime = temp.path().join("remote/runtime/sha256-0123456789abcdef");
            made_platform::ensure_private_directory(&runtime).unwrap();
            // The "companion" executable the supervisor starts as its child.
            let companion = temp.path().join("fake-companion");
            std::fs::write(&companion, "#!/bin/sh\nexec sleep 600\n").unwrap();
            std::fs::set_permissions(&companion, std::fs::Permissions::from_mode(0o755)).unwrap();
            let first = WireEnvelope::new(
                bench.identity.clone(),
                1,
                Operation::Open {
                    directory: bench.root.clone(),
                    target: LaunchTarget::Shell,
                    rows: 24,
                    cols: 80,
                },
            );
            let supervisor = Supervisor::create(
                &first,
                runtime.clone(),
                temp.path(),
                &companion,
                ChildLaunch {
                    program: "/bin/sh".into(),
                    args: vec!["-c".into(), "sleep 600".into()],
                    cwd: workspace.to_path_buf(),
                    env: vec![
                        ("HOME".into(), temp.path().into()),
                        ("PATH".into(), "/usr/bin:/bin".into()),
                        ("TERM".into(), "xterm-256color".into()),
                    ],
                },
                None,
            )
            .expect("supervisor create");
            let runner = thread::spawn(move || supervisor.run());
            let limit = Instant::now() + Duration::from_secs(20);
            let endpoint: Endpoint = loop {
                assert!(Instant::now() < limit, "endpoint.json was never published");
                if let Ok(bytes) = std::fs::read(runtime.join("endpoint.json")) {
                    break serde_json::from_slice(&bytes).expect("endpoint");
                }
                thread::sleep(Duration::from_millis(20));
            };
            let mut socket = std::net::TcpStream::connect(endpoint.addr).unwrap();
            socket.set_nodelay(true).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_millis(5)))
                .unwrap();
            let mut preamble = capability_bytes(&bench.identity).unwrap().to_vec();
            preamble.extend_from_slice(&bench.identity.authority.0);
            preamble.extend_from_slice(&bench.identity.epoch.to_be_bytes());
            let written = bench.stream.written.clone();
            let events = bench.stream.events.clone();
            let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let stopped = stop.clone();
            let relay = thread::spawn(move || {
                let mut first = Some(preamble);
                let mut chunk = vec![0u8; 65536];
                while !stopped.load(Ordering::Relaxed) {
                    let out = std::mem::take(&mut *written.lock().unwrap());
                    if !out.is_empty() {
                        let mut bytes = first.take().unwrap_or_default();
                        bytes.extend(out);
                        if socket.write_all(&bytes).is_err() {
                            break;
                        }
                    }
                    match socket.read(&mut chunk) {
                        Ok(0) => break,
                        Ok(n) => events
                            .lock()
                            .unwrap()
                            .push_back(SshEvent::Data(chunk[..n].to_vec())),
                        Err(_) => {}
                    }
                }
            });
            LoopbackCompanion {
                stop,
                relay: Some(relay),
                runner: Some(runner),
                _temp: temp,
            }
        }

        #[cfg(unix)]
        fn git_in(directory: &std::path::Path, args: &[&str]) {
            let output = std::process::Command::new("git")
                .arg("-C")
                .arg(directory)
                .args([
                    "-c",
                    "user.name=Made Test",
                    "-c",
                    "user.email=made-test@example.invalid",
                    "-c",
                    "commit.gpgsign=false",
                ])
                .args(args)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_SYSTEM", "/dev/null")
                .output()
                .unwrap();
            assert!(output.status.success(), "git {args:?}");
        }

        /// Pump the tab until `done`, at most `limit`.
        #[cfg(unix)]
        fn pump_for(
            bench: &mut RemoteBench,
            limit: Duration,
            mut done: impl FnMut(&RemoteBench) -> bool,
        ) -> bool {
            let deadline = Instant::now() + limit;
            while Instant::now() < deadline {
                bench.pump();
                bench.workbench.poll_integrations(Instant::now());
                if done(bench) {
                    return true;
                }
                thread::sleep(Duration::from_millis(5));
            }
            false
        }

        /// As [`pump_for`], with the open file and diff applied as a frame does.
        #[cfg(unix)]
        fn run_for(
            bench: &mut RemoteBench,
            limit: Duration,
            mut done: impl FnMut(&RemoteBench) -> bool,
        ) -> bool {
            let deadline = Instant::now() + limit;
            while Instant::now() < deadline {
                bench.pump();
                bench.workbench.process_remote_file();
                bench.workbench.poll_integrations(Instant::now());
                if done(bench) {
                    return true;
                }
                thread::sleep(Duration::from_millis(5));
            }
            false
        }

        /// The safety net off, so every request counted has another cause.
        #[cfg(unix)]
        fn without_safety_net(bench: &mut RemoteBench) {
            let never = Duration::from_secs(86_400);
            let workspace = bench.workbench.remote_workspace_mut().unwrap();
            workspace.set_safety_net(never, never);
        }

        /// A file with unsaved edits is deleted on the server while its folder
        /// is collapsed: it is shown as deleted, nothing is asked for over and
        /// over, and the file put back is noticed. Nothing is faked between the
        /// file system and the open file.
        #[cfg(unix)]
        #[test]
        fn edits_of_a_file_deleted_on_the_server_settle_through_a_real_supervisor() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::edits_of_a_file_deleted_on_the_server_settle_through_a_real_supervisor") {
                return;
            }
            use crate::unsaved::Notice;
            let temp = tempfile::tempdir().unwrap();
            let workspace = std::fs::canonicalize(temp.path()).unwrap().join("work");
            let on_disk = workspace.join("src/one.txt");
            std::fs::create_dir_all(workspace.join("src")).unwrap();
            std::fs::write(&on_disk, "1").unwrap();
            let remote = |path: &std::path::Path| {
                RemotePath::new(path.as_os_str().as_encoded_bytes().to_vec()).unwrap()
            };
            let root = remote(&workspace);
            let src = remote(&workspace.join("src"));
            let mut bench = remote_bench_at(root.clone());
            let _companion = loopback_companion(&bench, &workspace);
            let _ = bench.attach();
            without_safety_net(&mut bench);
            let wait = Duration::from_secs(120);
            assert!(run_for(&mut bench, wait, |bench| {
                let workspace = bench.workbench.remote_workspace().unwrap();
                bench.workbench.remote.as_ref().unwrap().attached_once
                    && workspace.features().is_some()
                    && workspace.projection().directories.contains_key(&root)
            }));
            bench
                .workbench
                .remote_workspace_mut()
                .unwrap()
                .expand(src.clone())
                .unwrap();
            // Subscribing is asynchronous and slow on macOS.
            assert!(run_for(&mut bench, Duration::from_secs(180), |bench| {
                bench.workbench.remote_workspace().unwrap().is_watched(&src)
            }));
            bench.workbench.start_remote_file(remote(&on_disk));
            assert!(run_for(&mut bench, wait, |bench| {
                let file = bench.workbench.remote_file.as_ref();
                file.is_some_and(crate::remote_file_view::RemoteFileView::is_editing)
            }));
            let file = bench.workbench.remote_file.as_mut().unwrap();
            let editor = file.editor_mut().unwrap();
            editor.document_mut().text_mut().push_str("two");
            editor.note_document_changed();
            bench
                .workbench
                .remote_workspace_mut()
                .unwrap()
                .collapse(&src);
            run_for(&mut bench, Duration::from_secs(2), |_| false);
            assert!(bench.workbench.has_unsaved_edits());

            let requests = |bench: &RemoteBench| {
                let remote = bench.workbench.remote.as_ref().unwrap();
                let client = remote.client.as_ref().unwrap();
                client.request(Operation::Heartbeat, None).unwrap()
            };
            let notice = |bench: &RemoteBench| {
                let file = bench.workbench.remote_file.as_ref().unwrap();
                file.notice().cloned()
            };
            std::fs::remove_file(&on_disk).unwrap();
            // Closed, it would be open again by the end of the tick; its
            // folder's subscription would not.
            let mut released = 0;
            let mut watch = |bench: &RemoteBench| {
                let workspace = bench.workbench.remote_workspace().unwrap();
                if !workspace.is_watched(&src) {
                    released += 1;
                }
            };
            assert!(
                run_for(&mut bench, wait, |bench| {
                    watch(bench);
                    notice(bench) == Some(Notice::Deleted)
                }),
                "the deletion is shown"
            );
            run_for(&mut bench, Duration::from_secs(2), |bench| {
                watch(bench);
                false
            });
            let before = requests(&bench);
            run_for(&mut bench, Duration::from_secs(4), |bench| {
                watch(bench);
                false
            });
            let sent = requests(&bench) - before;
            // Heartbeats, and what a late notification may ask for.
            assert!(sent <= 20, "{sent} requests in 4 s");
            assert_eq!(released, 0, "the file stays open");
            assert!(bench.workbench.has_unsaved_edits());
            assert_eq!(notice(&bench), Some(Notice::Deleted));

            std::fs::write(&on_disk, "put back").unwrap();
            assert!(
                run_for(&mut bench, wait, |bench| {
                    notice(bench) == Some(Notice::DiskChanged)
                }),
                "the file put back is noticed"
            );
            assert!(bench.workbench.has_unsaved_edits());
        }

        /// The root changes twice before anything of the first change was sent,
        /// with unsaved edits open: they are still saved to the folder they came
        /// from, on the server's own file system.
        #[cfg(unix)]
        #[test]
        fn edits_are_saved_to_their_folder_after_two_fast_root_changes_through_a_real_supervisor() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::edits_are_saved_to_their_folder_after_two_fast_root_changes_through_a_real_supervisor") {
                return;
            }
            let temp = tempfile::tempdir().unwrap();
            let base = std::fs::canonicalize(temp.path()).unwrap();
            let workspace = base.join("work");
            let on_disk = workspace.join("one.txt");
            for folder in ["work", "next", "third"] {
                std::fs::create_dir(base.join(folder)).unwrap();
            }
            std::fs::write(&on_disk, "1\n").unwrap();
            let remote = |path: &std::path::Path| {
                RemotePath::new(path.as_os_str().as_encoded_bytes().to_vec()).unwrap()
            };
            let root = remote(&workspace);
            let third = remote(&base.join("third"));
            let mut bench = remote_bench_at(root.clone());
            let _companion = loopback_companion(&bench, &workspace);
            let _ = bench.attach();
            let wait = Duration::from_secs(120);
            assert!(run_for(&mut bench, wait, |bench| {
                let workspace = bench.workbench.remote_workspace().unwrap();
                bench.workbench.remote.as_ref().unwrap().attached_once
                    && workspace.features().is_some()
                    && workspace.projection().directories.contains_key(&root)
            }));
            bench.workbench.start_remote_file(remote(&on_disk));
            assert!(run_for(&mut bench, wait, |bench| {
                let file = bench.workbench.remote_file.as_ref();
                file.is_some_and(crate::remote_file_view::RemoteFileView::is_editing)
            }));
            let file = bench.workbench.remote_file.as_mut().unwrap();
            let editor = file.editor_mut().unwrap();
            editor.document_mut().text_mut().push_str("edited\n");
            editor.note_document_changed();
            // A tick notices the edits; then both changes come in one.
            bench.workbench.process_remote_file();
            let workspace = bench.workbench.remote_workspace_mut().unwrap();
            workspace.select_root(remote(&base.join("next"))).unwrap();
            workspace.select_root(third.clone()).unwrap();
            assert!(run_for(&mut bench, wait, |bench| {
                let workspace = bench.workbench.remote_workspace().unwrap();
                workspace.root() == &third
                    && workspace.projection().root_state
                        == crate::remote_workspace::Freshness::Current
            }));
            let file = bench.workbench.remote_file.as_mut().expect("kept open");
            assert_eq!(file.owner().map(|owner| &owner.path), Some(&root));
            let outcome = file.save_requested();
            bench.workbench.drive_remote_file(outcome);
            assert!(
                run_for(&mut bench, wait, |bench| {
                    let file = bench.workbench.remote_file.as_ref().unwrap();
                    !file.is_dirty() || file.notice().is_some()
                }),
                "the save was answered"
            );
            let file = bench.workbench.remote_file.as_ref().unwrap();
            assert_eq!(file.notice(), None);
            assert!(!file.is_dirty());
            assert!(std::fs::read_to_string(&on_disk)
                .unwrap()
                .contains("edited"));
            assert_eq!(std::fs::read_dir(base.join("next")).unwrap().count(), 0);
            assert_eq!(std::fs::read_dir(base.join("third")).unwrap().count(), 0);
        }

        /// An open diff over a quiet repository stays as it is through Git
        /// refreshes, and a write to its file, whose folder is not shown and
        /// whose status does not change by it, reaches it.
        #[cfg(unix)]
        #[test]
        fn an_open_diff_follows_its_file_and_not_the_refreshes_through_a_real_supervisor() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::an_open_diff_follows_its_file_and_not_the_refreshes_through_a_real_supervisor") {
                return;
            }
            let temp = tempfile::tempdir().unwrap();
            let workspace = std::fs::canonicalize(temp.path()).unwrap().join("work");
            let on_disk = workspace.join("src/one.txt");
            std::fs::create_dir_all(workspace.join("src")).unwrap();
            std::fs::write(&on_disk, "1\n").unwrap();
            git_in(&workspace, &["init", "-b", "main"]);
            git_in(&workspace, &["add", "-A"]);
            git_in(&workspace, &["commit", "-m", "first"]);
            std::fs::write(&on_disk, "2\n").unwrap();
            let remote = |path: &std::path::Path| {
                RemotePath::new(path.as_os_str().as_encoded_bytes().to_vec()).unwrap()
            };
            let src = remote(&workspace.join("src"));
            let mut bench = remote_bench_at(remote(&workspace));
            let _companion = loopback_companion(&bench, &workspace);
            let _ = bench.attach();
            without_safety_net(&mut bench);
            let wait = Duration::from_secs(120);
            assert!(run_for(&mut bench, wait, |bench| {
                let workspace = bench.workbench.remote_workspace().unwrap();
                workspace.features().is_some()
                    && workspace.projection().git_root_known
                    && status_is_current(bench)
            }));
            bench.workbench.remote_pending_diff = Some(RemoteDiffTarget {
                path: remote(&on_disk),
                side: made_remote::git_diff::DiffSide::WorkingTree,
                original: None,
                deleted: false,
            });
            bench.workbench.start_remote_diff();
            assert!(
                run_for(&mut bench, Duration::from_secs(180), |bench| {
                    bench.workbench.remote_workspace().unwrap().is_watched(&src)
                }),
                "the folder of the diff's file is watched"
            );
            run_for(&mut bench, Duration::from_secs(4), |_| false);
            let text = |bench: &RemoteBench| -> String {
                let diff = bench.workbench.remote_diff.as_ref().unwrap();
                let hunks = diff.view.hunks().unwrap_or_default();
                let lines = hunks.iter().flat_map(|hunk| &hunk.lines);
                lines.map(|line| line.text.as_str()).collect()
            };
            assert_eq!(text(&bench), "12");

            let (mut marked, mut reads, mut was, mut reading) = (0, 0, false, None);
            for _ in 0..10 {
                bench
                    .workbench
                    .remote_workspace_mut()
                    .unwrap()
                    .refresh_git()
                    .unwrap();
                assert!(run_for(&mut bench, wait, |bench| {
                    let diff = bench.workbench.remote_diff.as_ref().unwrap();
                    marked += u32::from(diff.view.is_refreshing() && !was);
                    was = diff.view.is_refreshing();
                    reads += u32::from(diff.reading.is_some() && diff.reading != reading);
                    reading = diff.reading;
                    status_is_current(bench) && reading.is_none()
                }));
            }
            // A late notification of the setup may ask for one.
            assert!(marked <= 1, "marked {marked} times");
            assert!(reads <= 2, "{reads} rereads");

            // Same status, other content.
            std::fs::write(&on_disk, "3\n").unwrap();
            assert!(
                run_for(&mut bench, wait, |bench| text(bench) == "13"),
                "the change reaches the diff"
            );
            let diff = bench.workbench.remote_diff.as_ref().unwrap();
            assert!(!diff.view.is_refreshing());
        }

        /// m9: the whole chain, no fakes between the file system and the
        /// tab's projection. A real supervisor and a real filesystem watcher,
        /// the real client, the workbench pump and the workspace: a write in a
        /// nested expanded folder and a `git add` reach the projection as a
        /// pushed notification and a reload, with no manual refresh.
        #[cfg(unix)]
        #[test]
        fn a_nested_write_and_a_git_add_reach_the_projection_through_a_real_supervisor() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::a_nested_write_and_a_git_add_reach_the_projection_through_a_real_supervisor") {
                return;
            }
            let temp = tempfile::tempdir().unwrap();
            let workspace = std::fs::canonicalize(temp.path()).unwrap().join("work");
            std::fs::create_dir_all(workspace.join("src/deep")).unwrap();
            std::fs::write(workspace.join("src/one.txt"), "1").unwrap();
            git_in(&workspace, &["init", "-b", "main"]);
            git_in(&workspace, &["add", "-A"]);
            git_in(&workspace, &["commit", "-m", "first"]);

            let root = RemotePath::new(workspace.as_os_str().as_encoded_bytes().to_vec()).unwrap();
            let mut bench = remote_bench_at(root.clone());
            let _companion = loopback_companion(&bench, &workspace);
            let attach = bench.attach();
            let _ = attach;

            // Attached, the root listed, Git read, the root subscribed.
            assert!(
                pump_for(&mut bench, Duration::from_secs(120), |bench| {
                    let workspace = bench.workbench.remote_workspace().unwrap();
                    let projection = workspace.projection();
                    bench.workbench.remote.as_ref().unwrap().attached_once
                        && projection.git_root_known
                        && projection.directories.get(&root).is_some_and(|d| {
                            d.freshness == crate::remote_workspace::Freshness::Current
                                && !d.entries.is_empty()
                        })
                }),
                "the tab did not attach and list the root"
            );

            // Expand `src`; its subscription is made and acknowledged.
            let src = RemotePath::new(
                workspace
                    .join("src")
                    .as_os_str()
                    .as_encoded_bytes()
                    .to_vec(),
            )
            .unwrap();
            bench
                .workbench
                .remote_workspace_mut()
                .unwrap()
                .expand(src.clone())
                .unwrap();
            assert!(pump_for(&mut bench, Duration::from_secs(60), |bench| {
                bench
                    .workbench
                    .remote_workspace()
                    .unwrap()
                    .projection()
                    .directories
                    .get(&src)
                    .is_some_and(|d| d.freshness == crate::remote_workspace::Freshness::Current)
            }));

            // The subscription is established asynchronously (on macOS,
            // slowly): write only once the companion acknowledged it, so what
            // is measured is the notification and not the safety net.
            assert!(pump_for(&mut bench, Duration::from_secs(180), |bench| {
                bench.workbench.remote_workspace().unwrap().is_watched(&src)
            }));
            // Let the reload the acknowledgement causes, and whatever else
            // follows a registration, finish first.
            pump_for(&mut bench, Duration::from_secs(4), |_| false);

            // A write in the expanded nested folder shows up in the listing
            // without a reload from the user, within the SSH-09 budget (a
            // generous bound for a loaded machine: macOS FSEvents here).
            let wanted = RemotePath::new(
                workspace
                    .join("src/new.txt")
                    .as_os_str()
                    .as_encoded_bytes()
                    .to_vec(),
            )
            .unwrap();
            std::fs::write(workspace.join("src/new.txt"), "n").unwrap();
            let wrote = Instant::now();
            assert!(
                pump_for(&mut bench, Duration::from_secs(10), |bench| {
                    bench
                        .workbench
                        .remote_workspace()
                        .unwrap()
                        .projection()
                        .directories
                        .get(&src)
                        .is_some_and(|d| d.entries.iter().any(|e| e.path == wanted))
                }),
                "the written file never reached the listing"
            );
            let latency = wrote.elapsed();
            eprintln!("[e2e] nested write -> projection listing {latency:?}");
            assert!(latency < Duration::from_secs(3), "{latency:?}");

            // `git add`: the Source Control projection shows the staged file.
            // Git's metadata watch follows the root's acknowledgement on the
            // companion's watcher thread; it was given time above.
            std::fs::write(workspace.join("staged.txt"), "s").unwrap();
            git_in(&workspace, &["add", "staged.txt"]);
            let wrote = Instant::now();
            assert!(
                pump_for(&mut bench, Duration::from_secs(10), |bench| {
                    bench
                        .workbench
                        .remote_workspace()
                        .unwrap()
                        .projection()
                        .git_view
                        .as_ref()
                        .is_some_and(|view| {
                            view.groups.iter().any(|group| {
                                group.title == "Staged Changes"
                                    && group
                                        .rows
                                        .iter()
                                        .any(|row| row.path.as_bytes().ends_with(b"/staged.txt"))
                            })
                        })
                }),
                "the staged file never reached Source Control"
            );
            let git_latency = wrote.elapsed();
            assert!(git_latency < Duration::from_secs(3), "{git_latency:?}");
            eprintln!("[e2e] git add -> projection git view {git_latency:?}");
            assert_eq!(
                bench.workbench.remote_connection(),
                Some(crate::remote_workspace::ConnectionState::Connected)
            );
        }

        /// A companion that predates `WatchDir` is never sent it or its
        /// release, however much is expanded.
        #[test]
        fn an_older_companion_only_gets_the_root_watch() {
            if crate::isolated_home::isolated("workbench::tests::unsolicited_remote_snapshots::an_older_companion_only_gets_the_root_watch") {
                return;
            }
            let helper = "0.0.1";
            let (mut bench, mut sent) = watched_bench(helper);
            let src = remote_path("/home/vscode/src");
            bench
                .workbench
                .remote_workspace_mut()
                .unwrap()
                .expand(src.clone())
                .unwrap();
            sent.extend(drive(&mut bench, helper, 15));
            bench
                .workbench
                .remote_workspace_mut()
                .unwrap()
                .collapse(&src);
            sent.extend(drive(&mut bench, helper, 15));
            assert!(sent
                .iter()
                .any(|frame| matches!(frame.operation, Operation::Watch { .. })));
            assert!(!sent.iter().any(|frame| matches!(
                frame.operation,
                Operation::WatchDir { .. } | Operation::UnwatchDir { .. }
            )));
        }
    }

    #[test]
    fn remote_preview_failure_and_stale_states_do_not_spin() {
        use crate::remote_workspace::{Freshness, PreviewProjection};
        use made_remote::protocol::{ErrorCode, RemotePath};

        let path = RemotePath::new(b"/project/file.txt".to_vec()).unwrap();
        let preview = |freshness| PreviewProjection {
            path: path.clone(),
            kind: None,
            data: Vec::new(),
            freshness,
        };
        let (loading, error) = remote_preview_loading_and_error(
            &preview(Freshness::Unavailable(ErrorCode::Timeout)),
            false,
            false,
        );
        assert!(!loading, "failure must not paint a loading spinner");
        assert!(error
            .as_deref()
            .is_some_and(|error| error.contains("timed out")));

        let (loading, error) = remote_preview_loading_and_error(
            &preview(Freshness::Unavailable(ErrorCode::Timeout)),
            true,
            true,
        );
        assert!(!loading, "error must suppress the loading spinner");
        assert!(error.is_some());

        let (loading, error) =
            remote_preview_loading_and_error(&preview(Freshness::Stale), false, false);
        assert!(!loading, "stale without a document must not spin forever");
        assert!(error
            .as_deref()
            .is_some_and(|error| error.contains("stale")));

        let (loading, error) =
            remote_preview_loading_and_error(&preview(Freshness::Stale), true, false);
        assert!(!loading);
        assert!(error.is_none(), "a retained document is shown while stale");

        let (loading, error) =
            remote_preview_loading_and_error(&preview(Freshness::Loading), false, true);
        assert!(loading);
        assert!(error.is_none());

        let (loading, error) =
            remote_preview_loading_and_error(&preview(Freshness::Current), false, false);
        assert!(!loading);
        assert!(error.is_none());
    }

    /// Locale variables an app started from Finder does not have.
    fn without_locale(options: made_terminal::PtyOptions) -> made_terminal::PtyOptions {
        options
            .without_env("LC_ALL")
            .without_env("LC_CTYPE")
            .without_env("LANG")
    }

    fn set_ctype(options: &made_terminal::PtyOptions) -> Option<String> {
        options
            .env
            .iter()
            .rev()
            .find(|(key, _)| key == "LC_CTYPE")
            .map(|(_, value)| value.to_string_lossy().into_owned())
    }

    #[test]
    #[cfg(unix)]
    fn local_terminal_without_a_locale_gets_a_utf8_ctype() {
        let platform = host_platform();
        let options = without_locale(made_terminal::PtyOptions::new(std::env::temp_dir()));
        let ctype = set_ctype(&with_utf8_ctype(&platform, options));
        let ctype = ctype.expect("a UTF-8 LC_CTYPE for a locale-less environment");
        assert!(
            made_platform::locale::installed_locales().contains(&ctype),
            "{ctype} comes from locale -a"
        );
        let lower = ctype.to_ascii_lowercase();
        assert!(lower.contains("utf-8") || lower.contains("utf8"), "{ctype}");
    }

    #[test]
    #[cfg(unix)]
    fn local_terminal_keeps_an_existing_utf8_locale() {
        let platform = host_platform();
        for (name, value) in [
            ("LANG", "pt_BR.UTF-8"),
            ("LC_CTYPE", "UTF-8"),
            ("LC_ALL", "en_US.utf8"),
        ] {
            let options = without_locale(made_terminal::PtyOptions::new(std::env::temp_dir()))
                .with_env(name, value);
            let options = with_utf8_ctype(&platform, options);
            assert_eq!(
                set_ctype(&options).as_deref(),
                (name == "LC_CTYPE").then_some(value)
            );
        }
        // A non-UTF-8 LC_ALL overrides LC_CTYPE; it is left to the user.
        let options = without_locale(made_terminal::PtyOptions::new(std::env::temp_dir()))
            .with_env("LC_ALL", "C");
        assert_eq!(set_ctype(&with_utf8_ctype(&platform, options)), None);
    }

    /// Type `echo X$((1+1))éY` into a fresh macOS `/bin/bash` 3.2 started
    /// through the local spawn path and return what the command printed.
    #[cfg(target_os = "macos")]
    fn typed_accent_output(fix_locale: bool) -> String {
        let home = tempfile::tempdir().unwrap();
        let platform = host_platform();
        // An empty inputrc: a user's `set input-meta on` or `convert-meta off`
        // would keep 8-bit input even under the C locale.
        let inputrc = home.path().join("inputrc");
        std::fs::write(&inputrc, "").unwrap();
        let options = without_locale(made_terminal::PtyOptions::new(home.path()))
            .with_shell("/bin/bash")
            .with_env("HOME", home.path())
            .with_env("INPUTRC", &inputrc)
            .without_env("BASHOPTS")
            .without_env("SHELLOPTS")
            .without_env("BASH_ENV")
            .without_env("ENV");
        let options = if fix_locale {
            with_utf8_ctype(&platform, options)
        } else {
            options
        };
        let mut pty = made_terminal::PtyProcess::spawn(&platform, options).unwrap();
        pty.write("echo X$((1+1))\u{e9}Y\r".as_bytes()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut output = Vec::new();
        let line = loop {
            if let Ok(made_terminal::PtyEvent::Data(bytes)) =
                pty.recv_timeout(Duration::from_millis(100))
            {
                output.extend_from_slice(&bytes);
            }
            let text = String::from_utf8_lossy(&output);
            if let Some(line) = text
                .split(['\r', '\n'])
                .find(|line| line.starts_with("X2") && line.ends_with('Y'))
            {
                break line.to_owned();
            }
            assert!(Instant::now() < deadline, "no command output: {text:?}");
        };
        let _ = pty.kill();
        line
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn macos_bash_keeps_typed_accents_without_an_inherited_locale() {
        assert_eq!(typed_accent_output(true), "X2\u{e9}Y");
        // Without the fix bash 3.2 readline drops the 8-bit bytes.
        assert_eq!(typed_accent_output(false), "X2Y");
    }

    mod tab_ssh_passwords {
        use super::*;
        use made_remote::protocol::{Capabilities, RemotePath, RemoteTarget};

        const PASSWORD: &str = "me@lab.invalid's password: ";

        struct Storage;

        impl crate::ssh_servers::ServerStorage for Storage {
            fn read(
                &mut self,
                _limit: usize,
            ) -> Result<Option<Vec<u8>>, crate::ssh_servers::StorageError> {
                Ok(None)
            }
            fn replace(&mut self, _: &[u8]) -> Result<(), crate::ssh_servers::StorageError> {
                Ok(())
            }
        }

        /// A remote tab whose launch probe is scripted; no SSH runs.
        fn probing() -> (
            Workbench,
            crate::ssh_servers::ScriptedAttempt<crate::ssh_servers::ProbeReport>,
            made_remote::protocol::AuthorityId,
        ) {
            let mut registry = crate::ssh_servers::ServerRegistry::load(Storage).unwrap();
            let authority = registry
                .add(crate::ssh_servers::ServerMetadata {
                    display_name: "lab".to_owned(),
                    host: "lab.invalid".to_owned(),
                    user: None,
                    port: None,
                    key_file: None,
                    initial_directory: None,
                })
                .unwrap();
            let snapshot = registry.snapshot(authority).unwrap();
            let root = RemotePath::new(b"/srv".to_vec()).unwrap();
            let mut workbench = idle_workbench(TerminalTarget::RemoteShell { authority }, None);
            workbench.remote = Some(RemoteTab::connecting(snapshot, root).unwrap());
            let (probe, script) =
                crate::ssh_servers::scripted_probe(crate::ssh_servers::ProbeTicket {
                    authority,
                    attempt: 1,
                });
            workbench.remote.as_mut().unwrap().probe = Some(probe);
            (workbench, script, authority)
        }

        fn metadata(host: &str) -> crate::ssh_servers::ServerMetadata {
            crate::ssh_servers::ServerMetadata {
                display_name: "lab".to_owned(),
                host: host.to_owned(),
                user: None,
                port: None,
                key_file: None,
                initial_directory: None,
            }
        }

        /// The cache key of the tab's own record snapshot.
        fn key(authority: made_remote::protocol::AuthorityId) -> crate::credential_cache::CacheKey {
            crate::credential_cache::CacheKey::new(authority, &metadata("lab.invalid"))
        }

        fn prompt(id: u64) -> made_platform::ssh_askpass::PromptRequest {
            made_platform::ssh_askpass::PromptRequest {
                id,
                text: PASSWORD.to_owned(),
                expires_at: Instant::now() + Duration::from_secs(300),
            }
        }

        fn shown(workbench: &Workbench) -> bool {
            workbench.remote_prompt_id().is_some()
        }

        fn answer(workbench: &mut Workbench, text: &str) {
            *workbench.remote_prompt_draft().unwrap() = text.to_owned();
            workbench.submit_remote_auth(true);
        }

        fn report() -> crate::ssh_servers::ProbeReport {
            crate::ssh_servers::ProbeReport {
                capabilities: Capabilities::new(RemoteTarget::LinuxX64, "probe"),
                claude: false,
            }
        }

        #[test]
        fn the_tab_badge_state_follows_the_transport_phase() {
            if crate::isolated_home::isolated("workbench::tests::tab_ssh_passwords::the_tab_badge_state_follows_the_transport_phase") {
                return;
            }
            use crate::theme::HostStatusGlyph as G;
            let (mut workbench, _script, _) = probing();
            assert_eq!(workbench.remote_host().unwrap().0, "lab");
            assert_eq!(workbench.remote_host().unwrap().1, "lab.invalid");
            for (phase, glyph) in [
                (RemotePhase::Connecting, Some(G::Connecting)),
                (RemotePhase::AwaitingAttach, Some(G::Connecting)),
                (RemotePhase::NeedsHostApproval, Some(G::ApprovalNeeded)),
                (RemotePhase::Failed, Some(G::Failed)),
            ] {
                workbench.remote.as_mut().unwrap().phase = phase;
                assert_eq!(workbench.remote_transport_glyph(), glyph);
            }
            // Ready but not attached: disconnected.
            workbench.remote.as_mut().unwrap().phase = RemotePhase::Ready;
            assert_eq!(workbench.remote_transport_glyph(), Some(G::NotConnected));
            assert_eq!(
                idle_workbench(TerminalTarget::Shell, None).remote_transport_glyph(),
                None
            );
        }

        fn error_text_painted(output: &egui::FullOutput) -> bool {
            fn visit(shape: &egui::Shape) -> bool {
                match shape {
                    egui::Shape::Text(text) => {
                        text.override_text_color == Some(crate::theme::ERROR)
                            || text
                                .galley
                                .job
                                .sections
                                .iter()
                                .any(|section| section.format.color == crate::theme::ERROR)
                    }
                    egui::Shape::Vec(shapes) => shapes.iter().any(visit),
                    _ => false,
                }
            }
            output.shapes.iter().any(|clipped| visit(&clipped.shape))
        }

        #[test]
        fn a_connecting_tab_shows_a_neutral_state_and_only_a_failure_shows_the_error() {
            if crate::isolated_home::isolated("workbench::tests::tab_ssh_passwords::a_connecting_tab_shows_a_neutral_state_and_only_a_failure_shows_the_error") {
                return;
            }
            let (mut workbench, _script, _) = probing();
            workbench.set_visible(true);
            let ctx = egui::Context::default();
            crate::theme::install(&ctx);
            for phase in [
                RemotePhase::Connecting,
                RemotePhase::Staging,
                RemotePhase::AwaitingAttach,
            ] {
                workbench.remote.as_mut().unwrap().phase = phase;
                let output = workbench_frame(&ctx, &mut workbench, 900.0, Vec::new());
                let text = ui_text(&output);
                assert!(text.contains("Connecting"), "{text}");
                assert!(!text.contains("Terminal unavailable"), "{text}");
                assert!(!error_text_painted(&output), "no error styling: {text}");
            }
            workbench.remote.as_mut().unwrap().phase = RemotePhase::Failed;
            let output = workbench_frame(&ctx, &mut workbench, 900.0, Vec::new());
            assert!(ui_text(&output).contains("Terminal unavailable"));
            assert!(error_text_painted(&output), "a real failure stays red");
        }

        #[test]
        fn enter_in_the_tab_password_field_submits_the_prompt() {
            if crate::isolated_home::isolated("workbench::tests::tab_ssh_passwords::enter_in_the_tab_password_field_submits_the_prompt") {
                return;
            }
            let (mut workbench, script, _) = probing();
            workbench.set_visible(true);
            script.prompts.send(prompt(1)).unwrap();
            workbench.poll_remote_prompt();
            assert!(shown(&workbench));
            *workbench.remote_prompt_draft().unwrap() = "secret".to_owned();
            let ctx = egui::Context::default();
            crate::theme::install(&ctx);
            for _ in 0..3 {
                workbench_frame(&ctx, &mut workbench, 900.0, Vec::new());
            }
            ctx.memory_mut(|memory| memory.request_focus(crate::ui::ssh_field_id("prompt")));
            workbench_frame(&ctx, &mut workbench, 900.0, Vec::new());
            assert_eq!(script.answer(), None, "nothing is sent before Enter");
            for pressed in [true, false] {
                workbench_frame(
                    &ctx,
                    &mut workbench,
                    900.0,
                    vec![egui::Event::Key {
                        key: egui::Key::Enter,
                        physical_key: None,
                        pressed,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    }],
                );
            }
            assert_eq!(script.answer(), Some((1, true)));
        }

        #[test]
        fn a_vanished_program_names_its_catalog_label() {
            if crate::isolated_home::isolated(
                "workbench::tests::tab_ssh_passwords::a_vanished_program_names_its_catalog_label",
            ) {
                return;
            }
            for (program, label) in [(0, "OpenCode"), (1, "Grok Build"), (2, "Claude Code")] {
                let (mut workbench, _script, _) = probing();
                let remote = workbench.remote.as_mut().unwrap();
                remote.opencode = program == 0;
                remote.grok = program == 1;
                remote.claude = program == 2;
                workbench.finish_remote_probe(Ok(report()));
                let remote = workbench.remote.as_ref().unwrap();
                assert!(matches!(remote.phase, RemotePhase::Failed));
                assert_eq!(
                    remote.detail,
                    format!("{label} was not detected on this server. Nothing ran locally.")
                );
            }
        }

        #[test]
        fn a_typed_password_is_cached_only_after_authentication_and_never_resent() {
            if crate::isolated_home::isolated("workbench::tests::tab_ssh_passwords::a_typed_password_is_cached_only_after_authentication_and_never_resent") {
                return;
            }
            let (mut workbench, script, authority) = probing();
            script.prompts.send(prompt(1)).unwrap();
            workbench.poll_remote_prompt();
            assert!(shown(&workbench));
            answer(&mut workbench, "wrong");
            assert_eq!(script.answer(), Some((1, true)));
            assert!(
                !crate::credential_cache::cached(authority),
                "not cached before authentication"
            );
            // Rejected: OpenSSH asks again and the user is asked again.
            script.prompts.send(prompt(2)).unwrap();
            workbench.poll_remote_prompt();
            assert!(shown(&workbench));
            assert_eq!(script.answer(), None);
            answer(&mut workbench, "right");
            assert_eq!(script.answer(), Some((2, true)));
            workbench.finish_remote_probe(Ok(report()));
            assert!(crate::credential_cache::cached(authority));
            crate::credential_cache::forget_server(authority);
        }

        #[test]
        fn a_rejected_cached_password_is_sent_once_then_forgotten() {
            if crate::isolated_home::isolated("workbench::tests::tab_ssh_passwords::a_rejected_cached_password_is_sent_once_then_forgotten") {
                return;
            }
            let (mut workbench, script, authority) = probing();
            crate::credential_cache::remember(&key(authority), "stale");
            script.prompts.send(prompt(1)).unwrap();
            workbench.poll_remote_prompt();
            assert!(!shown(&workbench), "the cache answers once");
            assert_eq!(script.answer(), Some((1, true)));
            script.prompts.send(prompt(2)).unwrap();
            workbench.poll_remote_prompt();
            assert!(shown(&workbench), "never twice in one attempt");
            assert_eq!(script.answer(), None);
            assert!(!crate::credential_cache::cached(authority));
        }

        #[test]
        fn failed_or_cancelled_authentication_forgets_the_cached_password_it_sent() {
            if crate::isolated_home::isolated("workbench::tests::tab_ssh_passwords::failed_or_cancelled_authentication_forgets_the_cached_password_it_sent") {
                return;
            }
            let (mut workbench, script, authority) = probing();
            crate::credential_cache::remember(&key(authority), "stale");
            script.prompts.send(prompt(1)).unwrap();
            workbench.poll_remote_prompt();
            assert_eq!(script.answer(), Some((1, true)));
            workbench.finish_remote_probe(Err(crate::ssh_servers::AttemptError {
                class: crate::remote_session::SshFailureClass::AuthFailed,
                detail: "denied".to_owned(),
                fingerprint: None,
            }));
            assert!(!crate::credential_cache::cached(authority));

            let (mut workbench, script, authority) = probing();
            crate::credential_cache::remember(&key(authority), "stale");
            script.prompts.send(prompt(1)).unwrap();
            workbench.poll_remote_prompt();
            script.prompts.send(prompt(2)).unwrap();
            workbench.poll_remote_prompt();
            assert!(shown(&workbench));
            // Another tab validated a fresh value meanwhile: this tab's stale
            // rejection and its cancel leave it alone.
            crate::credential_cache::remember(&key(authority), "typed elsewhere");
            workbench.submit_remote_auth(false);
            assert!(crate::credential_cache::cached(authority));
            crate::credential_cache::forget_server(authority);
        }

        #[test]
        fn an_expired_tab_prompt_is_neither_answered_nor_held() {
            if crate::isolated_home::isolated("workbench::tests::tab_ssh_passwords::an_expired_tab_prompt_is_neither_answered_nor_held") {
                return;
            }
            let (mut workbench, script, authority) = probing();
            let mut late = prompt(1);
            late.expires_at = Instant::now() - Duration::from_secs(1);
            script.prompts.send(late).unwrap();
            workbench.poll_remote_prompt();
            assert!(shown(&workbench));
            answer(&mut workbench, "too late");
            assert_eq!(script.answer(), None);
            workbench.finish_remote_probe(Ok(report()));
            assert!(!crate::credential_cache::cached(authority));
        }

        #[test]
        fn a_tab_draft_never_moves_to_a_new_card() {
            if crate::isolated_home::isolated(
                "workbench::tests::tab_ssh_passwords::a_tab_draft_never_moves_to_a_new_card",
            ) {
                return;
            }
            let (mut workbench, script, _authority) = probing();
            script.prompts.send(prompt(1)).unwrap();
            workbench.poll_remote_prompt();
            *workbench.remote_prompt_draft().unwrap() = "for one".to_owned();
            workbench.remote.as_mut().unwrap().prompt = None;
            script.prompts.send(prompt(2)).unwrap();
            workbench.poll_remote_prompt();
            assert_eq!(workbench.remote_prompt_draft().unwrap().as_str(), "");
        }

        #[test]
        fn a_stale_rejection_never_evicts_another_tabs_fresh_password() {
            if crate::isolated_home::isolated("workbench::tests::tab_ssh_passwords::a_stale_rejection_never_evicts_another_tabs_fresh_password") {
                return;
            }
            let (mut workbench, script, authority) = probing();
            crate::credential_cache::remember(&key(authority), "stale");
            script.prompts.send(prompt(1)).unwrap();
            workbench.poll_remote_prompt();
            assert_eq!(script.answer(), Some((1, true)));
            // Another tab validates a new value before this one is rejected.
            crate::credential_cache::remember(&key(authority), "fresh");
            script.prompts.send(prompt(2)).unwrap();
            workbench.poll_remote_prompt();
            assert!(shown(&workbench));
            assert!(
                crate::credential_cache::cached(authority),
                "the fresh value survives the stale rejection"
            );
            crate::credential_cache::forget_server(authority);
        }

        #[test]
        fn a_tab_on_an_older_snapshot_never_receives_the_edited_targets_password() {
            if crate::isolated_home::isolated("workbench::tests::tab_ssh_passwords::a_tab_on_an_older_snapshot_never_receives_the_edited_targets_password") {
                return;
            }
            let (mut workbench, script, authority) = probing();
            // The record was edited to another host and authenticated there.
            let edited =
                crate::credential_cache::CacheKey::new(authority, &metadata("lab2.invalid"));
            crate::credential_cache::remember(&edited, "for lab2");
            script.prompts.send(prompt(1)).unwrap();
            workbench.poll_remote_prompt();
            assert!(shown(&workbench), "the old tab asks instead");
            assert_eq!(script.answer(), None);
            crate::credential_cache::forget_server(authority);
        }
    }
}
