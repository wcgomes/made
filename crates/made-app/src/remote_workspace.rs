//! Transport-independent, authority-bound request tracking for a remote tab.
//!
//! This is a model seam, not an SSH client. The caller sends returned envelopes
//! through the authenticated transport and supplies replies to `accept`.
use std::{
    collections::{HashMap, HashSet, VecDeque},
    time::Instant,
};

use made_remote::{
    git::SyncInfo,
    git_branch::{BranchListRead, BranchOutcome, BranchWrite},
    git_diff::{parse_diff, DiffSide, GitDiffRead},
    git_history::{HistoryQuery, HistoryRead},
    git_sync::{SyncOp, SyncOutcome},
    protocol::{
        decode_structured, AntigravitySessionSnapshot, Capabilities, Chunk, ClaudeListingResult,
        ClaudeSessionSnapshot, CodexSessionSnapshot, DeleteWire, DiffState, DirectoryEntry,
        DiscardItems, DiscardVerb, ErrorCode, FileFailure, FileOpReply, FileOpWire,
        FileVersionWire, GitRead, GrokEventKind, GrokSessionEvent, GrokSessionInfo,
        GrokSessionSnapshot, Identity, LinkAnswer, LinkBytes, MediaState, Operation, OwningRoot,
        PreviewKind, ProtocolError, RemotePath, ReplyProgress, SaveFailure, SaveWire, SyncState,
        WireEnvelope, WorktreeCountEntry, WriteState, CLOSE_TIMEOUT, MAX_BRANCH_WIRE_BYTES,
        MAX_CHUNK_BYTES, MAX_DIR_WATCHES, MAX_HISTORY_WIRE_BYTES, MAX_IN_FLIGHT, MAX_QUEUED_CHUNKS,
        MAX_TREE_DEPTH, MAX_TREE_ROWS, MAX_WIRE_TEXT_BYTES, RPC_BOUND, RPC_TIMEOUT,
        WRITE_POLL_INTERVAL,
    },
    sanitize::sanitize_display,
};

use crate::remote_discard::{DiscardEvent, DiscardJobs, DiscardPlace};
use crate::tab_mode::TabModes;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RootSource {
    Launch,
    Shell,
    View,
    Session,
    Claude,
    Antigravity,
    Codex,
    Grok,
    Selection,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExplorerMode {
    Files,
    Git,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseState {
    Open,
    Waiting,
    Confirmed,
    Unconfirmed,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Freshness {
    Stale,
    Loading,
    Current,
    Unavailable(ErrorCode),
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectoryProjection {
    pub path: RemotePath,
    pub entries: Vec<DirectoryEntry>,
    pub truncated: bool,
    pub freshness: Freshness,
}
#[derive(Clone, PartialEq, Eq)]
pub struct PreviewProjection {
    pub path: RemotePath,
    pub kind: Option<PreviewKind>,
    pub data: Vec<u8>,
    pub freshness: Freshness,
}
#[derive(Clone, PartialEq, Eq)]
pub struct GitProjection {
    pub command: GitRead,
    pub data: Vec<u8>,
    pub freshness: Freshness,
}
/// UI-facing Git rows retain POSIX bytes even on Windows clients. The shared
/// native Git parser is intentionally not used to interpret remote paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteGitRow {
    pub path: RemotePath,
    pub original: Option<RemotePath>,
    pub letter: char,
    pub kind: made_remote::git::ChangeKind,
    pub directory: bool,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteGitGroup {
    pub title: &'static str,
    pub rows: Vec<RemoteGitRow>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteGitView {
    pub branch: Option<String>,
    pub detached: bool,
    pub commit: Option<String>,
    pub subject: Option<String>,
    pub linked_worktree: bool,
    pub worktree_name: Option<String>,
    /// The top level of the working tree the rows were listed for.
    pub toplevel: Option<RemotePath>,
    /// The repository's git common directory, absolute, as the server names
    /// it: what every worktree of one repository shares.
    pub common_dir: Option<RemotePath>,
    /// The sync counts the server read beside the status; `None` when the
    /// helper cannot, or the read failed.
    pub sync: Option<SyncInfo>,
    pub groups: Vec<RemoteGitGroup>,
    pub freshness: Freshness,
    pub folder_marks: HashMap<RemotePath, Vec<made_remote::git::ChangeKind>>,
    /// A complete status read has succeeded at least once for this root.
    pub has_status: bool,
}
/// UI reads this projection rather than treating previous-epoch data as live.
#[derive(Debug, Clone)]
pub struct WorkspaceProjection {
    pub source: RootSource,
    pub requested_root: Option<RemotePath>,
    pub root_state: Freshness,
    /// The unavailable root is the folder of a resumed session, which was
    /// already gone when the tab opened.
    pub root_gone: bool,
    pub directories: HashMap<RemotePath, DirectoryProjection>,
    pub expanded: HashSet<RemotePath>,
    pub selected: Option<RemotePath>,
    /// Source-control row selection is independent of the file-tree selection.
    pub git_selected: Option<RemotePath>,
    /// A repository toplevel was observed, before the full Git read finishes.
    pub git_root_known: bool,
    pub preview: Option<PreviewProjection>,
    /// Bumped on every preview state change so hidden refreshes invalidate UI caches.
    pub preview_revision: u64,
    /// Bumped on projection changes so the UI can cache flattened tree rows.
    pub revision: u64,
    pub git: Vec<GitProjection>,
    pub git_view: Option<RemoteGitView>,
    pub sessions: Option<made_bridge::state::SessionSnapshot>,
    pub session_state: Freshness,
    pub integration_error: Option<ErrorCode>,
    pub focus: Option<(String, bool)>,
    /// Owned remote Grok sessions, independent of the OpenCode integration.
    pub grok: Option<GrokSessionSnapshot>,
    /// Owned remote Claude Code sessions, relayed by the companion.
    pub claude: Option<ClaudeSessionSnapshot>,
    /// Owned remote Antigravity sessions, relayed by the companion (SSH-14).
    pub antigravity: Option<AntigravitySessionSnapshot>,
    pub codex: Option<CodexSessionSnapshot>,
    pub mode: ExplorerMode,
    pub cleanup_unconfirmed: bool,
    /// The delete dialog being decided or confirmed.
    pub delete: Option<DeleteFlow>,
    /// The branch write the server is running or just finished.
    pub branch_write: Option<BranchWriteView>,
    /// The sync operation the server is running or just finished.
    pub sync_write: Option<SyncWriteView>,
}
/// Why a shown change diff should be read again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum DiffDue {
    /// The safety net reads it again now and then.
    Routine,
    /// What it compares may have changed.
    Check,
    /// What it compares changed: it is out of date until it is read.
    Changed,
}
#[derive(Clone, Copy)]
enum Purpose {
    User,
    Follow(RootSource),
    Peek,
    ReturnToSession,
    Shell,
    Resnapshot,
    WorktreeRefresh,
    ValidatePeek,
}

/// One non-bare remote worktree tracked for the explorer's `WORKTREES` section.
/// Keeps the exact server-side POSIX [`RemotePath`] alongside the shared UI
/// [`crate::worktree::WorktreeSectionItem`] so client code never resolves
/// remote paths through the host filesystem.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteWorktree {
    pub remote_path: RemotePath,
    pub item: crate::worktree::WorktreeSectionItem,
}

/// Low-frequency periodic refresh cadence for sibling worktrees and change
/// counts while an active focused SSH workspace shows `EXPLORER`.
pub const REMOTE_WORKTREE_REFRESH_INTERVAL: std::time::Duration =
    std::time::Duration::from_secs(10);

/// What the server's companion helper can do beyond the read-only surface,
/// from its `Capabilities` reply. A flag the helper never sent is false, so an
/// older helper is never sent an operation it cannot decode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RemoteFeatures {
    /// Reading a document with its version and saving it.
    pub editing: bool,
    /// Reading image, SVG and font bytes.
    pub media: bool,
    /// Creating, renaming, moving and permanently deleting entries.
    pub file_ops: bool,
    /// Reading a change diff.
    pub git_diff: bool,
    /// Reading the branch list and the branch writes.
    pub git_branches: bool,
    /// Forced deletion of a local branch and deletion of a remote one.
    pub git_branch_delete: bool,
    /// Discards, with the running-write query.
    pub git_discard: bool,
    /// Reading the commit list, a commit's files and their diffs.
    pub git_history: bool,
    /// Reading bounded whole-working-tree change counts for sibling worktrees.
    pub git_worktrees: bool,
    /// Reading a local image of a rendered document.
    pub document_image: bool,
    /// Resolving a relative link of a rendered document.
    pub link_resolve: bool,
    /// Reading outside the root read-only with an explicit folder grant.
    pub outside_read: bool,
    /// The sync operations of the git sync strip and the counts they show.
    pub sync: bool,
}

impl RemoteFeatures {
    pub fn from_capabilities(capabilities: &Capabilities) -> Self {
        Self {
            editing: capabilities.editing,
            media: capabilities.media,
            file_ops: capabilities.file_ops,
            git_diff: capabilities.git_diff,
            git_branches: capabilities.git_branches,
            git_branch_delete: capabilities.git_branch_delete,
            git_discard: capabilities.git_discard,
            git_history: capabilities.git_history,
            git_worktrees: capabilities.git_worktrees,
            document_image: capabilities.document_image,
            link_resolve: capabilities.link_resolve,
            outside_read: capabilities.outside_read,
            sync: capabilities.sync,
        }
    }
}

/// Shown where an action needs a helper newer than the one on the server, in
/// words that name no program.
pub const NEEDS_UPDATED_HELPER: &str = "This needs the updated server helper.";
/// SSH-09 transport reason of a tab that is not attached.
pub const REASON_NOT_ATTACHED: &str = "The SSH session is not attached.";
/// SSH-09 transport reason of a tab whose connection dropped.
pub const REASON_CONNECTION_LOST: &str =
    "The SSH connection was lost; the remote session state is unknown until it reconnects.";

/// Why an action was not started. Nothing was queued for any of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionError {
    /// The server's helper predates the operation.
    NeedsUpdatedHelper,
    /// The tab never attached.
    NotAttached,
    /// The connection dropped: edits are kept and nothing is replayed.
    ConnectionLost,
    /// Another operation of the same kind is still running.
    Busy,
    /// The request itself was refused: outside the root, over a bound.
    Rejected(ProtocolError),
}

impl ActionError {
    /// The words shown to the user.
    pub fn reason(&self) -> &'static str {
        match self {
            Self::NeedsUpdatedHelper => NEEDS_UPDATED_HELPER,
            Self::NotAttached => REASON_NOT_ATTACHED,
            Self::ConnectionLost => REASON_CONNECTION_LOST,
            Self::Busy => "Another operation is still running.",
            Self::Rejected(_) => "This request was refused.",
        }
    }
}

impl From<ProtocolError> for ActionError {
    fn from(error: ProtocolError) -> Self {
        Self::Rejected(error)
    }
}

/// Which action a failure belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionKind {
    Document,
    Media,
    /// Reading a local image of a rendered document.
    DocumentImage,
    /// Resolving a relative link of a rendered document.
    Link,
    Save,
    FileOp,
    DeleteCheck,
    Delete,
    Diff,
    BranchList,
    /// Reading the commit list or a commit's files.
    History,
    BranchWrite,
    SyncWrite,
    /// Keeping the root of a document that stays open.
    Retain,
    /// Releasing the root that was kept.
    Release,
}

/// An action of the editing surface that ended without a server result: the
/// server refused it, it ran out of time, or the connection was lost.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionFailure {
    pub kind: ActionKind,
    pub code: ErrorCode,
    pub path: Option<RemotePath>,
    pub save_id: Option<u64>,
}

/// A document to write: its bytes, the version it was based on, and, for a
/// document kept open across an automatic root change, the root that owned it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveRequest {
    pub path: RemotePath,
    pub bytes: Vec<u8>,
    pub expected: FileVersionWire,
    pub overwrite: bool,
    pub owner: Option<OwningRoot>,
}

/// A relative link the user activated in a rendered document: its target as
/// written, percent-decoded, and the root that owns a document kept open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkRequest {
    pub document: RemotePath,
    pub target: LinkBytes,
    pub owner: Option<OwningRoot>,
    pub fragment: Option<String>,
}

/// What the delete dialog of an entry is about to say.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteStage {
    /// The server is still deciding whether git can restore the entry: no
    /// delete action is offered.
    Determining,
    /// Git restores everything: the ordinary confirmation.
    Ordinary,
    /// Anything else, every undetermined case included: the confirmation that
    /// states the deletion is permanent.
    Permanent,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeleteFlow {
    pub path: RemotePath,
    pub stage: DeleteStage,
    /// The deletion was sent and no result has come back.
    pub running: bool,
}

/// How a branch write the server runs is going.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BranchWritePhase {
    /// The start request is not acknowledged yet.
    Starting,
    /// Git is running on the server. Past the RPC bound with the connection
    /// alive this is still the phase: neither failed nor unknown.
    Running {
        write_id: u64,
    },
    Finished(BranchOutcome),
    /// The server is running another branch operation: nothing was started.
    Busy,
    /// The connection was lost mid-operation (or the server lost the write):
    /// read the branches again to see what happened.
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchWriteView {
    pub write: BranchWrite,
    pub phase: BranchWritePhase,
}

/// How a sync operation the server runs is going.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncPhase {
    /// The start request is not acknowledged yet.
    Starting,
    /// Git is running on the server. Past the RPC bound with the connection
    /// alive this is still the phase: neither failed nor unknown.
    Running { sync_id: u64 },
    /// Git ended; `quiet` is an automatic fetch that changed nothing shown.
    Finished { outcome: SyncOutcome, quiet: bool },
    /// The server is running another write: nothing was started.
    Busy,
    /// The connection was lost mid-operation (or the server lost the record):
    /// the counts, read again, show what happened.
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncWriteView {
    pub op: SyncOp,
    /// Started by the scheduler: only a fetch is.
    pub automatic: bool,
    pub phase: SyncPhase,
}

/// A change diff as the server printed it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffReply {
    pub side: DiffSide,
    pub path: RemotePath,
    pub original: Option<RemotePath>,
    pub state: DiffState,
    pub text: String,
}

impl DiffReply {
    /// The same parsed diff a local read gives.
    pub fn into_read(self) -> GitDiffRead {
        match self.state {
            DiffState::Text => GitDiffRead::Ready(parse_diff(&self.text, self.original.is_some())),
            DiffState::TooLarge => GitDiffRead::TooLarge,
            DiffState::Unavailable => GitDiffRead::Unavailable {
                reason: sanitize_display(&self.text, 512),
            },
        }
    }
}

/// The unsaved-edit machine's answer for a server's save result. A changed or
/// missing file is the conflict that asks before overwriting, never a write.
pub fn save_outcome(outcome: &SaveWire) -> crate::unsaved::SaveOutcome {
    use crate::unsaved::SaveOutcome;
    match outcome {
        SaveWire::Saved { .. } => SaveOutcome::Saved { still_dirty: false },
        SaveWire::Conflict { disk: _ } => SaveOutcome::Conflict,
        SaveWire::Failed { reason } => SaveOutcome::Failed(
            match reason {
                SaveFailure::TooLarge => {
                    "The document is larger than the 2 MiB save limit. Nothing was written."
                }
                SaveFailure::OutsideRoot => {
                    "The file is outside the workspace folder. Nothing was written."
                }
                SaveFailure::NotRegular => "The target is not a regular file. Nothing was written.",
                SaveFailure::FolderMissing => "The folder no longer exists. Nothing was written.",
                SaveFailure::ReadOnly => "The file is read-only. Nothing was written.",
                SaveFailure::Io => "The server could not write the file. Nothing was written.",
                SaveFailure::Unauthorized => {
                    "This document's folder is no longer open for saving. Nothing was written."
                }
            }
            .to_owned(),
        ),
    }
}

/// The words for a refused file operation or delete.
pub fn file_failure_reason(reason: FileFailure) -> &'static str {
    match reason {
        FileFailure::InvalidName => "That name is not valid.",
        FileFailure::OutsideRoot => "That is outside the workspace folder.",
        FileFailure::RootNotOperable => {
            "The workspace folder itself cannot be renamed, moved or deleted."
        }
        FileFailure::SourceMissing => "That no longer exists.",
        FileFailure::NotAFolder => "The destination is not a folder.",
        FileFailure::NameTaken => "That name is already taken.",
        FileFailure::MoveIntoSelf => {
            "A folder cannot be moved into itself or one of its subfolders."
        }
        FileFailure::CrossesFilesystem => {
            "The destination is on another filesystem; nothing was moved or copied."
        }
        FileFailure::PermissionDenied => "Permission denied.",
        FileFailure::ReadOnlyFilesystem => "The filesystem is read-only.",
        FileFailure::Io => "The server could not complete the operation.",
    }
}

/// The path of the child `name` of `folder`.
fn child_path(folder: &RemotePath, name: &[u8]) -> Option<RemotePath> {
    let mut bytes = folder.as_bytes().to_vec();
    if bytes != b"/" {
        bytes.push(b'/');
    }
    bytes.extend_from_slice(name);
    RemotePath::new(bytes).ok()
}

/// The path a relative link of `document` names lexically, for finding the
/// allowed read-only folder of its target.
fn link_candidate(
    root: &RemotePath,
    document: &RemotePath,
    target: &LinkBytes,
) -> Option<RemotePath> {
    let written = target.as_bytes();
    let base = if written.starts_with(b"/") {
        root.clone()
    } else {
        remote_parent(document)?
    };
    let mut names: Vec<Vec<u8>> = base
        .as_bytes()
        .split(|byte| *byte == b'/')
        .filter(|name| !name.is_empty())
        .map(<[u8]>::to_vec)
        .collect();
    for part in written.split(|byte| *byte == b'/') {
        match part {
            b"" | b"." => {}
            b".." => {
                names.pop()?;
            }
            name => names.push(name.to_vec()),
        }
    }
    let mut bytes = b"/".to_vec();
    bytes.extend_from_slice(&names.join(&b'/'));
    RemotePath::new(bytes).ok()
}

fn parent_path(path: &RemotePath) -> Option<RemotePath> {
    let bytes = path.as_bytes();
    let cut = bytes.iter().rposition(|byte| *byte == b'/')?;
    RemotePath::new(if cut == 0 {
        b"/".to_vec()
    } else {
        bytes[..cut].to_vec()
    })
    .ok()
}

fn base_name(path: &RemotePath) -> &[u8] {
    let bytes = path.as_bytes();
    bytes
        .iter()
        .rposition(|byte| *byte == b'/')
        .map_or(bytes, |cut| &bytes[cut + 1..])
}

/// Whether a file operation's reply describes what was asked, inside the root.
/// A reply that names other paths is not applied (SSH-08): the server is
/// untrusted even when well-formed.
fn file_reply_matches(request: &Operation, reply: &FileOpReply, root: &RemotePath) -> bool {
    let FileOpReply::Done { done } = reply else {
        return true;
    };
    match (request, done) {
        (_, FileOpWire::NoChange) => true,
        (Operation::FileCreate { folder, name, .. }, FileOpWire::Created { path, .. }) => {
            path.is_within(root) && child_path(folder, name.as_bytes()).as_ref() == Some(path)
        }
        (Operation::FileRename { path, name }, FileOpWire::Moved { from, to, .. }) => {
            from == path
                && to.is_within(root)
                && parent_path(path)
                    .and_then(|parent| child_path(&parent, name.as_bytes()))
                    .as_ref()
                    == Some(to)
        }
        (Operation::FileMove { path, destination }, FileOpWire::Moved { from, to, .. }) => {
            from == path
                && to.is_within(root)
                && child_path(destination, base_name(path)).as_ref() == Some(to)
        }
        _ => false,
    }
}

/// Whether `result` answers an action of the editing surface, whose answer
/// the tab applies itself.
pub fn is_action_result(result: &RemoteResult) -> bool {
    matches!(
        result,
        RemoteResult::Document { .. }
            | RemoteResult::Media { .. }
            | RemoteResult::DocumentImage { .. }
            | RemoteResult::Link { .. }
            | RemoteResult::Saved { .. }
            | RemoteResult::FileOp(_)
            | RemoteResult::DeleteChecked { .. }
            | RemoteResult::Deleted(_)
            | RemoteResult::Diff(_)
            | RemoteResult::Branches(_)
            | RemoteResult::History(..)
            | RemoteResult::BranchWrite(_)
            | RemoteResult::SyncWrite(_)
            | RemoteResult::Failed(_)
    )
}

/// The action an operation belongs to, when it is one of the editing surface.
fn action_kind(operation: &Operation) -> Option<ActionKind> {
    Some(match operation {
        Operation::DocumentOpen { .. } => ActionKind::Document,
        Operation::MediaRead { .. } => ActionKind::Media,
        Operation::DocumentImageRead { .. } => ActionKind::DocumentImage,
        Operation::LinkResolve { .. } => ActionKind::Link,
        Operation::SaveBegin { .. }
        | Operation::SaveChunk { .. }
        | Operation::SaveCommit { .. }
        | Operation::SaveAbort { .. } => ActionKind::Save,
        Operation::FileCreate { .. }
        | Operation::FileRename { .. }
        | Operation::FileMove { .. } => ActionKind::FileOp,
        Operation::DeleteCheck { .. } => ActionKind::DeleteCheck,
        Operation::DeletePermanent { .. } => ActionKind::Delete,
        Operation::DiffRead { .. } => ActionKind::Diff,
        Operation::BranchRead => ActionKind::BranchList,
        Operation::HistoryRead { .. } => ActionKind::History,
        Operation::BranchWriteStart { .. } | Operation::BranchWriteStatus { .. } => {
            ActionKind::BranchWrite
        }
        Operation::SyncStart { .. } | Operation::SyncStatus { .. } => ActionKind::SyncWrite,
        Operation::RetainRoot { .. } => ActionKind::Retain,
        Operation::ReleaseRoot => ActionKind::Release,
        _ => return None,
    })
}

fn action_failure(operation: &Operation, code: ErrorCode) -> Option<ActionFailure> {
    let kind = action_kind(operation)?;
    let (path, save_id) = match operation {
        Operation::DocumentOpen { path, .. }
        | Operation::MediaRead { path, .. }
        | Operation::DocumentImageRead { document: path, .. }
        | Operation::LinkResolve { document: path, .. } => (Some(path.clone()), None),
        Operation::SaveBegin { save_id, .. }
        | Operation::SaveChunk { save_id, .. }
        | Operation::SaveCommit { save_id }
        | Operation::SaveAbort { save_id } => (None, Some(*save_id)),
        _ => (None, None),
    };
    Some(ActionFailure {
        kind,
        code,
        path,
        save_id,
    })
}

/// The link activated last, until it is followed or given up.
struct LinkJob {
    request: LinkRequest,
    started: Instant,
    /// Its request, once nothing else is asked any more.
    sent: Option<u64>,
}

/// A write being sent: chunks go out a few at a time as the server
/// acknowledges them, then the commit.
struct SaveJob {
    bytes: Vec<u8>,
    offset: usize,
    in_flight: usize,
    begun: bool,
    commit_sent: bool,
}

/// Chunks of one save in flight at once.
const SAVE_WINDOW: usize = 4;

fn link_failure(document: RemotePath, code: ErrorCode) -> ActionFailure {
    ActionFailure {
        kind: ActionKind::Link,
        code,
        path: Some(document),
        save_id: None,
    }
}

/// The RPC bound of one request. A branch write's start is acknowledged within
/// it like any other; git itself is not held to it, only the acknowledgement.
fn rpc_bound(operation: &Operation) -> Option<std::time::Duration> {
    match operation {
        Operation::Close => Some(CLOSE_TIMEOUT),
        operation if action_kind(operation).is_some() || is_discard(operation) => Some(RPC_BOUND),
        // The server ends it by itself within `WORKTREE_COUNTS_BUDGET`.
        Operation::WorktreeCountsRead => Some(RPC_BOUND),
        _ => Some(RPC_TIMEOUT),
    }
}

/// Whether an operation says which root the server keeps for a document.
const fn declares_root(operation: &Operation) -> bool {
    matches!(
        operation,
        Operation::RetainRoot { .. } | Operation::ReleaseRoot
    )
}

/// Whether an operation selects a root or asks about one.
const fn is_root_change(operation: &Operation) -> bool {
    matches!(
        operation,
        Operation::RootSelect { .. } | Operation::RootValidate { .. }
    )
}

/// Whether an operation belongs to a discard job or asks what writes.
const fn is_discard(operation: &Operation) -> bool {
    matches!(
        operation,
        Operation::DiscardBegin { .. }
            | Operation::DiscardChunk { .. }
            | Operation::DiscardStart { .. }
            | Operation::DiscardAbort { .. }
            | Operation::DiscardStatus { .. }
            | Operation::DiscardRead { .. }
            | Operation::DiscardCancel { .. }
            | Operation::WriteQuery
    )
}

/// Connection health is independent of optional OpenCode integration health.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionState {
    Connected,
    Disconnected,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntegrationState {
    Unknown,
    Connected,
    Unavailable,
}

/// A complete result; partial streams are never published as current state.
#[derive(Clone, PartialEq, Eq)]
pub enum RemoteResult {
    Root(RemotePath),
    Listing {
        path: RemotePath,
        entries: Vec<DirectoryEntry>,
        truncated: bool,
    },
    Preview {
        path: RemotePath,
        kind: PreviewKind,
        data: Vec<u8>,
    },
    Git {
        command: GitRead,
        data: Vec<u8>,
    },
    Session(made_bridge::state::SessionSnapshot),
    Focus {
        session_id: String,
        accepted: bool,
    },
    Grok(GrokSessionSnapshot),
    Changed(RemotePath),
    /// The Git state of the watched root changed (a pushed notification).
    GitChanged,
    /// A subscription was released (the `Ack` of an `UnwatchDir`).
    Released,
    Error(ErrorCode),
    Closed {
        confirmed: bool,
    },
    /// A document read for editing, with the version the server stamped.
    Document {
        path: RemotePath,
        kind: PreviewKind,
        version: Option<FileVersionWire>,
        writable: bool,
        text: String,
    },
    Media {
        path: RemotePath,
        state: MediaState,
        size: u64,
        bytes: Vec<u8>,
    },
    /// A local image of a rendered document, recognized by its content.
    DocumentImage {
        request_id: u64,
        state: MediaState,
        bytes: Vec<u8>,
    },
    /// Where the link activated last leads, inside the root that owns its
    /// document.
    Link {
        document: RemotePath,
        /// As it was asked for.
        target: LinkBytes,
        answer: LinkAnswer,
        fragment: Option<String>,
    },
    Saved {
        save_id: u64,
        outcome: SaveWire,
    },
    FileOp(FileOpReply),
    DeleteChecked {
        path: RemotePath,
        recoverable: bool,
    },
    Deleted(DeleteWire),
    Diff(DiffReply),
    Branches(BranchListRead),
    /// The commit list or a commit's files, with what was asked.
    History(HistoryQuery, HistoryRead),
    /// Bounded whole-working-tree change counts for sibling worktrees.
    WorktreeCounts {
        entries: Vec<WorktreeCountEntry>,
        truncated: bool,
    },
    /// The phase of the branch write the server runs.
    BranchWrite(BranchWritePhase),
    /// The phase of the sync operation the server runs.
    SyncWrite(SyncPhase),
    /// An action of the editing surface the server refused or could not finish.
    Failed(ActionFailure),
}
impl std::fmt::Debug for PreviewProjection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreviewProjection")
            .field("path", &self.path)
            .field("kind", &self.kind)
            .field("freshness", &self.freshness)
            .finish_non_exhaustive()
    }
}
impl std::fmt::Debug for GitProjection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GitProjection")
            .field("command", &self.command)
            .field("freshness", &self.freshness)
            .finish_non_exhaustive()
    }
}
impl std::fmt::Debug for RemoteResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RemoteResult(<redacted>)")
    }
}

struct Pending {
    request: WireEnvelope,
    bytes: Vec<u8>,
    entries: Vec<DirectoryEntry>,
    progress: ReplyProgress,
    purpose: Purpose,
    started: Instant,
}

/// Owns only one tab's pending work and never interprets paths using host I/O.
pub struct RemoteWorkspace {
    identity: Identity,
    root: RemotePath,
    /// Owning session root tracked independently of any active worktree peek
    /// and retained across `disconnect()` / `reattach()`.
    session_root: RemotePath,
    /// Source of the owning session root (for Diagnostics & return-to-session).
    session_source: RootSource,
    /// Hold `session_root` across disconnect/reattach resnapshot until the owning
    /// source (or a higher-precedence live source) reports in the new epoch.
    resnapshot_session_hold: bool,
    /// Active viewed-worktree override (`Some` while peeking a sibling worktree).
    peek_root: Option<RemotePath>,
    /// Last known git view of `session_root`, preserved while peeking a sibling.
    session_git_view: Option<RemoteGitView>,
    /// Non-bare worktrees reported by the current repository's `WorktreeList`.
    worktrees: Vec<RemoteWorktree>,
    /// Last worktree-list read failure reason, kept until the next success.
    worktrees_failed: Option<String>,
    /// Earliest instant an automatic worktree-list refresh may retry after failure.
    worktrees_retry_after: Option<Instant>,
    /// In-flight standalone `GitRead::WorktreeList` request id.
    worktree_list_in_flight: Option<u64>,
    /// In-flight `Operation::WorktreeCountsRead` request id.
    worktree_counts_in_flight: Option<u64>,
    /// The counts of the listed worktrees are to be read, once the worktrees
    /// are on screen and the helper is known to count them.
    worktree_counts_due: bool,
    /// Cached counts by normalized remote POSIX path for the current repo.
    worktree_counts_cache: HashMap<RemotePath, CountsState>,
    /// Dismissible notice shown when a peeked remote worktree disappears.
    worktree_notice: Option<String>,
    connection: ConnectionState,
    integration: IntegrationState,
    next_request: u64,
    pending: HashMap<u64, Pending>,
    outbox: VecDeque<WireEnvelope>,
    projection: WorkspaceProjection,
    launch: RemotePath,
    /// Folders the user or the server's TUI roots allow read-only this
    /// session. Read operations outside the root carry the matching folder as
    /// their grant; writes never use these.
    read_roots: Vec<RemotePath>,
    /// What the user answered about folders outside, shared by all tabs.
    outside_answers: TabModes,
    /// The folders of the server's agent TUIs, which need no answer.
    tui_roots: Vec<RemotePath>,
    /// The launch folder was gone when the tab opened.
    launch_missing: bool,
    /// Where the program was started instead. Being there is not a navigation:
    /// the root stays on the launch folder until another one is reported.
    stand_in: Option<RemotePath>,
    selection: Option<RemotePath>,
    shell: Option<RemotePath>,
    shell_report: Option<RemotePath>,
    follow_request: Option<u64>,
    /// The root asked for last while another one is being selected: one change
    /// is answered before the next is sent.
    next_root: Option<(RemotePath, RootSource, Purpose)>,
    /// The root that was being selected when the connection was lost.
    lost_root: Option<(RemotePath, RootSource, Purpose)>,
    /// The server is at a later root generation than this tab.
    server_ahead: bool,
    /// The resnapshot waits for a root to be selected again.
    resync: bool,
    /// Root changes refused as stale in a row.
    root_refusals: u8,
    /// The answer to a root change did not come in time: whether the server
    /// took it is known with the answer to the next one.
    root_unanswered: bool,
    /// The snapshot of the root that did not fit behind what is pending.
    snapshot_due: Option<Purpose>,
    /// The folder the shell reported did not fit either.
    shell_due: bool,
    /// The root to keep, once it is known what the helper can do.
    retain_due: Option<OwningRoot>,
    session_revision: u64,
    resnapshot: bool,
    close_state: CloseState,
    watch: Option<(Identity, RemotePath)>,
    /// The companion decodes `WatchDir`/`UnwatchDir` (its `Capabilities`
    /// say so). Without it only the root-only `Watch` is ever sent.
    watch_dirs_ok: bool,
    /// Subscriptions by directory: asked for, live, or refused.
    dir_watches: HashMap<RemotePath, WatchState>,
    /// Live notification streams by workspace request id. A subscription's
    /// acknowledgement completes its request; every later `Changed` /
    /// `GitChanged` under the same id is a push read through here.
    streams: HashMap<u64, Stream>,
    /// Stream ids dropped since the caller last asked, so the transport can
    /// forget their id mapping.
    released_streams: Vec<u64>,
    /// How long a refused subscription waits before it is asked for again.
    watch_retry: std::time::Duration,
    /// The safety net's two cadences (uncovered directories and Git, covered
    /// directories).
    net_intervals: (std::time::Duration, std::time::Duration),
    /// Subscriptions to release, sent as the request budget allows.
    unwatch_queue: VecDeque<RemotePath>,
    /// When each folder was expanded (a counter), so the newest keep their
    /// subscription when there are more folders than the table holds.
    expand_seq: HashMap<RemotePath, u64>,
    expand_counter: u64,
    /// How long the last Git refresh took, to space the next ones.
    git_last: Option<std::time::Duration>,
    /// The current Git refresh's duration is already in `git_last`.
    git_timed: bool,
    /// Git refreshes that were answered.
    git_reads: u64,
    /// When each folder's listing was last requested, so a subscription
    /// acknowledged after a read that began later need not reload it.
    read_requested: HashMap<RemotePath, Instant>,
    preview_requested: Option<Instant>,
    /// Consecutive Git refreshes the safety net started that Git refused, and
    /// when it last started one: the safety net backs off from a repository
    /// Git will not read.
    git_failures: u32,
    git_net_at: Option<Instant>,
    /// Directories, the preview and Git that a change touched while their
    /// read was already in flight: that read may predate the change, so its
    /// result is stale on arrival and the read is repeated.
    dir_dirty: HashSet<RemotePath>,
    preview_dirty: bool,
    git_dirty: bool,
    /// The open image is stale and only a change or Refresh reads it again.
    preview_unverified: bool,
    /// The file whose change diff is shown, and why the diff is out of date,
    /// until that is taken.
    diff_path: Option<RemotePath>,
    diff_due: Option<DiffDue>,
    /// How often the root became another folder.
    root_moves: u64,
    /// When the last Git refresh started, to bound the rate under a burst.
    git_started: Option<Instant>,
    /// Safety-net timers: the next full pass, and the next one that also
    /// reloads directories a live subscription already covers.
    net_at: Option<Instant>,
    net_slow_at: Option<Instant>,
    integration_epoch: u64,
    /// Monotonic Grok inventory revision within the transport epoch.
    grok_revision: u64,
    /// Hook tier from the latest snapshot, or from a hook event that proves it.
    grok_hooks_ready: Option<bool>,
    /// Last inventory-observed newest owned session; guards the no-steal-back rule.
    grok_newest: Option<String>,
    /// Remote cwd the Grok domain currently establishes for root follow.
    grok_root: Option<RemotePath>,
    /// Monotonic Claude Code snapshot revision within the transport epoch.
    claude_revision: u64,
    antigravity_revision: u64,
    /// A rejected directory stays ineligible until the reporting agent changes it.
    antigravity_rejected: Option<RemotePath>,
    codex_rejected: Option<RemotePath>,
    /// The listings' own monotonic revision within the transport epoch, so a
    /// listing drained after a newer snapshot reply still applies.
    claude_listing_revision: u64,
    /// The latest fresh agent-view listing, until the tab takes it.
    claude_listing: Option<ClaudeListingResult>,
    /// Remote cwd the tab's Claude Code state establishes for root follow.
    claude_root: Option<RemotePath>,
    /// A Claude Code directory the server rejected; not retried until the
    /// reported directory changes.
    claude_rejected: Option<RemotePath>,
    /// A Claude Code directory whose check failed transiently, retried once
    /// its backoff has passed.
    claude_retry: Option<(RemotePath, Instant)>,
    /// What the server's helper can do; `None` until its `Capabilities` reply,
    /// which counts as nothing.
    features: Option<RemoteFeatures>,
    saves: HashMap<u64, SaveJob>,
    next_save: u64,
    /// Actions that ended without a result of their own, until the UI takes them.
    lost: Vec<ActionFailure>,
    /// The root a document that may outlive a root change was opened under.
    kept_document: Option<OwningRoot>,
    /// The root the server was told to keep, until it is released.
    declared_root: Option<OwningRoot>,
    /// The status read of the branch write in flight.
    branch_poll: Option<u64>,
    branch_polled: Option<Instant>,
    sync_poll: Option<u64>,
    sync_polled: Option<Instant>,
    /// The file the full-left file view shows, whose content (document or
    /// media bytes) is read again whenever its preview is.
    open_file: Option<RemotePath>,
    link: Option<LinkJob>,
    /// The one link request that is on its way, for that link or for one
    /// activated before it.
    link_on_wire: Option<u64>,
    /// The discard jobs and what writes on the server besides.
    discards: DiscardJobs,
    /// The root a TUI's follow (OpenCode session or view, Claude Code, Grok)
    /// stood on when the tab last left it for a root of its own, and when.
    tui_released: Option<(RemotePath, Instant)>,
}

/// A TUI that exits ends its own follow as it goes: its companion reports the
/// session gone in the same moment as the exit, in either order. A departure
/// from the TUI's root this recently before the exit is observed belongs to
/// the exit, not to the user.
const TUI_RELEASE_GRACE: std::time::Duration = std::time::Duration::from_secs(2);

/// Whether `source` is a root a TUI established.
fn follows_tui(source: RootSource) -> bool {
    matches!(
        source,
        RootSource::View
            | RootSource::Session
            | RootSource::Claude
            | RootSource::Antigravity
            | RootSource::Codex
            | RootSource::Grok
    )
}

/// How long a transiently failed Claude Code directory waits before it is
/// checked again, like the local liveness retry.
const CLAUDE_RETRY: std::time::Duration = std::time::Duration::from_secs(1);

/// Requests a snapshot of a root is made of, with the subscriptions of the
/// root and of the folder of a shown diff.
const SNAPSHOT_REQUESTS: usize = 13;

/// Root changes in a row that may be refused as stale by a server that names
/// another generation each time before the tab gives up.
const MAX_ROOT_REFUSALS: u8 = 3;

/// Notifications are the primary way a remote change reaches the Explorer and
/// Git view; this timer is the backstop for a dropped event, a refused watch
/// and a companion that predates `WatchDir`. Every pass reloads the
/// directories no live subscription covers and Git (a change in a folder
/// nobody expanded is visible to no subscription, only to status).
const SAFETY_NET_INTERVAL: std::time::Duration = std::time::Duration::from_secs(3);
/// Directories a live subscription covers are reloaded this rarely.
const SAFETY_NET_WATCHED_INTERVAL: std::time::Duration = std::time::Duration::from_secs(15);
/// At least this long between the starts of two Git refreshes, so a build
/// writing continuously cannot keep eight Git commands running back to back;
/// longer when the last refresh was slow (a multiple of how long it took).
const GIT_REFRESH_GAP: std::time::Duration = std::time::Duration::from_millis(500);
const GIT_REFRESH_GAP_MAX: std::time::Duration = std::time::Duration::from_secs(5);
/// How long a refused subscription waits before it is asked for again.
const WATCH_RETRY: std::time::Duration = std::time::Duration::from_secs(30);
/// Requests this workspace keeps in flight. The client allows
/// `MAX_IN_FLIGHT`; the heartbeat and a resize share those slots, so the
/// workspace stops two short of them. (A snapshot alone needs twelve.)
pub const IN_FLIGHT_BUDGET: usize = MAX_IN_FLIGHT - 2;

/// One directory's subscription.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WatchState {
    /// Asked for under this workspace request id; not acknowledged yet.
    Requested(u64),
    /// Acknowledged: pushes arrive under this id.
    Active(u64),
    /// Refused or timed out at this moment; asked for again after
    /// `WATCH_RETRY` (or when the root changes).
    Failed(Instant),
}

/// What a notification stream's pushes mean.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Stream {
    /// The root-only `Watch` of a companion without `WatchDir`: a push names
    /// the watched path and anything beneath it may have changed.
    Legacy(RemotePath),
    /// A `WatchDir`: a push names an entry of the directory, or the
    /// directory. The root's stream also carries `GitChanged`.
    Dir(RemotePath),
}

impl RemoteWorkspace {
    pub fn new(identity: Identity, root: RemotePath) -> Result<Self, ProtocolError> {
        identity.validate()?;
        Ok(Self {
            identity,
            launch: root.clone(),
            session_root: root.clone(),
            session_source: RootSource::Launch,
            resnapshot_session_hold: false,
            peek_root: None,
            session_git_view: None,
            worktrees: Vec::new(),
            worktrees_failed: None,
            worktrees_retry_after: None,
            worktree_list_in_flight: None,
            worktree_counts_in_flight: None,
            worktree_counts_due: false,
            worktree_counts_cache: HashMap::new(),
            worktree_notice: None,
            root,
            connection: ConnectionState::Connected,
            integration: IntegrationState::Unknown,
            next_request: 1,
            pending: HashMap::new(),
            outbox: VecDeque::new(),
            projection: WorkspaceProjection {
                source: RootSource::Launch,
                requested_root: None,
                root_state: Freshness::Stale,
                root_gone: false,
                directories: HashMap::new(),
                expanded: HashSet::new(),
                selected: None,
                git_selected: None,
                git_root_known: false,
                preview: None,
                preview_revision: 0,
                revision: 0,
                git: Vec::new(),
                git_view: None,
                sessions: None,
                session_state: Freshness::Stale,
                integration_error: None,
                focus: None,
                grok: None,
                claude: None,
                antigravity: None,
                codex: None,
                mode: ExplorerMode::Files,
                cleanup_unconfirmed: false,
                delete: None,
                branch_write: None,
                sync_write: None,
            },
            features: None,
            saves: HashMap::new(),
            next_save: 1,
            lost: Vec::new(),
            kept_document: None,
            declared_root: None,
            branch_poll: None,
            branch_polled: None,
            sync_poll: None,
            sync_polled: None,
            open_file: None,
            link: None,
            link_on_wire: None,
            discards: DiscardJobs::default(),
            shell: None,
            read_roots: Vec::new(),
            outside_answers: TabModes::default(),
            tui_roots: Vec::new(),
            launch_missing: false,
            stand_in: None,
            selection: None,
            shell_report: None,
            follow_request: None,
            next_root: None,
            lost_root: None,
            server_ahead: false,
            resync: false,
            root_refusals: 0,
            root_unanswered: false,
            snapshot_due: None,
            shell_due: false,
            retain_due: None,
            session_revision: 0,
            resnapshot: false,
            close_state: CloseState::Open,
            watch: None,
            watch_dirs_ok: false,
            dir_watches: HashMap::new(),
            streams: HashMap::new(),
            released_streams: Vec::new(),
            watch_retry: WATCH_RETRY,
            net_intervals: (SAFETY_NET_INTERVAL, SAFETY_NET_WATCHED_INTERVAL),
            unwatch_queue: VecDeque::new(),
            expand_seq: HashMap::new(),
            expand_counter: 0,
            git_last: None,
            git_timed: false,
            git_reads: 0,
            read_requested: HashMap::new(),
            preview_requested: None,
            git_failures: 0,
            git_net_at: None,
            dir_dirty: HashSet::new(),
            preview_dirty: false,
            git_dirty: false,
            preview_unverified: false,
            diff_path: None,
            diff_due: None,
            root_moves: 0,
            git_started: None,
            net_at: None,
            net_slow_at: None,
            integration_epoch: 0,
            grok_revision: 0,
            grok_hooks_ready: None,
            grok_newest: None,
            grok_root: None,
            claude_revision: 0,
            antigravity_revision: 0,
            antigravity_rejected: None,
            codex_rejected: None,
            claude_listing_revision: 0,
            claude_listing: None,
            claude_root: None,
            claude_rejected: None,
            claude_retry: None,
            tui_released: None,
        })
    }
    pub fn identity(&self) -> &Identity {
        &self.identity
    }
    /// The launch folder is gone and the program starts in `stand_in`.
    pub fn mark_launch_missing(&mut self, stand_in: Option<RemotePath>) {
        self.launch_missing = true;
        self.stand_in = stand_in;
    }
    #[cfg(test)]
    pub(crate) fn missing_launch(&self) -> Option<Option<&RemotePath>> {
        self.launch_missing.then_some(self.stand_in.as_ref())
    }
    pub fn root(&self) -> &RemotePath {
        &self.root
    }
    /// Owning remote session root, preserved across worktree peeks and disconnects.
    pub fn session_root(&self) -> &RemotePath {
        &self.session_root
    }
    /// Root source of the owning session root.
    pub fn session_source(&self) -> RootSource {
        self.session_source
    }
    /// Currently peeked sibling worktree path, if viewing outside the session root.
    pub fn peek_root(&self) -> Option<&RemotePath> {
        self.peek_root.as_ref()
    }
    /// Git view of the owning session root (preserved while peeking a sibling).
    pub fn session_git_view(&self) -> Option<&RemoteGitView> {
        if self.peek_root.is_some() {
            self.session_git_view.as_ref()
        } else {
            self.projection.git_view.as_ref()
        }
    }
    /// Non-bare worktrees reported by the current repository's `WorktreeList`.
    pub fn worktrees(&self) -> &[RemoteWorktree] {
        &self.worktrees
    }
    /// Shared UI items for `WorktreeSection`.
    pub fn worktree_section_items(&self) -> Vec<crate::worktree::WorktreeSectionItem> {
        self.worktrees.iter().map(|wt| wt.item.clone()).collect()
    }
    /// Failure reason of the last worktree list read, if any.
    pub fn worktrees_failed(&self) -> Option<&str> {
        self.worktrees_failed.as_deref()
    }
    /// Earliest instant an automatic worktree-list refresh may retry after failure.
    pub fn worktrees_retry_after(&self) -> Option<Instant> {
        self.worktrees_retry_after
    }
    /// Dismissible notice shown when a peeked remote worktree disappeared.
    pub fn worktree_notice(&self) -> Option<&str> {
        self.worktree_notice.as_deref()
    }
    /// Dismiss any active worktree-removal notice.
    pub fn dismiss_worktree_notice(&mut self) {
        self.worktree_notice = None;
    }
    /// Resolve a UI display path back to its exact listed remote POSIX path
    /// without touching the host filesystem.
    pub fn remote_worktree_path(&self, display: &std::path::Path) -> Option<RemotePath> {
        if let Some(found) = self
            .worktrees
            .iter()
            .find(|wt| wt.item.path.as_os_str() == display.as_os_str())
        {
            return Some(found.remote_path.clone());
        }
        let session_display = crate::explorer_view::remote_path_text(&self.session_root);
        if display.as_os_str() == std::ffi::OsStr::new(&session_display) {
            return Some(self.session_root.clone());
        }
        None
    }
    pub fn launch_directory(&self) -> &RemotePath {
        &self.launch
    }
    pub fn shell_cwd(&self) -> Option<&RemotePath> {
        self.shell.as_ref()
    }
    pub fn connection(&self) -> ConnectionState {
        self.connection
    }
    pub fn integration(&self) -> IntegrationState {
        self.integration
    }
    fn set_integration(&mut self, state: IntegrationState) {
        self.integration = state;
        if state != IntegrationState::Connected {
            self.projection.sessions = None;
            self.projection.session_state = Freshness::Unavailable(ErrorCode::Unavailable);
            self.projection.focus = None;
            self.session_revision = 0;
        }
    }
    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }

    /// Enqueue only model operations. An outside-root root selection or
    /// validation requires an exact grant supplied by the owning UI action.
    pub fn request(
        &mut self,
        operation: Operation,
        grant: Option<&RemotePath>,
    ) -> Result<WireEnvelope, ProtocolError> {
        if self.connection != ConnectionState::Connected {
            return Err(ProtocolError::Identity);
        }
        if self.close_state != CloseState::Open && !matches!(operation, Operation::Close) {
            return Err(ProtocolError::Identity);
        }
        if let Operation::Focus { session_id } = &operation {
            if self.integration != IntegrationState::Connected
                || !self.projection.sessions.as_ref().is_some_and(|s| {
                    s.tabs_enabled
                        && s.sessions
                            .iter()
                            .any(|session| &session.session_id == session_id)
                })
            {
                return Err(ProtocolError::Identity);
            }
        }
        if self.pending.len() >= IN_FLIGHT_BUDGET {
            return Err(ProtocolError::Limit);
        }
        if !matches!(
            operation,
            Operation::RootValidate { .. }
                | Operation::RootSelect { .. }
                | Operation::List { .. }
                | Operation::Preview { .. }
                | Operation::Refresh { .. }
                | Operation::Watch { .. }
                | Operation::WatchDir { .. }
                | Operation::UnwatchDir { .. }
                | Operation::Rescan { .. }
                | Operation::GitRead { .. }
                | Operation::SessionState
                | Operation::GrokState
                | Operation::Focus { .. }
                | Operation::Close
                | Operation::DocumentOpen { .. }
                | Operation::MediaRead { .. }
                | Operation::DocumentImageRead { .. }
                | Operation::LinkResolve { .. }
                | Operation::SaveBegin { .. }
                | Operation::SaveChunk { .. }
                | Operation::SaveCommit { .. }
                | Operation::SaveAbort { .. }
                | Operation::FileCreate { .. }
                | Operation::FileRename { .. }
                | Operation::FileMove { .. }
                | Operation::DeleteCheck { .. }
                | Operation::DeletePermanent { .. }
                | Operation::DiffRead { .. }
                | Operation::BranchRead
                | Operation::HistoryRead { .. }
                | Operation::WorktreeCountsRead
                | Operation::BranchWriteStart { .. }
                | Operation::BranchWriteStatus { .. }
                | Operation::SyncStart { .. }
                | Operation::SyncStatus { .. }
                | Operation::RetainRoot { .. }
                | Operation::ReleaseRoot
        ) && !is_discard(&operation)
        {
            return Err(ProtocolError::UnexpectedResponse);
        }
        let id = self.next_request;
        self.next_request = id.checked_add(1).ok_or(ProtocolError::Limit)?;
        let request = WireEnvelope::new(self.identity.clone(), id, operation);
        request.validate_request(&self.root, grant)?;
        match &request.operation {
            Operation::List { path }
            | Operation::Watch { path }
            | Operation::WatchDir { path }
            | Operation::UnwatchDir { path }
            | Operation::Rescan { path } => self.check_tree_path(path)?,
            Operation::Preview { path, grant }
            | Operation::Refresh { path, grant }
            | Operation::DocumentOpen { path, grant }
            | Operation::MediaRead { path, grant }
                if grant.is_none() =>
            {
                self.check_tree_path(path)?;
            }
            Operation::Preview { .. }
            | Operation::Refresh { .. }
            | Operation::DocumentOpen { .. }
            | Operation::MediaRead { .. } => {}
            _ => {}
        }
        if matches!(
            request.operation,
            Operation::List { .. }
                | Operation::Preview { .. }
                | Operation::Refresh { .. }
                | Operation::GitRead { .. }
                | Operation::WorktreeCountsRead
                | Operation::DocumentOpen { .. }
                | Operation::MediaRead { .. }
                | Operation::DocumentImageRead { owner: None, .. }
                | Operation::LinkResolve { owner: None, .. }
        ) && matches!(self.projection.root_state, Freshness::Unavailable(_))
        {
            return Err(ProtocolError::Identity);
        }
        let progress = ReplyProgress::new(request.clone())?;
        self.pending.insert(
            id,
            Pending {
                request: request.clone(),
                bytes: Vec::new(),
                entries: Vec::new(),
                progress,
                purpose: Purpose::User,
                started: Instant::now(),
            },
        );
        Ok(request)
    }

    /// Record what the server's helper can do, from its `Capabilities` reply.
    pub fn set_features(&mut self, features: RemoteFeatures) {
        let counts_missing = features.sync
            && !self.features.is_some_and(|known| known.sync)
            && (self.projection.git_view.is_some() || !self.projection.git.is_empty());
        self.features = Some(features);
        if counts_missing {
            // The git view was read, or is being read, before the helper said it
            // can count.
            let _ = self.note_written();
        }
        if let Some(owner) = self.retain_due.take() {
            if self.retain_root(owner).is_err() {
                self.lost.push(ActionFailure {
                    kind: ActionKind::Retain,
                    code: ErrorCode::Unavailable,
                    path: None,
                    save_id: None,
                });
            }
        }
        if features.git_worktrees {
            self.worktree_counts_due |= self.worktrees.len() > 1
                && self
                    .worktrees
                    .iter()
                    .any(|wt| !wt.item.missing && wt.item.counts == CountsState::Pending);
        } else {
            self.worktree_counts_due = false;
            self.worktree_counts_cache.clear();
            self.apply_viewed_worktree_status_counts();
        }
    }

    /// What the helper can do; `None` until its `Capabilities` reply.
    pub fn features(&self) -> Option<RemoteFeatures> {
        self.features
    }

    /// The transport and the helper both have to allow an action before
    /// anything is queued for it.
    fn gate(&self, needs: fn(&RemoteFeatures) -> bool) -> Result<(), ActionError> {
        if self.connection != ConnectionState::Connected {
            return Err(
                if matches!(self.projection.root_state, Freshness::Unavailable(_)) {
                    ActionError::NotAttached
                } else {
                    ActionError::ConnectionLost
                },
            );
        }
        if self.close_state != CloseState::Open {
            return Err(ActionError::Rejected(ProtocolError::Identity));
        }
        match &self.features {
            Some(features) if needs(features) => Ok(()),
            _ => Err(ActionError::NeedsUpdatedHelper),
        }
    }

    fn enqueue_action(&mut self, operation: Operation) -> Result<u64, ActionError> {
        Ok(self.enqueue(operation, None, Purpose::User)?)
    }

    /// The root this tab holds now: what a document opened under it names as
    /// its owning root if the root later changes on its own.
    pub fn owning_root(&self) -> OwningRoot {
        OwningRoot {
            generation: self.identity.generation,
            path: self.root.clone(),
        }
    }

    /// Replace the read-only outside roots from the server's TUI list and the
    /// folder choices remembered for this session.
    pub fn set_read_roots(&mut self, roots: Vec<RemotePath>) {
        self.read_roots = roots;
    }

    /// Add one more folder allowed read-only for this Made session.
    pub fn add_read_root(&mut self, root: RemotePath) {
        if !self.read_roots.contains(&root) {
            self.read_roots.push(root);
        }
    }

    /// Add several read-only outside roots, ignoring duplicates.
    pub fn add_read_roots(&mut self, roots: impl IntoIterator<Item = RemotePath>) {
        for root in roots {
            self.add_read_root(root);
        }
    }

    /// Allow the folders of the server's agent TUIs, whatever the user answers
    /// about the folders above them.
    pub(crate) fn set_tui_roots(&mut self, roots: Vec<RemotePath>) {
        self.add_read_roots(roots.iter().cloned());
        self.tui_roots = roots;
    }

    pub(crate) fn tui_roots(&self) -> &[RemotePath] {
        &self.tui_roots
    }

    /// The read-only outside roots currently allowed for this tab.
    pub fn read_roots(&self) -> Vec<RemotePath> {
        self.allowed_roots().cloned().collect()
    }

    fn allowed_roots(&self) -> impl Iterator<Item = &RemotePath> {
        self.read_roots.iter().chain(self.session_beside())
    }

    /// The root of the session while another one is viewed. Its files are then
    /// outside the root of the server's reads, but still the workspace's.
    pub(crate) fn session_beside(&self) -> Option<&RemotePath> {
        (self.root != self.session_root).then_some(&self.session_root)
    }

    /// Follow what the user answers about folders outside.
    pub(crate) fn set_outside_answers(&mut self, answers: TabModes) {
        self.outside_answers = answers;
    }

    /// Whether the user declined the folder of `path`, which is outside the
    /// workspace.
    pub(crate) fn declined(&self, path: &RemotePath) -> bool {
        !path.is_within(&self.root)
            && !self
                .session_beside()
                .is_some_and(|session| path.is_within(session))
            && crate::outside::declined_remote(&self.outside_answers, &self.tui_roots, path)
    }

    /// Whether the helper can read outside the root with an explicit grant.
    pub fn outside_read(&self) -> bool {
        self.features.is_some_and(|features| features.outside_read)
    }

    /// The folder grant that allows reading `path` read-only outside the
    /// current root, choosing the most specific match.
    pub fn read_grant_for(&self, path: &RemotePath) -> Option<RemotePath> {
        if !self.features.is_some_and(|features| features.outside_read) {
            return None;
        }
        self.allowed_roots()
            .filter(|root| path != *root && path.is_within(root))
            .max_by_key(|root| root.as_bytes().len())
            .cloned()
    }

    /// The grant that lets a rendered document read or follow `target`: the
    /// folder of the document when it is outside the root that owns it, or the
    /// allowed folder of the target when the document is inside that root. One
    /// grant goes with a request and has to cover a document outside: a folder
    /// that holds the target as well comes first.
    fn link_grant(
        &self,
        document: &RemotePath,
        target: &LinkBytes,
        owner: Option<&OwningRoot>,
    ) -> Option<RemotePath> {
        let root = owner.map_or(&self.root, |owner| &owner.path);
        let candidate = link_candidate(root, document, target);
        let own = self.read_grant_for(document);
        if document.is_within(root) {
            return candidate
                .and_then(|candidate| self.read_grant_for(&candidate))
                .or(own);
        }
        let own = own?;
        candidate
            .and_then(|candidate| {
                self.allowed_roots()
                    .filter(|root| {
                        document != *root && document.is_within(root) && candidate.is_within(root)
                    })
                    .max_by_key(|root| root.as_bytes().len())
                    .cloned()
            })
            .or(Some(own))
    }

    /// Whether the server was asked for the link `target` of `document` with a
    /// root or a grant that has `path`. It then refuses `path` only because it
    /// leads out through a symlink.
    pub(crate) fn link_reaches(
        &self,
        document: &RemotePath,
        target: &LinkBytes,
        owner: Option<&OwningRoot>,
        path: &RemotePath,
    ) -> bool {
        path.is_within(owner.map_or(&self.root, |owner| &owner.path))
            || self
                .link_grant(document, target, owner)
                .is_some_and(|grant| path.is_within(&grant))
    }

    /// Whether `path` can be read: inside the current root or an allowed
    /// read-only folder.
    pub fn can_read(&self, path: &RemotePath) -> bool {
        self.check_tree_path(path).is_ok() || self.read_grant_for(path).is_some()
    }

    /// Read a document for editing, with the version the server stamps on it.
    pub fn open_document(&mut self, path: RemotePath) -> Result<u64, ActionError> {
        self.gate(|features| features.editing)?;
        let grant = self.read_grant_for(&path);
        self.cancel_where(|p| matches!(p.request.operation, Operation::DocumentOpen { .. }))?;
        self.enqueue_action(Operation::DocumentOpen { path, grant })
    }

    /// Read the bytes of an image, SVG or font; decoding stays on this side.
    pub fn read_media(&mut self, path: RemotePath) -> Result<u64, ActionError> {
        self.gate(|features| features.media)?;
        let grant = self.read_grant_for(&path);
        self.cancel_where(|p| matches!(p.request.operation, Operation::MediaRead { .. }))?;
        self.enqueue_action(Operation::MediaRead { path, grant })
    }

    /// Read the local image `target` of a rendered document, as written, inside
    /// the current root or the one that owns a document kept open.
    pub fn read_document_image(
        &mut self,
        document: RemotePath,
        target: LinkBytes,
        owner: Option<OwningRoot>,
    ) -> Result<u64, ActionError> {
        self.gate(|features| features.document_image)?;
        let root = owner.as_ref().map_or(&self.root, |owner| &owner.path);
        if link_candidate(root, &document, &target)
            .is_some_and(|image| !image.is_within(root) && self.declined(&image))
        {
            return Err(ActionError::Rejected(ProtocolError::Path));
        }
        let grant = self.link_grant(&document, &target, owner.as_ref());
        self.enqueue_action(Operation::DocumentImageRead {
            document,
            target,
            owner,
            grant,
        })
    }

    /// Whether the answer to `request` is still to come.
    pub fn is_pending(&self, request: u64) -> bool {
        self.pending.contains_key(&request)
    }

    /// Ask the server where a relative link leads, in place of any link
    /// activated before it: at most one request is on its way, so links
    /// activated while the server is slow queue up nothing.
    pub fn follow_link(&mut self, request: LinkRequest) -> Result<(), ActionError> {
        self.link = None;
        self.gate(|features| features.link_resolve)?;
        self.link = Some(LinkJob {
            request,
            started: Instant::now(),
            sent: None,
        });
        self.send_link()
    }

    /// Whether a link is still to be answered.
    pub fn link_pending(&self) -> bool {
        self.link.is_some()
    }

    fn send_link(&mut self) -> Result<(), ActionError> {
        if self.link_on_wire.is_some() {
            return Ok(());
        }
        let Some(job) = self.link.as_ref().filter(|job| job.sent.is_none()) else {
            return Ok(());
        };
        let LinkRequest {
            document,
            target,
            owner,
            ..
        } = job.request.clone();
        let grant = self.link_grant(&document, &target, owner.as_ref());
        let sent = self.enqueue_action(Operation::LinkResolve {
            document,
            target,
            owner,
            grant,
        });
        match sent {
            Ok(id) => {
                self.link_on_wire = Some(id);
                if let Some(job) = &mut self.link {
                    job.sent = Some(id);
                }
                Ok(())
            }
            Err(error) => {
                self.link = None;
                Err(error)
            }
        }
    }

    /// The link request `id` is over. The link it was sent for, if that still
    /// is the one to follow; otherwise the later one is asked for.
    fn settle_link(&mut self, id: u64) -> Option<LinkRequest> {
        self.pending.remove(&id);
        if self.link_on_wire == Some(id) {
            self.link_on_wire = None;
        }
        let ours = self.link.as_ref().is_some_and(|job| job.sent == Some(id));
        if ours {
            return self.link.take().map(|job| job.request);
        }
        if let Some(document) = self.link.as_ref().map(|job| job.request.document.clone()) {
            if self.send_link().is_err() {
                self.lost
                    .push(link_failure(document, ErrorCode::Unavailable));
            }
        }
        None
    }

    /// A link request ended without an answer that can be followed.
    fn fail_link(&mut self, id: u64, code: ErrorCode) -> Option<ActionFailure> {
        self.settle_link(id)
            .map(|request| link_failure(request.document, code))
    }

    /// The document is not shown any more: what was asked for it is dropped,
    /// and the rest of an image on its way is not sent.
    fn drop_document_requests(&mut self) {
        self.link = None;
        self.link_on_wire = None;
        let of_document = |pending: &Pending| {
            matches!(
                pending.request.operation,
                Operation::DocumentImageRead { .. } | Operation::LinkResolve { .. }
            )
        };
        let _ = self.cancel_where(of_document);
        // Also what there was no room to cancel.
        self.pending.retain(|_, pending| !of_document(pending));
    }

    /// Write a document on the server, only if the server's file is still the
    /// version it was based on (or `overwrite` was chosen). The write is sent
    /// once: a lost connection ends it and nothing is sent again.
    pub fn save_document(&mut self, save: SaveRequest) -> Result<u64, ActionError> {
        self.gate(|features| features.editing)?;
        if self.saves.len() >= 2 {
            return Err(ActionError::Busy);
        }
        let save_id = self.next_save;
        self.next_save = save_id.checked_add(1).ok_or(ProtocolError::Limit)?;
        let SaveRequest {
            path,
            bytes,
            expected,
            overwrite,
            owner,
        } = save;
        let total = bytes.len() as u64;
        self.saves.insert(
            save_id,
            SaveJob {
                bytes,
                offset: 0,
                in_flight: 0,
                begun: false,
                commit_sent: false,
            },
        );
        let begun = self.enqueue_action(Operation::SaveBegin {
            save_id,
            path,
            expected,
            overwrite,
            owner,
            total,
        });
        if let Err(error) = begun {
            self.saves.remove(&save_id);
            return Err(error);
        }
        Ok(save_id)
    }

    /// A document stays open after the root changed: tell the server to keep
    /// the root `owner` names, which the tab just left, so the document can
    /// still be saved under it. One root at a time. It waits for what the
    /// helper can do, when that is not known yet.
    pub fn retain_root(&mut self, owner: OwningRoot) -> Result<(), ActionError> {
        if self.features.is_none() && self.connection == ConnectionState::Connected {
            self.retain_due = Some(owner);
            return Ok(());
        }
        self.gate(|features| features.editing)?;
        self.enqueue_action(Operation::RetainRoot {
            owner: owner.clone(),
        })?;
        self.declared_root = Some(owner);
        Ok(())
    }

    /// The kept document is gone: the server drops the root it kept.
    pub fn release_root(&mut self) -> Result<u64, ActionError> {
        self.retain_due = None;
        self.gate(|features| features.editing)?;
        let id = self.enqueue_action(Operation::ReleaseRoot)?;
        self.declared_root = None;
        Ok(id)
    }

    /// Say which root the open document, if it may outlive a root change, was
    /// opened under. The next root change then declares that root to the
    /// server while it is still the current one, so any number of changes
    /// after it still find it kept.
    pub fn keep_document_root(&mut self, owner: Option<OwningRoot>) {
        self.kept_document = owner;
    }

    /// Whether the server was told to keep the root `owner` names.
    pub fn root_declared(&self, owner: &OwningRoot) -> bool {
        self.declared_root.as_ref() == Some(owner)
    }

    /// Declare the current root for the document that may outlive this root
    /// change. Best effort here: the workbench declares it afterwards if this
    /// could not, and reports a refusal.
    fn declare_kept_root(&mut self) {
        let Some(owner) = self.kept_document.clone() else {
            return;
        };
        if owner != self.owning_root() || self.root_declared(&owner) {
            return;
        }
        let _ = self.retain_root(owner);
    }

    /// Stop sending a save: the server is told to drop what it received.
    pub fn cancel_save(&mut self, save_id: u64) {
        if self.saves.remove(&save_id).is_some() {
            let _ = self.cancel_where(|p| {
                matches!(
                    &p.request.operation,
                    Operation::SaveBegin { save_id: id, .. }
                        | Operation::SaveChunk { save_id: id, .. }
                        | Operation::SaveCommit { save_id: id } if *id == save_id
                )
            });
            let _ = self.enqueue(Operation::SaveAbort { save_id }, None, Purpose::User);
        }
    }

    fn advance_save(&mut self, operation: &Operation) {
        let save_id = match operation {
            Operation::SaveBegin { save_id, .. } => {
                if let Some(job) = self.saves.get_mut(save_id) {
                    job.begun = true;
                }
                *save_id
            }
            Operation::SaveChunk { save_id, .. } => {
                if let Some(job) = self.saves.get_mut(save_id) {
                    job.in_flight = job.in_flight.saturating_sub(1);
                }
                *save_id
            }
            _ => return,
        };
        if self.pump_save(save_id).is_err() {
            let failure = ActionFailure {
                kind: ActionKind::Save,
                code: ErrorCode::Limit,
                path: None,
                save_id: Some(save_id),
            };
            self.end_action(&failure);
            self.lost.push(failure);
        }
    }

    /// Send the next chunks of a save the server acknowledged, then the commit.
    fn pump_save(&mut self, save_id: u64) -> Result<(), ProtocolError> {
        loop {
            let Some(job) = self.saves.get_mut(&save_id) else {
                return Ok(());
            };
            if !job.begun || job.commit_sent {
                return Ok(());
            }
            if job.offset < job.bytes.len() {
                if job.in_flight >= SAVE_WINDOW {
                    return Ok(());
                }
                let offset = job.offset;
                let end = (offset + MAX_CHUNK_BYTES).min(job.bytes.len());
                let data = Chunk::new(job.bytes[offset..end].to_vec())?;
                job.offset = end;
                job.in_flight += 1;
                self.enqueue(
                    Operation::SaveChunk {
                        save_id,
                        offset: offset as u64,
                        data,
                    },
                    None,
                    Purpose::User,
                )?;
            } else if job.in_flight == 0 {
                job.commit_sent = true;
                self.enqueue(Operation::SaveCommit { save_id }, None, Purpose::User)?;
                return Ok(());
            } else {
                return Ok(());
            }
        }
    }

    pub fn create_entry(
        &mut self,
        folder: &RemotePath,
        name: &str,
        directory: bool,
    ) -> Result<u64, ActionError> {
        self.gate(|features| features.file_ops)?;
        self.enqueue_action(Operation::FileCreate {
            folder: folder.clone(),
            name: name.to_owned(),
            directory,
        })
    }

    pub fn rename_entry(&mut self, path: &RemotePath, name: &str) -> Result<u64, ActionError> {
        self.gate(|features| features.file_ops)?;
        self.enqueue_action(Operation::FileRename {
            path: path.clone(),
            name: name.to_owned(),
        })
    }

    pub fn move_entry(
        &mut self,
        path: &RemotePath,
        destination: &RemotePath,
    ) -> Result<u64, ActionError> {
        self.gate(|features| features.file_ops)?;
        self.enqueue_action(Operation::FileMove {
            path: path.clone(),
            destination: destination.clone(),
        })
    }

    /// Open a delete dialog: the server decides whether git can restore the
    /// entry, and no delete action is offered until it has.
    pub fn begin_delete(&mut self, path: RemotePath) -> Result<(), ActionError> {
        self.gate(|features| features.file_ops)?;
        self.cancel_where(|p| matches!(p.request.operation, Operation::DeleteCheck { .. }))?;
        self.enqueue_action(Operation::DeleteCheck { path: path.clone() })?;
        self.projection.delete = Some(DeleteFlow {
            path,
            stage: DeleteStage::Determining,
            running: false,
        });
        Ok(())
    }

    /// Delete after the dialog's confirmation. An ordinary confirmation has the
    /// server repeat the determination first, and nothing is removed when it
    /// is no longer recoverable.
    pub fn confirm_delete(&mut self) -> Result<u64, ActionError> {
        self.gate(|features| features.file_ops)?;
        let Some(flow) = self.projection.delete.as_ref() else {
            return Err(ActionError::Busy);
        };
        let recheck = match flow.stage {
            DeleteStage::Determining => return Err(ActionError::Busy),
            _ if flow.running => return Err(ActionError::Busy),
            DeleteStage::Ordinary => true,
            DeleteStage::Permanent => false,
        };
        let path = flow.path.clone();
        let id = self.enqueue_action(Operation::DeletePermanent { path, recheck })?;
        if let Some(flow) = &mut self.projection.delete {
            flow.running = true;
        }
        Ok(id)
    }

    /// Delete one of several entries confirmed together. With `recheck` the
    /// server repeats the determination first, and nothing is removed when the
    /// entry is no longer recoverable.
    pub fn delete_confirmed(
        &mut self,
        path: RemotePath,
        recheck: bool,
    ) -> Result<u64, ActionError> {
        self.gate(|features| features.file_ops)?;
        if self
            .projection
            .delete
            .as_ref()
            .is_some_and(|flow| flow.running)
        {
            return Err(ActionError::Busy);
        }
        let id = self.enqueue_action(Operation::DeletePermanent {
            path: path.clone(),
            recheck,
        })?;
        self.projection.delete = Some(DeleteFlow {
            path,
            stage: if recheck {
                DeleteStage::Ordinary
            } else {
                DeleteStage::Permanent
            },
            running: true,
        });
        Ok(id)
    }

    /// Dismiss the delete dialog. A deletion already sent is not recalled.
    pub fn cancel_delete(&mut self) {
        let running = self
            .projection
            .delete
            .as_ref()
            .is_some_and(|flow| flow.running);
        if !running {
            let _ =
                self.cancel_where(|p| matches!(p.request.operation, Operation::DeleteCheck { .. }));
        }
        self.projection.delete = None;
    }

    pub fn read_diff(
        &mut self,
        side: DiffSide,
        path: RemotePath,
        original: Option<RemotePath>,
    ) -> Result<u64, ActionError> {
        self.gate(|features| features.git_diff)?;
        if side.commit().is_some() {
            self.gate(|features| features.git_history)?;
        }
        self.cancel_where(|p| matches!(p.request.operation, Operation::DiffRead { .. }))?;
        self.enqueue_action(Operation::DiffRead {
            side,
            path,
            original,
        })
    }

    pub fn read_branches(&mut self) -> Result<u64, ActionError> {
        self.gate(|features| features.git_branches)?;
        self.cancel_where(|p| matches!(p.request.operation, Operation::BranchRead))?;
        self.enqueue_action(Operation::BranchRead)
    }

    /// Read the commit list or a commit's files.
    pub fn read_history(&mut self, query: HistoryQuery) -> Result<u64, ActionError> {
        self.gate(|features| features.git_history)?;
        self.cancel_where(|p| matches!(p.request.operation, Operation::HistoryRead { .. }))?;
        self.enqueue_action(Operation::HistoryRead { query })
    }

    /// Start a branch write on the server. The start is acknowledged at once;
    /// git runs to completion there and the result comes back by status reads.
    pub fn start_branch_write(&mut self, write: BranchWrite) -> Result<u64, ActionError> {
        self.gate(|features| features.git_branches)?;
        if write.needs_branch_delete() {
            self.gate(|features| features.git_branch_delete)?;
        }
        if self.branch_writing()
            || self.sync_writing()
            || self.discards.writing()
            || self.discards.runs_elsewhere()
        {
            return Err(ActionError::Busy);
        }
        let id = self.enqueue_action(Operation::BranchWriteStart {
            write: write.clone(),
        })?;
        self.projection.branch_write = Some(BranchWriteView {
            write,
            phase: BranchWritePhase::Starting,
        });
        Ok(id)
    }

    /// Ask for the result of the running branch write, at most once per
    /// interval and never while a status read is unanswered.
    pub fn poll_branch_write(&mut self, now: Instant) {
        let Some(BranchWritePhase::Running { write_id }) = self
            .projection
            .branch_write
            .as_ref()
            .map(|view| view.phase.clone())
        else {
            return;
        };
        if self.branch_poll.is_some()
            || self.connection != ConnectionState::Connected
            || self
                .branch_polled
                .is_some_and(|at| now.saturating_duration_since(at) < WRITE_POLL_INTERVAL)
        {
            return;
        }
        if let Ok(id) = self.enqueue(
            Operation::BranchWriteStatus { write_id },
            None,
            Purpose::User,
        ) {
            self.branch_poll = Some(id);
            self.branch_polled = Some(now);
        }
    }

    /// Forget a finished branch write once its result has been shown.
    pub fn clear_branch_write(&mut self) {
        if !matches!(
            self.projection
                .branch_write
                .as_ref()
                .map(|view| &view.phase),
            Some(BranchWritePhase::Starting | BranchWritePhase::Running { .. })
        ) {
            self.projection.branch_write = None;
        }
    }

    /// Start a sync operation on the server. The start is acknowledged at
    /// once; git runs to completion there and the result comes back by status
    /// reads. `automatic_bound_secs` is carried to the server by an automatic
    /// fetch alone.
    ///
    /// # Errors
    ///
    /// Not connected, a helper without sync, another write of this tab or
    /// server, or a request beyond a bound: nothing is sent.
    pub fn start_sync(
        &mut self,
        op: SyncOp,
        automatic_bound_secs: Option<u32>,
    ) -> Result<u64, ActionError> {
        self.gate(|features| features.sync)?;
        if self.branch_writing()
            || self.sync_writing()
            || self.discards.writing()
            || self.discards.runs_elsewhere()
        {
            return Err(ActionError::Busy);
        }
        let id = self.enqueue_action(Operation::SyncStart {
            op: op.clone(),
            automatic_bound_secs,
        })?;
        self.projection.sync_write = Some(SyncWriteView {
            op,
            automatic: automatic_bound_secs.is_some(),
            phase: SyncPhase::Starting,
        });
        Ok(id)
    }

    /// Ask for the result of the running sync operation, at most once per
    /// interval and never while a status read is unanswered.
    pub fn poll_sync(&mut self, now: Instant) {
        let Some(SyncPhase::Running { sync_id }) = self
            .projection
            .sync_write
            .as_ref()
            .map(|view| view.phase.clone())
        else {
            return;
        };
        if self.sync_poll.is_some()
            || self.connection != ConnectionState::Connected
            || self
                .sync_polled
                .is_some_and(|at| now.saturating_duration_since(at) < WRITE_POLL_INTERVAL)
        {
            return;
        }
        if let Ok(id) = self.enqueue(Operation::SyncStatus { sync_id }, None, Purpose::User) {
            self.sync_poll = Some(id);
            self.sync_polled = Some(now);
        }
    }

    /// Forget a finished sync operation once its result has been shown.
    pub fn clear_sync(&mut self) {
        if !matches!(
            self.projection.sync_write.as_ref().map(|view| &view.phase),
            Some(SyncPhase::Starting | SyncPhase::Running { .. })
        ) {
            self.projection.sync_write = None;
        }
    }

    /// Whether a sync operation of this tab is on its way or running.
    pub fn sync_writing(&self) -> bool {
        matches!(
            self.projection.sync_write.as_ref().map(|view| &view.phase),
            Some(SyncPhase::Starting | SyncPhase::Running { .. })
        )
    }

    /// Where a discard of this tab would act now, once its changes are known.
    pub fn discard_place(&self) -> Option<DiscardPlace> {
        let toplevel = self.projection.git_view.as_ref()?.toplevel.clone()?;
        self.root.is_within(&toplevel).then(|| DiscardPlace {
            root: self.root.clone(),
            toplevel,
        })
    }

    /// Whether the helper runs discards; `None` until it said what it can do.
    pub fn discards_supported(&self) -> Option<bool> {
        self.features.map(|features| features.git_discard)
    }

    /// Queue one discard job at `place`, which must be this tab's root. One
    /// write at a time, a branch write included.
    ///
    /// # Errors
    ///
    /// Not connected, an older helper, another root, another write, or a
    /// request beyond a bound: nothing is sent.
    pub fn start_discard(
        &mut self,
        verb: DiscardVerb,
        items: DiscardItems,
        place: DiscardPlace,
    ) -> Result<u64, ActionError> {
        self.gate(|features| features.git_discard)?;
        if place.root != self.root || self.projection.requested_root.is_some() {
            return Err(ActionError::Rejected(ProtocolError::Path));
        }
        if verb.write().is_some()
            && (self.discards.writing()
                || self.branch_writing()
                || self.sync_writing()
                || self.writes_elsewhere())
        {
            return Err(ActionError::Busy);
        }
        Ok(self.discards.start(verb, items, place)?)
    }

    /// Drop a discard job that writes nothing. A write is never cancelled.
    pub fn cancel_discard(&mut self, job: u64) {
        self.discards.cancel(job);
    }

    /// The tab shows `place` now: a confirmed write that waits and was meant for
    /// another place is dropped.
    pub fn drop_held_discards(&mut self, place: &DiscardPlace) {
        self.discards.drop_held(place);
    }

    /// The discard jobs that ended, once each.
    pub fn take_discard_events(&mut self) -> Vec<DiscardEvent> {
        self.discards.take_events()
    }

    /// Whether parts of a discard are on their way, which goes as fast as the
    /// tab is ticked.
    pub fn moves_discard(&self) -> bool {
        self.discards.moving()
    }

    /// Whether a branch write of this tab is on its way or running.
    pub fn branch_writing(&self) -> bool {
        matches!(
            self.projection
                .branch_write
                .as_ref()
                .map(|view| &view.phase),
            Some(BranchWritePhase::Starting | BranchWritePhase::Running { .. })
        )
    }

    /// Whether something that no request of this connection follows writes on
    /// the server, or may: a write that outlived a reconnect or a root change,
    /// or one of another client. Only a helper that can be asked says so.
    pub fn writes_elsewhere(&self) -> bool {
        self.connection == ConnectionState::Connected
            && self.discards_supported() == Some(true)
            && self.discards.writes_elsewhere()
    }

    /// Send what the discard jobs need next, and ask what writes on the server
    /// while that is not known. Call on every tick.
    pub fn pump_discards(&mut self, now: Instant) {
        if self.connection != ConnectionState::Connected
            || self.close_state != CloseState::Open
            || self.follow_request.is_some()
            || self.discards_supported() != Some(true)
        {
            return;
        }
        // The running-write query follows the resnapshot; a branch write of
        // this tab is followed by its own status.
        let query = !self.resnapshot && !self.branch_writing() && !self.sync_writing();
        let mut discards = std::mem::take(&mut self.discards);
        discards.pump(now, query, |operation| {
            self.enqueue(operation, None, Purpose::User).ok()
        });
        self.discards = discards;
        if self.discards.take_ended() {
            let _ = self.note_written();
        }
    }

    /// A write on the server ended: what it may have changed is read again.
    pub fn note_written(&mut self) -> Result<(), ProtocolError> {
        // The gap between two Git refreshes bounds a burst of notifications;
        // what the user just wrote is read without waiting for it.
        self.git_started = None;
        self.mark_changed(&self.root.clone())
    }

    /// Actions that ended without a result of their own (connection lost, out
    /// of time, a reply that could not be trusted), once each.
    pub fn take_lost(&mut self) -> Vec<ActionFailure> {
        std::mem::take(&mut self.lost)
    }

    /// An action ended without the result it asked for: settle what depends
    /// on it, always in the safe direction.
    fn end_action(&mut self, failure: &ActionFailure) {
        match failure.kind {
            ActionKind::Save => {
                if let Some(save_id) = failure.save_id {
                    if let Some(job) = self.saves.remove(&save_id) {
                        if job.begun
                            && !job.commit_sent
                            && self.connection == ConnectionState::Connected
                        {
                            let _ =
                                self.enqueue(Operation::SaveAbort { save_id }, None, Purpose::User);
                        }
                    }
                }
            }
            // An undetermined entry is a permanent deletion.
            ActionKind::DeleteCheck => {
                if let Some(flow) = &mut self.projection.delete {
                    if flow.stage == DeleteStage::Determining {
                        flow.stage = DeleteStage::Permanent;
                    }
                }
            }
            ActionKind::Delete => {
                if let Some(flow) = &mut self.projection.delete {
                    flow.running = false;
                }
            }
            // The server does not hold the root: nothing is left declared.
            ActionKind::Retain => self.declared_root = None,
            ActionKind::BranchWrite => {
                self.branch_poll = None;
                let starting = matches!(
                    self.projection
                        .branch_write
                        .as_ref()
                        .map(|view| &view.phase),
                    Some(BranchWritePhase::Starting)
                );
                if starting {
                    // What was not acknowledged may have started.
                    self.discards.ask_what_writes();
                    // Refused, or not acknowledged within the RPC bound: the
                    // row is never left starting. The branches are read again
                    // to show what happened.
                    let reason = if failure.code == ErrorCode::Timeout {
                        "The server did not acknowledge the branch operation in time; the branches are read again to show what happened."
                    } else {
                        "The branch operation could not be started."
                    };
                    if let Some(view) = &mut self.projection.branch_write {
                        view.phase = BranchWritePhase::Finished(BranchOutcome::Unavailable {
                            reason: reason.to_owned(),
                        });
                    }
                }
            }
            ActionKind::SyncWrite => {
                self.sync_poll = None;
                let starting = matches!(
                    self.projection.sync_write.as_ref().map(|view| &view.phase),
                    Some(SyncPhase::Starting)
                );
                if starting {
                    // What was not acknowledged may have started: the counts
                    // are read again to show what happened, and nothing is
                    // sent twice.
                    self.discards.ask_what_writes();
                    if let Some(view) = &mut self.projection.sync_write {
                        view.phase = if failure.code == ErrorCode::Timeout {
                            SyncPhase::Unknown
                        } else {
                            SyncPhase::Finished {
                                outcome: SyncOutcome::Failed {
                                    kind: made_remote::git_sync::SyncFailureKind::Other,
                                    message: "The sync operation could not be started.".to_owned(),
                                },
                                quiet: false,
                            }
                        };
                    }
                    let _ = self.note_written();
                }
            }
            _ => {}
        }
    }

    /// A reply that names other paths than its request: dropped, with the
    /// action ended in the safe direction and reported.
    fn forged(&mut self, request_id: u64, operation: &Operation) -> ProtocolError {
        self.pending.remove(&request_id);
        if let Some(failure) = action_failure(operation, ErrorCode::InvalidRequest) {
            self.end_action(&failure);
            self.lost.push(failure);
        }
        ProtocolError::Path
    }

    /// The connection is gone: every action in flight is over, whatever the
    /// server did, and none of them is ever sent again.
    fn lose_actions(&mut self, code: ErrorCode) {
        let mut seen_saves = HashSet::new();
        let mut lost = Vec::new();
        for pending in self.pending.values() {
            if let Some(failure) = action_failure(&pending.request.operation, code) {
                if matches!(
                    failure.kind,
                    ActionKind::BranchWrite | ActionKind::SyncWrite | ActionKind::Link
                ) {
                    continue;
                }
                if failure.save_id.is_some_and(|id| !seen_saves.insert(id)) {
                    continue;
                }
                lost.push(failure);
            }
        }
        for save_id in self.saves.keys() {
            if seen_saves.insert(*save_id) {
                lost.push(ActionFailure {
                    kind: ActionKind::Save,
                    code,
                    path: None,
                    save_id: Some(*save_id),
                });
            }
        }
        self.saves.clear();
        self.link_on_wire = None;
        if let Some(job) = self.link.take() {
            lost.push(link_failure(job.request.document, code));
        }
        self.branch_poll = None;
        // The outcome of a branch write is unknown from here on, and only
        // reading the branches again tells.
        if let Some(view) = &mut self.projection.branch_write {
            if matches!(
                view.phase,
                BranchWritePhase::Starting | BranchWritePhase::Running { .. }
            ) {
                view.phase = BranchWritePhase::Unknown;
                self.discards.ask_what_writes();
                lost.push(ActionFailure {
                    kind: ActionKind::BranchWrite,
                    code,
                    path: None,
                    save_id: None,
                });
            }
        }
        self.sync_poll = None;
        // The same for a sync operation: the connection is gone, whatever git
        // did on the server, and it is never sent again.
        if let Some(view) = &mut self.projection.sync_write {
            if matches!(view.phase, SyncPhase::Starting | SyncPhase::Running { .. }) {
                view.phase = SyncPhase::Unknown;
                self.discards.ask_what_writes();
                lost.push(ActionFailure {
                    kind: ActionKind::SyncWrite,
                    code,
                    path: None,
                    save_id: None,
                });
            }
        }
        if let Some(flow) = &mut self.projection.delete {
            if flow.stage == DeleteStage::Determining {
                flow.stage = DeleteStage::Permanent;
            }
            flow.running = false;
        }
        if lost
            .iter()
            .any(|failure| failure.kind == ActionKind::Retain)
        {
            self.declared_root = None;
        }
        self.lost.extend(lost);
    }

    pub fn cancel(&mut self, request_id: u64) -> bool {
        self.outbox
            .retain(|request| request.request_id != request_id);
        self.pending.remove(&request_id).is_some()
    }

    /// Feed a root-port resolution back into the workspace projection. The
    /// client keeps root and session replies on dedicated ports; the desktop
    /// pump is responsible for draining them in the same order as the request
    /// ids it maps.
    pub fn accept_root(
        &mut self,
        resolution: made_remote::protocol::RootResolution,
    ) -> Result<Option<RemoteResult>, ProtocolError> {
        let requested = match self
            .pending
            .get(&resolution.request_id)
            .map(|pending| &pending.request.operation)
        {
            Some(Operation::RootSelect { path }) | Some(Operation::RootValidate { path }) => {
                path.clone()
            }
            _ => return Err(ProtocolError::Identity),
        };
        let operation = match resolution.result {
            Ok(path) => Operation::RootResult {
                requested,
                path,
                generation: resolution.generation,
            },
            Err(code) => Operation::Error { code },
        };
        // Root resolutions are delivered on a dedicated port and may advance
        // the generation. The generic reply guard compares the envelope
        // identity to the workspace's current generation, so re-stamp the
        // reply with the current identity while keeping the server's new
        // generation in the operation itself.
        if resolution.identity.authority != self.identity.authority
            || !resolution.identity.tab.authenticates(&self.identity.tab)
            || resolution.identity.epoch != self.identity.epoch
        {
            return Err(ProtocolError::Identity);
        }
        if resolution.generation < self.identity.generation {
            return self.refuse_root(resolution.request_id, ProtocolError::Identity);
        }
        self.root_unanswered &= operation
            == Operation::Error {
                code: ErrorCode::Timeout,
            };
        self.server_ahead = operation
            == Operation::Error {
                code: ErrorCode::Stale,
            }
            && resolution.generation > self.identity.generation;
        self.accept(WireEnvelope::new(
            self.identity.clone(),
            resolution.request_id,
            operation,
        ))
    }

    /// The answer to a root request cannot be used: the request is over, and
    /// the root is unavailable until another one is selected.
    fn refuse_root(
        &mut self,
        request_id: u64,
        error: ProtocolError,
    ) -> Result<Option<RemoteResult>, ProtocolError> {
        if let Some(pending) = self.pending.remove(&request_id) {
            self.apply(
                &RemoteResult::Error(ErrorCode::InvalidRequest),
                &pending.request.operation,
                pending.purpose,
            )?;
        }
        Err(error)
    }

    /// Reject stale, unsolicited, mismatched or malformed replies before applying.
    pub fn accept(&mut self, reply: WireEnvelope) -> Result<Option<RemoteResult>, ProtocolError> {
        if self.connection != ConnectionState::Connected || !reply.identity.matches(&self.identity)
        {
            return Err(ProtocolError::Identity);
        }
        // A subscription's acknowledgement completed its request; what follows
        // under the same id is a push, never a reply.
        if !self.pending.contains_key(&reply.request_id) {
            if let Some(stream) = self.streams.get(&reply.request_id).cloned() {
                return self.accept_push(&stream, &reply);
            }
        }
        let pending = self
            .pending
            .get_mut(&reply.request_id)
            .ok_or(ProtocolError::Identity)?;
        let purpose = pending.purpose;
        if let Err(error) = pending.progress.accept(&reply) {
            // Poisoned streams are discarded, including any accumulated content.
            let operation = pending.request.operation.clone();
            self.pending.remove(&reply.request_id);
            self.discards
                .no_reply(reply.request_id, ErrorCode::Unavailable, Instant::now());
            if matches!(operation, Operation::LinkResolve { .. }) {
                let failure = self.fail_link(reply.request_id, ErrorCode::InvalidRequest);
                self.lost.extend(failure);
                return Err(error);
            }
            // A reply that cannot be trusted ends the action it answered, in
            // the safe direction: a delete is then the permanent confirmation.
            if let Some(failure) = action_failure(&operation, ErrorCode::Unavailable) {
                self.end_action(&failure);
                self.lost.push(failure);
            }
            if is_root_change(&operation) {
                self.apply(
                    &RemoteResult::Error(ErrorCode::InvalidRequest),
                    &operation,
                    purpose,
                )?;
            }
            return Err(error);
        }
        let started = pending.started;
        let original = pending.request.operation.clone();
        let reply_id = reply.request_id;
        if is_discard(&original) {
            self.pending.remove(&reply_id);
            self.discards
                .reply(reply_id, &reply.operation, Instant::now());
            self.pump_discards(Instant::now());
            return Ok(None);
        }
        if matches!(original, Operation::LinkResolve { .. }) {
            return self.accept_link(reply_id, &original, reply.operation);
        }
        if matches!(reply.operation, Operation::Ack)
            && !matches!(original, Operation::UnwatchDir { .. })
        {
            self.pending.remove(&reply.request_id);
            self.advance_save(&original);
            return Ok(None);
        }
        let result = match reply.operation {
            Operation::RootResult {
                requested,
                path,
                generation,
            } => {
                // A server cannot use an authorized transition to redirect the client.
                if path != requested {
                    return self.refuse_root(reply_id, ProtocolError::Path);
                }
                if matches!(pending.request.operation, Operation::RootSelect { .. }) {
                    if self.root != path {
                        // A diff belongs to the root it was read under.
                        self.diff_path = None;
                        self.diff_due = None;
                        self.root_moves = self.root_moves.wrapping_add(1);
                    }
                    self.root = path.clone();
                    self.identity.generation = generation;
                    // What waited for the change goes out after it.
                    for request in &mut self.outbox {
                        if let Some(pending) = self
                            .pending
                            .get_mut(&request.request_id)
                            .filter(|_| declares_root(&request.operation))
                        {
                            request.identity = self.identity.clone();
                            pending.request = request.clone();
                            pending.progress = ReplyProgress::new(request.clone())?;
                        }
                    }
                }
                self.projection.requested_root = None;
                Some(RemoteResult::Root(path))
            }
            Operation::Listed {
                path,
                entries,
                truncated,
                done,
            } => {
                if entries
                    .iter()
                    .any(|entry| remote_depth(&entry.path, &self.root) > MAX_TREE_DEPTH)
                {
                    return Err(ProtocolError::Limit);
                }
                pending.entries.extend(entries);
                done.then(|| RemoteResult::Listing {
                    path,
                    entries: std::mem::take(&mut pending.entries),
                    truncated,
                })
            }
            Operation::PreviewResult {
                path,
                kind,
                offset: _,
                data,
                done,
            } => {
                pending.bytes.extend_from_slice(data.as_bytes());
                done.then(|| RemoteResult::Preview {
                    path,
                    kind,
                    data: std::mem::take(&mut pending.bytes),
                })
            }
            Operation::GitResult {
                command,
                offset: _,
                data,
                done,
            } => {
                pending.bytes.extend_from_slice(data.as_bytes());
                done.then(|| RemoteResult::Git {
                    command,
                    data: std::mem::take(&mut pending.bytes),
                })
            }
            Operation::SessionSnapshot { snapshot } => Some(RemoteResult::Session(snapshot)),
            Operation::GrokSnapshot { snapshot } => Some(RemoteResult::Grok(snapshot)),
            Operation::FocusResult {
                session_id,
                accepted,
            } => Some(RemoteResult::Focus {
                session_id,
                accepted,
            }),
            Operation::Changed { path } => Some(RemoteResult::Changed(path)),
            Operation::Ack if matches!(original, Operation::UnwatchDir { .. }) => {
                Some(RemoteResult::Released)
            }
            Operation::Error { code } => Some(match action_failure(&original, code) {
                Some(failure) => RemoteResult::Failed(failure),
                None => RemoteResult::Error(code),
            }),
            Operation::Closed { confirmed, .. } => Some(RemoteResult::Closed { confirmed }),
            Operation::DocumentResult {
                path,
                kind,
                version,
                writable,
                data,
                done,
                ..
            } => {
                pending.bytes.extend_from_slice(data.as_bytes());
                if done {
                    // The reply stream was validated as UTF-8 for text.
                    let text = String::from_utf8(std::mem::take(&mut pending.bytes))
                        .map_err(|_| ProtocolError::Malformed)?;
                    Some(RemoteResult::Document {
                        path,
                        kind,
                        version,
                        writable,
                        text,
                    })
                } else {
                    None
                }
            }
            Operation::MediaResult {
                path,
                state,
                size,
                data,
                done,
                ..
            } => {
                pending.bytes.extend_from_slice(data.as_bytes());
                // A stream that keeps arriving is alive: the bound is on silence.
                pending.started = Instant::now();
                done.then(|| RemoteResult::Media {
                    path,
                    state,
                    size,
                    bytes: std::mem::take(&mut pending.bytes),
                })
            }
            Operation::DocumentImageResult {
                state, data, done, ..
            } => {
                pending.bytes.extend_from_slice(data.as_bytes());
                // As for media, the bound is on silence.
                pending.started = Instant::now();
                done.then(|| RemoteResult::DocumentImage {
                    request_id: reply_id,
                    state,
                    bytes: std::mem::take(&mut pending.bytes),
                })
            }
            Operation::SaveResult { save_id, outcome } => {
                Some(RemoteResult::Saved { save_id, outcome })
            }
            Operation::FileOpResult { reply } => {
                if !file_reply_matches(&original, &reply, &self.root) {
                    return Err(self.forged(reply_id, &original));
                }
                Some(RemoteResult::FileOp(reply))
            }
            Operation::DeleteChecked { path, recoverable } => {
                Some(RemoteResult::DeleteChecked { path, recoverable })
            }
            Operation::DeleteResult { outcome } => {
                let named = match (&original, &outcome) {
                    (
                        Operation::DeletePermanent { path, .. },
                        DeleteWire::Removed { path: removed, .. },
                    ) => removed == path,
                    _ => true,
                };
                if !named {
                    return Err(self.forged(reply_id, &original));
                }
                Some(RemoteResult::Deleted(outcome))
            }
            Operation::DiffResult {
                state, data, done, ..
            } => {
                pending.bytes.extend_from_slice(data.as_bytes());
                if done {
                    let text = String::from_utf8(std::mem::take(&mut pending.bytes))
                        .map_err(|_| ProtocolError::Malformed)?;
                    let Operation::DiffRead {
                        side,
                        path,
                        original,
                    } = &original
                    else {
                        return Err(ProtocolError::UnexpectedResponse);
                    };
                    Some(RemoteResult::Diff(DiffReply {
                        side: *side,
                        path: path.clone(),
                        original: original.clone(),
                        state,
                        text,
                    }))
                } else {
                    None
                }
            }
            Operation::BranchListResult { data, done, .. } => {
                pending.bytes.extend_from_slice(data.as_bytes());
                if done {
                    let bytes = std::mem::take(&mut pending.bytes);
                    let read = decode_structured::<BranchListRead>(&bytes, MAX_BRANCH_WIRE_BYTES)?;
                    if !branch_read_is_sound(&read) {
                        return Err(ProtocolError::Malformed);
                    }
                    Some(RemoteResult::Branches(read))
                } else {
                    None
                }
            }
            Operation::HistoryResult { data, done, .. } => {
                pending.bytes.extend_from_slice(data.as_bytes());
                if done {
                    let bytes = std::mem::take(&mut pending.bytes);
                    let Operation::HistoryRead { query } = &original else {
                        return Err(ProtocolError::UnexpectedResponse);
                    };
                    // An answer that cannot be trusted is a failed read, so the
                    // list says so instead of waiting for the time limit.
                    let read = decode_structured::<HistoryRead>(&bytes, MAX_HISTORY_WIRE_BYTES)
                        .ok()
                        .filter(|read| read.is_sound_for(query))
                        .unwrap_or_else(|| {
                            HistoryRead::unavailable("The server's answer was not valid.")
                        });
                    Some(RemoteResult::History(*query, read))
                } else {
                    None
                }
            }
            Operation::WorktreeCountsResult { entries, truncated } => {
                Some(RemoteResult::WorktreeCounts { entries, truncated })
            }
            Operation::BranchWriteStarted { write_id, fresh } => {
                Some(RemoteResult::BranchWrite(if fresh {
                    BranchWritePhase::Running { write_id }
                } else {
                    // Another operation holds the server's one write slot:
                    // this one was not started, and the row says so.
                    self.discards.ask_what_writes();
                    BranchWritePhase::Busy
                }))
            }
            Operation::BranchWriteState { write_id, state } => {
                let running = matches!(
                    self.projection.branch_write.as_ref().map(|view| &view.phase),
                    Some(BranchWritePhase::Running { write_id: current }) if *current == write_id
                );
                if !running {
                    // A status for a write this client no longer follows.
                    self.pending.remove(&reply.request_id);
                    self.branch_poll = None;
                    return Err(ProtocolError::Identity);
                }
                Some(RemoteResult::BranchWrite(match state {
                    WriteState::Running => BranchWritePhase::Running { write_id },
                    WriteState::Finished { outcome } => {
                        BranchWritePhase::Finished(sound_outcome(outcome))
                    }
                    WriteState::Unknown => BranchWritePhase::Unknown,
                }))
            }
            Operation::SyncStarted { sync_id, fresh } => {
                Some(RemoteResult::SyncWrite(if fresh {
                    SyncPhase::Running { sync_id }
                } else {
                    // Another write holds the server's one write slot: this
                    // one was not started, and the strip says so.
                    self.discards.ask_what_writes();
                    SyncPhase::Busy
                }))
            }
            Operation::SyncProgress { sync_id, state } => {
                let running = matches!(
                    self.projection.sync_write.as_ref().map(|view| &view.phase),
                    Some(SyncPhase::Running { sync_id: current }) if *current == sync_id
                );
                if !running {
                    // A status for an operation this client no longer follows.
                    self.pending.remove(&reply.request_id);
                    self.sync_poll = None;
                    return Err(ProtocolError::Identity);
                }
                Some(RemoteResult::SyncWrite(match state {
                    SyncState::Running => SyncPhase::Running { sync_id },
                    SyncState::Finished { outcome, quiet } => SyncPhase::Finished {
                        outcome: sound_sync_outcome(outcome),
                        quiet,
                    },
                    SyncState::Unknown => SyncPhase::Unknown,
                }))
            }
            _ => return Err(ProtocolError::UnexpectedResponse),
        };
        if result.is_some() {
            self.pending.remove(&reply.request_id);
            // A root change invalidates every old-generation request.
            self.pending
                .retain(|_, p| p.request.identity.matches(&self.identity));
            self.outbox
                .retain(|request| request.identity.matches(&self.identity));
        }
        if let Some(RemoteResult::Changed(path)) = &result {
            match &original {
                Operation::Watch { .. } => {
                    self.streams
                        .insert(reply.request_id, Stream::Legacy(path.clone()));
                }
                Operation::WatchDir { .. } => {
                    self.streams
                        .insert(reply.request_id, Stream::Dir(path.clone()));
                    self.dir_watches
                        .insert(path.clone(), WatchState::Active(reply.request_id));
                    // What was read before the subscription was requested may
                    // have changed since: read it again once. A read that
                    // began after the request (the subscription goes first)
                    // is already covered by it.
                    let covered =
                        |requested: Option<&Instant>| requested.is_some_and(|at| *at > started);
                    if !covered(self.read_requested.get(path)) {
                        self.stale_directory(path);
                    }
                    if *path == self.root && !covered(self.git_started.as_ref()) {
                        self.stale_git();
                    }
                    if let Some(preview) = self
                        .projection
                        .preview
                        .as_mut()
                        .filter(|preview| preview.path.is_direct_child_of(path))
                    {
                        if !covered(self.preview_requested.as_ref()) {
                            self.stale_preview();
                        } else if std::mem::take(&mut self.preview_unverified) {
                            preview.freshness = Freshness::Current;
                            self.projection.preview_revision =
                                self.projection.preview_revision.wrapping_add(1);
                        }
                    }
                    if self
                        .diff_path
                        .as_ref()
                        .is_some_and(|diff| diff.is_direct_child_of(path))
                    {
                        self.mark_diff(DiffDue::Check);
                    }
                    self.projection.revision = self.projection.revision.wrapping_add(1);
                }
                _ => {}
            }
        }
        if let Some(result) = &result {
            self.apply(result, &original, purpose)?;
        }
        Ok(result)
    }

    /// The answer to a link request. It is followed only when it repeats what
    /// was asked and names a path inside the root that owns the document; the
    /// answer to a link that was replaced by a later one is dropped.
    fn accept_link(
        &mut self,
        id: u64,
        asked: &Operation,
        reply: Operation,
    ) -> Result<Option<RemoteResult>, ProtocolError> {
        let Operation::LinkResolve {
            document,
            target,
            owner,
            ..
        } = asked
        else {
            return Err(ProtocolError::UnexpectedResponse);
        };
        let (answered, answered_target, answer) = match reply {
            Operation::LinkResolved {
                document,
                target,
                answer,
            } => (document, target, answer),
            Operation::Error { code } => {
                return Ok(self.fail_link(id, code).map(RemoteResult::Failed));
            }
            _ => return Err(ProtocolError::UnexpectedResponse),
        };
        let root = owner.as_ref().map_or(&self.root, |owner| &owner.path);
        let inside = match &answer {
            LinkAnswer::File { path } | LinkAnswer::Folder { path } => {
                path.is_within(root) || self.read_grant_for(path).is_some()
            }
            LinkAnswer::OutsideRoot | LinkAnswer::Missing | LinkAnswer::Unsupported => true,
        };
        if &answered != document || &answered_target != target || !inside {
            let failure = self.fail_link(id, ErrorCode::InvalidRequest);
            self.lost.extend(failure);
            return Err(ProtocolError::Path);
        }
        Ok(self.settle_link(id).map(|request| RemoteResult::Link {
            document: request.document,
            target: request.target,
            answer,
            fragment: request.fragment,
        }))
    }

    /// One notification pushed under an acknowledged subscription. It marks
    /// what it names stale; the next `reconcile` reloads exactly that.
    fn accept_push(
        &mut self,
        stream: &Stream,
        reply: &WireEnvelope,
    ) -> Result<Option<RemoteResult>, ProtocolError> {
        reply.validate()?;
        match (&reply.operation, stream) {
            (Operation::Changed { path }, Stream::Legacy(watched)) => {
                if !path.is_within(watched) {
                    return Err(ProtocolError::Path);
                }
                self.mark_changed(path)?;
                Ok(Some(RemoteResult::Changed(path.clone())))
            }
            (Operation::Changed { path }, Stream::Dir(dir)) => {
                if path != dir && !path.is_direct_child_of(dir) {
                    return Err(ProtocolError::Path);
                }
                self.mark_path_changed(path);
                Ok(Some(RemoteResult::Changed(path.clone())))
            }
            (Operation::GitChanged, Stream::Dir(dir)) if *dir == self.root => {
                self.stale_git();
                self.mark_diff(DiffDue::Check);
                self.projection.revision = self.projection.revision.wrapping_add(1);
                Ok(Some(RemoteResult::GitChanged))
            }
            _ => Err(ProtocolError::UnexpectedResponse),
        }
    }

    /// Whether the companion acknowledged a subscription to `path`'s changes.
    pub fn is_watched(&self, path: &RemotePath) -> bool {
        matches!(self.dir_watches.get(path), Some(WatchState::Active(_)))
    }

    /// Whether `request_id` is a live notification stream.
    pub fn is_stream(&self, request_id: u64) -> bool {
        self.streams.contains_key(&request_id)
    }

    /// Request ids of streams dropped since the last call.
    pub fn take_released_streams(&mut self) -> Vec<u64> {
        std::mem::take(&mut self.released_streams)
    }

    /// The safety net's cadences: how often uncovered directories and Git
    /// are reloaded, and how often covered directories are (3 and 15 seconds
    /// unless set).
    pub fn set_safety_net(&mut self, uncovered: std::time::Duration, covered: std::time::Duration) {
        self.net_intervals = (uncovered, covered);
    }

    /// How long a refused subscription waits before it is asked for again
    /// (30 seconds unless set).
    pub fn set_watch_retry(&mut self, wait: std::time::Duration) {
        self.watch_retry = wait;
    }

    /// Whether the companion decodes `WatchDir`, from its `Capabilities`. Off,
    /// only the root-only `Watch` is sent and the safety net does the rest.
    pub fn set_watch_dirs(&mut self, supported: bool) {
        self.watch_dirs_ok = supported;
    }

    /// Apply an unsolicited session snapshot that was not matched to a pending
    /// workspace request. It does not consume or complete pending work by
    /// request id; accepting a newer revision may still trigger the normal
    /// root-follow transition, which intentionally abandons old-root pending
    /// work.
    pub fn accept_session_event(&mut self, event: WireEnvelope) -> Result<(), ProtocolError> {
        if self.connection != ConnectionState::Connected || !event.identity.matches(&self.identity)
        {
            return Err(ProtocolError::Identity);
        }
        event.validate()?;
        let Operation::SessionSnapshot { snapshot } = event.operation else {
            return Err(ProtocolError::UnexpectedResponse);
        };
        self.apply(
            &RemoteResult::Session(snapshot),
            &Operation::SessionState,
            Purpose::User,
        )
    }

    /// Apply an unsolicited Grok hook event pushed under the current attach
    /// id. It never consumes pending workspace work, even by numeric request
    /// id equality; correlated GrokState replies flow through `accept`.
    pub fn accept_grok_event(&mut self, event: WireEnvelope) -> Result<(), ProtocolError> {
        if self.connection != ConnectionState::Connected || !event.identity.matches(&self.identity)
        {
            return Err(ProtocolError::Identity);
        }
        event.validate()?;
        let Operation::GrokEvent { event } = event.operation else {
            return Err(ProtocolError::UnexpectedResponse);
        };
        self.apply_grok_event(event)
    }

    /// Apply an unsolicited Grok push delivered under the current attach id:
    /// either a revisioned snapshot or one companion-filtered hook event.
    /// Neither consumes pending workspace work, even by numeric request id
    /// equality; a correlated `GrokState` reply flows through `accept` instead.
    pub fn accept_grok_push(&mut self, push: WireEnvelope) -> Result<(), ProtocolError> {
        if self.connection != ConnectionState::Connected || !push.identity.matches(&self.identity) {
            return Err(ProtocolError::Identity);
        }
        push.validate()?;
        match push.operation {
            Operation::GrokSnapshot { snapshot } => self
                .apply(
                    &RemoteResult::Grok(snapshot),
                    &Operation::GrokState,
                    Purpose::User,
                )
                .map(|_| ()),
            Operation::GrokEvent { event } => self.apply_grok_event(event),
            _ => Err(ProtocolError::UnexpectedResponse),
        }
    }

    /// Apply relayed Claude Code state: the deferred `ClaudeSnapshot` reply to
    /// `ClaudeState`, or a `ClaudeEvent`/`ClaudeListing` push under the attach
    /// id. None consumes pending workspace work. The state is not
    /// filesystem-generation scoped, so only the tab, authority and epoch must
    /// match; snapshots (and events) and listings each have their own revision
    /// sequence, an equal revision is a duplicate that changes nothing and an
    /// older one is rejected.
    pub fn accept_claude(&mut self, frame: WireEnvelope) -> Result<(), ProtocolError> {
        if self.connection != ConnectionState::Connected
            || frame.identity.authority != self.identity.authority
            || !frame.identity.tab.authenticates(&self.identity.tab)
            || frame.identity.epoch != self.identity.epoch
        {
            return Err(ProtocolError::Identity);
        }
        frame.validate()?;
        let (last, revision) = match &frame.operation {
            Operation::ClaudeSnapshot { snapshot } | Operation::ClaudeEvent { snapshot } => {
                (&mut self.claude_revision, snapshot.revision)
            }
            Operation::ClaudeListing { listing } => {
                (&mut self.claude_listing_revision, listing.revision)
            }
            _ => return Err(ProtocolError::UnexpectedResponse),
        };
        if revision < *last {
            return Err(ProtocolError::Identity);
        }
        if revision == *last {
            return Ok(());
        }
        *last = revision;
        match frame.operation {
            Operation::ClaudeSnapshot { snapshot } | Operation::ClaudeEvent { snapshot } => {
                self.projection.claude = Some(snapshot);
            }
            Operation::ClaudeListing { listing } => self.claude_listing = Some(listing),
            _ => {}
        }
        self.projection.revision = self.projection.revision.wrapping_add(1);
        Ok(())
    }

    fn antigravity_directory(&self) -> Option<&RemotePath> {
        let sessions = &self.projection.antigravity.as_ref()?.sessions;
        sessions
            .iter()
            .max_by_key(|session| (!session.nested, session.recency))
            .and_then(|session| session.cwd.as_ref())
    }

    fn codex_directory(&self) -> Option<&RemotePath> {
        self.projection
            .codex
            .as_ref()?
            .session
            .as_ref()
            .map(|session| &session.cwd)
    }

    /// Apply an initial reply or pushed Codex state under the current attachment.
    /// The state belongs to the terminal, independent of the explorer generation.
    pub fn accept_codex(&mut self, frame: WireEnvelope) -> Result<(), ProtocolError> {
        if self.connection != ConnectionState::Connected
            || frame.identity.authority != self.identity.authority
            || !frame.identity.tab.authenticates(&self.identity.tab)
            || frame.identity.epoch != self.identity.epoch
        {
            return Err(ProtocolError::Identity);
        }
        frame.validate()?;
        let snapshot = match frame.operation {
            Operation::CodexSnapshot { snapshot } | Operation::CodexEvent { snapshot } => snapshot,
            _ => return Err(ProtocolError::UnexpectedResponse),
        };
        if let Some(previous) = self.projection.codex.as_ref() {
            if snapshot.revision < previous.revision {
                return Err(ProtocolError::Identity);
            }
            if snapshot.revision == previous.revision {
                return Ok(());
            }
        }
        let previous = self.codex_directory().cloned();
        self.projection.codex = Some(snapshot);
        self.projection.revision = self.projection.revision.wrapping_add(1);
        let cleared_hold = self.resnapshot_session_hold && self.session_source == RootSource::Codex;
        if cleared_hold {
            self.resnapshot_session_hold = false;
        }
        if self.codex_directory() != previous.as_ref() || cleared_hold {
            self.codex_rejected = None;
            if self.close_state == CloseState::Open {
                self.follow()?;
            }
        }
        Ok(())
    }

    /// Accept a relayed Antigravity snapshot or event (SSH-14).
    pub fn accept_antigravity(&mut self, frame: WireEnvelope) -> Result<(), ProtocolError> {
        if self.connection != ConnectionState::Connected
            || frame.identity.authority != self.identity.authority
            || !frame.identity.tab.authenticates(&self.identity.tab)
            || frame.identity.epoch != self.identity.epoch
        {
            return Err(ProtocolError::Identity);
        }
        frame.validate()?;
        let revision = match &frame.operation {
            Operation::AntigravitySnapshot { snapshot }
            | Operation::AntigravityEvent { snapshot } => snapshot.revision,
            _ => return Err(ProtocolError::UnexpectedResponse),
        };
        if revision < self.antigravity_revision {
            return Err(ProtocolError::Identity);
        }
        if revision == self.antigravity_revision {
            return Ok(());
        }
        let previous = self.antigravity_directory().cloned();
        self.antigravity_revision = revision;
        match frame.operation {
            Operation::AntigravitySnapshot { snapshot }
            | Operation::AntigravityEvent { snapshot } => {
                self.projection.antigravity = Some(snapshot);
            }
            _ => {}
        }
        self.projection.revision = self.projection.revision.wrapping_add(1);
        let cleared_hold =
            self.resnapshot_session_hold && self.session_source == RootSource::Antigravity;
        if cleared_hold {
            self.resnapshot_session_hold = false;
        }
        if self.antigravity_directory() != previous.as_ref() || cleared_hold {
            self.antigravity_rejected = None;
            if self.close_state == CloseState::Open {
                self.follow()?;
            }
        }
        Ok(())
    }

    /// Whether the staged Antigravity package is available for this tab.
    pub fn antigravity_hooks_available(&self) -> Option<bool> {
        self.projection
            .antigravity
            .as_ref()
            .map(|snapshot| snapshot.hooks_available)
    }

    /// The latest fresh agent-view listing, handed out once.
    pub fn take_claude_listing(&mut self) -> Option<ClaudeListingResult> {
        self.claude_listing.take()
    }

    /// Whether the staged Claude Code package is bound for this tab; unknown
    /// until the current attachment's first snapshot.
    pub fn claude_hooks_available(&self) -> Option<bool> {
        self.projection
            .claude
            .as_ref()
            .map(|snapshot| snapshot.hooks_available)
    }

    /// The directory the tab's Claude Code state selects (agent view, then the
    /// owned session), or `None`. It enters the root precedence only through
    /// server validation; a directory the server rejected is not retried.
    pub fn set_claude_root(&mut self, directory: Option<RemotePath>) -> Result<(), ProtocolError> {
        // A directory that ends or changes cancels a pending retry, so an
        // ended session's directory never comes back.
        let retrying = self
            .claude_retry
            .as_ref()
            .is_some_and(|(retry, _)| directory.as_ref() == Some(retry));
        if !retrying {
            self.claude_retry = None;
        }
        if directory.is_none() {
            self.claude_rejected = None;
        }
        let cleared_hold = self.resnapshot_session_hold
            && self.session_source == RootSource::Claude
            && (directory.is_some() || self.projection.claude.is_some());
        if cleared_hold {
            self.resnapshot_session_hold = false;
        }
        if (directory == self.claude_root && !cleared_hold)
            || retrying
            || (directory.is_some() && directory == self.claude_rejected)
        {
            return Ok(());
        }
        self.claude_rejected = None;
        self.claude_retry = None;
        self.claude_root = directory;
        if self.connection == ConnectionState::Connected && self.close_state == CloseState::Open {
            self.follow()?;
        }
        Ok(())
    }

    /// Previous-epoch Claude Code state is never reused; a fresh snapshot
    /// re-establishes it.
    fn clear_claude(&mut self) {
        self.projection.claude = None;
        self.claude_revision = 0;
        self.projection.antigravity = None;
        self.antigravity_revision = 0;
        self.antigravity_rejected = None;
        self.projection.codex = None;
        self.codex_rejected = None;
        self.claude_listing_revision = 0;
        self.claude_listing = None;
        self.claude_root = None;
        self.claude_rejected = None;
        self.claude_retry = None;
    }

    /// Discard all pending requests; no input, focus or upload is replayed.
    pub fn disconnect(&mut self) {
        self.lose_actions(ErrorCode::SessionLost);
        self.discards.abandon(true);
        self.connection = ConnectionState::Disconnected;
        self.resnapshot_session_hold = self.session_root != self.launch
            && (self.peek_root.is_some() || self.session_source == RootSource::Shell);
        self.integration = IntegrationState::Unknown;
        let selecting = self.selecting_root();
        if let Some(lost) = self.next_root.take().or(selecting) {
            self.lost_root = Some(lost);
        }
        self.resync = false;
        self.root_refusals = 0;
        self.root_unanswered = false;
        self.snapshot_due = None;
        self.shell_due = false;
        self.pending.clear();
        self.outbox.clear();
        self.follow_request = None;
        self.worktree_list_in_flight = None;
        self.worktree_counts_in_flight = None;
        self.worktree_counts_due = false;
        self.projection.root_state = Freshness::Stale;
        for directory in self.projection.directories.values_mut() {
            directory.freshness = Freshness::Stale;
        }
        for git in &mut self.projection.git {
            git.freshness = Freshness::Stale;
        }
        if let Some(view) = &mut self.projection.git_view {
            view.freshness = Freshness::Stale;
        }
        if let Some(preview) = &mut self.projection.preview {
            preview.freshness = Freshness::Stale;
            self.projection.preview_revision = self.projection.preview_revision.wrapping_add(1);
        }
        self.projection.requested_root = None;
        self.projection.sessions = None;
        self.projection.session_state = Freshness::Stale;
        self.projection.focus = None;
        self.session_revision = 0;
        self.shell = None;
        self.shell_report = None;
        self.tui_released = None;
        self.watch = None;
        self.clear_watches();
        self.watch_dirs_ok = false;
        self.integration_epoch = 0;
        self.clear_grok();
        self.clear_claude();
    }

    /// Previous-epoch Grok state is never reused; a fresh snapshot re-establishes it.
    fn clear_grok(&mut self) {
        self.projection.grok = None;
        self.grok_revision = 0;
        self.grok_hooks_ready = None;
        self.grok_newest = None;
        self.grok_root = None;
    }

    /// Caller must authenticate and revalidate the authority before invoking.
    /// Previously returned results remain stale until the caller resnapshots.
    /// Mark the initial Open attached without bumping the epoch or enqueueing
    /// RootValidate. The caller must already have received Attached.
    pub fn mark_attached(&mut self) -> Result<(), ProtocolError> {
        if self.close_state != CloseState::Open {
            return Err(ProtocolError::Identity);
        }
        self.connection = ConnectionState::Connected;
        self.projection.root_state = Freshness::Stale;
        Ok(())
    }

    /// The workspace is that of a session which another Made opened under
    /// `tab`, and attaches to it with `epoch`.
    pub fn adopt_session(&mut self, tab: made_remote::protocol::TabCapability, epoch: u64) {
        self.identity.tab = tab;
        self.identity.epoch = epoch;
    }

    /// The session of the workspace is gone, and its next attachment opens
    /// another one under `tab`.
    pub fn renew_session(&mut self, tab: made_remote::protocol::TabCapability) {
        self.identity.tab = tab;
    }

    pub fn reattach(&mut self, epoch: u64) -> Result<(), ProtocolError> {
        if self.close_state != CloseState::Open
            || self.connection != ConnectionState::Disconnected
            || epoch <= self.identity.epoch
        {
            return Err(ProtocolError::Identity);
        }
        self.identity.epoch = epoch;
        self.connection = ConnectionState::Connected;
        self.integration = IntegrationState::Unknown;
        // The helper behind the new connection is asked again what it can do.
        self.features = None;
        // Previous-epoch Grok and Claude Code state is never reused; the
        // post-attach refresh re-establishes it from a fresh snapshot.
        self.clear_grok();
        self.clear_claude();
        self.begin_resnapshot()
    }

    /// A pre-attach failure cannot supply a tree. Clear any partial projection
    /// and publish a bounded unavailable state so the Explorer never spins.
    /// Post-attach transport loss uses `disconnect` and keeps prior rows.
    pub fn project_unavailable(&mut self, code: made_remote::protocol::ErrorCode) {
        self.lose_actions(ErrorCode::SessionLost);
        self.discards.abandon(true);
        self.connection = ConnectionState::Disconnected;
        self.resnapshot_session_hold = self.session_root != self.launch
            && (self.peek_root.is_some() || self.session_source == RootSource::Shell);
        self.integration = IntegrationState::Unknown;
        self.projection.root_state = Freshness::Unavailable(code);
        self.projection.requested_root = None;
        self.projection.directories.clear();
        self.projection.expanded.clear();
        self.projection.selected = None;
        self.projection.git_selected = None;
        self.projection.git_root_known = false;
        self.projection.git.clear();
        self.projection.git_view = None;
        self.projection.preview = None;
        self.projection.preview_revision = self.projection.preview_revision.wrapping_add(1);
        self.projection.sessions = None;
        self.projection.session_state = Freshness::Stale;
        self.projection.focus = None;
        self.session_revision = 0;
        self.projection.revision = self.projection.revision.wrapping_add(1);
    }

    pub fn projection(&self) -> &WorkspaceProjection {
        &self.projection
    }
    /// Whether the open image is stale because nothing would tell of a change
    /// to it. It is read again by Refresh or a change, not on its own.
    pub fn preview_unverified(&self) -> bool {
        self.preview_unverified && self.projection.preview.is_some()
    }
    /// Watch the file whose change diff is shown: changes to it are kept for
    /// [`Self::take_diff_due`]. `None` when no diff is.
    pub fn follow_diff(&mut self, path: Option<&RemotePath>) {
        if self.diff_path.as_ref() != path {
            self.diff_path = path.cloned();
            self.diff_due = None;
        }
    }
    /// Why the shown diff should be read again, once.
    pub fn take_diff_due(&mut self) -> Option<DiffDue> {
        self.diff_due.take()
    }
    /// How often the root became another folder. Reading the same one again,
    /// as a new connection does, is no change.
    pub fn root_moves(&self) -> u64 {
        self.root_moves
    }
    /// How many Git refreshes were answered.
    pub fn git_reads(&self) -> u64 {
        self.git_reads
    }
    /// Unknown until a snapshot or hook event establishes the companion tier.
    pub fn grok_hooks_ready(&self) -> Option<bool> {
        self.grok_hooks_ready
    }
    pub fn set_mode(&mut self, mode: ExplorerMode) {
        self.projection.mode = mode;
    }
    /// One envelope at a time; callers must never replay a drained envelope.
    /// What is said about the kept root waits for a root change that was sent:
    /// the server would refuse it as of the root that is being left. So it
    /// does for the one after a change that was not answered.
    pub fn next_command(&mut self) -> Option<WireEnvelope> {
        if self.holds_declared() {
            let at = self
                .outbox
                .iter()
                .position(|request| !declares_root(&request.operation))?;
            return self.outbox.remove(at);
        }
        let request = self.outbox.pop_front()?;
        // The time it was held is not the server's.
        if let Some(pending) = self
            .pending
            .get_mut(&request.request_id)
            .filter(|_| declares_root(&request.operation))
        {
            pending.started = Instant::now();
        }
        Some(request)
    }

    /// Whether what is said about the kept root waits for a root change.
    fn holds_declared(&self) -> bool {
        self.selecting_sent().is_some() || self.root_unanswered && self.follow_request.is_some()
    }

    /// Put back a drained envelope the transport could not take yet (its
    /// in-flight window was full), ahead of everything queued after it.
    pub fn requeue(&mut self, request: WireEnvelope) {
        if self.pending.contains_key(&request.request_id) {
            self.outbox.push_front(request);
        }
    }

    fn enqueue(
        &mut self,
        operation: Operation,
        grant: Option<&RemotePath>,
        purpose: Purpose,
    ) -> Result<u64, ProtocolError> {
        if self.outbox.len() >= MAX_QUEUED_CHUNKS {
            return Err(ProtocolError::Limit);
        }
        let request = self.request(operation, grant)?;
        let id = request.request_id;
        if let Some(pending) = self.pending.get_mut(&id) {
            pending.purpose = purpose;
        }
        self.outbox.push_back(request);
        Ok(id)
    }

    /// Explicit cancellation releases local state immediately. Sending Cancel
    /// is not confirmation that a remote subscription has terminated.
    pub fn cancel_request(&mut self, request_id: u64) -> Result<bool, ProtocolError> {
        let Some(pending) = self.pending.remove(&request_id) else {
            return Ok(false);
        };
        self.outbox.retain(|r| r.request_id != request_id);
        if self.follow_request == Some(request_id) {
            self.follow_request = None;
        }
        if self.worktree_list_in_flight == Some(request_id) {
            self.worktree_list_in_flight = None;
        }
        if self.worktree_counts_in_flight == Some(request_id) {
            self.worktree_counts_in_flight = None;
        }
        match &pending.request.operation {
            Operation::List { path } => {
                if let Some(directory) = self.projection.directories.get_mut(path) {
                    directory.freshness = Freshness::Stale;
                }
            }
            Operation::Preview { .. } | Operation::Refresh { .. } => {
                if let Some(preview) = &mut self.projection.preview {
                    preview.freshness = Freshness::Stale;
                    self.projection.preview_revision =
                        self.projection.preview_revision.wrapping_add(1);
                }
            }
            Operation::GitRead { command } => {
                if let Some(git) = self
                    .projection
                    .git
                    .iter_mut()
                    .find(|g| &g.command == command)
                {
                    git.freshness = Freshness::Stale;
                }
            }
            Operation::Focus { .. } => {
                self.projection.focus = None;
            }
            Operation::WatchDir { path } => {
                self.dir_watches.remove(path);
            }
            _ => {}
        }
        if self.connection == ConnectionState::Connected {
            if self.outbox.len() >= MAX_QUEUED_CHUNKS {
                return Err(ProtocolError::Limit);
            }
            let id = self.next_request;
            self.next_request = id.checked_add(1).ok_or(ProtocolError::Limit)?;
            self.outbox.push_back(WireEnvelope::new(
                pending.request.identity,
                id,
                Operation::Cancel { request_id },
            ));
        }
        Ok(true)
    }

    fn cancel_where(&mut self, predicate: impl Fn(&Pending) -> bool) -> Result<(), ProtocolError> {
        let ids: Vec<_> = self
            .pending
            .iter()
            .filter(|(_, p)| predicate(p))
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            self.cancel_request(id)?;
        }
        Ok(())
    }

    /// Drop every old-root request without emitting one Cancel per request.
    /// A transition owns the next generation; the client is reset separately
    /// before the RootSelect is sent, so old-root Cance frames would only fill
    /// its bounded in-flight queue and starve the transition itself.
    fn abandon_all_pending(&mut self) {
        // Work for the old root is over: a save in flight is dropped (the
        // server drops its half too) and reported, never completed later.
        let saves: Vec<u64> = self.saves.keys().copied().collect();
        for save_id in saves {
            self.lost.push(ActionFailure {
                kind: ActionKind::Save,
                code: ErrorCode::Stale,
                path: None,
                save_id: Some(save_id),
            });
        }
        self.saves.clear();
        self.link = None;
        self.link_on_wire = None;
        self.branch_poll = None;
        self.sync_poll = None;
        self.discards.abandon(false);
        // A sync start whose acknowledgement was just dropped may be running
        // on the server: its outcome is unknown, not failed.
        if let Some(view) = &mut self.projection.sync_write {
            if view.phase == SyncPhase::Starting {
                self.discards.ask_what_writes();
                view.phase = SyncPhase::Unknown;
            }
        }
        // A start whose acknowledgement was just dropped is not left
        // starting; a write the server runs stays followed.
        if let Some(view) = &mut self.projection.branch_write {
            if view.phase == BranchWritePhase::Starting {
                self.discards.ask_what_writes();
                view.phase = BranchWritePhase::Finished(BranchOutcome::Unavailable {
                    reason: "The folder changed before the server acknowledged the branch operation; the branches are read again to show what happened.".to_owned(),
                });
            }
        }
        // Which root the server keeps for a document is about the change, not
        // of the old root: another change before it was sent or answered keeps
        // it, in order.
        self.pending
            .retain(|_, pending| declares_root(&pending.request.operation));
        self.outbox
            .retain(|request| declares_root(&request.operation));
        self.follow_request = None;
        self.worktree_list_in_flight = None;
        self.worktree_counts_in_flight = None;
        // The list is read again, and marks them due again.
        self.worktree_counts_due = false;
    }

    /// Ten-second RPC deadlines are driven by the UI's nonblocking timer, as
    /// is the retry of a transiently failed Claude Code directory.
    pub fn expire(&mut self, now: Instant) -> Result<Vec<u64>, ProtocolError> {
        if self
            .claude_retry
            .as_ref()
            .is_some_and(|(_, due)| now >= *due)
        {
            self.claude_root = self.claude_retry.take().map(|(directory, _)| directory);
            if self.connection == ConnectionState::Connected && self.close_state == CloseState::Open
            {
                self.follow()?;
            }
        }
        if self.connection == ConnectionState::Connected && self.close_state == CloseState::Open {
            if self.shell_due {
                self.check_reported_shell();
            }
            if let Some(purpose) = self
                .snapshot_due
                .filter(|_| self.pending.len() + SNAPSHOT_REQUESTS <= IN_FLIGHT_BUDGET)
            {
                self.snapshot_due = None;
                self.snapshot_when_room(purpose)?;
            }
        }
        // Each activated link has its own bound, also while it waits for the
        // answer to one before it.
        let overdue = |started: Instant| now.saturating_duration_since(started) >= RPC_BOUND;
        if self.link.as_ref().is_some_and(|job| overdue(job.started)) {
            if let Some(job) = self.link.take() {
                self.lost
                    .push(link_failure(job.request.document, ErrorCode::Timeout));
            }
        }
        if let Some(id) = self.link_on_wire {
            if self
                .pending
                .get(&id)
                .is_none_or(|pending| overdue(pending.started))
            {
                self.cancel_request(id)?;
                self.settle_link(id);
            }
        }
        let holds = self.holds_declared();
        let ids: Vec<_> = self
            .pending
            .iter()
            .filter(|(id, p)| {
                let held = holds && declares_root(&p.request.operation);
                if held && self.outbox.iter().any(|unsent| unsent.request_id == **id) {
                    return false;
                }
                // A root change another one waits for is not waited for long.
                let bound = if self.next_root.is_some() && self.follow_request == Some(**id) {
                    Some(RPC_BOUND)
                } else {
                    rpc_bound(&p.request.operation)
                };
                !matches!(p.request.operation, Operation::LinkResolve { .. })
                    && bound.is_some_and(|bound| now.saturating_duration_since(p.started) >= bound)
            })
            .map(|(id, _)| *id)
            .collect();
        for id in &ids {
            if let Some(pending) = self.pending.get(id) {
                let operation = pending.request.operation.clone();
                let purpose = pending.purpose;
                if self.selecting_sent() == Some(*id) {
                    self.root_unanswered = true;
                }
                self.cancel_request(*id)?;
                if is_discard(&operation) {
                    self.discards.no_reply(*id, ErrorCode::Timeout, now);
                    continue;
                }
                // An action of the editing surface names what timed out.
                let result = match action_failure(&operation, ErrorCode::Timeout) {
                    Some(failure) => {
                        self.lost.push(failure.clone());
                        RemoteResult::Failed(failure)
                    }
                    None => RemoteResult::Error(ErrorCode::Timeout),
                };
                self.apply(&result, &operation, purpose)?;
            }
        }
        Ok(ids)
    }

    pub fn load_directory(&mut self, path: RemotePath) -> Result<u64, ProtocolError> {
        self.check_tree_path(&path)?;
        if !self.projection.directories.contains_key(&path)
            && self.projection.directories.len() >= MAX_TREE_ROWS
        {
            return Err(ProtocolError::Limit);
        }
        self.cancel_where(
            |p| matches!(&p.request.operation, Operation::List { path: old } if old == &path),
        )?;
        let id = self.enqueue(Operation::List { path: path.clone() }, None, Purpose::User)?;
        // This read starts after every change seen so far.
        self.dir_dirty.remove(&path);
        self.read_requested.insert(path.clone(), Instant::now());
        let projection = self
            .projection
            .directories
            .entry(path.clone())
            .or_insert_with(|| DirectoryProjection {
                path,
                entries: Vec::new(),
                truncated: false,
                freshness: Freshness::Stale,
            });
        projection.freshness = Freshness::Loading;
        Ok(id)
    }
    pub fn expand(&mut self, path: RemotePath) -> Result<u64, ProtocolError> {
        // The subscription goes ahead of the listing, so the listing is read
        // with the watch already requested and needs no second read.
        self.watch_now(&path);
        let id = self.load_directory(path.clone())?;
        self.expand_counter += 1;
        self.expand_seq.insert(path.clone(), self.expand_counter);
        self.projection.expanded.insert(path);
        self.projection.revision = self.projection.revision.wrapping_add(1);
        Ok(id)
    }
    pub fn collapse(&mut self, path: &RemotePath) {
        self.projection.expanded.remove(path);
        self.projection.revision = self.projection.revision.wrapping_add(1);
    }
    pub fn select(&mut self, path: RemotePath) -> Result<(), ProtocolError> {
        self.check_tree_path(&path)?;
        self.projection.selected = Some(path);
        self.projection.revision = self.projection.revision.wrapping_add(1);
        Ok(())
    }
    /// Select `folder` in the file tree and expand what is above it. Folders
    /// that are not listed yet are listed as requests become free.
    pub fn reveal(&mut self, folder: &RemotePath) -> Result<(), ProtocolError> {
        self.check_tree_path(folder)?;
        self.projection.mode = ExplorerMode::Files;
        let mut above = parent_path(folder);
        while let Some(directory) = above.filter(|path| path.is_within(&self.root)) {
            above = parent_path(&directory);
            if directory == self.root {
                break;
            }
            if !self.projection.directories.contains_key(&directory)
                && self.projection.directories.len() < MAX_TREE_ROWS
            {
                self.projection.directories.insert(
                    directory.clone(),
                    DirectoryProjection {
                        path: directory.clone(),
                        entries: Vec::new(),
                        truncated: false,
                        freshness: Freshness::Stale,
                    },
                );
            }
            self.projection.expanded.insert(directory);
        }
        self.select(folder.clone())
    }
    /// Whether the file view can open `path`: it is inside the current root.
    pub fn opens(&self, path: &RemotePath) -> bool {
        self.check_tree_path(path).is_ok()
    }
    /// Select a source-control row without changing the file-tree selection.
    pub fn select_git(&mut self, path: RemotePath) -> Result<(), ProtocolError> {
        self.check_tree_path(&path)?;
        self.projection.git_selected = Some(path);
        Ok(())
    }
    pub fn open_preview(&mut self, path: RemotePath) -> Result<u64, ProtocolError> {
        let grant = self.read_grant_for(&path);
        if grant.is_none() {
            self.check_tree_path(&path)?;
        }
        self.open_file = None;
        self.drop_document_requests();
        self.cancel_where(|p| {
            matches!(
                p.request.operation,
                Operation::Preview { .. } | Operation::Refresh { .. }
            )
        })?;
        let id = self.enqueue(
            Operation::Preview {
                path: path.clone(),
                grant,
            },
            None,
            Purpose::User,
        )?;
        self.preview_dirty = false;
        self.preview_unverified = false;
        self.preview_requested = Some(Instant::now());
        self.projection.preview = Some(PreviewProjection {
            path,
            kind: None,
            data: Vec::new(),
            freshness: Freshness::Loading,
        });
        self.projection.preview_revision = self.projection.preview_revision.wrapping_add(1);
        Ok(id)
    }
    /// Open a file in the file view: the read-only preview every helper
    /// serves, and, when the helper can, the editable document or the media
    /// bytes on top of it. An older helper is asked for neither.
    pub fn open_file(&mut self, path: RemotePath) -> Result<u64, ProtocolError> {
        let id = self.open_preview(path.clone())?;
        self.open_file = Some(path.clone());
        self.read_file_content(&path);
        Ok(id)
    }

    /// The path the file view shows, if any.
    pub fn open_file_path(&self) -> Option<&RemotePath> {
        self.open_file.as_ref()
    }

    /// The open file, or a folder above it, was renamed or moved on the
    /// server: the file view follows it to its new path.
    pub fn retarget_file(&mut self, from: &RemotePath, to: &RemotePath) {
        let moved = |path: &RemotePath| -> Option<RemotePath> {
            if path == from {
                Some(to.clone())
            } else if path.is_within(from) {
                let mut bytes = to.as_bytes().to_vec();
                bytes.extend_from_slice(&path.as_bytes()[from.as_bytes().len()..]);
                RemotePath::new(bytes).ok()
            } else {
                None
            }
        };
        if let Some(path) = self.open_file.as_ref().and_then(moved) {
            self.open_file = Some(path);
        }
        if let Some(preview) = &mut self.projection.preview {
            if let Some(path) = moved(&preview.path) {
                preview.path = path;
                self.projection.preview_revision = self.projection.preview_revision.wrapping_add(1);
            }
        }
    }

    /// Read the document and media content of `path`. An SVG is both: its
    /// bytes are rendered and its text is the document behind the Source mode.
    fn read_file_content(&mut self, path: &RemotePath) {
        use made_explorer::media::MediaKind;
        let kind = remote_media_kind(path);
        if kind.is_some() {
            let _ = self.read_media(path.clone());
        }
        if kind.is_none() || kind == Some(MediaKind::Svg) {
            let _ = self.open_document(path.clone());
        }
    }

    pub fn refresh_preview(&mut self) -> Result<Option<u64>, ProtocolError> {
        let Some(path) = self.projection.preview.as_ref().map(|p| p.path.clone()) else {
            return Ok(None);
        };
        if self.open_file.as_ref() == Some(&path) {
            self.read_file_content(&path);
        }
        let grant = self.read_grant_for(&path);
        self.cancel_where(|p| {
            matches!(
                p.request.operation,
                Operation::Preview { .. } | Operation::Refresh { .. }
            )
        })?;
        let id = self.enqueue(Operation::Refresh { path, grant }, None, Purpose::User)?;
        self.preview_dirty = false;
        self.preview_unverified = false;
        self.preview_requested = Some(Instant::now());
        if let Some(preview) = &mut self.projection.preview {
            preview.freshness = Freshness::Loading;
            self.projection.preview_revision = self.projection.preview_revision.wrapping_add(1);
        }
        Ok(Some(id))
    }
    pub fn close_preview(&mut self) -> Result<(), ProtocolError> {
        self.open_file = None;
        self.drop_document_requests();
        self.cancel_where(|p| {
            matches!(
                p.request.operation,
                Operation::Preview { .. }
                    | Operation::Refresh { .. }
                    | Operation::DocumentOpen { .. }
                    | Operation::MediaRead { .. }
            )
        })?;
        if self.projection.preview.take().is_some() {
            self.projection.preview_revision = self.projection.preview_revision.wrapping_add(1);
        }
        Ok(())
    }
    fn check_tree_path(&self, path: &RemotePath) -> Result<(), ProtocolError> {
        if !path.is_within(&self.root) {
            return Err(ProtocolError::Path);
        }
        let depth = remote_depth(path, &self.root);
        if depth > MAX_TREE_DEPTH {
            return Err(ProtocolError::Limit);
        }
        Ok(())
    }

    /// Refresh Git on mode entry, unless the same refresh is already in flight.
    pub fn refresh_git_if_idle(&mut self) -> Result<(), ProtocolError> {
        let refreshing = self
            .projection
            .git
            .iter()
            .any(|git| git.freshness == Freshness::Loading)
            || self
                .projection
                .git_view
                .as_ref()
                .is_some_and(|git| git.freshness == Freshness::Loading);
        if refreshing {
            return Ok(());
        }
        self.refresh_git()
    }

    pub fn refresh_git(&mut self) -> Result<(), ProtocolError> {
        self.cancel_where(|p| matches!(p.request.operation, Operation::GitRead { .. }))?;
        const COMMANDS: [GitRead; 8] = [
            GitRead::ShowToplevel,
            GitRead::Branch,
            GitRead::GitDir,
            GitRead::CommonDir,
            GitRead::WorktreeList,
            GitRead::CommitId,
            GitRead::CommitSubject,
            GitRead::Status,
        ];
        if self.pending.len() + COMMANDS.len() > IN_FLIGHT_BUDGET
            || self.outbox.len() + COMMANDS.len() > MAX_QUEUED_CHUNKS
        {
            return Err(ProtocolError::Limit);
        }
        let previous_view = self.projection.git_view.take();
        self.projection.git.clear();
        // These reads start after every change seen so far.
        self.git_dirty = false;
        self.git_started = Some(Instant::now());
        self.git_timed = false;
        for command in COMMANDS {
            self.enqueue(Operation::GitRead { command }, None, Purpose::User)?;
            self.projection.git.push(GitProjection {
                command,
                data: Vec::new(),
                freshness: Freshness::Loading,
            });
        }
        // Keep the last complete view visible while a refresh is in flight,
        // matching the local Explorer's snapshot-while-loading behavior.
        if let Some(mut view) = previous_view {
            view.freshness = Freshness::Loading;
            self.projection.git_view = Some(view);
        }
        Ok(())
    }
    pub fn refresh_sessions(&mut self) -> Result<u64, ProtocolError> {
        self.cancel_where(|p| matches!(p.request.operation, Operation::SessionState))?;
        let id = self.enqueue(Operation::SessionState, None, Purpose::User)?;
        self.projection.session_state = Freshness::Loading;
        Ok(id)
    }

    /// Refresh the revisioned owned-Grok inventory. The companion answers on
    /// the same request id with a GrokSnapshot; events are separate.
    pub fn refresh_grok(&mut self) -> Result<u64, ProtocolError> {
        self.cancel_where(|p| matches!(p.request.operation, Operation::GrokState))?;
        self.enqueue(Operation::GrokState, None, Purpose::User)
    }
    pub fn focus_session(&mut self, session_id: &str) -> Result<u64, ProtocolError> {
        if self.integration != IntegrationState::Connected
            || !self.projection.sessions.as_ref().is_some_and(|s| {
                s.tabs_enabled
                    && s.sessions
                        .iter()
                        .any(|session| session.session_id == session_id)
            })
        {
            return Err(ProtocolError::Identity);
        }
        self.cancel_where(|p| matches!(p.request.operation, Operation::Focus { .. }))?;
        self.projection.focus = None;
        self.enqueue(
            Operation::Focus {
                session_id: session_id.to_owned(),
            },
            None,
            Purpose::User,
        )
    }

    /// Authenticated cwd reports use a dedicated event boundary, not unsolicited
    /// RPC replies. Lexical checks never consult host fs; server validates next.
    pub fn report_shell_cwd(
        &mut self,
        identity: &Identity,
        path: RemotePath,
    ) -> Result<u64, ProtocolError> {
        if self.connection != ConnectionState::Connected || !identity.matches(&self.identity) {
            return Err(ProtocolError::Identity);
        }
        self.shell_report = Some(path.clone());
        let cancelled = self.cancel_where(|p| matches!(p.purpose, Purpose::Shell));
        if let Some(id) = self.follow_request {
            // Asked about under the root that is being left, it would be
            // refused: it is checked when that change is over.
            return Ok(id);
        }
        let sent = cancelled.and_then(|()| {
            self.enqueue(
                Operation::RootValidate { path: path.clone() },
                Some(&path),
                Purpose::Shell,
            )
        });
        // The shell says it once: without room now, it is asked about later.
        self.shell_due = sent == Err(ProtocolError::Limit);
        sent
    }

    /// Ask about the folder the shell reported last, when a root change kept it
    /// from being answered: now, or when there is room or no root change.
    fn check_reported_shell(&mut self) {
        self.shell_due = false;
        if self.follow_request.is_some() {
            return;
        }
        let asked = self
            .pending
            .values()
            .any(|pending| matches!(pending.purpose, Purpose::Shell));
        if let Some(path) = self
            .shell_report
            .clone()
            .filter(|path| !asked && self.shell.as_ref() != Some(path))
        {
            let sent = self.enqueue(
                Operation::RootValidate { path: path.clone() },
                Some(&path),
                Purpose::Shell,
            );
            self.shell_due = sent == Err(ProtocolError::Limit);
        }
    }

    pub fn integration_changed(
        &mut self,
        identity: &Identity,
        state: IntegrationState,
    ) -> Result<(), ProtocolError> {
        if self.connection != ConnectionState::Connected || !identity.matches(&self.identity) {
            return Err(ProtocolError::Identity);
        }
        self.set_integration(state);
        if state != IntegrationState::Connected {
            self.cancel_where(|p| {
                matches!(
                    p.request.operation,
                    Operation::SessionState | Operation::Focus { .. }
                )
            })?;
            self.follow()?;
        }
        Ok(())
    }

    /// Optional plugin reconnect has its own monotonic connection epoch; a low
    /// snapshot revision after a new plugin hello must not reuse old view data.
    pub fn integration_reconnected(
        &mut self,
        identity: &Identity,
        epoch: u64,
    ) -> Result<(), ProtocolError> {
        if !identity.matches(&self.identity)
            || self.connection != ConnectionState::Connected
            || epoch <= self.integration_epoch
        {
            return Err(ProtocolError::Identity);
        }
        self.integration_epoch = epoch;
        self.session_revision = 0;
        self.projection.sessions = None;
        self.projection.focus = None;
        self.projection.integration_error = None;
        self.integration = IntegrationState::Connected;
        self.cancel_where(|p| {
            matches!(
                p.request.operation,
                Operation::SessionState | Operation::Focus { .. }
            )
        })?;
        self.follow()?;
        // Root transitions trigger a full state request after validation.
        if self.follow_request.is_none() {
            self.refresh_sessions()?;
        }
        Ok(())
    }

    /// Explicit remote picker grant. Only the exact chosen POSIX path is granted.
    pub fn select_root(&mut self, path: RemotePath) -> Result<u64, ProtocolError> {
        let id = self.transition(path, RootSource::Selection)?;
        // The user chose this folder; it is not the end of a TUI's follow.
        self.tui_released = None;
        Ok(id)
    }
    /// The folder that decides the root now. The stand-in counts only once the
    /// program was somewhere else, or when it is an OpenCode session's own.
    fn candidate(&mut self) -> Result<(RemotePath, RootSource), ProtocolError> {
        let (path, source) = self.reported_candidate()?;
        if self.stand_in.is_none() || path == self.launch {
            return Ok((path, source));
        }
        if self.stand_in.as_ref() == Some(&path)
            && follows_tui(source)
            && source != RootSource::Session
        {
            return Ok((self.launch.clone(), RootSource::Launch));
        }
        self.stand_in = None;
        Ok((path, source))
    }
    fn reported_candidate(&self) -> Result<(RemotePath, RootSource), ProtocolError> {
        if self.integration == IntegrationState::Connected {
            if let Some(snapshot) = &self.projection.sessions {
                if snapshot.tabs_enabled {
                    if let Some(active) = &snapshot.active_session_id {
                        let directory = snapshot
                            .sessions
                            .iter()
                            .find(|s| &s.session_id == active)
                            .and_then(|s| s.directory.as_ref())
                            .and_then(|p| p.to_str())
                            .ok_or(ProtocolError::Path)?;
                        return Ok((
                            RemotePath::new(directory.as_bytes().to_vec())?,
                            RootSource::Session,
                        ));
                    }
                    if let Some(directory) =
                        snapshot.view_directory.as_ref().and_then(|p| p.to_str())
                    {
                        return Ok((
                            RemotePath::new(directory.as_bytes().to_vec())?,
                            RootSource::View,
                        ));
                    }
                }
            }
        }
        // The tab's Claude Code directory outranks Grok and the shell cwd but
        // never a connected OpenCode session or view.
        if let Some(directory) = self.claude_root.as_ref() {
            return Ok((directory.clone(), RootSource::Claude));
        }
        if let Some(directory) = self.antigravity_directory() {
            if Some(directory) != self.antigravity_rejected.as_ref() {
                return Ok((directory.clone(), RootSource::Antigravity));
            }
        }
        if let Some(directory) = self.codex_directory() {
            if Some(directory) != self.codex_rejected.as_ref() {
                return Ok((directory.clone(), RootSource::Codex));
            }
        }
        // Owned Grok sessions outrank the validated shell cwd but never a
        // connected OpenCode session or view.
        if let Some(directory) = self.grok_root.as_ref() {
            return Ok((directory.clone(), RootSource::Grok));
        }
        if let Some(shell) = self.shell.as_ref() {
            return Ok((shell.clone(), RootSource::Shell));
        }
        if let Some(selection) = self.selection.as_ref() {
            return Ok((selection.clone(), RootSource::Selection));
        }
        // After a transport disconnect clears transient shell/agent root state,
        // keep the previously authoritative `session_root` until the owning
        // source (or another live source) reports in the new epoch, so
        // resnapshot `Unavailable` replies from unrelated integrations never
        // clobber `session_root`, active peeks, or removal notices.
        if self.resnapshot_session_hold {
            return Ok((self.session_root.clone(), self.session_source));
        }
        Ok((self.launch.clone(), RootSource::Launch))
    }
    pub fn follow(&mut self) -> Result<(), ProtocolError> {
        match self.candidate() {
            // Known to be gone: asking on every report would never end. A
            // folder these three report is asked about once per report.
            Ok((path, source))
                if self.projection.root_gone
                    && path == self.launch
                    && !matches!(
                        source,
                        RootSource::Claude | RootSource::Antigravity | RootSource::Codex
                    ) =>
            {
                self.projection.source = source;
                self.session_source = source;
            }
            Ok((path, source)) => {
                if self.peek_root.is_some() {
                    if path == self.session_root {
                        // Same session root report or disconnect fallback to the
                        // same shell cwd preserves the active peek.
                        self.session_source = source;
                        self.projection.source = source;
                        return Ok(());
                    }
                    // Distinct session root: clear peek and follow it.
                    self.peek_root = None;
                    if path == self.root
                        && self.projection.root_state == Freshness::Current
                        && self.follow_request.is_none()
                    {
                        self.session_root = path;
                        self.session_source = source;
                        self.projection.source = source;
                        self.session_git_view = self.projection.git_view.clone();
                        self.worktree_notice = None;
                        return Ok(());
                    }
                    self.transition(path, source)?;
                } else if path == self.session_root && self.selecting_peek() {
                    // The same session root again does not take back the
                    // worktree the user just chose to view.
                    self.session_source = source;
                    self.projection.source = source;
                } else if path != self.root
                    || self.projection.root_state != Freshness::Current
                    || self.follow_request.is_some()
                {
                    self.transition(path, source)?;
                } else {
                    self.session_root = path;
                    self.session_source = source;
                    self.projection.source = source;
                }
            }
            Err(_) => {
                self.peek_root = None;
                self.abandon_all_pending();
                self.clear_root_projection();
                self.projection.root_state = Freshness::Unavailable(ErrorCode::Unavailable);
                self.projection.source = RootSource::Session;
                self.check_reported_shell();
            }
        }
        Ok(())
    }
    /// Ask again for the folder that was gone.
    pub fn retry_gone_root(&mut self) -> Result<(), ProtocolError> {
        self.projection.root_gone = false;
        self.follow()
    }
    /// Whether the last root transition completed (or none ran). A root that
    /// is still being selected is not yet the root the tab stands on.
    pub fn root_settled(&self) -> bool {
        self.follow_request.is_none()
    }

    /// The folder a TUI that exited at `now` leaves the tab in: the root its
    /// follow stood on (also when the TUI's own end of follow just moved the
    /// tab off it), the one it was moving the tab to, or else the session root.
    pub fn tui_exit_directory(&self, now: Instant) -> RemotePath {
        if let Some((root, at)) = &self.tui_released {
            if now.saturating_duration_since(*at) <= TUI_RELEASE_GRACE {
                return root.clone();
            }
        }
        if self.peek_root.is_some() {
            return self.session_root.clone();
        }
        self.projection
            .requested_root
            .clone()
            .unwrap_or_else(|| self.session_root.clone())
    }

    /// End everything a TUI that exited established for this tab: its roots
    /// and the session state it owned. The shell that takes its place starts
    /// in `directory`, which therefore becomes the tab's shell root, so the
    /// explorer stays there; state carried by the session channel is released
    /// when the integration reports its disconnect.
    pub fn release_tui_follow(&mut self, directory: RemotePath) -> Result<(), ProtocolError> {
        self.grok_root = None;
        self.grok_newest = None;
        self.claude_root = None;
        self.claude_rejected = None;
        self.claude_retry = None;
        self.projection.grok = None;
        self.projection.claude = None;
        self.projection.antigravity = None;
        self.antigravity_rejected = None;
        if let Some(snapshot) = self.projection.codex.as_mut() {
            snapshot.session = None;
        }
        self.codex_rejected = None;
        self.stand_in = None;
        self.shell = Some(directory.clone());
        if self.projection.requested_root.as_ref() == Some(&directory) {
            // A transition is already taking the tab there.
            self.projection.source = RootSource::Shell;
            return Ok(());
        }
        self.follow()
    }

    /// The listed worktree that contains `path`. Worktrees nest
    /// (`.claude/worktrees/<name>`): of several, the innermost one.
    pub fn worktree_containing(&self, path: &RemotePath) -> Option<&RemoteWorktree> {
        self.worktrees
            .iter()
            .filter(|wt| path.is_within(&wt.remote_path))
            .max_by_key(|wt| wt.remote_path.as_bytes().len())
    }

    /// Switch the viewed remote root to a non-missing worktree top-level path
    /// reported by the current repository's `GitRead::WorktreeList`, or
    /// restore the tracked remote `session_root` (including subdirectories)
    /// when selecting the worktree containing `session_root`.
    ///
    /// Returns `Ok(None)` when the requested worktree is already viewed.
    /// Rejects any path not listed by the current repository's worktree list
    /// (and any missing worktree) with [`ProtocolError::Path`].
    pub fn peek_worktree(&mut self, path: RemotePath) -> Result<Option<u64>, ProtocolError> {
        let is_session = match self.worktree_containing(&self.session_root) {
            Some(worktree) => worktree.remote_path == path,
            None => self.session_root.is_within(&path),
        };
        if is_session {
            return if self.peek_root.is_some() {
                self.return_to_session()
            } else {
                Ok(None)
            };
        }
        let listed = self
            .worktrees
            .iter()
            .any(|wt| !wt.item.missing && wt.remote_path == path);
        if !listed {
            return Err(ProtocolError::Path);
        }
        if self.peek_root.as_ref() == Some(&path)
            && self.root == path
            && self.follow_request.is_none()
        {
            return Ok(None);
        }
        if self.peek_root.is_none() {
            if let Some(view) = self.projection.git_view.clone() {
                self.session_git_view = Some(view);
            }
        }
        self.worktree_notice = None;
        let source = self.session_source;
        self.transition_with_purpose(path, source, Purpose::Peek)
            .map(Some)
    }

    /// Clear any active viewed-worktree override and restore the exact tracked
    /// remote `session_root` (including any subdirectory).
    pub fn return_to_session(&mut self) -> Result<Option<u64>, ProtocolError> {
        if self.peek_root.is_none()
            && self.root == self.session_root
            && self.follow_request.is_none()
        {
            return Ok(None);
        }
        self.worktree_notice = None;
        self.peek_root = None;
        let session = self.session_root.clone();
        let source = self.session_source;
        self.transition_with_purpose(session, source, Purpose::ReturnToSession)
            .map(Some)
    }

    /// Trigger a bounded standalone `GitRead::WorktreeList` refresh (and
    /// subsequent `WorktreeCountsRead` when the helper supports it). Respects
    /// single-in-flight and the 30-second failure backoff. Returns `true` when
    /// a request was enqueued.
    pub fn refresh_worktrees(&mut self, now: Instant) -> bool {
        if self.connection != ConnectionState::Connected
            || self.close_state != CloseState::Open
            || self.projection.root_state != Freshness::Current
            || self.follow_request.is_some()
            || !self.projection.git_root_known
            || self.worktree_list_in_flight.is_some()
            || self.worktree_counts_in_flight.is_some()
        {
            return false;
        }
        if self
            .projection
            .git
            .iter()
            .any(|g| g.command == GitRead::WorktreeList && g.freshness == Freshness::Loading)
        {
            return false;
        }
        if self
            .worktrees_retry_after
            .is_some_and(|retry_at| now < retry_at)
        {
            return false;
        }
        match self.enqueue(
            Operation::GitRead {
                command: GitRead::WorktreeList,
            },
            None,
            Purpose::WorktreeRefresh,
        ) {
            Ok(id) => {
                self.worktree_list_in_flight = Some(id);
                true
            }
            Err(_) => false,
        }
    }

    /// Enqueue the `Operation::WorktreeCountsRead` a worktree list made due,
    /// when supported by the companion helper (`Capabilities::git_worktrees ==
    /// true`) and none is in flight. Only for worktrees on screen in a focused
    /// window: the server reads every sibling for it.
    pub fn send_due_worktree_counts(&mut self) -> bool {
        if !self.worktree_counts_due
            || self.connection != ConnectionState::Connected
            || self.close_state != CloseState::Open
            || self.projection.root_state != Freshness::Current
            || self.follow_request.is_some()
            || self.worktree_counts_in_flight.is_some()
            || !self.features.is_some_and(|f| f.git_worktrees)
        {
            return false;
        }
        match self.enqueue(
            Operation::WorktreeCountsRead,
            None,
            Purpose::WorktreeRefresh,
        ) {
            Ok(id) => {
                self.worktree_counts_in_flight = Some(id);
                self.worktree_counts_due = false;
                true
            }
            Err(_) => false,
        }
    }

    fn validate_peek_root(&mut self) {
        if self.connection != ConnectionState::Connected || self.follow_request.is_some() {
            return;
        }
        let Some(peek) = self.peek_root.clone() else {
            return;
        };
        if self
            .pending
            .values()
            .any(|p| matches!(p.purpose, Purpose::ValidatePeek))
        {
            return;
        }
        let _ = self.enqueue(
            Operation::RootValidate { path: peek },
            None,
            Purpose::ValidatePeek,
        );
    }

    /// Return to the session from a worktree that cannot be viewed: `gone`, or
    /// refused by the server.
    fn auto_return_from_lost_peek(
        &mut self,
        lost: RemotePath,
        gone: bool,
        resync: bool,
    ) -> Result<(), ProtocolError> {
        let folder = remote_folder_name(&lost);
        self.peek_root = None;
        self.worktree_notice = Some(if gone {
            format!("Worktree {folder} was removed — returned to session.")
        } else {
            format!("Worktree {folder} could not be opened — returned to session.")
        });
        if resync {
            self.resync = true;
        }
        let session = self.session_root.clone();
        let source = self.session_source;
        self.transition_with_purpose(session, source, Purpose::ReturnToSession)?;
        Ok(())
    }

    fn apply_worktree_list(&mut self, data: &[u8]) -> Result<(), ProtocolError> {
        self.worktrees_failed = None;
        self.worktrees_retry_after = None;
        let porcelain = String::from_utf8_lossy(data);
        let bare_main = made_remote::git::first_worktree_is_bare(&porcelain);
        let older_helper = self.features.is_some_and(|f| !f.git_worktrees);
        let mut seen = HashSet::new();
        let mut items = Vec::new();
        for (index, entry) in made_remote::git::parse_worktree_entries(&porcelain)
            .into_iter()
            .enumerate()
        {
            let Some(remote_path) = remote_path_from_worktree_entry(&entry.path) else {
                continue;
            };
            if !seen.insert(remote_path.clone()) {
                continue;
            }
            let Some(display) = crate::open_workspace::remote_key(&remote_path) else {
                continue;
            };
            let mut item = crate::worktree::WorktreeSectionItem::from_entry(
                &entry,
                display,
                index == 0 && !bare_main,
                entry.missing,
            );
            if !older_helper && !entry.missing {
                if let Some(cached) = self.worktree_counts_cache.get(&remote_path).copied() {
                    item.counts = cached;
                }
            }
            items.push(RemoteWorktree { remote_path, item });
        }
        self.worktrees = items;
        if older_helper {
            self.apply_viewed_worktree_status_counts();
        }
        if let Some(peek) = self.peek_root.clone() {
            let still_present = self
                .worktrees
                .iter()
                .any(|wt| !wt.item.missing && wt.remote_path == peek);
            if !still_present {
                self.auto_return_from_lost_peek(peek, true, false)?;
                return Ok(());
            }
        }
        if self.worktrees.len() > 1 {
            match self.features {
                Some(features) if !features.git_worktrees => {
                    // Older companion helper: never send `WorktreeCountsRead`.
                    self.apply_viewed_worktree_status_counts();
                }
                _ => self.worktree_counts_due = true,
            }
        }
        Ok(())
    }

    /// Older companion helper fallback: populate the currently viewed
    /// worktree's count from the existing remote status snapshot and omit
    /// counts for non-viewed siblings without error.
    fn apply_viewed_worktree_status_counts(&mut self) {
        let viewed_top = self
            .projection
            .git_view
            .as_ref()
            .filter(|view| view.has_status)
            .map(|view| {
                let counts = remote_git_view_counts(view);
                let top = view.toplevel.clone().or_else(|| {
                    self.worktree_containing(&self.root)
                        .map(|wt| wt.remote_path.clone())
                });
                (top, counts)
            });
        for wt in &mut self.worktrees {
            let is_viewed = matches!(&viewed_top, Some((Some(top), _)) if wt.remote_path == *top);
            if is_viewed && !wt.item.missing {
                if let Some((_, counts)) = &viewed_top {
                    wt.item.counts = CountsState::Ready(*counts);
                }
            } else {
                wt.item.counts = CountsState::Pending;
            }
        }
    }

    fn transition(&mut self, path: RemotePath, source: RootSource) -> Result<u64, ProtocolError> {
        self.transition_with_purpose(path, source, Purpose::Follow(source))
    }

    fn transition_with_purpose(
        &mut self,
        path: RemotePath,
        source: RootSource,
        purpose: Purpose,
    ) -> Result<u64, ProtocolError> {
        if matches!(purpose, Purpose::Follow(_))
            && follows_tui(self.projection.source)
            && !follows_tui(source)
            && path != self.root
        {
            self.tui_released = Some((self.session_root.clone(), Instant::now()));
        }
        // The server is at another generation once it took a change, and what
        // is sent before its answer is refused: the next one waits for it, and
        // only the last one asked for is sent.
        if let (Some(id), Some((selecting, _, _))) = (self.selecting_sent(), self.selecting_root())
        {
            self.next_root = (selecting != path).then(|| (path.clone(), source, purpose));
            if let Some(pending) = self.pending.get_mut(&id).filter(|_| selecting == path) {
                pending.purpose = purpose;
            }
            self.projection.source = source;
            self.projection.requested_root = Some(path);
            return Ok(id);
        }
        self.next_root = None;
        self.lost_root = None;
        self.snapshot_due = None;
        // A single root transition owns the next generation. Drop old work
        // silently: the client is reset before RootSelect, and per-request
        // Cance frames would exhaust its bounded in-flight queue.
        self.abandon_all_pending();
        self.declare_kept_root();
        self.clear_root_projection();
        // A dialog about an entry of the old root does not carry over.
        self.projection.delete = None;
        self.projection.source = source;
        self.projection.requested_root = Some(path.clone());
        self.projection.root_state = Freshness::Loading;
        self.projection.root_gone = false;
        let id = self.enqueue(
            Operation::RootSelect { path: path.clone() },
            Some(&path),
            purpose,
        )?;
        self.follow_request = Some(id);
        Ok(id)
    }
    /// The root that is being selected.
    fn selecting_root(&self) -> Option<(RemotePath, RootSource, Purpose)> {
        let pending = self.pending.get(&self.follow_request?)?;
        match (&pending.request.operation, pending.purpose) {
            (Operation::RootSelect { path }, purpose @ Purpose::Follow(source)) => {
                Some((path.clone(), source, purpose))
            }
            (
                Operation::RootSelect { path },
                purpose @ (Purpose::Peek | Purpose::ReturnToSession),
            ) => Some((path.clone(), self.session_source, purpose)),
            _ => None,
        }
    }

    /// Whether the root asked for last is a worktree to view.
    fn selecting_peek(&self) -> bool {
        self.next_root
            .clone()
            .or_else(|| self.selecting_root())
            .is_some_and(|(_, _, purpose)| matches!(purpose, Purpose::Peek))
    }

    /// The request that selects a root, once it is on its way.
    fn selecting_sent(&self) -> Option<u64> {
        self.follow_request
            .filter(|id| !self.outbox.iter().any(|request| request.request_id == *id))
    }

    /// Select the root asked for while the last one was. Whether there is one.
    fn select_next_root(&mut self) -> Result<bool, ProtocolError> {
        let Some((path, source, purpose)) = self.next_root.take() else {
            return Ok(false);
        };
        self.transition_with_purpose(path, source, purpose)?;
        Ok(true)
    }

    /// The server refused a root request as stale. When it named the generation
    /// it is at, it took a root change whose answer this tab missed: the root
    /// asked for last is selected under it. Whether it is.
    fn select_again(
        &mut self,
        original: &Operation,
        purpose: Purpose,
    ) -> Result<bool, ProtocolError> {
        if !std::mem::take(&mut self.server_ahead) || self.root_refusals >= MAX_ROOT_REFUSALS {
            return Ok(false);
        }
        let here = (
            self.root.clone(),
            self.projection.source,
            if self.peek_root.is_some() {
                Purpose::Peek
            } else {
                Purpose::Follow(self.session_source)
            },
        );
        let (path, source, next_purpose) = match (original, purpose) {
            (Operation::RootSelect { path }, Purpose::Follow(source)) => {
                let refused = (path.clone(), source, Purpose::Follow(source));
                self.follow_request = None;
                self.next_root.take().unwrap_or(refused)
            }
            (Operation::RootSelect { path }, p @ (Purpose::Peek | Purpose::ReturnToSession)) => {
                let refused = (path.clone(), self.session_source, p);
                self.follow_request = None;
                self.next_root.take().unwrap_or(refused)
            }
            (_, Purpose::Resnapshot) => {
                self.resync = true;
                self.lost_root.take().unwrap_or(here)
            }
            // The report is checked when the root is selected.
            (_, Purpose::Shell) if self.follow_request.is_none() => here,
            (_, Purpose::Shell) => return Ok(true),
            _ => return Ok(false),
        };
        self.root_refusals += 1;
        self.transition_with_purpose(path, source, next_purpose)?;
        Ok(true)
    }

    /// Subscriptions belong to one root generation of one attachment.
    fn clear_watches(&mut self) {
        self.released_streams.extend(self.streams.keys().copied());
        self.streams.clear();
        self.dir_watches.clear();
        self.unwatch_queue.clear();
        self.read_requested.clear();
        self.git_failures = 0;
        self.git_net_at = None;
        self.dir_dirty.clear();
        self.preview_dirty = false;
        self.git_dirty = false;
        self.net_at = None;
        self.net_slow_at = None;
    }
    fn clear_root_projection(&mut self) {
        self.mark_diff(DiffDue::Check);
        self.watch = None;
        self.open_file = None;
        self.clear_watches();
        self.projection.directories.clear();
        self.projection.expanded.clear();
        self.expand_seq.clear();
        self.projection.selected = None;
        self.projection.git_selected = None;
        self.projection.git_root_known = false;
        self.projection.preview = None;
        self.projection.preview_revision = self.projection.preview_revision.wrapping_add(1);
        self.projection.revision = self.projection.revision.wrapping_add(1);
        self.projection.git.clear();
        self.projection.git_view = None;
        self.projection.focus = None;
    }
    pub fn begin_resnapshot(&mut self) -> Result<(), ProtocolError> {
        self.abandon_all_pending();
        self.clear_root_projection();
        self.projection.sessions = None;
        self.projection.session_state = Freshness::Stale;
        self.session_revision = 0;
        self.clear_grok();
        self.resnapshot = true;
        self.projection.root_state = Freshness::Loading;
        self.projection.root_gone = false;
        let path = self.root.clone();
        self.enqueue(Operation::RootValidate { path }, None, Purpose::Resnapshot)?;
        Ok(())
    }
    /// Ask for the snapshot of the root, now or when there is room.
    fn snapshot_when_room(&mut self, purpose: Purpose) -> Result<(), ProtocolError> {
        match self.snapshot_root(purpose) {
            Err(ProtocolError::Limit) => {
                self.snapshot_due = Some(purpose);
                Ok(())
            }
            asked => asked,
        }
    }

    fn snapshot_root(&mut self, purpose: Purpose) -> Result<(), ProtocolError> {
        // The owned Grok inventory is independent of the OpenCode integration.
        // A fresh attachment discards previous-epoch state, so the resnapshot
        // asks the companion for a fresh revisioned snapshot first: answering
        // it before the shell-fallback follow keeps the owned Grok root from
        // being abandoned mid-batch. Event- and shell-driven root changes keep
        // the already-current projection; a transient GrokState error must
        // never wipe it on every root change.
        if matches!(purpose, Purpose::Resnapshot) {
            self.refresh_grok()?;
        }
        // The subscription goes first: what is read after it is covered by it.
        if self.watch_dirs_ok {
            self.sync_watches();
        } else {
            self.enqueue(
                Operation::Watch {
                    path: self.root.clone(),
                },
                None,
                Purpose::User,
            )?;
        }
        self.load_directory(self.root.clone())?;
        self.refresh_git()?;
        self.refresh_sessions()?;
        Ok(())
    }

    /// Keep one `WatchDir` subscription per directory the Explorer shows and
    /// drop the ones it no longer shows. Wanted, in this order: the root, the
    /// folders holding the open preview and the file of the shown diff, then
    /// the visible expanded folders (every ancestor expanded; a folder under a
    /// collapsed one is not visible) newest first, at most `MAX_DIR_WATCHES` in
    /// all. A refused or timed-out subscription is asked for again after
    /// `WATCH_RETRY`; the safety net covers it meanwhile.
    fn sync_watches(&mut self) {
        if !self.watch_dirs_ok
            || self.connection != ConnectionState::Connected
            || self.close_state != CloseState::Open
            || self.projection.root_state != Freshness::Current
            || self.follow_request.is_some()
        {
            return;
        }
        let mut desired = vec![self.root.clone()];
        let preview = self.projection.preview.as_ref();
        for parent in preview
            .map(|preview| &preview.path)
            .into_iter()
            .chain(&self.diff_path)
            .filter_map(remote_parent)
        {
            if parent.is_within(&self.root) && !desired.contains(&parent) {
                desired.push(parent);
            }
        }
        let mut expanded: Vec<_> = self
            .projection
            .expanded
            .iter()
            .filter(|path| {
                **path != self.root
                    && self.projection.directories.contains_key(*path)
                    && self.expanded_chain(path)
            })
            .cloned()
            .collect();
        expanded
            .sort_by_key(|path| std::cmp::Reverse(self.expand_seq.get(path).copied().unwrap_or(0)));
        for path in expanded {
            if desired.len() >= MAX_DIR_WATCHES {
                break;
            }
            if !desired.contains(&path) {
                desired.push(path);
            }
        }
        let released: Vec<_> = self
            .dir_watches
            .keys()
            .filter(|path| !desired.contains(path))
            .cloned()
            .collect();
        for path in released {
            self.release_watch(&path);
        }
        self.drain_unwatches();
        for path in desired {
            if let Some(WatchState::Failed(at)) = self.dir_watches.get(&path) {
                if at.elapsed() < self.watch_retry {
                    continue;
                }
                self.dir_watches.remove(&path);
            }
            if self.dir_watches.contains_key(&path)
                || self.unwatch_queue.contains(&path)
                || self.pending.len() >= IN_FLIGHT_BUDGET
                || self.outbox.len() >= MAX_QUEUED_CHUNKS
            {
                continue;
            }
            if let Ok(id) = self.enqueue(
                Operation::WatchDir { path: path.clone() },
                None,
                Purpose::User,
            ) {
                self.dir_watches.insert(path, WatchState::Requested(id));
            }
        }
    }

    /// Subscribe to a folder that is about to be listed, when there is room.
    fn watch_now(&mut self, path: &RemotePath) {
        if !self.watch_dirs_ok
            || self.connection != ConnectionState::Connected
            || self.close_state != CloseState::Open
            || self.projection.root_state != Freshness::Current
            || self.follow_request.is_some()
            || *path == self.root
            || self.dir_watches.contains_key(path)
            || self.unwatch_queue.contains(path)
            || self.dir_watches.len() >= MAX_DIR_WATCHES
            || self.pending.len() >= IN_FLIGHT_BUDGET
            || self.outbox.len() >= MAX_QUEUED_CHUNKS
            || self.check_tree_path(path).is_err()
        {
            return;
        }
        if let Ok(id) = self.enqueue(
            Operation::WatchDir { path: path.clone() },
            None,
            Purpose::User,
        ) {
            self.dir_watches
                .insert(path.clone(), WatchState::Requested(id));
        }
    }

    /// Every folder between `path` and the root is expanded: `path` is shown.
    fn expanded_chain(&self, path: &RemotePath) -> bool {
        let mut current = remote_parent(path);
        while let Some(parent) = current {
            if parent == self.root {
                return true;
            }
            if !self.projection.expanded.contains(&parent) {
                return false;
            }
            current = remote_parent(&parent);
        }
        false
    }

    /// Forget a directory's subscription and queue its release.
    fn release_watch(&mut self, path: &RemotePath) {
        let Some(state) = self.dir_watches.remove(path) else {
            return;
        };
        if let WatchState::Requested(id) | WatchState::Active(id) = state {
            self.pending.remove(&id);
            self.outbox.retain(|request| request.request_id != id);
            self.streams.remove(&id);
            self.released_streams.push(id);
            self.queue_unwatch(path);
        }
    }

    /// Tell the companion to drop a subscription, as the request budget
    /// allows (see `drain_unwatches`).
    fn queue_unwatch(&mut self, path: &RemotePath) {
        if !self.unwatch_queue.contains(path) {
            self.unwatch_queue.push_back(path.clone());
        }
    }

    /// Send queued releases as ordinary requests, so they count against the
    /// in-flight budget and a mass collapse cannot crowd out everything else.
    fn drain_unwatches(&mut self) {
        while self.pending.len() < IN_FLIGHT_BUDGET && self.outbox.len() < MAX_QUEUED_CHUNKS {
            let Some(path) = self.unwatch_queue.pop_front() else {
                return;
            };
            if self.connection != ConnectionState::Connected || self.close_state != CloseState::Open
            {
                self.unwatch_queue.clear();
                return;
            }
            if self
                .enqueue(Operation::UnwatchDir { path }, None, Purpose::User)
                .is_err()
            {
                return;
            }
        }
    }

    /// The safety net. Call from the refresh timer while the tab is shown.
    /// Notifications are the primary path; this reloads, at most every few
    /// seconds and never while the same read is in flight, the directories no
    /// live subscription covers (all of them for a companion without
    /// `WatchDir`) and Git, and the covered directories much more rarely.
    pub fn refresh_safety_net(&mut self, now: Instant) {
        if self.connection != ConnectionState::Connected
            || self.close_state != CloseState::Open
            || self.projection.root_state != Freshness::Current
        {
            self.net_at = None;
            return;
        }
        let Some(last) = self.net_at else {
            self.net_at = Some(now);
            self.net_slow_at = Some(now);
            return;
        };
        if now.saturating_duration_since(last) < self.net_intervals.0 {
            return;
        }
        self.net_at = Some(now);
        let slow = self
            .net_slow_at
            .is_none_or(|at| now.saturating_duration_since(at) >= self.net_intervals.1);
        if slow {
            self.net_slow_at = Some(now);
        }
        let covered =
            |path: &RemotePath| matches!(self.dir_watches.get(path), Some(WatchState::Active(_)));
        let targets: Vec<_> = std::iter::once(&self.root)
            .chain(self.projection.expanded.iter())
            .filter(|path| {
                self.projection
                    .directories
                    .get(*path)
                    .is_some_and(|directory| {
                        matches!(
                            directory.freshness,
                            Freshness::Current | Freshness::Unavailable(_)
                        )
                    })
                    && (slow || !covered(path))
            })
            .cloned()
            .collect();
        let preview_uncovered = self
            .projection
            .preview
            .as_ref()
            .and_then(|preview| remote_parent(&preview.path))
            .is_some_and(|parent| !covered(&parent));
        let diff_uncovered = self
            .diff_path
            .as_ref()
            .and_then(remote_parent)
            .is_some_and(|parent| !covered(&parent));
        for path in targets {
            self.stale_directory(&path);
        }
        // The previewed file is reread on the same terms as its folder: often
        // when no subscription covers the folder, rarely when one does. The
        // bytes of an image or a font are read again for a change or for
        // Refresh only: a read transfers all of them and starts the picture
        // over. Where no subscription would tell of a change, it is marked
        // stale instead.
        if (slow || preview_uncovered)
            && self
                .projection
                .preview
                .as_ref()
                .is_some_and(|preview| preview.freshness == Freshness::Current)
        {
            let reads_media = self.features.is_some_and(|features| features.media)
                && self
                    .open_file
                    .as_ref()
                    .is_some_and(|path| remote_media_kind(path).is_some());
            if !reads_media {
                self.stale_preview();
            } else if preview_uncovered {
                self.stale_preview();
                self.preview_unverified = true;
            }
        }
        if slow || diff_uncovered {
            self.mark_diff(DiffDue::Routine);
        }
        if self.projection.git_root_known {
            // A repository Git refuses to read is asked about less and less
            // often (3 s, 6 s, ... up to a minute), not every pass.
            let wait = (self.net_intervals.0 * (1 << self.git_failures.min(5)))
                .min(std::time::Duration::from_secs(60));
            let due = self
                .git_net_at
                .is_none_or(|at| now.saturating_duration_since(at) >= wait);
            if due
                && !self
                    .projection
                    .git
                    .iter()
                    .any(|git| matches!(git.freshness, Freshness::Loading | Freshness::Stale))
            {
                self.git_net_at = Some(now);
                self.stale_git();
            }
        } else if self.root_lists_repository() {
            // A repository appeared under a root that had none.
            let _ = self.refresh_git_if_idle();
        }
        self.projection.revision = self.projection.revision.wrapping_add(1);
    }

    /// The root's listing shows a `.git` entry.
    fn root_lists_repository(&self) -> bool {
        self.projection
            .directories
            .get(&self.root)
            .is_some_and(|directory| {
                directory
                    .entries
                    .iter()
                    .any(|entry| remote_name(&entry.path) == b".git")
            })
    }
    pub fn resnapshot_pending(&self) -> bool {
        self.resnapshot
    }
    pub fn close_state(&self) -> CloseState {
        self.close_state
    }

    /// Start the bounded online teardown. Caller keeps polling/draining while
    /// waiting, then detaches local resources regardless of confirmation.
    pub fn begin_close(&mut self) -> Result<(), ProtocolError> {
        if self.close_state != CloseState::Open {
            return Err(ProtocolError::Identity);
        }
        self.projection.cleanup_unconfirmed = true;
        if self.connection == ConnectionState::Disconnected {
            self.close_state = CloseState::Unconfirmed;
            self.disconnect();
        } else {
            self.cancel_where(|_| true)?;
            self.enqueue(Operation::Close, None, Purpose::User)?;
            self.close_state = CloseState::Waiting;
        }
        Ok(())
    }
    /// Detach is local attachment release, never proof of remote teardown.
    pub fn release_terminal(
        &mut self,
        transport: &mut dyn made_terminal::transport::TerminalTransport,
    ) -> Result<(), made_terminal::PtyError> {
        self.disconnect();
        if self.close_state != CloseState::Confirmed {
            self.close_state = CloseState::Unconfirmed;
            self.projection.cleanup_unconfirmed = true;
        }
        transport.detach()
    }

    /// Only a previously acknowledged watch grants notification authority.
    /// This is separate from RPC replies; no unsolicited reply is accepted.
    pub fn filesystem_changed(
        &mut self,
        identity: &Identity,
        path: &RemotePath,
    ) -> Result<(), ProtocolError> {
        if self.connection != ConnectionState::Connected
            || !identity.matches(&self.identity)
            || !self
                .watch
                .as_ref()
                .is_some_and(|(owner, root)| owner.matches(identity) && path.is_within(root))
        {
            return Err(ProtocolError::Identity);
        }
        // Watch events are coalesced: one dirty mark, no unbounded event queue.
        self.mark_changed(path)
    }

    /// A change somewhere at or under `path`, or in a directory containing it
    /// (the root-only watch of an older companion): everything cached around
    /// it may be stale.
    fn mark_changed(&mut self, path: &RemotePath) -> Result<(), ProtocolError> {
        let affected: Vec<_> = self
            .projection
            .directories
            .keys()
            .filter(|directory| directory.is_within(path) || path.is_within(directory))
            .cloned()
            .collect();
        for directory in affected {
            self.stale_directory(&directory);
        }
        self.stale_preview();
        self.mark_diff(DiffDue::Check);
        self.stale_git();
        self.projection.revision = self.projection.revision.wrapping_add(1);
        Ok(())
    }

    /// An entry (or directory) named by a `WatchDir` push changed: reload the
    /// listing it is in and its own listing when it is a loaded directory, the
    /// preview when it is or contains the previewed file, and Git. No other
    /// directory is touched.
    fn mark_path_changed(&mut self, path: &RemotePath) {
        let affected: Vec<_> = self
            .projection
            .directories
            .keys()
            .filter(|directory| *directory == path || path.is_direct_child_of(directory))
            .cloned()
            .collect();
        for directory in affected {
            self.stale_directory(&directory);
        }
        if self
            .projection
            .preview
            .as_ref()
            .is_some_and(|preview| preview.path.is_within(path))
        {
            self.stale_preview();
        }
        if self.diff_path.as_ref() == Some(path) {
            self.mark_diff(DiffDue::Changed);
        } else if self.diff_path.as_ref().is_some_and(|p| p.is_within(path)) {
            self.mark_diff(DiffDue::Check);
        }
        self.stale_git();
        // A repository created (or the first one found) under the root.
        if !self.projection.git_root_known
            && remote_name(path) == b".git"
            && path.is_direct_child_of(&self.root)
        {
            let _ = self.refresh_git_if_idle();
        }
        self.projection.revision = self.projection.revision.wrapping_add(1);
    }

    /// A read already in flight may predate the change, so it is not
    /// cancelled but remembered: its result is applied as stale and the read
    /// is repeated (a result that arrives first must not hide the change).
    fn stale_directory(&mut self, path: &RemotePath) {
        if let Some(directory) = self.projection.directories.get_mut(path) {
            if directory.freshness == Freshness::Loading {
                self.dir_dirty.insert(path.clone());
            } else {
                directory.freshness = Freshness::Stale;
            }
        }
    }

    fn stale_preview(&mut self) {
        self.preview_unverified = false;
        if let Some(preview) = &mut self.projection.preview {
            if preview.freshness == Freshness::Loading {
                self.preview_dirty = true;
            } else {
                preview.freshness = Freshness::Stale;
            }
            self.projection.preview_revision = self.projection.preview_revision.wrapping_add(1);
        }
    }

    fn mark_diff(&mut self, due: DiffDue) {
        if self.diff_path.is_some() {
            self.diff_due = self.diff_due.max(Some(due));
        }
    }

    fn stale_git(&mut self) {
        // Git is only worth asking when a repository was seen: a root that is
        // not one answers every read with an error, over and over.
        if !self.projection.git_root_known {
            // The first read is still deciding whether this is a repository:
            // remember the change, and look again when it lands.
            if self
                .projection
                .git
                .iter()
                .any(|git| git.freshness == Freshness::Loading)
            {
                self.git_dirty = true;
            }
            return;
        }
        if self
            .projection
            .git
            .iter()
            .any(|git| git.freshness == Freshness::Loading)
        {
            self.git_dirty = true;
            return;
        }
        for git in &mut self.projection.git {
            git.freshness = Freshness::Stale;
        }
        if let Some(view) = &mut self.projection.git_view {
            view.freshness = Freshness::Stale;
        }
    }

    /// The least time between the starts of two Git refreshes: a multiple of
    /// the last one's duration, so a slow repository is asked less often.
    fn git_gap(&self) -> std::time::Duration {
        self.git_last.map_or(GIT_REFRESH_GAP, |last| {
            (last * 2).clamp(GIT_REFRESH_GAP, GIT_REFRESH_GAP_MAX)
        })
    }

    /// Time remaining until a stale Git projection can be refreshed by
    /// [`Self::reconcile`], when `git_gap` is the only thing holding it back.
    pub fn next_git_reconcile_in(&self) -> Option<std::time::Duration> {
        if self.connection != ConnectionState::Connected || self.close_state != CloseState::Open {
            return None;
        }
        if !self
            .projection
            .git
            .iter()
            .any(|git| git.freshness == Freshness::Stale)
        {
            return None;
        }
        // When in-flight or outbox capacity is full, replies already in flight
        // will wake the window once slots free up; do not spin on a timer.
        if self.pending.len() + 8 > IN_FLIGHT_BUDGET || self.outbox.len() + 8 > MAX_QUEUED_CHUNKS {
            return None;
        }
        let remaining = self
            .git_started
            .map_or(std::time::Duration::ZERO, |started| {
                self.git_gap().saturating_sub(started.elapsed())
            });
        Some(remaining)
    }

    /// Git reads that finished while a change was pending are stale as a set.
    fn settle_git_dirty(&mut self) {
        if !self.git_timed
            && !self
                .projection
                .git
                .iter()
                .any(|git| git.freshness == Freshness::Loading)
        {
            self.git_timed = true;
            self.git_reads = self.git_reads.wrapping_add(1);
            if let Some(started) = self.git_started {
                self.git_last = Some(started.elapsed());
            }
            // Whether Git could read the repository at all.
            let refused = self.projection.git.iter().any(|git| {
                git.command == GitRead::Status && matches!(git.freshness, Freshness::Unavailable(_))
            });
            self.git_failures = if refused {
                (self.git_failures + 1).min(5)
            } else {
                0
            };
        }
        if self.git_dirty
            && !self
                .projection
                .git
                .iter()
                .any(|git| git.freshness == Freshness::Loading)
        {
            self.git_dirty = false;
            self.stale_git();
        }
    }

    /// Call on the refresh timer: prioritize visible directories and coalesce
    /// mutations while stalled. Bound work to available request capacity.
    pub fn reconcile(&mut self) -> Result<(), ProtocolError> {
        if self.connection != ConnectionState::Connected || self.close_state != CloseState::Open {
            return Ok(());
        }
        self.sync_watches();
        // Git needs eight request slots at once: while it is waiting for its
        // turn, directory reloads leave them free instead of taking them all.
        let git_waiting = self
            .projection
            .git
            .iter()
            .any(|git| git.freshness == Freshness::Stale)
            && self
                .git_started
                .is_none_or(|at| at.elapsed() >= self.git_gap());
        let reserve = if git_waiting { 8 } else { 0 };
        let dirty: Vec<_> = self
            .projection
            .directories
            .values()
            .filter(|d| d.freshness == Freshness::Stale)
            .map(|d| d.path.clone())
            .collect();
        for directory in dirty {
            if self.pending.len() + reserve >= IN_FLIGHT_BUDGET {
                break;
            }
            self.load_directory(directory)?;
        }
        if self.pending.len() + reserve < IN_FLIGHT_BUDGET
            && self
                .projection
                .preview
                .as_ref()
                .is_some_and(|p| p.freshness == Freshness::Stale)
            && !self.preview_unverified
        {
            self.refresh_preview()?;
        }
        if self.pending.len() + 8 <= IN_FLIGHT_BUDGET
            && self
                .projection
                .git
                .iter()
                .any(|g| g.freshness == Freshness::Stale)
            && self
                .git_started
                .is_none_or(|at| at.elapsed() >= self.git_gap())
        {
            self.refresh_git()?;
        }
        Ok(())
    }

    fn apply(
        &mut self,
        result: &RemoteResult,
        original: &Operation,
        purpose: Purpose,
    ) -> Result<(), ProtocolError> {
        match result {
            RemoteResult::Root(path) => match purpose {
                Purpose::Shell => {
                    if self.shell_report.as_ref() == Some(path) {
                        self.shell = Some(path.clone());
                        self.follow()?;
                    }
                }
                Purpose::Follow(source) => {
                    self.follow_request = None;
                    self.root_refusals = 0;
                    self.projection.source = source;
                    self.session_source = source;
                    if self.session_root != *path {
                        self.session_root = path.clone();
                        self.session_git_view = None;
                        self.worktrees.clear();
                        self.worktree_counts_cache.clear();
                        self.worktrees_failed = None;
                        self.worktrees_retry_after = None;
                        self.worktree_notice = None;
                    }
                    self.peek_root = None;
                    if source == RootSource::Selection {
                        self.selection = Some(path.clone());
                    }
                    if !self.select_next_root()? {
                        self.projection.root_state = Freshness::Current;
                        let resync = std::mem::take(&mut self.resync);
                        // The root has changed, whatever has no room yet.
                        let snapshot = if resync { Purpose::Resnapshot } else { purpose };
                        self.snapshot_when_room(snapshot)?;
                        self.check_reported_shell();
                    }
                }
                Purpose::Peek => {
                    self.follow_request = None;
                    self.root_refusals = 0;
                    self.projection.source = self.session_source;
                    self.peek_root = Some(path.clone());
                    if !self.select_next_root()? {
                        self.projection.root_state = Freshness::Current;
                        let resync = std::mem::take(&mut self.resync);
                        let snapshot = if resync { Purpose::Resnapshot } else { purpose };
                        self.snapshot_when_room(snapshot)?;
                        self.check_reported_shell();
                    }
                }
                Purpose::ValidatePeek => {
                    // The peeked worktree still exists; the earlier error was transient.
                }
                Purpose::ReturnToSession => {
                    self.follow_request = None;
                    self.root_refusals = 0;
                    self.peek_root = None;
                    self.projection.source = self.session_source;
                    if !self.select_next_root()? {
                        self.projection.root_state = Freshness::Current;
                        let resync = std::mem::take(&mut self.resync);
                        let snapshot = if resync { Purpose::Resnapshot } else { purpose };
                        self.snapshot_when_room(snapshot)?;
                        self.check_reported_shell();
                    }
                }
                Purpose::Resnapshot => {
                    // The server never saw a root change that was lost.
                    self.lost_root = None;
                    if self.launch_missing && self.root == self.launch {
                        // It is back, but the server still guards the folder
                        // the program was started in instead.
                        self.resync = true;
                        self.transition(path.clone(), RootSource::Launch)?;
                        return Ok(());
                    }
                    self.projection.root_state = Freshness::Current;
                    self.snapshot_root(purpose)?;
                }
                Purpose::User => {
                    if matches!(original, Operation::RootSelect { .. }) {
                        self.clear_root_projection();
                        self.selection = Some(path.clone());
                        self.session_root = path.clone();
                        self.session_source = RootSource::Selection;
                        self.peek_root = None;
                        self.session_git_view = None;
                        self.worktrees.clear();
                        self.worktree_counts_cache.clear();
                        self.worktrees_failed = None;
                        self.worktrees_retry_after = None;
                        self.worktree_notice = None;
                        self.projection.source = RootSource::Selection;
                        self.projection.root_state = Freshness::Current;
                        self.snapshot_root(purpose)?;
                    }
                }
                Purpose::WorktreeRefresh => {}
            },
            RemoteResult::Listing {
                path,
                entries,
                truncated,
            } => {
                let old_count = self
                    .projection
                    .directories
                    .get(path)
                    .map_or(0, |d| d.entries.len());
                let total: usize = self
                    .projection
                    .directories
                    .values()
                    .map(|d| d.entries.len())
                    .sum();
                if total - old_count
                    + entries.len()
                    + self.projection.directories.len()
                    + usize::from(!self.projection.directories.contains_key(path))
                    > MAX_TREE_ROWS
                {
                    return Err(ProtocolError::Limit);
                }
                self.projection.directories.insert(
                    path.clone(),
                    DirectoryProjection {
                        path: path.clone(),
                        entries: entries.clone(),
                        truncated: *truncated,
                        // A change that arrived while this read was in flight
                        // may not be in it: reload instead of trusting it.
                        freshness: if self.dir_dirty.remove(path) {
                            Freshness::Stale
                        } else {
                            Freshness::Current
                        },
                    },
                );
                // Deleted nodes lose their selection, expansion and preview.
                let children: HashSet<_> = entries.iter().map(|entry| entry.path.clone()).collect();
                let removed: Vec<_> = self
                    .projection
                    .expanded
                    .iter()
                    .filter(|p| p.is_direct_child_of(path) && !children.contains(*p))
                    .cloned()
                    .collect();
                for removed in removed {
                    self.projection.expanded.retain(|p| !p.is_within(&removed));
                    self.projection
                        .directories
                        .retain(|p, _| !p.is_within(&removed));
                }
                if self
                    .projection
                    .selected
                    .as_ref()
                    .is_some_and(|p| p.is_direct_child_of(path) && !children.contains(p))
                {
                    self.projection.selected = None;
                }
                if let Some(preview) = self
                    .projection
                    .preview
                    .as_ref()
                    .filter(|preview| preview.path.is_direct_child_of(path))
                {
                    let listed = children.contains(&preview.path);
                    let missing = preview.kind == Some(PreviewKind::Missing);
                    // Unsaved edits keep their file open, and the subscription
                    // to its folder with it: it is read again when the listing
                    // says something else than its last read.
                    let held = self.kept_document.is_some()
                        && self.open_file.as_ref() == Some(&preview.path);
                    if held && listed == missing && (listed || !*truncated) {
                        self.stale_preview();
                    } else if !held && !listed && !*truncated {
                        // A truncated listing does not say the file is gone.
                        self.close_preview()?;
                    }
                }
            }
            RemoteResult::Preview { path, kind, data } => {
                if self
                    .projection
                    .preview
                    .as_ref()
                    .is_some_and(|p| &p.path == path)
                {
                    self.projection.preview = Some(PreviewProjection {
                        path: path.clone(),
                        kind: Some(*kind),
                        data: data.clone(),
                        freshness: if std::mem::take(&mut self.preview_dirty) {
                            Freshness::Stale
                        } else {
                            Freshness::Current
                        },
                    });
                    self.projection.preview_revision =
                        self.projection.preview_revision.wrapping_add(1);
                }
            }
            RemoteResult::Git { command, data } => {
                if matches!(purpose, Purpose::WorktreeRefresh) {
                    if *command == GitRead::WorktreeList {
                        self.worktree_list_in_flight = None;
                        self.apply_worktree_list(data)?;
                    }
                } else {
                    if let Some(git) = self
                        .projection
                        .git
                        .iter_mut()
                        .find(|g| &g.command == command)
                    {
                        git.data.clone_from(data);
                        git.freshness = Freshness::Current;
                    }
                    if *command == GitRead::ShowToplevel && !trim_git_line(data).is_empty() {
                        self.projection.git_root_known = true;
                    }
                    self.update_git_view()?;
                    self.settle_git_dirty();
                    if *command == GitRead::WorktreeList {
                        self.apply_worktree_list(data)?;
                    }
                }
            }
            RemoteResult::WorktreeCounts { entries, .. } => {
                self.worktree_counts_in_flight = None;
                for entry in entries {
                    let state = match entry.counts {
                        Some(counts) => CountsState::Ready(counts),
                        None => CountsState::Failed,
                    };
                    self.worktree_counts_cache.insert(entry.path.clone(), state);
                    if let Some(wt) = self
                        .worktrees
                        .iter_mut()
                        .find(|wt| wt.remote_path == entry.path)
                    {
                        wt.item.counts = state;
                    }
                }
            }
            RemoteResult::Session(snapshot) => {
                if snapshot.revision < self.session_revision {
                    return Err(ProtocolError::Identity);
                }
                if snapshot.revision == self.session_revision {
                    self.projection.session_state = Freshness::Current;
                    self.projection.integration_error = None;
                } else {
                    self.session_revision = snapshot.revision;
                    self.integration = IntegrationState::Connected;
                    self.projection.sessions = Some(snapshot.clone());
                    self.projection.session_state = Freshness::Current;
                    self.projection.integration_error = None;
                    if matches!(self.session_source, RootSource::Session | RootSource::View) {
                        self.resnapshot_session_hold = false;
                    }
                    self.follow()?;
                }
            }
            RemoteResult::Grok(snapshot) => {
                if snapshot.revision < self.grok_revision {
                    return Err(ProtocolError::Identity);
                }
                if snapshot.revision != self.grok_revision {
                    self.grok_revision = snapshot.revision;
                    self.grok_hooks_ready = Some(snapshot.hooks_ready);
                    self.projection.grok = Some(snapshot.clone());
                    let cleared_hold =
                        self.resnapshot_session_hold && self.session_source == RootSource::Grok;
                    if cleared_hold {
                        self.resnapshot_session_hold = false;
                    }
                    match grok_newest_session(snapshot) {
                        Some(session)
                            if self.grok_newest.as_deref() != Some(session.session_id.as_str()) =>
                        {
                            // A newly attached session moves immediately; an
                            // unchanged newest attachment never steals back.
                            self.grok_newest = Some(session.session_id.clone());
                            if let Some(directory) = &session.cwd {
                                self.grok_root = Some(directory.clone());
                                self.follow()?;
                            }
                        }
                        None if snapshot.sessions.is_empty()
                            && (self.grok_newest.is_some() || cleared_hold) =>
                        {
                            // No owned session remains; the shell fallback returns.
                            self.grok_newest = None;
                            self.grok_root = None;
                            self.follow()?;
                        }
                        _ => {}
                    }
                }
            }
            RemoteResult::Focus {
                session_id,
                accepted,
            } => {
                self.projection.focus = Some((session_id.clone(), *accepted));
            }
            RemoteResult::Changed(path) => {
                if matches!(original, Operation::Watch { .. }) {
                    self.watch = Some((self.identity.clone(), path.clone()));
                } else if !matches!(original, Operation::WatchDir { .. }) {
                    self.mark_changed(path)?;
                }
            }
            RemoteResult::Document { .. }
            | RemoteResult::Media { .. }
            | RemoteResult::DocumentImage { .. }
            | RemoteResult::Link { .. }
            | RemoteResult::FileOp(_)
            | RemoteResult::Diff(_)
            | RemoteResult::Branches(_)
            | RemoteResult::History(..) => {}
            RemoteResult::Saved { save_id, .. } => {
                self.saves.remove(save_id);
            }
            RemoteResult::DeleteChecked { path, recoverable } => {
                if let Some(flow) = &mut self.projection.delete {
                    if &flow.path == path && flow.stage == DeleteStage::Determining {
                        flow.stage = if *recoverable {
                            DeleteStage::Ordinary
                        } else {
                            DeleteStage::Permanent
                        };
                    }
                }
            }
            RemoteResult::Deleted(outcome) => {
                if matches!(outcome, DeleteWire::NoLongerRecoverable) {
                    if let Some(flow) = &mut self.projection.delete {
                        flow.stage = DeleteStage::Permanent;
                        flow.running = false;
                    }
                } else {
                    self.projection.delete = None;
                }
            }
            RemoteResult::BranchWrite(phase) => {
                self.branch_poll = None;
                if let Some(view) = &mut self.projection.branch_write {
                    view.phase = phase.clone();
                }
                if matches!(phase, BranchWritePhase::Finished(_)) {
                    // Whatever git said, the list shown is the server's now.
                    let _ = self.read_branches();
                }
            }
            RemoteResult::SyncWrite(phase) => {
                self.sync_poll = None;
                if let Some(view) = &mut self.projection.sync_write {
                    view.phase = phase.clone();
                }
                // Whatever git said, the counts shown are the server's now,
                // unless it said nothing changed: then there is nothing to
                // read again, and no frame to run for it.
                if matches!(
                    phase,
                    SyncPhase::Finished { quiet: false, .. } | SyncPhase::Busy
                ) {
                    let _ = self.note_written();
                }
            }
            RemoteResult::Failed(failure) => self.end_action(failure),
            // Only ever a push, handled where it arrives.
            RemoteResult::GitChanged | RemoteResult::Released => {}
            RemoteResult::Closed { confirmed } => {
                self.close_state = if *confirmed {
                    CloseState::Confirmed
                } else {
                    CloseState::Unconfirmed
                };
                self.projection.cleanup_unconfirmed = !confirmed;
                self.disconnect();
            }
            RemoteResult::Error(ErrorCode::Stale)
                if is_root_change(original) && self.select_again(original, purpose)? => {}
            RemoteResult::Error(code) => match original {
                Operation::RootSelect { .. } | Operation::RootValidate { .. } => match purpose {
                    Purpose::Follow(RootSource::View) => {
                        if let Some(snapshot) = &mut self.projection.sessions {
                            snapshot.view_directory = None;
                        }
                        self.follow_request = None;
                        if !self.select_next_root()? {
                            self.follow()?;
                        }
                    }
                    // The shell says it once: an answer that never came is
                    // asked for again.
                    Purpose::Shell if *code == ErrorCode::Timeout => self.shell_due = true,
                    Purpose::Shell => {
                        self.shell_report = None;
                    }
                    Purpose::Follow(source @ (RootSource::Antigravity | RootSource::Codex)) => {
                        let rejected = match original {
                            Operation::RootSelect { path } | Operation::RootValidate { path } => {
                                Some(path.clone())
                            }
                            _ => None,
                        };
                        if source == RootSource::Antigravity {
                            self.antigravity_rejected = rejected;
                        } else {
                            self.codex_rejected = rejected;
                        }
                        self.follow_request = None;
                        if !self.select_next_root()? {
                            self.follow()?;
                        }
                    }
                    // An unusable Claude Code directory never moves the
                    // explorer: the next holder keeps the root. A missing,
                    // denied or invalid one is rejected; a transient failure
                    // is checked again after a backoff.
                    Purpose::Follow(RootSource::Claude) => {
                        let directory = self.claude_root.take();
                        if matches!(
                            code,
                            ErrorCode::Unavailable
                                | ErrorCode::Unauthorized
                                | ErrorCode::InvalidRequest
                                | ErrorCode::Unsupported
                        ) {
                            self.claude_rejected = directory;
                        } else {
                            self.claude_retry = directory
                                .map(|directory| (directory, Instant::now() + CLAUDE_RETRY));
                        }
                        self.follow_request = None;
                        if !self.select_next_root()? {
                            self.follow()?;
                        }
                    }
                    Purpose::Resnapshot | Purpose::ValidatePeek
                        if self.peek_root.is_some()
                            && matches!(
                                code,
                                ErrorCode::Unavailable
                                    | ErrorCode::Unauthorized
                                    | ErrorCode::InvalidRequest
                            ) =>
                    {
                        self.follow_request = None;
                        if let Some(lost) = self.peek_root.clone() {
                            let gone = *code == ErrorCode::Unavailable;
                            self.auto_return_from_lost_peek(lost, gone, true)?;
                        }
                    }
                    Purpose::ValidatePeek => {
                        // Transient failure (e.g. Timeout/Busy) during peek
                        // validation must not mark the root unavailable.
                        self.follow_request = None;
                    }
                    Purpose::Peek
                        if matches!(
                            code,
                            ErrorCode::Unavailable
                                | ErrorCode::Unauthorized
                                | ErrorCode::InvalidRequest
                        ) =>
                    {
                        self.follow_request = None;
                        let lost = match original {
                            Operation::RootSelect { path } => Some(path.clone()),
                            _ => self.peek_root.clone(),
                        };
                        if let Some(lost) = lost {
                            // Another code is a folder that is there: refused,
                            // or answered under another path because git
                            // recorded it through a symlink.
                            let gone = *code == ErrorCode::Unavailable;
                            self.auto_return_from_lost_peek(lost, gone, false)?;
                        }
                    }
                    _ => {
                        self.follow_request = None;
                        if matches!(purpose, Purpose::ReturnToSession) {
                            self.peek_root = None;
                        }
                        if !self.select_next_root()? {
                            self.projection.root_state = Freshness::Unavailable(*code);
                            self.projection.root_gone = self.launch_missing
                                && *code == ErrorCode::Unavailable
                                && matches!(
                                    original,
                                    Operation::RootSelect { path }
                                    | Operation::RootValidate { path } if *path == self.launch
                                );
                            if self.projection.root_gone {
                                // No snapshot of a root follows, but what the
                                // program reports still moves the explorer.
                                self.refresh_grok()?;
                                self.refresh_sessions()?;
                            }
                            self.check_reported_shell();
                        }
                    }
                },
                Operation::List { path } => {
                    if let Some(directory) = self.projection.directories.get_mut(path) {
                        directory.freshness = Freshness::Unavailable(*code);
                    }
                    if path == &self.root {
                        self.close_preview()?;
                        if self.peek_root.is_some() && *code == ErrorCode::Unavailable {
                            self.validate_peek_root();
                        }
                    }
                }
                Operation::Preview { .. } | Operation::Refresh { .. } => {
                    if let Some(preview) = &mut self.projection.preview {
                        preview.freshness = Freshness::Unavailable(*code);
                    }
                }
                Operation::WatchDir { path } => {
                    self.dir_watches
                        .insert(path.clone(), WatchState::Failed(Instant::now()));
                    // A subscription that took too long may still complete
                    // on the companion; release it so it holds no slot.
                    if *code == ErrorCode::Timeout {
                        self.queue_unwatch(path);
                    }
                }
                Operation::GitRead { command } => {
                    if matches!(purpose, Purpose::WorktreeRefresh) {
                        if *command == GitRead::WorktreeList {
                            self.worktree_list_in_flight = None;
                            self.worktrees_failed = Some(remote_worktree_error_reason(*code));
                            self.worktrees_retry_after =
                                Some(Instant::now() + crate::worktree::WORKTREE_LIST_RETRY_AFTER);
                            if self.peek_root.is_some() && *code == ErrorCode::Unavailable {
                                self.validate_peek_root();
                            }
                        }
                    } else {
                        if let Some(git) = self
                            .projection
                            .git
                            .iter_mut()
                            .find(|g| &g.command == command)
                        {
                            git.freshness = Freshness::Unavailable(*code);
                        }
                        self.update_git_view()?;
                        self.settle_git_dirty();
                        if *command == GitRead::WorktreeList && self.projection.git_root_known {
                            self.worktrees_failed = Some(remote_worktree_error_reason(*code));
                            self.worktrees_retry_after =
                                Some(Instant::now() + crate::worktree::WORKTREE_LIST_RETRY_AFTER);
                            if self.peek_root.is_some() && *code == ErrorCode::Unavailable {
                                self.validate_peek_root();
                            }
                        }
                    }
                }
                Operation::WorktreeCountsRead => {
                    self.worktree_counts_in_flight = None;
                }
                Operation::SessionState => {
                    self.set_integration(IntegrationState::Unavailable);
                    self.projection.integration_error = Some(*code);
                    if matches!(self.session_source, RootSource::Session | RootSource::View) {
                        self.resnapshot_session_hold = false;
                    }
                    self.follow()?;
                }
                Operation::GrokState => {
                    // A failed Grok read is honest: the projection goes away
                    // without touching the independent OpenCode integration.
                    self.clear_grok();
                    if self.session_source == RootSource::Grok {
                        self.resnapshot_session_hold = false;
                    }
                    self.follow()?;
                }
                Operation::Focus { .. } => {
                    self.projection.focus = None;
                }
                Operation::Close => {
                    self.close_state = CloseState::Unconfirmed;
                    self.projection.cleanup_unconfirmed = true;
                    self.disconnect();
                }
                _ => {}
            },
        }
        if self.resnapshot
            && self.projection.root_state == Freshness::Current
            && self
                .projection
                .directories
                .get(&self.root)
                .is_some_and(|d| d.freshness == Freshness::Current)
            && self
                .projection
                .git
                .iter()
                .all(|g| !matches!(g.freshness, Freshness::Loading | Freshness::Stale))
            && !matches!(
                self.projection.session_state,
                Freshness::Loading | Freshness::Stale
            )
        {
            self.resnapshot = false;
        }
        self.projection.revision = self.projection.revision.wrapping_add(1);
        Ok(())
    }

    /// Apply one companion-filtered hook event to the owned Grok projection.
    /// `SessionStart`/`Prompt` move the root immediately; `SessionEnd` removes
    /// the row and releases the root only when no owned session remains.
    fn apply_grok_event(&mut self, event: GrokSessionEvent) -> Result<(), ProtocolError> {
        let mut moved = false;
        match event.kind {
            GrokEventKind::SessionEnd => {
                if let Some(snapshot) = &mut self.projection.grok {
                    snapshot
                        .sessions
                        .retain(|session| session.session_id != event.session_id);
                }
                if self
                    .projection
                    .grok
                    .as_ref()
                    .is_none_or(|snapshot| snapshot.sessions.is_empty())
                {
                    self.grok_newest = None;
                    moved = self.grok_root.take().is_some();
                }
            }
            kind => {
                if let Some(snapshot) = &mut self.projection.grok {
                    match snapshot
                        .sessions
                        .iter_mut()
                        .find(|session| session.session_id == event.session_id)
                    {
                        Some(session) => {
                            session.activity = event.activity;
                            if let Some(cwd) = &event.cwd {
                                session.cwd = Some(cwd.clone());
                            }
                        }
                        None => snapshot.sessions.push(GrokSessionInfo {
                            session_id: event.session_id.clone(),
                            cwd: event.cwd.clone(),
                            // Provisional until the next inventory snapshot
                            // confirms the attachment order.
                            opened_at: 0,
                            activity: event.activity,
                        }),
                    }
                }
                if matches!(kind, GrokEventKind::SessionStart | GrokEventKind::Prompt) {
                    if let Some(cwd) = event.cwd {
                        // A folder that was gone may be back by now.
                        let again = self.projection.root_gone && cwd == self.launch;
                        if again || self.grok_root.as_ref() != Some(&cwd) {
                            self.projection.root_gone &= !again;
                            self.grok_root = Some(cwd);
                            moved = true;
                        }
                    }
                }
            }
        }
        if moved {
            self.follow()?;
        }
        // Companions emit owned hook events only after arming the hook tier.
        self.grok_hooks_ready = Some(true);
        self.projection.revision = self.projection.revision.wrapping_add(1);
        Ok(())
    }

    fn update_git_view(&mut self) -> Result<(), ProtocolError> {
        if self.projection.git.len() != 8
            || self
                .projection
                .git
                .iter()
                .any(|g| matches!(g.freshness, Freshness::Loading | Freshness::Stale))
        {
            return Ok(());
        }
        let previous = self.projection.git_view.take();
        let get = |command| self.projection.git.iter().find(|g| g.command == command);
        let text = |command| {
            get(command)
                .filter(|g| g.freshness == Freshness::Current)
                .and_then(|g| std::str::from_utf8(&g.data).ok())
                .map(|s| s.trim_end_matches(['\r', '\n']).to_owned())
        };
        let branch = text(GitRead::Branch);
        let detached = branch.as_deref() == Some("HEAD");
        let top = get(GitRead::ShowToplevel)
            .filter(|g| g.freshness == Freshness::Current)
            .and_then(|g| RemotePath::new(trim_git_line(&g.data).to_vec()).ok());
        let status = get(GitRead::Status);
        let status_current = status.is_some_and(|status| status.freshness == Freshness::Current);
        let status_failure = status
            .filter(|status| matches!(status.freshness, Freshness::Unavailable(_)))
            .map(|status| status.freshness);
        let freshness = if top.is_some() && status_current {
            Freshness::Current
        } else if let Some(failure) = status_failure {
            failure
        } else {
            Freshness::Unavailable(ErrorCode::Unavailable)
        };
        // A failed read keeps the last complete groups and header. Only a root
        // that has never produced a complete status falls back to the failed
        // empty state.
        if top.is_none() || !status_current {
            if let Some(view) = previous.as_ref().filter(|view| view.has_status) {
                let mut view = view.clone();
                view.freshness = freshness;
                self.projection.git_view = Some(view);
                return Ok(());
            }
        }
        let groups = match (
            &top,
            status.filter(|status| status.freshness == Freshness::Current),
        ) {
            (Some(top), Some(status)) => match remote_git_groups(&status.data, top, &self.root) {
                Ok(groups) => groups,
                Err(error) => {
                    if let Some(view) = previous.filter(|view| view.has_status) {
                        let mut view = view;
                        view.freshness = Freshness::Unavailable(ErrorCode::Unavailable);
                        self.projection.git_view = Some(view);
                        return Ok(());
                    }
                    return Err(error);
                }
            },
            _ => Vec::new(),
        };
        let linked_worktree = match (text(GitRead::GitDir), text(GitRead::CommonDir)) {
            (Some(a), Some(b)) => a != b,
            _ => false,
        };
        let has_status = top.is_some() && status_current;
        let common_dir =
            text(GitRead::CommonDir).and_then(|text| absolute_remote_dir(&self.root, &text));
        // The counts ride in front of the status; none is what a helper that
        // does not send them, or a failed read, gives: nothing is shown that
        // the server did not say.
        let sync = status
            .filter(|read| read.freshness == Freshness::Current)
            .filter(|_| self.features.is_some_and(|features| features.sync))
            .and_then(|read| made_remote::git::sync_of_status(&read.data))
            .filter(sync_info_is_sound);
        self.projection.git_view = Some(RemoteGitView {
            common_dir,
            sync,
            branch: branch.filter(|s| s != "HEAD"),
            detached,
            commit: text(GitRead::CommitId),
            subject: text(GitRead::CommitSubject),
            linked_worktree,
            worktree_name: top
                .as_ref()
                .and_then(|p| p.as_bytes().rsplit(|b| *b == b'/').next())
                .map(|s| String::from_utf8_lossy(s).into_owned()),
            toplevel: top,
            folder_marks: remote_folder_marks(&groups, &self.root)?,
            groups,
            freshness,
            has_status,
        });
        if has_status {
            if self.peek_root.is_none() {
                self.session_git_view = self.projection.git_view.clone();
            }
            if self.features.is_some_and(|f| !f.git_worktrees) {
                self.apply_viewed_worktree_status_counts();
            }
        }
        Ok(())
    }
}

fn remote_path_from_worktree_entry(raw: &std::path::Path) -> Option<RemotePath> {
    let text = raw.to_str()?;
    let trimmed = text.trim_end_matches('/');
    let normalized = if trimmed.is_empty() && text.starts_with('/') {
        "/"
    } else {
        trimmed
    };
    RemotePath::new(normalized.as_bytes().to_vec()).ok()
}

fn remote_folder_name(path: &RemotePath) -> String {
    let text = crate::explorer_view::remote_path_text(path);
    text.rsplit('/')
        .find(|part| !part.is_empty())
        .unwrap_or(&text)
        .to_owned()
}

fn remote_git_view_counts(view: &RemoteGitView) -> made_remote::git::ChangeCounts {
    let mut counts = made_remote::git::ChangeCounts::default();
    for group in &view.groups {
        match group.title {
            crate::worktree::GROUP_MERGE => counts.conflicted += group.rows.len(),
            crate::worktree::GROUP_STAGED => counts.staged += group.rows.len(),
            crate::worktree::GROUP_CHANGES => counts.modified += group.rows.len(),
            crate::worktree::GROUP_UNTRACKED => counts.untracked += group.rows.len(),
            _ => {}
        }
    }
    counts
}

fn remote_worktree_error_reason(code: ErrorCode) -> String {
    match code {
        ErrorCode::Timeout => "Worktree list read timed out.".to_owned(),
        ErrorCode::Unavailable => "Git worktree list unavailable.".to_owned(),
        ErrorCode::Unauthorized => "Remote worktree path not authorized.".to_owned(),
        ErrorCode::SessionLost => "SSH connection lost.".to_owned(),
        _ => "Could not read remote worktrees.".to_owned(),
    }
}

/// A branch list a hostile or broken server could send must not carry names
/// that are empty, oversized or hold control characters: a name shown is the
/// name acted on.
fn branch_read_is_sound(read: &BranchListRead) -> bool {
    let sound = |text: &str| {
        !text.is_empty() && text.len() <= MAX_WIRE_TEXT_BYTES && !text.chars().any(char::is_control)
    };
    match read {
        BranchListRead::Ready(list) => {
            list.current.as_deref().is_none_or(sound)
                && list.locals.iter().all(|branch| {
                    sound(&branch.name) && branch.upstream.as_deref().is_none_or(sound)
                })
                && list
                    .remotes
                    .iter()
                    .all(|branch| sound(&branch.remote) && sound(&branch.name))
        }
        BranchListRead::Unavailable { reason } => reason.len() <= MAX_WIRE_TEXT_BYTES,
    }
}

/// A repository's directory as git printed it, which may be relative to the
/// directory it ran in, as an absolute path without `.` and `..`.
fn absolute_remote_dir(root: &RemotePath, text: &str) -> Option<RemotePath> {
    let mut parts: Vec<&[u8]> = Vec::new();
    let base = if text.starts_with('/') {
        &b""[..]
    } else {
        root.as_bytes()
    };
    for part in base
        .split(|byte| *byte == b'/')
        .chain(text.as_bytes().split(|byte| *byte == b'/'))
    {
        match part {
            b"" | b"." => {}
            b".." => {
                parts.pop()?;
            }
            other => parts.push(other),
        }
    }
    let mut bytes = Vec::new();
    for part in &parts {
        bytes.push(b'/');
        bytes.extend_from_slice(part);
    }
    if bytes.is_empty() {
        bytes.push(b'/');
    }
    RemotePath::new(bytes).ok()
}

/// Counts a hostile server could send must not carry names that are empty,
/// oversized or hold control characters: a name shown is the name acted on.
fn sync_info_is_sound(info: &SyncInfo) -> bool {
    let sound = |text: &String| {
        !text.is_empty() && text.len() <= MAX_WIRE_TEXT_BYTES && !text.chars().any(char::is_control)
    };
    info.branch.as_ref().is_none_or(sound)
        && info.upstream.as_ref().is_none_or(sound)
        && info.foreign_upstream.as_ref().is_none_or(sound)
        && info.sync_remote.as_ref().is_none_or(sound)
}

/// Git's message of a sync operation as shown: bounded and free of control
/// characters, whatever the server sent.
pub(crate) fn sound_sync_outcome(outcome: SyncOutcome) -> SyncOutcome {
    match outcome {
        SyncOutcome::Failed { kind, message } => SyncOutcome::Failed {
            kind,
            message: sanitize_display(&message, made_remote::git_branch::MAX_MESSAGE_CHARS),
        },
        other => other,
    }
}

/// Git's message as shown: bounded and free of control characters, whatever
/// the server sent.
fn sound_outcome(outcome: BranchOutcome) -> BranchOutcome {
    let clean = |text: String| sanitize_display(&text, made_remote::git_branch::MAX_MESSAGE_CHARS);
    match outcome {
        BranchOutcome::DoneWithWarning { message } => BranchOutcome::DoneWithWarning {
            message: clean(message),
        },
        BranchOutcome::Refused { message } => BranchOutcome::Refused {
            message: clean(message),
        },
        BranchOutcome::Invalid { reason } => BranchOutcome::Invalid {
            reason: clean(reason),
        },
        BranchOutcome::Unavailable { reason } => BranchOutcome::Unavailable {
            reason: clean(reason),
        },
        other => other,
    }
}

fn trim_git_line(bytes: &[u8]) -> &[u8] {
    let bytes = bytes.strip_suffix(b"\n").unwrap_or(bytes);
    bytes.strip_suffix(b"\r").unwrap_or(bytes)
}

/// Newest owned attachment; equal keys keep the later snapshot row.
fn grok_newest_session(snapshot: &GrokSessionSnapshot) -> Option<&GrokSessionInfo> {
    snapshot
        .sessions
        .iter()
        .max_by_key(|session| session.opened_at)
}

/// The media kind the extension of the last segment of a remote name says.
fn remote_media_kind(path: &RemotePath) -> Option<made_explorer::media::MediaKind> {
    let name = String::from_utf8_lossy(path.as_bytes());
    name.rsplit('/')
        .next()
        .and_then(|segment| segment.rsplit_once('.'))
        .and_then(|(stem, extension)| (!stem.is_empty()).then_some(extension))
        .and_then(made_explorer::media::classify_extension)
}

/// The directory holding `path`; `None` for `/`.
fn remote_parent(path: &RemotePath) -> Option<RemotePath> {
    let bytes = path.as_bytes();
    if bytes.len() <= 1 {
        return None;
    }
    let cut = bytes.iter().rposition(|byte| *byte == b'/')?;
    RemotePath::new(if cut == 0 { &bytes[..1] } else { &bytes[..cut] }).ok()
}

fn remote_depth(path: &RemotePath, root: &RemotePath) -> usize {
    path.as_bytes()[root.as_bytes().len()..]
        .split(|b| *b == b'/')
        .filter(|part| !part.is_empty())
        .count()
}

fn remote_folder_marks(
    groups: &[RemoteGitGroup],
    root: &RemotePath,
) -> Result<HashMap<RemotePath, Vec<made_remote::git::ChangeKind>>, ProtocolError> {
    fn parent(path: &RemotePath) -> Option<RemotePath> {
        let last = path.as_bytes().iter().rposition(|b| *b == b'/')?;
        if path.as_bytes() == b"/" {
            return None;
        }
        RemotePath::new(path.as_bytes()[..last.max(1)].to_vec()).ok()
    }
    let mut marks: HashMap<RemotePath, Vec<made_remote::git::ChangeKind>> = HashMap::new();
    for row in groups.iter().flat_map(|group| &group.rows) {
        for path in std::iter::once(&row.path).chain(row.original.iter()) {
            let mut directory = if row.directory && path == &row.path {
                Some(path.clone())
            } else {
                parent(path)
            };
            while let Some(path) = directory {
                if path == *root || !path.is_within(root) {
                    break;
                }
                if !marks.contains_key(&path) && marks.len() >= MAX_TREE_ROWS {
                    return Err(ProtocolError::Limit);
                }
                let kinds = marks.entry(path.clone()).or_default();
                if !kinds.contains(&row.kind) {
                    kinds.push(row.kind);
                    kinds.sort();
                }
                directory = parent(&path);
            }
        }
    }
    Ok(marks)
}

/// Git porcelain paths are POSIX bytes relative to repository top, not host
/// paths. Only rows inside the selected remote subroot reach the presentation.
fn remote_git_groups(
    bytes: &[u8],
    top: &RemotePath,
    root: &RemotePath,
) -> Result<Vec<RemoteGitGroup>, ProtocolError> {
    use made_remote::git::ChangeKind;
    fn resolve(top: &RemotePath, root: &RemotePath, raw: &[u8]) -> Option<RemotePath> {
        if raw.is_empty() || raw.starts_with(b"/") {
            return None;
        }
        let mut bytes = top.as_bytes().to_vec();
        if bytes != b"/" {
            bytes.push(b'/');
        }
        bytes.extend_from_slice(raw);
        RemotePath::new(bytes)
            .ok()
            .filter(|path| path != root && path.is_within(root))
    }
    fn side(code: u8) -> Option<(char, ChangeKind)> {
        match code {
            b'A' => Some(('A', ChangeKind::New)),
            b'M' | b'T' => Some(('M', ChangeKind::Modified)),
            b'D' => Some(('D', ChangeKind::Deleted)),
            b'R' => Some(('R', ChangeKind::Renamed)),
            // Not `C`, which is the conflict letter.
            b'C' => Some((made_remote::git::COPY_LETTER, ChangeKind::Renamed)),
            _ => None,
        }
    }
    if !bytes.is_empty() && !bytes.ends_with(b"\0") {
        return Err(ProtocolError::Malformed);
    }
    let mut groups: [Vec<RemoteGitRow>; 4] = std::array::from_fn(|_| Vec::new());
    let mut records = bytes.split(|b| *b == 0);
    let mut count = 0usize;
    while let Some(record) = records.next() {
        if record.is_empty() {
            continue;
        }
        if record.len() < 4 || record[2] != b' ' || !record[..2].is_ascii() {
            return Err(ProtocolError::Malformed);
        }
        let index = record[0];
        let worktree = record[1];
        let original = if matches!(index, b'R' | b'C') || matches!(worktree, b'R' | b'C') {
            Some(records.next().ok_or(ProtocolError::Malformed)?)
        } else {
            None
        };
        if index == b'!' || worktree == b'!' {
            continue;
        }
        let raw = &record[3..];
        let directory = raw.ends_with(b"/");
        let raw = raw.strip_suffix(b"/").unwrap_or(raw);
        let Some(path) = resolve(top, root, raw) else {
            continue;
        };
        let original = original.and_then(|raw| resolve(top, root, raw));
        let conflict = index == b'U'
            || worktree == b'U'
            || (index == b'A' && worktree == b'A')
            || (index == b'D' && worktree == b'D');
        let mut placements = Vec::with_capacity(2);
        if conflict {
            placements.push((0, 'C', ChangeKind::Conflict));
        } else if index == b'?' && worktree == b'?' {
            placements.push((3, 'U', ChangeKind::New));
        } else {
            if let Some((letter, kind)) = side(index) {
                placements.push((1, letter, kind));
            }
            if let Some((letter, kind)) = side(worktree) {
                placements.push((2, letter, kind));
            }
        }
        for (group, letter, kind) in placements {
            count += 1;
            if count > MAX_TREE_ROWS {
                return Err(ProtocolError::Limit);
            }
            groups[group].push(RemoteGitRow {
                path: path.clone(),
                original: original.clone(),
                letter,
                kind,
                directory,
            });
        }
    }
    let titles = [
        crate::worktree::GROUP_MERGE,
        crate::worktree::GROUP_STAGED,
        crate::worktree::GROUP_CHANGES,
        crate::worktree::GROUP_UNTRACKED,
    ];
    Ok(groups
        .into_iter()
        .enumerate()
        .filter_map(|(index, mut rows)| {
            rows.sort_by(|a, b| a.path.as_bytes().cmp(b.path.as_bytes()));
            (!rows.is_empty()).then_some(RemoteGitGroup {
                title: titles[index],
                rows,
            })
        })
        .collect())
}

// ---- Open workspace browse grant, client side (SSH-12) ----------------------
//
// A screen-scoped, read-only grant on one server: folder listings, directory
// checks for the address bar and for launch, and the fixed read-only git reads
// of the launch target and the worktrees the repository reports. Like
// `RemoteWorkspace` this is a transport-independent model; `BrowseConnection`
// pumps it over one companion stdio stream without ever blocking.

use crate::open_workspace::{CountsState, GitState, LaunchKind, WorktreeItem};
use crate::remote_session::SshFailureClass;
use crate::tui::TerminalTarget;
use crate::workspace_picker::AddressError;
use made_platform::ssh_askpass::{PromptAnswer, PromptRequest};
use made_remote::kept::KeptList;
use made_remote::protocol::{
    AuthorityId, BrowseEnvelope, BrowseFrameDecoder, BrowseGrant, BrowseIdentity, BrowseOperation,
    BrowseReplyProgress, DirectoryCheck, EntryKind, ResumeCheck, MAX_SESSIONS_WIRE_BYTES,
    MAX_SESSION_CHATS,
};
use made_remote::sessions::{
    ActiveList, Conversation, DeletionStart, SessionDeletion, SessionList, SessionProgram,
    DELETE_DEADLINE,
};
use std::path::PathBuf;

/// How long one browse request may stay unanswered once it is on the wire.
/// The open request's clock is paused while an SSH prompt awaits the user.
pub const BROWSE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// How long the removal or addition of a worktree may stay unanswered: a
/// large one takes a while to delete or check out.
pub const WORKTREE_REMOVE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(600);

/// How long the deletion of a session may stay unanswered: the server's own
/// limit and the way back.
const SESSION_DELETE_TIMEOUT: std::time::Duration = DELETE_DEADLINE.saturating_add(BROWSE_TIMEOUT);

/// Most working trees one repository read shows. Later and duplicate entries
/// of the server's list are dropped; [`RemoteBrowse::git_truncated`] reports
/// the cut.
pub const MAX_WORKTREES: usize = 256;

/// Most requests waiting behind the [`MAX_IN_FLIGHT`] requests on the wire.
const MAX_QUEUED_BROWSE: usize = 1024;

/// Most frames, and bytes, one [`BrowseConnection::pump`] reads before it
/// yields to the UI; the rest waits for the next pump.
const PUMP_FRAME_BUDGET: usize = 256;
const PUMP_BYTE_BUDGET: usize = 256 * 1024;

/// The terminal target an Open workspace launch button starts on a server.
/// Never resolves a host executable.
pub fn remote_launch_target(kind: LaunchKind, authority: AuthorityId) -> TerminalTarget {
    match kind {
        LaunchKind::Tui(tui) if tui == crate::integrations::OPENCODE => {
            TerminalTarget::RemoteOpenCode { authority }
        }
        LaunchKind::Tui(tui) if tui == crate::integrations::GROK => {
            TerminalTarget::RemoteGrok { authority }
        }
        LaunchKind::Tui(tui) if tui == crate::integrations::CLAUDE_CODE => {
            TerminalTarget::RemoteClaude { authority }
        }
        LaunchKind::Tui(tui) if tui == crate::integrations::ANTIGRAVITY => {
            TerminalTarget::RemoteAntigravity { authority }
        }
        LaunchKind::Tui(tui) if tui == crate::integrations::CODEX => {
            TerminalTarget::RemoteCodex { authority }
        }
        LaunchKind::Terminal | LaunchKind::Tui(_) => TerminalTarget::RemoteShell { authority },
    }
}

/// Whether browsing may start on a server under the SSH-06 staging consent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrowseConsent {
    /// Consent for this version exists or was just given.
    Proceed,
    /// Ask with the existing consent flow before anything is written.
    Ask,
    /// Refused: nothing is staged, the reason is shown in the folder area.
    Refused(&'static str),
}

/// Decide browsing from the saved consent and the user's answer, if any.
pub fn browse_consent(consented: bool, answer: Option<bool>) -> BrowseConsent {
    match (consented, answer) {
        (true, _) | (false, Some(true)) => BrowseConsent::Proceed,
        (false, None) => BrowseConsent::Ask,
        (false, Some(false)) => BrowseConsent::Refused(
            "Browsing this server needs Made's helper there. Select the host again to approve it. Nothing was written.",
        ),
    }
}

/// Parse an address-bar path for a server: surrounding whitespace and
/// trailing separators are ignored, and it must be absolute. Existence is
/// checked on the server, never on this computer.
pub fn parse_remote_address(text: &str) -> Result<RemotePath, AddressError> {
    let text = text.trim();
    if !text.starts_with('/') {
        return Err(AddressError::NotAbsolute);
    }
    let trimmed = text.trim_end_matches('/');
    let text = if trimmed.is_empty() { "/" } else { trimmed };
    RemotePath::new(text.as_bytes().to_vec()).map_err(|_| AddressError::NotFound)
}

fn check_result(check: &DirectoryCheck) -> Result<RemotePath, AddressError> {
    match check {
        DirectoryCheck::Directory { path } => Ok(path.clone()),
        DirectoryCheck::Missing => Err(AddressError::NotFound),
        DirectoryCheck::Unreadable => Err(AddressError::NotReadable),
        DirectoryCheck::NotDirectory => Err(AddressError::NotAFolder),
    }
}

/// One folder of a remote listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteFolder {
    /// Server path; never resolved on this computer.
    pub path: RemotePath,
    /// Sanitized display name.
    pub name: String,
}

/// A finished browse result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrowseEvent {
    /// The server accepted the grant and reported its user's home: a
    /// server-side absolute readable directory, or `None` when unknown.
    Opened { home: Option<RemotePath> },
    /// The folders of `path`, capped at 1000 entries.
    Listed {
        path: RemotePath,
        folders: Vec<RemoteFolder>,
        truncated: bool,
    },
    /// The listing of `path` failed; the row stays collapsed.
    ListFailed { path: RemotePath },
    /// The address-bar path check.
    AddressChecked {
        requested: RemotePath,
        result: Result<RemotePath, AddressError>,
    },
    /// The launch-time revalidation of the effective launch path.
    LaunchChecked {
        kind: LaunchKind,
        requested: RemotePath,
        result: Result<RemotePath, AddressError>,
    },
    /// The git state of the launch target for `generation`.
    Git { generation: u64, state: GitState },
    /// Change counts of one working tree for `generation`.
    Counts {
        generation: u64,
        path: PathBuf,
        counts: CountsState,
    },
    /// The removal of the linked worktree at `path` finished.
    WorktreeRemoved {
        path: RemotePath,
        outcome: made_remote::git_worktree::WorktreeRemoval,
    },
    /// The branch list of the repository at `path`.
    Branches {
        path: RemotePath,
        read: made_remote::git_branch::BranchListRead,
    },
    /// The addition of a worktree with the new branch `name` finished.
    WorktreeAdded {
        name: String,
        outcome: made_remote::git_worktree::WorktreeAddition,
    },
    /// The recent sessions of the server's user; `None` when the server did
    /// not send a list that passes [`SessionList::is_valid`].
    Sessions { list: Option<SessionList> },
    /// What is active on the server; `None` when no usable answer came.
    ActiveSessions {
        program: SessionProgram,
        list: Option<ActiveList>,
    },
    /// The sessions that go on on the server without the Made that opened
    /// them; `None` when no usable answer came.
    KeptSessions { list: Option<KeptList> },
    /// The user ended the kept session of row `key`, or it did not end.
    KeptEnded {
        key: crate::recent_sessions::SessionKey,
        ended: bool,
    },
    /// The check right before session `id` of `program` is resumed; `None`
    /// when the server did not answer it.
    ResumeChecked {
        program: SessionProgram,
        id: String,
        path: RemotePath,
        result: Option<ResumeCheck>,
    },
    /// The deletion of session `id` of `program` ended.
    SessionDeleted {
        program: SessionProgram,
        id: String,
        outcome: SessionDeletion,
    },
    /// The grant ended; no tab was affected.
    Ended,
}

/// Lifecycle of the grant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowsePhase {
    Opening,
    Open,
    Closing,
    Ended,
}

#[derive(Debug, Clone)]
enum BrowsePurpose {
    Open,
    Close,
    List(RemotePath),
    Address(RemotePath),
    Launch(LaunchKind, RemotePath),
    Toplevel(u64),
    Worktrees(u64),
    WorktreeCheck(u64, usize),
    Status(u64, PathBuf),
    RemoveWorktree(RemotePath),
    BranchList(RemotePath),
    AddWorktree(String),
    Sessions,
    ActiveSessions(SessionProgram),
    KeptSessions,
    EndKept(crate::recent_sessions::SessionKey),
    Resume(SessionProgram, String, RemotePath),
    DeleteSession(SessionProgram, String),
}

impl BrowsePurpose {
    /// How long a request may stay on the wire.
    fn timeout(&self) -> std::time::Duration {
        match self {
            Self::RemoveWorktree(_) | Self::AddWorktree(_) => WORKTREE_REMOVE_TIMEOUT,
            Self::DeleteSession(..) | Self::EndKept(_) => SESSION_DELETE_TIMEOUT,
            _ => BROWSE_TIMEOUT,
        }
    }
}

struct BrowsePending {
    request: BrowseEnvelope,
    progress: BrowseReplyProgress,
    purpose: BrowsePurpose,
    sent: Instant,
    data: Vec<u8>,
    entries: Vec<DirectoryEntry>,
    truncated: bool,
}

struct GitSequence {
    generation: u64,
    target: RemotePath,
    toplevel: Option<RemotePath>,
    worktrees: Vec<WorktreeItem>,
    bare_main: bool,
    checks: usize,
    truncated: bool,
}

/// The client side of one screen-scoped browse grant.
pub struct RemoteBrowse {
    identity: BrowseIdentity,
    phase: BrowsePhase,
    next_id: u64,
    root: Option<RemotePath>,
    outbox: VecDeque<BrowseEnvelope>,
    /// Requests on the wire, at most [`MAX_IN_FLIGHT`].
    pending: Vec<BrowsePending>,
    /// Requests waiting for a free in-flight slot, in order.
    queued: VecDeque<BrowsePending>,
    git: Option<GitSequence>,
    open_paused: bool,
}

impl std::fmt::Debug for RemoteBrowse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemoteBrowse")
            .field("phase", &self.phase)
            .field("pending", &self.pending.len())
            .finish()
    }
}

impl RemoteBrowse {
    /// Start a grant with a fresh random capability; its first frame is
    /// `BrowseOpen`.
    pub fn open(authority: AuthorityId, epoch: u64) -> Result<Self, ProtocolError> {
        let identity = BrowseIdentity {
            authority,
            grant: BrowseGrant::random()?,
            epoch,
        };
        identity.validate()?;
        let mut browse = Self {
            identity,
            phase: BrowsePhase::Opening,
            next_id: 1,
            root: None,
            outbox: VecDeque::new(),
            pending: Vec::new(),
            queued: VecDeque::new(),
            git: None,
            open_paused: false,
        };
        browse.send(BrowseOperation::BrowseOpen, BrowsePurpose::Open)?;
        Ok(browse)
    }

    pub fn identity(&self) -> &BrowseIdentity {
        &self.identity
    }

    pub fn phase(&self) -> BrowsePhase {
        self.phase
    }

    /// Unanswered requests: on the wire or waiting for a slot.
    pub fn pending_count(&self) -> usize {
        self.pending.len() + self.queued.len()
    }

    /// Whether the current repository read listed more than
    /// [`MAX_WORKTREES`] distinct working trees.
    pub fn git_truncated(&self) -> bool {
        self.git.as_ref().is_some_and(|sequence| sequence.truncated)
    }

    /// Pause the open request's [`BROWSE_TIMEOUT`] while an SSH prompt awaits
    /// the user. Resuming gives the open request a fresh window.
    pub fn pause_open_timeout(&mut self, paused: bool) {
        if self.open_paused && !paused {
            let now = Instant::now();
            for pending in &mut self.pending {
                if matches!(pending.purpose, BrowsePurpose::Open) {
                    pending.sent = now;
                }
            }
        }
        self.open_paused = paused;
    }

    /// The next frame to write to the companion, in order.
    pub fn next_frame(&mut self) -> Option<BrowseEnvelope> {
        self.outbox.pop_front()
    }

    /// Whether a frame waits to be written.
    pub fn has_unsent(&self) -> bool {
        !self.outbox.is_empty()
    }

    /// The tree root; listings outside it are stale and dropped.
    pub fn set_root(&mut self, root: RemotePath) {
        self.root = Some(root);
    }

    /// List the folders of `path`.
    pub fn list(&mut self, path: RemotePath) -> Result<u64, ProtocolError> {
        self.send(
            BrowseOperation::BrowseList { path: path.clone() },
            BrowsePurpose::List(path),
        )
    }

    /// Check an address-bar path on the server.
    pub fn check_address(&mut self, path: RemotePath) -> Result<u64, ProtocolError> {
        self.send(
            BrowseOperation::BrowseCheck { path: path.clone() },
            BrowsePurpose::Address(path),
        )
    }

    /// Revalidate the effective launch path on the server before `kind`
    /// starts.
    pub fn check_launch(
        &mut self,
        kind: LaunchKind,
        path: RemotePath,
    ) -> Result<u64, ProtocolError> {
        self.send(
            BrowseOperation::BrowseCheck { path: path.clone() },
            BrowsePurpose::Launch(kind, path),
        )
    }

    /// Read the git state of `target` for `generation`, superseding any
    /// earlier read: its late replies are dropped and it issues nothing more.
    pub fn read_git(&mut self, generation: u64, target: RemotePath) -> Result<(), ProtocolError> {
        self.git = Some(GitSequence {
            generation,
            target: target.clone(),
            toplevel: None,
            worktrees: Vec::new(),
            bare_main: false,
            checks: 0,
            truncated: false,
        });
        // Waiting reads of a superseded sequence are never sent.
        self.queued
            .retain(|pending| git_generation(&pending.purpose).is_none_or(|g| g == generation));
        self.git_read(
            target,
            GitRead::ShowToplevel,
            BrowsePurpose::Toplevel(generation),
        )?;
        Ok(())
    }

    /// Remove the linked worktree at `worktree` of the repository at
    /// `directory`, after the user confirmed it.
    pub fn remove_linked_worktree(
        &mut self,
        directory: RemotePath,
        worktree: RemotePath,
    ) -> Result<u64, ProtocolError> {
        self.send(
            BrowseOperation::BrowseWorktreeRemove {
                path: directory,
                worktree: worktree.clone(),
            },
            BrowsePurpose::RemoveWorktree(worktree),
        )
    }

    /// Read the recent sessions of `programs`. At most one read is
    /// unanswered: another request while it runs is dropped.
    pub fn read_sessions(&mut self, programs: Vec<SessionProgram>) -> Result<(), ProtocolError> {
        self.read_sessions_with_chats(programs, Vec::new())
    }

    /// The same, also those of `chats`, which the user began in the chat.
    pub fn read_sessions_with_chats(
        &mut self,
        programs: Vec<SessionProgram>,
        mut chats: Vec<Conversation>,
    ) -> Result<(), ProtocolError> {
        chats.truncate(MAX_SESSION_CHATS);
        let is_read = |pending: &BrowsePending| matches!(pending.purpose, BrowsePurpose::Sessions);
        if self.pending.iter().any(is_read) || self.queued.iter().any(is_read) {
            return Ok(());
        }
        self.send(
            BrowseOperation::BrowseSessions { programs, chats },
            BrowsePurpose::Sessions,
        )
        .map(|_| ())
    }

    /// Ask which sessions go on without a Made, and which of `programs` are
    /// active, each program on its own so that none waits for another, unless
    /// a question waits for its answer.
    pub fn read_active(&mut self, programs: &[SessionProgram]) -> Result<(), ProtocolError> {
        if self.is_reading_active() {
            return Ok(());
        }
        for program in programs {
            self.send(
                BrowseOperation::BrowseActiveSessions { program: *program },
                BrowsePurpose::ActiveSessions(*program),
            )?;
        }
        if !self.awaits(|purpose| matches!(purpose, BrowsePurpose::KeptSessions)) {
            self.send(
                BrowseOperation::BrowseKeptSessions,
                BrowsePurpose::KeptSessions,
            )?;
        }
        Ok(())
    }

    /// Whether an answer about active sessions is still to come.
    pub fn is_reading_active(&self) -> bool {
        self.awaits(|purpose| matches!(purpose, BrowsePurpose::ActiveSessions(_)))
    }

    fn awaits(&self, wanted: impl Fn(&BrowsePurpose) -> bool) -> bool {
        let mut all = self.pending.iter().chain(&self.queued);
        all.any(|pending| wanted(&pending.purpose))
    }

    /// Check on the server that session `id` of `program` can be resumed in
    /// `path`, right before it is.
    pub fn check_resume(
        &mut self,
        program: SessionProgram,
        id: String,
        path: RemotePath,
    ) -> Result<u64, ProtocolError> {
        self.send(
            BrowseOperation::BrowseResumeCheck {
                program,
                path: path.clone(),
            },
            BrowsePurpose::Resume(program, id, path),
        )
    }

    /// End the terminal `kept` of row `key`, which goes on without a Made.
    pub(crate) fn end_kept(
        &mut self,
        kept: &made_remote::kept::KeptSession,
        key: crate::recent_sessions::SessionKey,
    ) -> Result<u64, ProtocolError> {
        self.send(
            BrowseOperation::BrowseKeptEnd {
                tab: kept.tab.clone(),
                epoch: kept.epoch,
            },
            BrowsePurpose::EndKept(key),
        )
    }

    /// Whether the answer to a session deletion is still to come, or to the
    /// end of a terminal.
    pub fn is_deleting_session(&self) -> bool {
        self.awaits(|purpose| {
            matches!(
                purpose,
                BrowsePurpose::DeleteSession(..) | BrowsePurpose::EndKept(_)
            )
        })
    }

    /// Delete session `id` of `program`, which the user confirmed, after
    /// stopping it as `start` says. The server
    /// answers it beside the other requests.
    pub fn delete_session(
        &mut self,
        program: SessionProgram,
        id: String,
        start: DeletionStart,
    ) -> Result<u64, ProtocolError> {
        self.send(
            BrowseOperation::BrowseSessionDelete {
                program,
                id: id.clone(),
                start,
            },
            BrowsePurpose::DeleteSession(program, id),
        )
    }

    /// Read the branch list of the repository at `directory` for the New
    /// worktree form.
    pub fn read_branches(&mut self, directory: RemotePath) -> Result<u64, ProtocolError> {
        self.send(
            BrowseOperation::BrowseBranchList {
                path: directory.clone(),
            },
            BrowsePurpose::BranchList(directory),
        )
    }

    /// Add a worktree with the new branch `name` at `base` to the repository
    /// at `directory`; the server derives its path.
    pub fn add_worktree(
        &mut self,
        directory: RemotePath,
        name: String,
        base: made_remote::git_worktree::WorktreeBase,
    ) -> Result<u64, ProtocolError> {
        self.send(
            BrowseOperation::BrowseWorktreeAdd {
                path: directory,
                name: name.clone(),
                base,
            },
            BrowsePurpose::AddWorktree(name),
        )
    }

    /// End the grant with the server; pending results are dropped.
    pub fn close(&mut self) {
        if matches!(self.phase, BrowsePhase::Opening | BrowsePhase::Open) {
            self.pending.clear();
            self.queued.clear();
            self.outbox.clear();
            self.git = None;
            if self
                .send(BrowseOperation::BrowseClose, BrowsePurpose::Close)
                .is_ok()
            {
                self.phase = BrowsePhase::Closing;
            } else {
                self.end();
            }
        }
    }

    /// The transport ended or the host changed: drop everything at once.
    pub fn end(&mut self) {
        self.phase = BrowsePhase::Ended;
        self.pending.clear();
        self.queued.clear();
        self.outbox.clear();
        self.git = None;
    }

    /// When [`Self::expire`] next fails a request, if nothing answers it:
    /// the same rules, as a deadline.
    pub fn next_expiry(&self) -> Option<Instant> {
        let is_removal = |pending: &&BrowsePending| {
            matches!(
                pending.purpose,
                BrowsePurpose::RemoveWorktree(_) | BrowsePurpose::AddWorktree(_)
            )
        };
        // While a worktree write runs, nothing else ages.
        if self.pending.iter().any(|pending| is_removal(&pending)) {
            return self
                .pending
                .iter()
                .filter(is_removal)
                .map(|pending| pending.sent + WORKTREE_REMOVE_TIMEOUT)
                .min();
        }
        self.pending
            .iter()
            .filter(|pending| !(self.open_paused && matches!(pending.purpose, BrowsePurpose::Open)))
            .map(|pending| pending.sent + pending.purpose.timeout())
            .min()
    }

    /// Fail every request on the wire for [`BROWSE_TIMEOUT`] at `now`, except
    /// the open request while its timeout is paused. Waiting requests do not
    /// age; freed slots send the next ones. The server answers in order, so
    /// while a worktree is being removed or added nothing else ages, and that
    /// write itself has [`WORKTREE_REMOVE_TIMEOUT`].
    pub fn expire(&mut self, now: Instant) -> Vec<BrowseEvent> {
        let mut events = Vec::new();
        let is_removal = |pending: &BrowsePending| {
            matches!(
                pending.purpose,
                BrowsePurpose::RemoveWorktree(_) | BrowsePurpose::AddWorktree(_)
            )
        };
        if self.pending.iter().any(is_removal) {
            for pending in self.pending.iter_mut().filter(|p| !is_removal(p)) {
                pending.sent = now;
            }
        }
        let mut index = 0;
        while index < self.pending.len() {
            let paused =
                self.open_paused && matches!(self.pending[index].purpose, BrowsePurpose::Open);
            let limit = self.pending[index].purpose.timeout();
            if !paused && now.saturating_duration_since(self.pending[index].sent) >= limit {
                let pending = self.pending.remove(index);
                self.fail(pending.purpose, &mut events);
            } else {
                index += 1;
            }
        }
        self.release();
        events
    }

    /// Apply one reply. A reply for no pending request, or under another
    /// grant, authority or epoch, is rejected without changing state.
    pub fn accept(&mut self, reply: BrowseEnvelope) -> Result<Vec<BrowseEvent>, ProtocolError> {
        let index = self
            .pending
            .iter()
            .position(|pending| pending.request.request_id == reply.request_id)
            .ok_or(ProtocolError::UnexpectedResponse)?;
        reply.validate_reply(&self.pending[index].request)?;
        let mut events = Vec::new();
        let accepted = self.pending[index].progress.accept(&reply);
        if accepted.is_err() || matches!(reply.operation, BrowseOperation::Error { .. }) {
            let pending = self.pending.remove(index);
            self.release();
            self.fail(pending.purpose, &mut events);
            return Ok(events);
        }
        let pending = &mut self.pending[index];
        match &reply.operation {
            BrowseOperation::BrowseListed {
                entries, truncated, ..
            } => {
                pending.entries.extend(entries.iter().cloned());
                pending.truncated = *truncated;
            }
            BrowseOperation::BrowseGitResult { data, .. }
            | BrowseOperation::BrowseBranchListResult { data, .. }
            | BrowseOperation::BrowseSessionsResult { data, .. } => {
                pending.data.extend_from_slice(data.as_bytes());
            }
            _ => {}
        }
        if !pending.progress.is_done() {
            return Ok(events);
        }
        let pending = self.pending.remove(index);
        self.release();
        self.complete(pending, &reply.operation, &mut events);
        Ok(events)
    }

    fn send(
        &mut self,
        operation: BrowseOperation,
        purpose: BrowsePurpose,
    ) -> Result<u64, ProtocolError> {
        let allowed = match purpose {
            BrowsePurpose::Open => self.phase == BrowsePhase::Opening && self.next_id == 1,
            _ => matches!(self.phase, BrowsePhase::Opening | BrowsePhase::Open),
        };
        if !allowed {
            return Err(ProtocolError::UnexpectedResponse);
        }
        if self.queued.len() >= MAX_QUEUED_BROWSE {
            return Err(ProtocolError::Limit);
        }
        let id = self.next_id;
        let request = BrowseEnvelope::new(self.identity.clone(), id, operation);
        let progress = BrowseReplyProgress::new(request.clone())?;
        self.next_id += 1;
        self.queued.push_back(BrowsePending {
            request,
            progress,
            purpose,
            sent: Instant::now(),
            data: Vec::new(),
            entries: Vec::new(),
            truncated: false,
        });
        self.release();
        Ok(id)
    }

    /// Move waiting requests onto the wire, in order, while fewer than
    /// [`MAX_IN_FLIGHT`] are unanswered. At most one git read is on the wire:
    /// the server runs them one after another, so a waiting read would
    /// otherwise age behind slow ones. Listings and checks pass a waiting git
    /// read. A waiting read of a superseded git sequence is dropped unsent.
    /// The timeout starts here.
    fn release(&mut self) {
        let current = self.git.as_ref().map(|sequence| sequence.generation);
        let mut git_busy = self
            .pending
            .iter()
            .any(|pending| is_git_read(&pending.purpose));
        let mut index = 0;
        while self.pending.len() < MAX_IN_FLIGHT && index < self.queued.len() {
            let purpose = &self.queued[index].purpose;
            if git_generation(purpose).is_some_and(|g| Some(g) != current) {
                self.queued.remove(index);
                continue;
            }
            let git = is_git_read(purpose);
            if git && git_busy {
                index += 1;
                continue;
            }
            git_busy |= git;
            let Some(mut next) = self.queued.remove(index) else {
                return;
            };
            next.sent = Instant::now();
            self.outbox.push_back(next.request.clone());
            self.pending.push(next);
        }
    }

    fn git_read(
        &mut self,
        path: RemotePath,
        command: GitRead,
        purpose: BrowsePurpose,
    ) -> Result<u64, ProtocolError> {
        self.send(BrowseOperation::BrowseGitRead { path, command }, purpose)
    }

    fn current_git(&mut self, generation: u64) -> Option<&mut GitSequence> {
        self.git
            .as_mut()
            .filter(|sequence| sequence.generation == generation)
    }

    fn complete(
        &mut self,
        pending: BrowsePending,
        operation: &BrowseOperation,
        events: &mut Vec<BrowseEvent>,
    ) {
        match pending.purpose {
            BrowsePurpose::Open => {
                self.phase = BrowsePhase::Open;
                let home = match operation {
                    BrowseOperation::BrowseOpened { home } => home.clone(),
                    _ => None,
                };
                events.push(BrowseEvent::Opened { home });
            }
            BrowsePurpose::Close => {
                self.end();
                events.push(BrowseEvent::Ended);
            }
            BrowsePurpose::RemoveWorktree(path) => {
                let BrowseOperation::BrowseWorktreeRemoved { outcome, .. } = operation else {
                    return self.fail(BrowsePurpose::RemoveWorktree(path), events);
                };
                events.push(BrowseEvent::WorktreeRemoved {
                    path,
                    outcome: outcome.clone(),
                });
            }
            BrowsePurpose::AddWorktree(name) => {
                let BrowseOperation::BrowseWorktreeAdded { outcome, .. } = operation else {
                    return self.fail(BrowsePurpose::AddWorktree(name), events);
                };
                events.push(BrowseEvent::WorktreeAdded {
                    name,
                    outcome: outcome.clone(),
                });
            }
            BrowsePurpose::BranchList(path) => {
                match made_remote::protocol::decode_structured::<
                    made_remote::git_branch::BranchListRead,
                >(&pending.data, MAX_BRANCH_WIRE_BYTES)
                {
                    Ok(read) => events.push(BrowseEvent::Branches { path, read }),
                    Err(_) => self.fail(BrowsePurpose::BranchList(path), events),
                }
            }
            BrowsePurpose::Sessions => {
                let list = made_remote::protocol::decode_structured::<SessionList>(
                    &pending.data,
                    MAX_SESSIONS_WIRE_BYTES,
                )
                .ok()
                .filter(SessionList::is_valid);
                events.push(BrowseEvent::Sessions { list });
            }
            BrowsePurpose::ActiveSessions(program) => {
                let list = made_remote::protocol::decode_structured::<ActiveList>(
                    &pending.data,
                    MAX_SESSIONS_WIRE_BYTES,
                )
                .ok()
                .filter(ActiveList::is_valid);
                events.push(BrowseEvent::ActiveSessions { program, list });
            }
            BrowsePurpose::KeptSessions => {
                let list = made_remote::protocol::decode_structured::<KeptList>(
                    &pending.data,
                    MAX_SESSIONS_WIRE_BYTES,
                )
                .ok()
                .filter(KeptList::is_valid);
                events.push(BrowseEvent::KeptSessions { list });
            }
            BrowsePurpose::EndKept(key) => {
                let ended = matches!(
                    operation,
                    BrowseOperation::BrowseKeptEnded { ended: true, .. }
                );
                events.push(BrowseEvent::KeptEnded { key, ended });
            }
            BrowsePurpose::Resume(program, id, path) => {
                let result = match operation {
                    BrowseOperation::BrowseResumeChecked { result, .. } => Some(*result),
                    _ => None,
                };
                events.push(BrowseEvent::ResumeChecked {
                    program,
                    id,
                    path,
                    result,
                });
            }
            BrowsePurpose::DeleteSession(program, id) => {
                let BrowseOperation::BrowseSessionDeleted { outcome, .. } = operation else {
                    return self.fail(BrowsePurpose::DeleteSession(program, id), events);
                };
                events.push(BrowseEvent::SessionDeleted {
                    program,
                    id,
                    outcome: *outcome,
                });
            }
            BrowsePurpose::List(path) => {
                if !self.root.as_ref().is_some_and(|root| path.is_within(root)) {
                    return;
                }
                let folders = pending
                    .entries
                    .iter()
                    .filter(|entry| entry.kind == EntryKind::Directory)
                    .map(|entry| RemoteFolder {
                        path: entry.path.clone(),
                        name: crate::sanitize::sanitize_display(
                            &String::from_utf8_lossy(remote_name(&entry.path)),
                            255,
                        ),
                    })
                    .collect();
                events.push(BrowseEvent::Listed {
                    path,
                    folders,
                    truncated: pending.truncated,
                });
            }
            BrowsePurpose::Address(_) | BrowsePurpose::Launch(..) => {
                let BrowseOperation::BrowseChecked { result, .. } = operation else {
                    return self.fail(pending.purpose, events);
                };
                let result = check_result(result);
                events.push(match pending.purpose {
                    BrowsePurpose::Launch(kind, requested) => BrowseEvent::LaunchChecked {
                        kind,
                        requested,
                        result,
                    },
                    BrowsePurpose::Address(requested) => {
                        BrowseEvent::AddressChecked { requested, result }
                    }
                    _ => return,
                });
            }
            BrowsePurpose::Toplevel(generation) => {
                let toplevel = std::str::from_utf8(&pending.data)
                    .ok()
                    .map(str::trim)
                    .and_then(|text| RemotePath::new(text.as_bytes().to_vec()).ok());
                let Some(toplevel) = toplevel else {
                    return self.fail(pending.purpose, events);
                };
                let Some(sequence) = self.current_git(generation) else {
                    return;
                };
                sequence.toplevel = Some(toplevel);
                let target = sequence.target.clone();
                if self
                    .git_read(
                        target,
                        GitRead::WorktreeList,
                        BrowsePurpose::Worktrees(generation),
                    )
                    .is_err()
                {
                    self.fail(BrowsePurpose::Worktrees(generation), events);
                }
            }
            BrowsePurpose::Worktrees(generation) => {
                let listed = String::from_utf8_lossy(&pending.data);
                let entries = made_remote::git::parse_worktree_entries(&listed);
                let bare_main = made_remote::git::first_worktree_is_bare(&listed);
                let Some(sequence) = self.current_git(generation) else {
                    return;
                };
                sequence.bare_main = bare_main;
                let toplevel = sequence.toplevel.clone();
                // Distinct paths only, at most `MAX_WORKTREES`, in list order.
                let mut seen = HashSet::new();
                let mut truncated = false;
                let mut items: Vec<(WorktreeItem, Option<RemotePath>)> = Vec::new();
                for entry in &entries {
                    let Some(remote) = entry
                        .path
                        .to_str()
                        .and_then(|text| RemotePath::new(text.as_bytes().to_vec()).ok())
                    else {
                        continue;
                    };
                    let Some(path) = remote_path_buf(&remote) else {
                        continue;
                    };
                    if !seen.insert(path.clone()) {
                        continue;
                    }
                    if items.len() == MAX_WORKTREES {
                        truncated = true;
                        break;
                    }
                    items.push((
                        WorktreeItem {
                            path,
                            label: entry.head_label(),
                            missing: entry.missing,
                            counts: CountsState::Pending,
                        },
                        (!entry.missing).then_some(remote),
                    ));
                }
                if !items
                    .iter()
                    .any(|(_, remote)| remote.is_some() && *remote == toplevel)
                {
                    let Some(top) = toplevel.as_ref().and_then(remote_path_buf) else {
                        return self.fail(BrowsePurpose::Toplevel(generation), events);
                    };
                    items = vec![(
                        WorktreeItem {
                            path: top,
                            label: None,
                            missing: false,
                            counts: CountsState::Pending,
                        },
                        None,
                    )];
                }
                let sequence = self.current_git(generation).expect("current sequence");
                sequence.truncated = truncated;
                sequence.worktrees = items.iter().map(|(item, _)| item.clone()).collect();
                let checks: Vec<(usize, RemotePath)> = items
                    .into_iter()
                    .enumerate()
                    .filter_map(|(index, (_, remote))| Some((index, remote?)))
                    .collect();
                sequence.checks = checks.len();
                if checks.is_empty() {
                    return self.publish_git(generation, events);
                }
                for (index, path) in checks {
                    if self
                        .send(
                            BrowseOperation::BrowseCheck { path },
                            BrowsePurpose::WorktreeCheck(generation, index),
                        )
                        .is_err()
                    {
                        self.fail(BrowsePurpose::WorktreeCheck(generation, index), events);
                    }
                }
            }
            BrowsePurpose::WorktreeCheck(generation, _) => {
                let usable = matches!(
                    operation,
                    BrowseOperation::BrowseChecked {
                        result: DirectoryCheck::Directory { .. },
                        ..
                    }
                );
                if !usable {
                    return self.fail(pending.purpose, events);
                }
                let Some(sequence) = self.current_git(generation) else {
                    return;
                };
                sequence.checks = sequence.checks.saturating_sub(1);
                if sequence.checks == 0 {
                    self.publish_git(generation, events);
                }
            }
            BrowsePurpose::Status(generation, path) => {
                if self.current_git(generation).is_none() {
                    return;
                }
                let records = made_remote::git::parse_porcelain_v1_z(&pending.data);
                events.push(BrowseEvent::Counts {
                    generation,
                    path,
                    counts: CountsState::Ready(made_remote::git::ChangeCounts::from_records(
                        &records,
                    )),
                });
            }
        }
    }

    fn fail(&mut self, purpose: BrowsePurpose, events: &mut Vec<BrowseEvent>) {
        match purpose {
            BrowsePurpose::Open | BrowsePurpose::Close => {
                self.end();
                events.push(BrowseEvent::Ended);
            }
            BrowsePurpose::List(path) => {
                if self.root.as_ref().is_some_and(|root| path.is_within(root)) {
                    events.push(BrowseEvent::ListFailed { path });
                }
            }
            BrowsePurpose::RemoveWorktree(path) => events.push(BrowseEvent::WorktreeRemoved {
                path,
                outcome: made_remote::git_worktree::WorktreeRemoval::Unavailable {
                    reason: "The server did not say whether it deleted the worktree.".to_owned(),
                },
            }),
            BrowsePurpose::AddWorktree(name) => events.push(BrowseEvent::WorktreeAdded {
                name,
                outcome: made_remote::git_worktree::WorktreeAddition::Unavailable {
                    reason: "The server did not say whether it created the worktree.".to_owned(),
                },
            }),
            BrowsePurpose::BranchList(path) => events.push(BrowseEvent::Branches {
                path,
                read: made_remote::git_branch::BranchListRead::Unavailable {
                    reason: "The server did not send the branch list.".to_owned(),
                },
            }),
            BrowsePurpose::Sessions => events.push(BrowseEvent::Sessions { list: None }),
            BrowsePurpose::KeptSessions => {
                events.push(BrowseEvent::KeptSessions { list: None });
            }
            BrowsePurpose::ActiveSessions(program) => {
                events.push(BrowseEvent::ActiveSessions {
                    program,
                    list: None,
                });
            }
            BrowsePurpose::EndKept(key) => {
                events.push(BrowseEvent::KeptEnded { key, ended: false });
            }
            BrowsePurpose::Resume(program, id, path) => events.push(BrowseEvent::ResumeChecked {
                program,
                id,
                path,
                result: None,
            }),
            BrowsePurpose::DeleteSession(program, id) => {
                events.push(BrowseEvent::SessionDeleted {
                    program,
                    id,
                    outcome: SessionDeletion::NoAnswer,
                });
            }
            BrowsePurpose::Address(requested) => events.push(BrowseEvent::AddressChecked {
                requested,
                result: Err(AddressError::NotReadable),
            }),
            BrowsePurpose::Launch(kind, requested) => events.push(BrowseEvent::LaunchChecked {
                kind,
                requested,
                result: Err(AddressError::NotReadable),
            }),
            BrowsePurpose::Toplevel(generation) => {
                if self.current_git(generation).is_some() {
                    self.git = None;
                    events.push(BrowseEvent::Git {
                        generation,
                        state: GitState::NoRepository,
                    });
                }
            }
            BrowsePurpose::Worktrees(generation) => {
                // Without a list the working tree itself is the only item.
                let Some(top) = self
                    .current_git(generation)
                    .and_then(|sequence| sequence.toplevel.as_ref())
                    .and_then(remote_path_buf)
                else {
                    return;
                };
                let sequence = self.current_git(generation).expect("current sequence");
                sequence.worktrees = vec![WorktreeItem {
                    path: top,
                    label: None,
                    missing: false,
                    counts: CountsState::Pending,
                }];
                self.publish_git(generation, events);
            }
            BrowsePurpose::WorktreeCheck(generation, index) => {
                let Some(sequence) = self.current_git(generation) else {
                    return;
                };
                if let Some(item) = sequence.worktrees.get_mut(index) {
                    item.missing = true;
                }
                sequence.checks = sequence.checks.saturating_sub(1);
                if sequence.checks == 0 {
                    self.publish_git(generation, events);
                }
            }
            BrowsePurpose::Status(generation, path) => {
                if self.current_git(generation).is_some() {
                    events.push(BrowseEvent::Counts {
                        generation,
                        path,
                        counts: CountsState::Failed,
                    });
                }
            }
        }
    }

    /// Publish the repository state, then read the counts of every listed
    /// worktree when the target is a top level, else of
    /// the working tree that contains the target.
    fn publish_git(&mut self, generation: u64, events: &mut Vec<BrowseEvent>) {
        let Some(sequence) = self.current_git(generation) else {
            return;
        };
        let Some(toplevel) = sequence.toplevel.as_ref().and_then(remote_path_buf) else {
            return;
        };
        let target = remote_path_buf(&sequence.target);
        let worktrees = sequence.worktrees.clone();
        let bare_main = sequence.bare_main;
        let counted: Vec<PathBuf> = if Some(&toplevel) == target.as_ref() && !worktrees.is_empty() {
            worktrees
                .iter()
                .filter(|item| !item.missing)
                .map(|item| item.path.clone())
                .collect()
        } else {
            vec![toplevel.clone()]
        };
        events.push(BrowseEvent::Git {
            generation,
            state: GitState::Repository {
                toplevel,
                worktrees,
                counts: CountsState::Pending,
                bare_main,
            },
        });
        for path in counted {
            let Some(remote) = path
                .to_str()
                .and_then(|text| RemotePath::new(text.as_bytes().to_vec()).ok())
            else {
                continue;
            };
            if self
                .git_read(
                    remote,
                    GitRead::Status,
                    BrowsePurpose::Status(generation, path.clone()),
                )
                .is_err()
            {
                self.fail(BrowsePurpose::Status(generation, path), events);
            }
        }
    }
}

/// Whether a request runs git rather than checks a directory.
fn is_git_read(purpose: &BrowsePurpose) -> bool {
    matches!(
        purpose,
        BrowsePurpose::Toplevel(_)
            | BrowsePurpose::Worktrees(_)
            | BrowsePurpose::Status(..)
            | BrowsePurpose::RemoveWorktree(_)
            | BrowsePurpose::BranchList(_)
            | BrowsePurpose::AddWorktree(_)
    )
}

/// The git sequence a request belongs to, if any.
fn git_generation(purpose: &BrowsePurpose) -> Option<u64> {
    match purpose {
        BrowsePurpose::Toplevel(generation)
        | BrowsePurpose::Worktrees(generation)
        | BrowsePurpose::WorktreeCheck(generation, _)
        | BrowsePurpose::Status(generation, _) => Some(*generation),
        _ => None,
    }
}

fn remote_name(path: &RemotePath) -> &[u8] {
    let bytes = path.as_bytes();
    bytes
        .iter()
        .rposition(|byte| *byte == b'/')
        .map_or(bytes, |index| &bytes[index + 1..])
}

fn remote_path_buf(path: &RemotePath) -> Option<PathBuf> {
    crate::open_workspace::remote_key(path)
}

/// Pumps one [`RemoteBrowse`] over the companion's stdio stream. Every call
/// returns at once: writes are queued by the stream and reads are polled.
pub struct BrowseConnection<S> {
    stream: S,
    decoder: BrowseFrameDecoder,
    browse: RemoteBrowse,
    /// An encoded frame the stream refused with `WouldBlock`; written first
    /// on the next pump.
    unwritten: Option<Vec<u8>>,
    /// The last pump stopped at its budget with data possibly still queued.
    backlog: bool,
    end_failure: Option<SshFailureClass>,
}

impl<S: made_remote::client::ClientStream> BrowseConnection<S> {
    /// Pump `browse` over `stream`, whose companion header is already written.
    pub fn new(stream: S, browse: RemoteBrowse) -> Self {
        Self {
            stream,
            decoder: BrowseFrameDecoder::new(),
            browse,
            unwritten: None,
            backlog: false,
            end_failure: None,
        }
    }

    /// Whether the last pump left work nothing will announce: replies its
    /// budget left queued, or a frame the stream could not take yet. The
    /// owner pumps again soon.
    pub fn wants_pump(&self) -> bool {
        self.browse.phase() != BrowsePhase::Ended && (self.backlog || self.unwritten.is_some())
    }

    /// Whether a request was queued since the last pump and the next pump
    /// writes it at once. Nothing announces it: the owner pumps again soon.
    pub fn has_unsent(&self) -> bool {
        self.browse.phase() != BrowsePhase::Ended
            && self.unwritten.is_none()
            && self.browse.has_unsent()
    }

    /// When the earliest request on the wire times out, which no data
    /// announces: the owner pumps again then.
    pub fn next_deadline(&self) -> Option<Instant> {
        self.browse.next_expiry()
    }

    /// Why the transport ended the grant, when SSH reported a failure: the
    /// same classification as the connection test, so a changed host key is
    /// [`SshFailureClass::ChangedHostKey`]. `None` while running and after a
    /// plain end (close, end of stream, protocol error or timeout).
    pub fn end_failure(&self) -> Option<SshFailureClass> {
        self.end_failure
    }

    /// The transport's next interactive SSH prompt. While it awaits the user
    /// the open request does not time out.
    pub fn poll_prompt(&mut self) -> Option<PromptRequest> {
        let prompt = self.stream.poll_prompt();
        if prompt.is_some() {
            self.browse.pause_open_timeout(true);
        }
        prompt
    }

    /// Answer (or, with `None`, cancel) prompt `id`; the open request's
    /// timeout resumes with a fresh window.
    pub fn answer_prompt(&mut self, id: u64, answer: Option<PromptAnswer>) -> std::io::Result<()> {
        self.browse.pause_open_timeout(false);
        self.stream.answer_prompt(id, answer)
    }

    pub fn browse(&self) -> &RemoteBrowse {
        &self.browse
    }

    pub fn browse_mut(&mut self) -> &mut RemoteBrowse {
        &mut self.browse
    }

    /// The transport, for answering its interactive SSH prompts.
    pub fn stream_mut(&mut self) -> &mut S {
        &mut self.stream
    }

    /// Write queued frames, apply the replies received so far, up to a
    /// per-pump budget, and expire stalled requests. A frame the stream
    /// cannot take yet is retried on the next pump. Malformed or foreign
    /// replies are discarded; a broken stream ends the grant only.
    pub fn pump(&mut self, now: Instant) -> Vec<BrowseEvent> {
        let mut events = Vec::new();
        self.backlog = false;
        if self.browse.phase() == BrowsePhase::Ended {
            return events;
        }
        loop {
            let bytes = match self.unwritten.take() {
                Some(bytes) => bytes,
                None => match self.browse.next_frame() {
                    Some(frame) => match made_remote::protocol::encode_browse(&frame) {
                        Ok(bytes) => bytes,
                        Err(_) => return self.end(events),
                    },
                    None => break,
                },
            };
            match self.stream.write(&bytes) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    self.unwritten = Some(bytes);
                    break;
                }
                Err(_) => return self.end(events),
            }
        }
        let (mut frames, mut read) = (0, 0);
        while frames < PUMP_FRAME_BUDGET && read < PUMP_BYTE_BUDGET {
            let Some(event) = self.stream.poll() else {
                break;
            };
            match event {
                made_platform::ssh::SshEvent::Data(bytes) => {
                    read += bytes.len();
                    let mut rest = bytes.as_slice();
                    while !rest.is_empty() {
                        match self.decoder.push(rest) {
                            Ok((used, frame)) => {
                                rest = &rest[used..];
                                if let Some(frame) = frame {
                                    frames += 1;
                                    if let Ok(found) = self.browse.accept(frame) {
                                        events.extend(found);
                                    }
                                }
                                if used == 0 {
                                    break;
                                }
                            }
                            Err(_) => return self.end(events),
                        }
                    }
                    if self.browse.phase() == BrowsePhase::Ended {
                        self.stream.detach();
                        return events;
                    }
                }
                made_platform::ssh::SshEvent::Failed(failure) => {
                    self.end_failure = Some(crate::remote_session::class_from_kind(failure.kind()));
                    return self.end(events);
                }
                _ => return self.end(events),
            }
        }
        self.backlog = frames >= PUMP_FRAME_BUDGET || read >= PUMP_BYTE_BUDGET;
        events.extend(self.browse.expire(now));
        events
    }

    /// Close the grant and let the connection end by itself: dropped, it would
    /// be cut before the server's side has ended.
    pub fn close(&mut self, now: Instant) {
        self.browse.close();
        let events = self.pump(now);
        self.end(events);
    }

    fn end(&mut self, mut events: Vec<BrowseEvent>) -> Vec<BrowseEvent> {
        self.browse.end();
        self.stream.detach();
        events.push(BrowseEvent::Ended);
        events
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use made_platform::ssh::SshEvent;
    use made_remote::protocol::{encode_browse, AuthorityId};
    use std::time::Duration;

    /// Replays queued events; refuses the first `would_block` writes.
    #[derive(Default)]
    struct Scripted {
        events: VecDeque<SshEvent>,
        would_block: usize,
        detached: bool,
    }

    impl made_remote::client::ClientStream for Scripted {
        fn write(&mut self, _: &[u8]) -> std::io::Result<()> {
            if self.would_block > 0 {
                self.would_block -= 1;
                return Err(std::io::ErrorKind::WouldBlock.into());
            }
            Ok(())
        }
        fn poll(&mut self) -> Option<SshEvent> {
            self.events.pop_front()
        }
        fn detach(&mut self) {
            self.detached = true;
        }
        fn poll_prompt(&mut self) -> Option<PromptRequest> {
            None
        }
        fn answer_prompt(&mut self, _: u64, _: Option<PromptAnswer>) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn browse() -> RemoteBrowse {
        RemoteBrowse::open(AuthorityId([7; 16]), 1).unwrap()
    }

    /// Nothing announces what a pump leaves behind, so the connection says
    /// when its owner must pump again: a budget that stopped it, a frame the
    /// stream refused, a request queued since, and a request's timeout.
    #[test]
    fn a_pump_says_what_only_another_pump_finishes() {
        let identity = browse().identity().clone();
        let events = (0..PUMP_FRAME_BUDGET as u64 + 10)
            .map(|index| {
                let frame = BrowseEnvelope::new(
                    identity.clone(),
                    1_000 + index,
                    BrowseOperation::BrowseOpened { home: None },
                );
                SshEvent::Data(encode_browse(&frame).unwrap())
            })
            .collect();
        let mut flooded = BrowseConnection::new(
            Scripted {
                events,
                ..Scripted::default()
            },
            browse(),
        );
        let now = Instant::now();
        let _ = flooded.pump(now);
        assert!(flooded.wants_pump(), "the budget left frames queued");
        let deadline = flooded.next_deadline().expect("the open request ages");
        assert!(deadline > now && deadline <= now + BROWSE_TIMEOUT + Duration::from_secs(1));

        let mut blocked = BrowseConnection::new(
            Scripted {
                would_block: 1,
                ..Scripted::default()
            },
            browse(),
        );
        let _ = blocked.pump(Instant::now());
        assert!(blocked.wants_pump(), "a refused frame is retried");
        assert!(
            !blocked.has_unsent(),
            "a blocked stream is not pumped at once"
        );
        let _ = blocked.pump(Instant::now());
        assert!(!blocked.wants_pump());
        assert!(!blocked.has_unsent());

        // Paused for a prompt, the open request has no deadline.
        blocked.browse_mut().pause_open_timeout(true);
        assert_eq!(blocked.next_deadline(), None);
    }

    /// Dropping the connection would cut it, and leave the server's side
    /// without the parent that reaps it.
    #[test]
    fn closing_a_browse_connection_lets_it_go() {
        let mut connection = BrowseConnection::new(Scripted::default(), browse());
        connection.close(Instant::now());
        assert!(connection.stream.detached);
        assert_eq!(connection.browse.phase(), BrowsePhase::Ended);
    }

    #[test]
    fn next_git_reconcile_in_reports_remaining_gap_when_git_is_stale() {
        let identity = Identity {
            authority: AuthorityId::random().unwrap(),
            tab: made_remote::protocol::TabCapability::random().unwrap(),
            epoch: 1,
            generation: 1,
        };
        let mut ws = RemoteWorkspace::new(identity, RemotePath::new("/repo").unwrap()).unwrap();
        ws.connection = ConnectionState::Connected;
        ws.projection.git_root_known = true;
        ws.projection.git.push(GitProjection {
            command: GitRead::Status,
            data: Vec::new(),
            freshness: Freshness::Current,
        });
        ws.git_started = Some(Instant::now());

        assert_eq!(ws.next_git_reconcile_in(), None);

        ws.stale_git();
        let remaining = ws
            .next_git_reconcile_in()
            .expect("stale git inside git_gap must schedule a wake");
        assert!(remaining <= GIT_REFRESH_GAP);

        // If `git_gap` already elapsed between `reconcile()` and the wake
        // check, we must still schedule an immediate wake instead of returning None.
        ws.git_started = Instant::now().checked_sub(GIT_REFRESH_GAP * 2);
        assert_eq!(ws.next_git_reconcile_in(), Some(Duration::ZERO));

        // Disconnected workspaces must not schedule a wake.
        ws.connection = ConnectionState::Disconnected;
        assert_eq!(ws.next_git_reconcile_in(), None);
    }

    fn remote_ws_at(root: &str) -> RemoteWorkspace {
        let identity = Identity {
            authority: AuthorityId([9; 16]),
            tab: made_remote::protocol::TabCapability::random().unwrap(),
            epoch: 1,
            generation: 1,
        };
        let mut ws = RemoteWorkspace::new(identity, RemotePath::new(root).unwrap()).unwrap();
        ws.connection = ConnectionState::Connected;
        ws.projection.root_state = Freshness::Current;
        ws
    }

    fn complete_git_refresh(
        ws: &mut RemoteWorkspace,
        toplevel: &str,
        branch: &str,
        worktree_porcelain: &str,
        status_porcelain: &[u8],
    ) {
        let mut cmds = Vec::new();
        while let Some(cmd) = ws.next_command() {
            cmds.push(cmd);
        }
        for cmd in cmds {
            let reply_op = match &cmd.operation {
                Operation::GitRead { command } => {
                    let bytes: Vec<u8> = match command {
                        GitRead::ShowToplevel => format!("{toplevel}\n").into_bytes(),
                        GitRead::Branch => format!("{branch}\n").into_bytes(),
                        GitRead::GitDir => format!("{toplevel}/.git\n").into_bytes(),
                        GitRead::CommonDir => "/srv/made/.git\n".as_bytes().to_vec(),
                        GitRead::WorktreeList => worktree_porcelain.as_bytes().to_vec(),
                        GitRead::CommitId => b"abc12345\n".to_vec(),
                        GitRead::CommitSubject => b"test commit\n".to_vec(),
                        GitRead::Status => status_porcelain.to_vec(),
                    };
                    Operation::GitResult {
                        command: *command,
                        offset: 0,
                        data: Chunk::new(bytes).unwrap(),
                        done: true,
                    }
                }
                Operation::List { path } => Operation::Listed {
                    path: path.clone(),
                    entries: Vec::new(),
                    truncated: false,
                    done: true,
                },
                Operation::Watch { path } | Operation::WatchDir { path } => {
                    Operation::Changed { path: path.clone() }
                }
                Operation::SessionState => Operation::SessionSnapshot {
                    snapshot: made_bridge::state::SessionSnapshot {
                        revision: 1,
                        active_session_id: None,
                        tabs_enabled: false,
                        view_directory: None,
                        sessions: Vec::new(),
                    },
                },
                Operation::GrokState => Operation::Error {
                    code: ErrorCode::Unavailable,
                },
                _ => continue,
            };
            let _ = ws.accept(WireEnvelope::new(
                cmd.identity.clone(),
                cmd.request_id,
                reply_op,
            ));
        }
    }

    #[test]
    fn remote_worktree_list_counts_peek_confinement_and_subdirectory_return() {
        let mut ws = remote_ws_at("/srv/made/crates/made-app");
        let mut caps = Capabilities::new(
            made_remote::protocol::RemoteTarget::LinuxX64,
            crate::APP_VERSION,
        );
        caps.git_worktrees = true;
        caps.editing = true;
        let features = RemoteFeatures::from_capabilities(&caps);
        assert!(features.git_worktrees);
        ws.set_features(features);

        let porcelain = "\
worktree /srv/made
HEAD 1111111111111111111111111111111111111111
branch refs/heads/main

worktree /srv/wt/subagent-auth
HEAD 2222222222222222222222222222222222222222
branch refs/heads/feat/subagent-auth

worktree /srv/wt/gone
HEAD 3333333333333333333333333333333333333333
branch refs/heads/stale
prunable gitdir file points to non-existent location
";
        ws.refresh_git().unwrap();
        complete_git_refresh(&mut ws, "/srv/made", "main", porcelain, b"");

        assert_eq!(ws.worktrees().len(), 3);
        assert_eq!(
            ws.session_root(),
            &RemotePath::new("/srv/made/crates/made-app").unwrap()
        );
        assert!(ws.peek_root().is_none());

        // The list only makes `WorktreeCountsRead` due when `features.git_worktrees`
        // is true: the owner of the window sends it, once.
        assert!(ws.next_command().is_none());
        assert!(ws.send_due_worktree_counts());
        assert!(!ws.send_due_worktree_counts());
        let counts_cmd = ws
            .next_command()
            .expect("WorktreeCountsRead should be enqueued");
        assert!(matches!(
            counts_cmd.operation,
            Operation::WorktreeCountsRead
        ));
        ws.accept(WireEnvelope::new(
            counts_cmd.identity.clone(),
            counts_cmd.request_id,
            Operation::WorktreeCountsResult {
                entries: vec![
                    made_remote::protocol::WorktreeCountEntry {
                        path: RemotePath::new("/srv/made").unwrap(),
                        counts: Some(made_remote::git::ChangeCounts::default()),
                    },
                    made_remote::protocol::WorktreeCountEntry {
                        path: RemotePath::new("/srv/wt/subagent-auth").unwrap(),
                        counts: Some(made_remote::git::ChangeCounts {
                            conflicted: 0,
                            staged: 1,
                            modified: 2,
                            untracked: 1,
                        }),
                    },
                ],
                truncated: false,
            },
        ))
        .unwrap();
        assert_eq!(
            ws.worktrees()[1].item.counts,
            CountsState::Ready(made_remote::git::ChangeCounts {
                conflicted: 0,
                staged: 1,
                modified: 2,
                untracked: 1,
            })
        );

        // Confinement: unlisted path and missing worktree are rejected.
        assert_eq!(
            ws.peek_worktree(RemotePath::new("/srv/etc").unwrap()),
            Err(ProtocolError::Path)
        );
        assert_eq!(
            ws.peek_worktree(RemotePath::new("/srv/wt/gone").unwrap()),
            Err(ProtocolError::Path)
        );

        // Peek listed non-missing sibling worktree.
        let sibling = RemotePath::new("/srv/wt/subagent-auth").unwrap();
        let peek_id = ws
            .peek_worktree(sibling.clone())
            .unwrap()
            .expect("peek starts RootSelect");
        let select_cmd = ws.next_command().expect("RootSelect enqueued");
        assert_eq!(select_cmd.request_id, peek_id);
        assert_eq!(
            select_cmd.operation,
            Operation::RootSelect {
                path: sibling.clone()
            }
        );
        ws.accept_root(made_remote::protocol::RootResolution {
            identity: select_cmd.identity.clone(),
            request_id: select_cmd.request_id,
            generation: 2,
            result: Ok(sibling.clone()),
        })
        .unwrap();
        assert_eq!(ws.root(), &sibling);
        assert_eq!(ws.peek_root(), Some(&sibling));
        assert_eq!(
            ws.session_root(),
            &RemotePath::new("/srv/made/crates/made-app").unwrap()
        );
        assert_eq!(
            ws.session_git_view().and_then(|v| v.branch.as_deref()),
            Some("main")
        );

        // Same-root shell cwd report preserves active peek.
        let same_session = RemotePath::new("/srv/made/crates/made-app").unwrap();
        let id = ws.identity().clone();
        let val_id = ws.report_shell_cwd(&id, same_session.clone()).unwrap();
        while let Some(cmd) = ws.next_command() {
            if cmd.request_id == val_id {
                ws.accept_root(made_remote::protocol::RootResolution {
                    identity: cmd.identity.clone(),
                    request_id: cmd.request_id,
                    generation: cmd.identity.generation,
                    result: Ok(same_session.clone()),
                })
                .unwrap();
            }
        }
        assert_eq!(ws.peek_root(), Some(&sibling));
        assert_eq!(ws.root(), &sibling);

        // Selecting the worktree containing the session subdirectory restores the exact subdirectory.
        let ret_id = ws
            .peek_worktree(RemotePath::new("/srv/made").unwrap())
            .unwrap()
            .expect("return starts RootSelect");
        let ret_cmd = ws.next_command().expect("RootSelect to session subdir");
        assert_eq!(ret_cmd.request_id, ret_id);
        assert_eq!(
            ret_cmd.operation,
            Operation::RootSelect {
                path: same_session.clone()
            }
        );
        ws.accept_root(made_remote::protocol::RootResolution {
            identity: ret_cmd.identity.clone(),
            request_id: ret_cmd.request_id,
            generation: 3,
            result: Ok(same_session.clone()),
        })
        .unwrap();
        assert!(ws.peek_root().is_none());
        assert_eq!(ws.root(), &same_session);
        assert_eq!(ws.session_root(), &same_session);
    }

    #[test]
    fn older_companion_helper_omits_counts_read_and_shows_viewed_worktree_count() {
        let mut ws = remote_ws_at("/srv/made");
        let mut caps = Capabilities::new(made_remote::protocol::RemoteTarget::LinuxX64, "0.1.0");
        caps.git_worktrees = false;
        let features = RemoteFeatures::from_capabilities(&caps);
        assert!(!features.git_worktrees);
        ws.set_features(features);

        let porcelain = "\
worktree /srv/made
HEAD 1111111111111111111111111111111111111111
branch refs/heads/main

worktree /srv/wt/subagent-auth
HEAD 2222222222222222222222222222222222222222
branch refs/heads/feat/subagent-auth
";
        ws.refresh_git().unwrap();
        complete_git_refresh(
            &mut ws,
            "/srv/made",
            "main",
            porcelain,
            b" M a.rs\0?? b.rs\0",
        );

        // Must NOT send `WorktreeCountsRead` to an older helper.
        assert!(!ws.send_due_worktree_counts());
        while let Some(cmd) = ws.next_command() {
            assert!(
                !matches!(cmd.operation, Operation::WorktreeCountsRead),
                "older companion helper must never be sent WorktreeCountsRead"
            );
        }
        assert!(ws.worktrees_failed().is_none());
        assert_eq!(ws.worktrees().len(), 2);
        // Currently viewed worktree shows its count (2) from status snapshot.
        assert_eq!(
            ws.worktrees()[0].item.counts,
            CountsState::Ready(made_remote::git::ChangeCounts {
                conflicted: 0,
                staged: 0,
                modified: 1,
                untracked: 1,
            })
        );
        // Non-viewed sibling omits count without error.
        assert_eq!(ws.worktrees()[1].item.counts, CountsState::Pending);
    }

    #[test]
    fn disconnect_and_reattach_preserves_session_root_and_auto_returns_on_deleted_peek() {
        let mut ws = remote_ws_at("/srv/made");
        let porcelain = "\
worktree /srv/made
HEAD 1111111111111111111111111111111111111111
branch refs/heads/main

worktree /srv/wt/subagent-auth
HEAD 2222222222222222222222222222222222222222
branch refs/heads/feat/subagent-auth
";
        ws.refresh_git().unwrap();
        complete_git_refresh(&mut ws, "/srv/made", "main", porcelain, b"");

        let sibling = RemotePath::new("/srv/wt/subagent-auth").unwrap();
        ws.peek_worktree(sibling.clone()).unwrap();
        let select_cmd = ws.next_command().unwrap();
        ws.accept_root(made_remote::protocol::RootResolution {
            identity: select_cmd.identity.clone(),
            request_id: select_cmd.request_id,
            generation: 2,
            result: Ok(sibling.clone()),
        })
        .unwrap();
        while ws.next_command().is_some() {}

        // Disconnect keeps session_root, peek_root, and last worktrees list intact.
        ws.disconnect();
        assert_eq!(ws.session_root(), &RemotePath::new("/srv/made").unwrap());
        assert_eq!(ws.peek_root(), Some(&sibling));
        assert_eq!(ws.worktrees().len(), 2);

        // Reattach validates the peeked worktree; server reports it removed (`Unavailable`).
        ws.reattach(2).unwrap();
        let validate_cmd = ws.next_command().expect("RootValidate on reattach");
        assert_eq!(
            validate_cmd.operation,
            Operation::RootValidate {
                path: sibling.clone()
            }
        );
        ws.accept_root(made_remote::protocol::RootResolution {
            identity: validate_cmd.identity.clone(),
            request_id: validate_cmd.request_id,
            generation: validate_cmd.identity.generation,
            result: Err(ErrorCode::Unavailable),
        })
        .unwrap();

        // Automatically returns to `/srv/made` with the removal notice.
        assert!(ws.peek_root().is_none());
        assert_eq!(
            ws.worktree_notice(),
            Some("Worktree subagent-auth was removed — returned to session.")
        );
        let return_cmd = ws
            .next_command()
            .expect("RootSelect back to session root after removed peek");
        assert_eq!(
            return_cmd.operation,
            Operation::RootSelect {
                path: RemotePath::new("/srv/made").unwrap()
            }
        );
        ws.accept_root(made_remote::protocol::RootResolution {
            identity: return_cmd.identity.clone(),
            request_id: return_cmd.request_id,
            generation: 3,
            result: Ok(RemotePath::new("/srv/made").unwrap()),
        })
        .unwrap();
        assert_eq!(ws.root(), &RemotePath::new("/srv/made").unwrap());
    }

    #[test]
    fn worktree_list_failure_backs_off_30s_and_retains_last_list() {
        let mut ws = remote_ws_at("/srv/made");
        let porcelain = "\
worktree /srv/made
HEAD 1111111111111111111111111111111111111111
branch refs/heads/main

worktree /srv/wt/subagent-auth
HEAD 2222222222222222222222222222222222222222
branch refs/heads/feat/subagent-auth
";
        ws.refresh_git().unwrap();
        complete_git_refresh(&mut ws, "/srv/made", "main", porcelain, b"");
        while ws.next_command().is_some() {}

        let t0 = Instant::now();
        assert!(ws.refresh_worktrees(t0));
        let cmd = ws.next_command().expect("WorktreeList refresh");
        assert_eq!(
            cmd.operation,
            Operation::GitRead {
                command: GitRead::WorktreeList
            }
        );
        ws.accept(WireEnvelope::new(
            cmd.identity.clone(),
            cmd.request_id,
            Operation::Error {
                code: ErrorCode::Unavailable,
            },
        ))
        .unwrap();
        assert_eq!(ws.worktrees().len(), 2, "previous list stays visible");
        assert!(ws.worktrees_failed().is_some());
        assert!(
            !ws.refresh_worktrees(t0 + Duration::from_secs(10)),
            "must wait 30s before automatic retry"
        );
        assert!(
            ws.refresh_worktrees(
                t0 + crate::worktree::WORKTREE_LIST_RETRY_AFTER + Duration::from_secs(1)
            ),
            "must retry after 30s backoff"
        );
    }

    #[test]
    fn distinct_session_follow_clears_peek_and_missing_worktree_list_entry_auto_returns() {
        let mut ws = remote_ws_at("/srv/made");
        let porcelain_two = "\
worktree /srv/made
HEAD 1111111111111111111111111111111111111111
branch refs/heads/main

worktree /srv/wt/subagent-auth
HEAD 2222222222222222222222222222222222222222
branch refs/heads/feat/subagent-auth
";
        ws.refresh_git().unwrap();
        complete_git_refresh(&mut ws, "/srv/made", "main", porcelain_two, b"");
        while ws.next_command().is_some() {}

        let sibling = RemotePath::new("/srv/wt/subagent-auth").unwrap();
        ws.peek_worktree(sibling.clone()).unwrap();
        let select_cmd = ws.next_command().unwrap();
        ws.accept_root(made_remote::protocol::RootResolution {
            identity: select_cmd.identity.clone(),
            request_id: select_cmd.request_id,
            generation: 2,
            result: Ok(sibling.clone()),
        })
        .unwrap();
        complete_git_refresh(
            &mut ws,
            "/srv/wt/subagent-auth",
            "feat/subagent-auth",
            porcelain_two,
            b"",
        );
        while ws.next_command().is_some() {}
        assert_eq!(ws.peek_root(), Some(&sibling));

        // Worktree disappears in a subsequent `GitRead::WorktreeList` refresh -> auto-returns with notice.
        let porcelain_one = "\
worktree /srv/made
HEAD 1111111111111111111111111111111111111111
branch refs/heads/main
";
        assert!(ws.refresh_worktrees(Instant::now()));
        let wt_cmd = ws.next_command().expect("WorktreeList refresh");
        ws.accept(WireEnvelope::new(
            wt_cmd.identity.clone(),
            wt_cmd.request_id,
            Operation::GitResult {
                command: GitRead::WorktreeList,
                offset: 0,
                data: Chunk::new(porcelain_one.as_bytes().to_vec()).unwrap(),
                done: true,
            },
        ))
        .unwrap();
        assert!(ws.peek_root().is_none());
        assert_eq!(
            ws.worktree_notice(),
            Some("Worktree subagent-auth was removed — returned to session.")
        );
        let ret_cmd = ws.next_command().expect("RootSelect back to session root");
        assert_eq!(
            ret_cmd.operation,
            Operation::RootSelect {
                path: RemotePath::new("/srv/made").unwrap()
            }
        );
        ws.accept_root(made_remote::protocol::RootResolution {
            identity: ret_cmd.identity.clone(),
            request_id: ret_cmd.request_id,
            generation: 3,
            result: Ok(RemotePath::new("/srv/made").unwrap()),
        })
        .unwrap();
        complete_git_refresh(&mut ws, "/srv/made", "main", porcelain_two, b"");
        while ws.next_command().is_some() {}

        // Peek again, then report a distinct session directory via shell cwd -> clears peek and follows.
        ws.peek_worktree(sibling.clone()).unwrap();
        let peek_cmd = ws.next_command().unwrap();
        ws.accept_root(made_remote::protocol::RootResolution {
            identity: peek_cmd.identity.clone(),
            request_id: peek_cmd.request_id,
            generation: 4,
            result: Ok(sibling.clone()),
        })
        .unwrap();
        while ws.next_command().is_some() {}
        assert_eq!(ws.peek_root(), Some(&sibling));

        let other = RemotePath::new("/srv/other").unwrap();
        let id = ws.identity().clone();
        let val_id = ws.report_shell_cwd(&id, other.clone()).unwrap();
        let val_cmd = ws.next_command().unwrap();
        assert_eq!(val_cmd.request_id, val_id);
        ws.accept_root(made_remote::protocol::RootResolution {
            identity: val_cmd.identity.clone(),
            request_id: val_cmd.request_id,
            generation: val_cmd.identity.generation,
            result: Ok(other.clone()),
        })
        .unwrap();
        assert!(ws.peek_root().is_none());
        let follow_cmd = ws.next_command().expect("RootSelect to /srv/other");
        assert_eq!(
            follow_cmd.operation,
            Operation::RootSelect {
                path: other.clone()
            }
        );
        ws.accept_root(made_remote::protocol::RootResolution {
            identity: follow_cmd.identity.clone(),
            request_id: follow_cmd.request_id,
            generation: 5,
            result: Ok(other.clone()),
        })
        .unwrap();
        assert_eq!(ws.root(), &other);
        assert_eq!(ws.session_root(), &other);
        assert!(ws.peek_root().is_none());
    }

    #[test]
    fn live_connected_deletion_of_peeked_remote_worktree_validates_and_auto_returns() {
        let main = RemotePath::new("/srv/made").unwrap();
        let sibling = RemotePath::new("/srv/wt/subagent-auth").unwrap();
        let mut ws = remote_ws_at("/srv/made");
        let porcelain = "\
worktree /srv/made
HEAD 1111111111111111111111111111111111111111
branch refs/heads/main

worktree /srv/wt/subagent-auth
HEAD 2222222222222222222222222222222222222222
branch refs/heads/feat/subagent-auth
";
        ws.refresh_git().unwrap();
        complete_git_refresh(&mut ws, "/srv/made", "main", porcelain, b"");
        while ws.next_command().is_some() {}

        ws.peek_worktree(sibling.clone()).unwrap();
        let peek_cmd = ws.next_command().unwrap();
        ws.accept_root(made_remote::protocol::RootResolution {
            identity: peek_cmd.identity.clone(),
            request_id: peek_cmd.request_id,
            generation: 2,
            result: Ok(sibling.clone()),
        })
        .unwrap();
        complete_git_refresh(
            &mut ws,
            "/srv/wt/subagent-auth",
            "feat/subagent-auth",
            porcelain,
            b"",
        );
        while ws.next_command().is_some() {}
        assert_eq!(ws.peek_root(), Some(&sibling));

        // Subagent deletes `/srv/wt/subagent-auth` on server while connected:
        // next WorktreeList returns Error(Unavailable) -> client queues RootValidate(sibling).
        let now = Instant::now();
        assert!(ws.refresh_worktrees(now + Duration::from_secs(11)));
        let list_cmd = ws.next_command().unwrap();
        ws.accept(WireEnvelope::new(
            list_cmd.identity,
            list_cmd.request_id,
            Operation::Error {
                code: ErrorCode::Unavailable,
            },
        ))
        .unwrap();
        let validate_cmd = ws
            .next_command()
            .expect("must validate peek root after Unavailable");
        assert_eq!(
            validate_cmd.operation,
            Operation::RootValidate {
                path: sibling.clone()
            }
        );

        // Server confirms peeked worktree is gone -> auto-return to session_root with notice.
        ws.accept(WireEnvelope::new(
            validate_cmd.identity,
            validate_cmd.request_id,
            Operation::Error {
                code: ErrorCode::Unavailable,
            },
        ))
        .unwrap();
        assert!(ws.peek_root().is_none());
        assert_eq!(
            ws.worktree_notice(),
            Some("Worktree subagent-auth was removed — returned to session.")
        );
        let return_cmd = ws.next_command().expect("RootSelect back to /srv/made");
        assert_eq!(return_cmd.operation, Operation::RootSelect { path: main });
    }

    #[test]
    fn reattach_after_cd_preserves_session_root_peek_and_removal_notice_on_unavailable_agents() {
        let repo = RemotePath::new("/srv/made").unwrap();
        let sibling = RemotePath::new("/srv/wt/subagent-auth").unwrap();
        let mut ws = remote_ws_at("/srv/home");

        // User `cd`s from `/srv/home` into `/srv/made`.
        let id = ws.identity().clone();
        let _ = ws.report_shell_cwd(&id, repo.clone()).unwrap();
        let val = ws.next_command().unwrap();
        ws.accept_root(made_remote::protocol::RootResolution {
            identity: val.identity,
            request_id: val.request_id,
            generation: 1,
            result: Ok(repo.clone()),
        })
        .unwrap();
        let sel = ws.next_command().unwrap();
        ws.accept_root(made_remote::protocol::RootResolution {
            identity: sel.identity,
            request_id: sel.request_id,
            generation: 2,
            result: Ok(repo.clone()),
        })
        .unwrap();
        let porcelain = "\
worktree /srv/made
HEAD 1111111111111111111111111111111111111111
branch refs/heads/main

worktree /srv/wt/subagent-auth
HEAD 2222222222222222222222222222222222222222
branch refs/heads/feat/subagent-auth
";
        complete_git_refresh(&mut ws, "/srv/made", "main", porcelain, b"");
        while ws.next_command().is_some() {}
        assert_eq!(ws.session_root(), &repo);

        // Peek `subagent-auth`.
        ws.peek_worktree(sibling.clone()).unwrap();
        let peek_cmd = ws.next_command().unwrap();
        ws.accept_root(made_remote::protocol::RootResolution {
            identity: peek_cmd.identity,
            request_id: peek_cmd.request_id,
            generation: 3,
            result: Ok(sibling.clone()),
        })
        .unwrap();
        complete_git_refresh(
            &mut ws,
            "/srv/wt/subagent-auth",
            "feat/subagent-auth",
            porcelain,
            b"",
        );
        while ws.next_command().is_some() {}
        assert_eq!(ws.peek_root(), Some(&sibling));

        // Disconnect (clears `self.shell`) and reattach; SessionState/GrokState reply Unavailable
        // before a fresh ShellCwd arrives. Neither `session_root` nor `peek_root` may be clobbered.
        ws.disconnect();
        ws.reattach(2).unwrap();
        ws.begin_resnapshot().unwrap();
        let mut cmds = Vec::new();
        while let Some(c) = ws.next_command() {
            cmds.push(c);
        }
        for c in cmds {
            match c.operation {
                Operation::RootValidate { .. } => {
                    ws.accept_root(made_remote::protocol::RootResolution {
                        identity: c.identity,
                        request_id: c.request_id,
                        generation: 3,
                        result: Ok(sibling.clone()),
                    })
                    .unwrap();
                }
                Operation::SessionState | Operation::GrokState => {
                    ws.accept(WireEnvelope::new(
                        c.identity,
                        c.request_id,
                        Operation::Error {
                            code: ErrorCode::Unavailable,
                        },
                    ))
                    .unwrap();
                }
                _ => {}
            }
        }
        assert_eq!(ws.session_root(), &repo, "session_root must stay /srv/made");
        assert_eq!(
            ws.peek_root(),
            Some(&sibling),
            "peek_root must not be dropped to /srv/home on Unavailable agent reply"
        );
    }

    #[test]
    fn reattach_agent_owned_session_preserves_root_and_peek_across_unrelated_unavailable_and_timeout(
    ) {
        let repo = RemotePath::new("/srv/made").unwrap();
        let sibling = RemotePath::new("/srv/wt/subagent-auth").unwrap();
        let mut ws = remote_ws_at("/srv/home");

        // Claude Code owns `session_root` at `/srv/made` (distinct from `/srv/home` launch).
        ws.set_claude_root(Some(repo.clone())).unwrap();
        let sel = ws.next_command().unwrap();
        ws.accept_root(made_remote::protocol::RootResolution {
            identity: sel.identity,
            request_id: sel.request_id,
            generation: 2,
            result: Ok(repo.clone()),
        })
        .unwrap();
        let porcelain = "\
worktree /srv/made
HEAD 1111111111111111111111111111111111111111
branch refs/heads/main

worktree /srv/wt/subagent-auth
HEAD 2222222222222222222222222222222222222222
branch refs/heads/feat/subagent-auth
";
        complete_git_refresh(&mut ws, "/srv/made", "main", porcelain, b"");
        while ws.next_command().is_some() {}
        assert_eq!(ws.session_root(), &repo);
        assert_eq!(ws.session_source(), RootSource::Claude);

        // Peek sibling worktree.
        ws.peek_worktree(sibling.clone()).unwrap();
        let peek_cmd = ws.next_command().unwrap();
        ws.accept_root(made_remote::protocol::RootResolution {
            identity: peek_cmd.identity,
            request_id: peek_cmd.request_id,
            generation: 3,
            result: Ok(sibling.clone()),
        })
        .unwrap();
        complete_git_refresh(
            &mut ws,
            "/srv/wt/subagent-auth",
            "feat/subagent-auth",
            porcelain,
            b"",
        );
        while ws.next_command().is_some() {}
        assert_eq!(ws.peek_root(), Some(&sibling));

        // Transient Timeout on ValidatePeek triggered by User WorktreeList
        // Unavailable must not mark root_state Unavailable.
        ws.refresh_git().unwrap();
        let mut wt_cmd = None;
        while let Some(c) = ws.next_command() {
            if matches!(
                c.operation,
                Operation::GitRead {
                    command: GitRead::WorktreeList
                }
            ) {
                wt_cmd = Some(c);
            }
        }
        let wt_cmd = wt_cmd.expect("WorktreeList queued by refresh_git");
        ws.accept(WireEnvelope::new(
            wt_cmd.identity,
            wt_cmd.request_id,
            Operation::Error {
                code: ErrorCode::Unavailable,
            },
        ))
        .unwrap();
        let val_peek = ws
            .next_command()
            .expect("User WorktreeList Unavailable must trigger ValidatePeek");
        assert_eq!(
            val_peek.operation,
            Operation::RootValidate {
                path: sibling.clone()
            }
        );
        ws.accept(WireEnvelope::new(
            val_peek.identity,
            val_peek.request_id,
            Operation::Error {
                code: ErrorCode::Timeout,
            },
        ))
        .unwrap();
        assert_eq!(ws.projection().root_state, Freshness::Current);
        assert_eq!(ws.peek_root(), Some(&sibling));

        // Disconnect and reattach: `sync_remote_claude()` ticks `set_claude_root(None)`
        // before `ClaudeSnapshot` arrives, and unrelated GrokState & SessionState reply
        // Unavailable. `session_root` and `peek_root` must stay intact.
        ws.disconnect();
        ws.reattach(2).unwrap();
        ws.set_claude_root(None).unwrap();
        ws.begin_resnapshot().unwrap();
        let mut cmds = Vec::new();
        while let Some(c) = ws.next_command() {
            cmds.push(c);
        }
        for c in cmds {
            match c.operation {
                Operation::RootValidate { .. } => {
                    ws.accept_root(made_remote::protocol::RootResolution {
                        identity: c.identity,
                        request_id: c.request_id,
                        generation: 3,
                        result: Ok(sibling.clone()),
                    })
                    .unwrap();
                }
                Operation::SessionState | Operation::GrokState => {
                    ws.accept(WireEnvelope::new(
                        c.identity,
                        c.request_id,
                        Operation::Error {
                            code: ErrorCode::Unavailable,
                        },
                    ))
                    .unwrap();
                }
                _ => {}
            }
        }
        assert_eq!(ws.session_root(), &repo);
        assert_eq!(ws.session_source(), RootSource::Claude);
        assert_eq!(ws.peek_root(), Some(&sibling));
    }
    const TWO_WORKTREES: &str = "\
worktree /srv/made
HEAD 1111111111111111111111111111111111111111
branch refs/heads/main

worktree /srv/made/.claude/worktrees/foo
HEAD 2222222222222222222222222222222222222222
branch refs/heads/foo
";

    /// A tab at `root` that has read the list of a repository with a worktree
    /// inside its main one.
    fn nested_ws_at(root: &str) -> RemoteWorkspace {
        let mut ws = remote_ws_at(root);
        let mut caps = Capabilities::new(
            made_remote::protocol::RemoteTarget::LinuxX64,
            crate::APP_VERSION,
        );
        caps.git_worktrees = true;
        caps.outside_read = true;
        caps.document_image = true;
        ws.set_features(RemoteFeatures::from_capabilities(&caps));
        ws.refresh_git().unwrap();
        complete_git_refresh(&mut ws, root, "main", TWO_WORKTREES, b"");
        while ws.next_command().is_some() {}
        ws
    }

    fn answer_root(
        ws: &mut RemoteWorkspace,
        request: &WireEnvelope,
        generation: u64,
        result: Result<RemotePath, ErrorCode>,
    ) -> Result<Option<RemoteResult>, ProtocolError> {
        ws.accept_root(made_remote::protocol::RootResolution {
            identity: request.identity.clone(),
            request_id: request.request_id,
            generation,
            result,
        })
    }

    #[test]
    fn a_nested_remote_worktree_and_the_one_around_it_are_told_apart() {
        let main = RemotePath::new("/srv/made").unwrap();
        let nested = RemotePath::new("/srv/made/.claude/worktrees/foo").unwrap();
        let mut ws = nested_ws_at("/srv/made/.claude/worktrees/foo");

        // The session is in the nested one: the outer one is another.
        assert!(ws.peek_worktree(main.clone()).unwrap().is_some());
        let select = ws.next_command().unwrap();
        assert_eq!(
            select.operation,
            Operation::RootSelect { path: main.clone() }
        );
        answer_root(&mut ws, &select, 2, Ok(main.clone())).unwrap();
        assert_eq!(ws.peek_root(), Some(&main));
        while ws.next_command().is_some() {}

        // Its own worktree leads back to it.
        assert!(ws.peek_worktree(nested.clone()).unwrap().is_some());
        assert!(ws.peek_root().is_none());
        let select = ws.next_command().unwrap();
        assert_eq!(select.operation, Operation::RootSelect { path: nested });
    }

    #[test]
    fn worktree_counts_without_an_answer_are_given_up_within_the_rpc_bound() {
        assert!(made_remote::protocol::WORKTREE_COUNTS_BUDGET < RPC_BOUND);
        let mut ws = nested_ws_at("/srv/made");
        assert!(ws.send_due_worktree_counts());
        ws.expire(Instant::now() + RPC_BOUND).unwrap();
        ws.worktree_counts_due = true;
        assert!(ws.send_due_worktree_counts(), "the first one is over");
    }

    #[test]
    fn only_a_worktree_that_is_gone_is_said_to_be_removed() {
        let nested = RemotePath::new("/srv/made/.claude/worktrees/foo").unwrap();
        let removed = "Worktree foo was removed — returned to session.";
        let refused = "Worktree foo could not be opened — returned to session.";
        for (result, notice) in [
            (Err(ErrorCode::Unavailable), removed),
            (Err(ErrorCode::Unauthorized), refused),
            // Git recorded it through a symlink: the server names it otherwise.
            (Ok(RemotePath::new("/data/made/foo").unwrap()), refused),
        ] {
            let mut ws = nested_ws_at("/srv/made");
            ws.peek_worktree(nested.clone()).unwrap();
            let select = ws.next_command().unwrap();
            let _ = answer_root(&mut ws, &select, 2, result);
            assert_eq!(ws.worktree_notice(), Some(notice));
            assert_eq!(
                ws.next_command().unwrap().operation,
                Operation::RootSelect {
                    path: RemotePath::new("/srv/made").unwrap()
                }
            );
        }
    }

    #[test]
    fn the_same_session_root_reported_again_does_not_take_back_a_chosen_worktree() {
        let main = RemotePath::new("/srv/made").unwrap();
        let nested = RemotePath::new("/srv/made/.claude/worktrees/foo").unwrap();
        for sent in [false, true] {
            let mut ws = nested_ws_at("/srv/made");
            let peek = ws.peek_worktree(nested.clone()).unwrap().unwrap();
            let select = sent.then(|| ws.next_command().unwrap());
            ws.set_claude_root(Some(main.clone())).unwrap();
            assert_eq!(ws.session_source(), RootSource::Claude);
            let select = select.unwrap_or_else(|| ws.next_command().unwrap());
            assert_eq!(select.request_id, peek);
            answer_root(&mut ws, &select, 2, Ok(nested.clone())).unwrap();
            assert_eq!(ws.peek_root(), Some(&nested), "sent: {sent}");
            assert_eq!(ws.root(), &nested);
            assert!(ws.root_settled(), "nothing leads back to the session");

            // Another session root is still followed.
            let mut ws = nested_ws_at("/srv/made");
            ws.peek_worktree(nested.clone()).unwrap();
            let select = ws.next_command().unwrap();
            let other = RemotePath::new("/srv/other").unwrap();
            ws.set_claude_root(Some(other.clone())).unwrap();
            answer_root(&mut ws, &select, 2, Ok(nested.clone())).unwrap();
            assert_eq!(
                ws.next_command().unwrap().operation,
                Operation::RootSelect { path: other }
            );
        }
    }

    #[test]
    fn the_grant_of_a_link_covers_a_document_outside_the_root() {
        let path = |text: &str| RemotePath::new(text).unwrap();
        let link = |text: &str| LinkBytes::new(text.as_bytes().to_vec()).unwrap();
        let mut ws = nested_ws_at("/srv/made");
        ws.set_read_roots(vec![path("/n/sub"), path("/n"), path("/m")]);
        for (document, target, grant) in [
            // Both are in `/n`; `/n/sub` alone would not cover the document.
            ("/n/a.md", "sub/b.md", "/n"),
            ("/n/sub/b.md", "c.md", "/n/sub"),
            ("/n/sub/b.md", "../a.md", "/n"),
            // No folder has both: the document's own.
            ("/n/a.md", "../m/c.md", "/n"),
            // The root covers the document by itself.
            ("/srv/made/a.md", "../../n/sub/b.md", "/n/sub"),
        ] {
            assert_eq!(
                ws.link_grant(&path(document), &link(target), None),
                Some(path(grant)),
                "{document} -> {target}"
            );
        }
        // So does the root that owns a document kept open.
        let owner = OwningRoot {
            generation: 1,
            path: path("/old"),
        };
        assert_eq!(
            ws.link_grant(&path("/old/a.md"), &link("../m/c.md"), Some(&owner)),
            Some(path("/m"))
        );
        // And the request with it is one the client may send.
        ws.read_document_image(path("/n/a.md"), link("sub/b.png"), None)
            .unwrap();
    }

    /// The session's own files stay readable while another worktree is viewed,
    /// and no longer.
    #[test]
    fn the_grant_of_the_session_root_ends_with_the_peek_or_the_session() {
        let path = |text: &str| RemotePath::new(text).unwrap();
        let main = path("/srv/made");
        let nested = path("/srv/made/.claude/worktrees/foo");
        let own = path("/srv/made/a.txt");
        let given = path("/n/a.txt");
        let peeking = || {
            let mut ws = nested_ws_at("/srv/made");
            ws.add_read_root(path("/n"));
            ws.peek_worktree(nested.clone()).unwrap();
            let select = ws.next_command().unwrap();
            answer_root(&mut ws, &select, 2, Ok(nested.clone())).unwrap();
            assert_eq!(ws.root(), &nested);
            assert_eq!(ws.read_grant_for(&own), Some(main.clone()));
            assert!(ws.read_roots().contains(&main));
            while ws.next_command().is_some() {}
            ws
        };

        // The session moves to another folder.
        let mut ws = peeking();
        let other = path("/srv/other");
        ws.set_claude_root(Some(other.clone())).unwrap();
        let select = ws.next_command().unwrap();
        answer_root(&mut ws, &select, 3, Ok(other.clone())).unwrap();
        assert_eq!(ws.session_root(), &other);
        assert!(!ws.can_read(&own));
        assert!(ws.can_read(&given), "the user's grants stay");
        assert_eq!(ws.read_roots(), [path("/n")]);

        // The peek ends.
        let mut ws = peeking();
        ws.return_to_session().unwrap();
        assert!(ws.can_read(&own), "also on the way back");
        let select = ws.next_command().unwrap();
        answer_root(&mut ws, &select, 3, Ok(main.clone())).unwrap();
        assert!(ws.opens(&own));
        assert_eq!(ws.read_roots(), [path("/n")]);
    }

    #[test]
    fn an_image_of_a_declined_folder_is_not_asked_of_the_server() {
        let path = |text: &str| RemotePath::new(text).unwrap();
        let link = |text: &str| LinkBytes::new(text.as_bytes().to_vec()).unwrap();
        let mut ws = nested_ws_at("/srv/made");
        let answers = TabModes::default().on(Some(AuthorityId([9; 16])));
        ws.set_outside_answers(answers.clone());
        ws.add_read_root(path("/shared"));
        answers.remember_outside_remote(b"/shared/private", false);
        answers.remember_outside_remote(b"/shared", true);
        // The workspace itself is not asked about.
        answers.remember_outside_remote(b"/srv", false);
        // Nor are the folders of the agents, below one that was declined.
        ws.set_tui_roots(vec![path("/home/me/.claude")]);
        answers.remember_outside_remote(b"/home/me", false);
        for (document, target, sent) in [
            ("/shared/guide.md", "p.png", true),
            ("/shared/guide.md", "private/p.png", false),
            ("/shared/guide.md", "sub/../private/deep/p.png", false),
            ("/srv/made/a.md", "../../shared/private/p.png", false),
            ("/srv/made/a.md", "p.png", true),
            ("/home/me/.claude/plans/a.md", "p.png", true),
            ("/home/me/.claude/plans/a.md", "../../p.png", false),
        ] {
            let asked = ws.read_document_image(path(document), link(target), None);
            assert_eq!(asked.is_ok(), sent, "{document} {target}");
            assert_eq!(ws.next_command().is_some(), sent);
        }
    }
}
