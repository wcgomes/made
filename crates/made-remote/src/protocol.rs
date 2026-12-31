//! Versioned, authority-bound SSH stdio protocol. No host path conversion API.
pub use crate::discard_protocol::*;
use crate::sessions::{valid_session_id, SessionProgram};
use serde::{Deserialize, Serialize};
use std::fmt;
use thiserror::Error;

pub const PROTOCOL_MAJOR: u16 = 1;
pub const MAX_FRAME_BYTES: usize = 256 * 1024;
pub const MAX_CHUNK_BYTES: usize = 64 * 1024;
pub const MAX_PATH_BYTES: usize = 4096;
pub const MAX_UPLOAD_BYTES: u64 = 128 * 1024 * 1024;
pub const MAX_PREVIEW_BYTES: u64 = made_explorer::preview::PREVIEW_SIZE_LIMIT;
pub const MAX_IN_FLIGHT: usize = 16;
/// Most conversations of the chat named in a read of the sessions.
pub const MAX_SESSION_CHATS: usize = 500;
pub const MAX_QUEUED_CHUNKS: usize = 256;
pub const MAX_LIST_BATCH: usize = 128;
pub const MAX_DIRECTORY_ENTRIES: usize = made_explorer::tree::MAX_DIR_ENTRIES;
pub const MAX_TREE_ROWS: usize = made_explorer::tree::MAX_TREE_ROWS;
pub const MAX_TREE_DEPTH: usize = made_explorer::tree::MAX_TREE_DEPTH;
pub const MAX_GIT_BYTES: u64 = 2 * 1024 * 1024;
/// Media bytes one read may move: the local media cap, so a remote file is
/// bounded exactly like a local one and a larger one is never transferred.
pub const MAX_MEDIA_BYTES: u64 = made_explorer::media::MEDIA_SIZE_LIMIT;
/// Document bytes one save may carry: the local save cap.
pub const MAX_SAVE_BYTES: u64 = made_explorer::save::SAVE_SIZE_LIMIT;
/// Change-diff text one read may move.
pub const MAX_DIFF_WIRE_BYTES: u64 = crate::git_diff::MAX_DIFF_BYTES;
/// Serialized branch list one read may move.
pub const MAX_BRANCH_WIRE_BYTES: u64 = 8 * 1024 * 1024;
/// Cap of one serialized session list.
pub const MAX_SESSIONS_WIRE_BYTES: u64 = 4 * 1024 * 1024;
/// Largest serialized commit list or list of one commit's files.
pub const MAX_HISTORY_WIRE_BYTES: u64 = 8 * 1024 * 1024;
/// Most sibling worktrees whose whole-working-tree change counts one
/// `WorktreeCountsRead` returns.
pub const MAX_WORKTREE_COUNTS: usize = 64;
/// Total wall-clock budget for reading sibling worktree change counts on the
/// server, keeping the reply safely inside the 10-second [`RPC_BOUND`] the
/// client waits for it.
pub const WORKTREE_COUNTS_BUDGET: std::time::Duration = std::time::Duration::from_secs(7);
/// Serialized JSON byte budget reserved for the `entries` array inside
/// [`Operation::WorktreeCountsResult`], leaving headroom below
/// [`MAX_FRAME_BYTES`] for the [`WireEnvelope`] wrapper.
pub const MAX_WORKTREE_COUNTS_PAYLOAD_BYTES: usize = MAX_FRAME_BYTES - 16 * 1024;
/// Longest branch name or git message a frame may carry, in bytes.
pub const MAX_WIRE_TEXT_BYTES: usize = 4096;
/// Nonterminal RPC bound of SSH-09: every request of the editing, media, file
/// operation, diff and branch surface is answered, acknowledged or failed
/// within it. A branch write is a start request acknowledged within this
/// bound; git itself is never held to it.
pub const RPC_BOUND: std::time::Duration = std::time::Duration::from_secs(10);
/// How often a client asks whether a branch write it started has finished.
pub const WRITE_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_secs(1);
/// Directories one tab may have under a `WatchDir` subscription at a time,
/// the workspace root included. A bound on the server's platform watch table
/// (inotify watches are a per-user resource); a request beyond it is answered
/// with `ErrorCode::Limit` and the client falls back to its periodic refresh.
pub const MAX_DIR_WATCHES: usize = 32;
pub const RPC_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);
pub const HEARTBEAT_INTERVAL: std::time::Duration = std::time::Duration::from_secs(120);
pub const DETACHED_LEASE: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);
pub const CLOSE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum ProtocolError {
    #[error("invalid remote POSIX path")]
    Path,
    #[error("protocol bound exceeded")]
    Limit,
    #[error("unsupported protocol version")]
    Version,
    #[error("invalid or stale routing identity")]
    Identity,
    #[error("malformed protocol frame")]
    Malformed,
    #[error("unexpected response operation")]
    UnexpectedResponse,
    #[error("incomplete or out-of-order transfer")]
    Transfer,
    #[error("secure randomness unavailable")]
    Random,
}

#[derive(Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "Vec<u8>", into = "Vec<u8>")]
pub struct RemotePath(Vec<u8>);
impl RemotePath {
    pub fn new(bytes: impl Into<Vec<u8>>) -> Result<Self, ProtocolError> {
        let bytes = bytes.into();
        if bytes.len() > MAX_PATH_BYTES
            || bytes.first() != Some(&b'/')
            || bytes.contains(&0)
            || (bytes.len() > 1
                && bytes[1..]
                    .split(|b| *b == b'/')
                    .any(|s| s.is_empty() || s == b"." || s == b".."))
        {
            return Err(ProtocolError::Path);
        }
        Ok(Self(bytes))
    }
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
    pub fn to_utf8(&self) -> Result<&str, ProtocolError> {
        std::str::from_utf8(&self.0).map_err(|_| ProtocolError::Path)
    }
    pub fn is_within(&self, root: &Self) -> bool {
        self == root
            || (self.0.starts_with(&root.0)
                && (root.0 == b"/" || self.0.get(root.0.len()) == Some(&b'/')))
    }
    pub fn is_direct_child_of(&self, root: &Self) -> bool {
        if self == root || !self.is_within(root) {
            return false;
        }
        let start = if root.0 == b"/" { 1 } else { root.0.len() + 1 };
        !self.0[start..].contains(&b'/')
    }
}
impl TryFrom<Vec<u8>> for RemotePath {
    type Error = ProtocolError;
    fn try_from(v: Vec<u8>) -> Result<Self, Self::Error> {
        Self::new(v)
    }
}
impl From<RemotePath> for Vec<u8> {
    fn from(v: RemotePath) -> Self {
        v.0
    }
}
impl fmt::Debug for RemotePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "RemotePath(<{} bytes>)", self.0.len())
    }
}

/// Random immutable saved-server identity; never derived from a display name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AuthorityId(pub [u8; 16]);
impl AuthorityId {
    pub fn random() -> Result<Self, ProtocolError> {
        let mut bytes = [0; 16];
        getrandom::fill(&mut bytes).map_err(|_| ProtocolError::Random)?;
        Ok(Self(bytes))
    }
}

/// Per-live-tab bearer capability. Never persist on the desktop or use in argv.
/// Its supervisor keeps it in a private file of the server ([`crate::kept`]).
#[derive(Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TabCapability([u8; 32]);
impl TabCapability {
    pub fn random() -> Result<Self, ProtocolError> {
        let mut bytes = [0; 32];
        getrandom::fill(&mut bytes).map_err(|_| ProtocolError::Random)?;
        Ok(Self(bytes))
    }
    pub(crate) fn bytes(&self) -> &[u8; 32] {
        &self.0
    }
    /// Constant-work comparison for the privileged authentication boundary.
    pub fn authenticates(&self, other: &Self) -> bool {
        self.0
            .iter()
            .zip(other.0)
            .fold(0, |diff, (a, b)| diff | (a ^ b))
            == 0
    }
}
impl fmt::Debug for TabCapability {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("TabCapability(<redacted>)")
    }
}

/// All routing fields must match before any result is disclosed/applied.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Identity {
    pub authority: AuthorityId,
    pub tab: TabCapability,
    pub epoch: u64,
    pub generation: u64,
}
impl Identity {
    pub fn validate(&self) -> Result<(), ProtocolError> {
        if self.epoch == 0 || self.generation == 0 {
            Err(ProtocolError::Identity)
        } else {
            Ok(())
        }
    }
    pub fn matches(&self, expected: &Self) -> bool {
        self.tab.authenticates(&expected.tab)
            && self.authority == expected.authority
            && self.epoch == expected.epoch
            && self.generation == expected.generation
    }
}

/// Base64 on the wire; bounded before decode allocation. Debug never emits data.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Chunk(Vec<u8>);
impl Chunk {
    pub fn new(bytes: Vec<u8>) -> Result<Self, ProtocolError> {
        if bytes.len() > MAX_CHUNK_BYTES {
            return Err(ProtocolError::Limit);
        }
        Ok(Self(bytes))
    }
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}
impl TryFrom<String> for Chunk {
    type Error = ProtocolError;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        use base64::Engine;
        if value.len() > MAX_CHUNK_BYTES.div_ceil(3) * 4 {
            return Err(ProtocolError::Limit);
        }
        Self::new(
            base64::engine::general_purpose::STANDARD
                .decode(value)
                .map_err(|_| ProtocolError::Malformed)?,
        )
    }
}
impl From<Chunk> for String {
    fn from(value: Chunk) -> Self {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD.encode(value.0)
    }
}
impl fmt::Debug for Chunk {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Chunk(<{} bytes>)", self.0.len())
    }
}

/// The relative target of a link as written, percent-decoded: bytes, not a
/// path of either side. Base64 on the wire; bounded like a path.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct LinkBytes(Vec<u8>);
impl LinkBytes {
    pub fn new(bytes: impl Into<Vec<u8>>) -> Result<Self, ProtocolError> {
        let bytes = bytes.into();
        if bytes.len() > MAX_PATH_BYTES {
            return Err(ProtocolError::Limit);
        }
        if bytes.is_empty() || bytes.contains(&0) {
            return Err(ProtocolError::Path);
        }
        Ok(Self(bytes))
    }
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}
impl TryFrom<String> for LinkBytes {
    type Error = ProtocolError;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        use base64::Engine;
        if value.len() > MAX_PATH_BYTES.div_ceil(3) * 4 {
            return Err(ProtocolError::Limit);
        }
        Self::new(
            base64::engine::general_purpose::STANDARD
                .decode(value)
                .map_err(|_| ProtocolError::Malformed)?,
        )
    }
}
impl From<LinkBytes> for String {
    fn from(value: LinkBytes) -> Self {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD.encode(value.0)
    }
}
impl fmt::Debug for LinkBytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "LinkBytes(<{} bytes>)", self.0.len())
    }
}

/// What a relative link leads to. A path is named as inside the root, not as
/// the target of a symlink.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum LinkAnswer {
    File {
        path: RemotePath,
    },
    Folder {
        path: RemotePath,
    },
    OutsideRoot,
    Missing,
    /// Neither a regular file nor a folder, or it could not be looked at.
    Unsupported,
}

/// Wire selection of the existing eight read-only Git operations, not argv.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum GitRead {
    ShowToplevel,
    Branch,
    GitDir,
    CommonDir,
    WorktreeList,
    CommitId,
    CommitSubject,
    Status,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LaunchTarget {
    Shell,
    OpenCode,
    Grok,
    Claude,
    Antigravity,
    Codex,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EntryKind {
    Directory,
    File,
    Symlink,
    Other,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DirectoryEntry {
    pub path: RemotePath,
    pub kind: EntryKind,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PreviewKind {
    Text,
    Binary,
    InvalidUtf8,
    TooLarge,
    Missing,
    Unreadable,
    NotRegular,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ErrorCode {
    Unsupported,
    Unavailable,
    Unauthorized,
    InvalidRequest,
    Stale,
    Cancelled,
    Timeout,
    Limit,
    SessionLost,
    CleanupUnconfirmed,
    Io,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RemoteTarget {
    LinuxX64,
    LinuxArm64,
    MacosArm64,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Capabilities {
    pub target: RemoteTarget,
    pub tmux: bool,
    pub opencode: bool,
    pub shell_cwd: bool,
    pub helper_version: String,
    /// Additive within major 1: an older companion frame without these fields
    /// deserializes as false, so absence stays honest inventory tier. Detection
    /// is remote-only and never implies launch or install support.
    #[serde(default)]
    pub grok: bool,
    /// This companion supports direct Codex launch and Codex status messages.
    #[serde(default)]
    pub codex: bool,
    /// Frozen within major 1, like `tmux`: always encoded false and ignored by
    /// every consumer. No interpreter is a prerequisite for any Grok tier, so
    /// it is never probed; the field stays only for wire compatibility.
    #[serde(default)]
    pub python3: bool,
    /// Additive within major 1, like `grok`: a companion that predates these
    /// operations omits the fields, which deserialize as false, so the client
    /// never sends it an operation it cannot decode. Reading and conditionally
    /// saving a document.
    #[serde(default)]
    pub editing: bool,
    /// Reading image, SVG and font bytes under the media cap.
    #[serde(default)]
    pub media: bool,
    /// Creating, renaming, moving and permanently deleting entries, with the
    /// recoverability determination of a delete.
    #[serde(default)]
    pub file_ops: bool,
    /// Reading a change diff.
    #[serde(default)]
    pub git_diff: bool,
    /// Reading the branch list and the closed set of branch writes.
    #[serde(default)]
    pub git_branches: bool,
    /// The branch writes `ForceDelete` and `DeleteRemote`. A client sends
    /// neither without it.
    #[serde(default)]
    pub git_branch_delete: bool,
    /// The discards of `Git view discard actions`, with the running-write
    /// query. A client sends none of their operations without it.
    #[serde(default)]
    pub git_discard: bool,
    /// Reading a local image of a rendered document.
    #[serde(default)]
    pub document_image: bool,
    /// Resolving a relative link of a rendered document.
    #[serde(default)]
    pub link_resolve: bool,
    /// Reading an existing file outside the root read-only with an explicit
    /// folder grant carried by preview, document, media and rendered-document
    /// reads. Additive within major 1, like the others.
    #[serde(default)]
    pub outside_read: bool,
    /// The server user's existing supported-TUI root folders, canonical and
    /// as spelled under a home reached through a symlink, bounded. Only filled
    /// when `outside_read` is true.
    #[serde(default)]
    pub tui_roots: Vec<RemotePath>,
    /// The supervisor decodes `WatchDir`, `UnwatchDir` and encodes
    /// `GitChanged`. Additive within major 1: a companion that predates it
    /// omits the field, which reads as false, and is then never sent those
    /// operations (it would treat them as fatal decode errors); the client
    /// keeps the root-only `Watch` and its periodic refresh instead.
    #[serde(default)]
    pub watch_dirs: bool,
    /// The supervisor decodes `StartShell` and encodes `ShellStarted`.
    /// Additive within major 1: a companion that predates it omits the field,
    /// which reads as false, and is then never sent that operation (it would
    /// treat it as a fatal decode error); the exit banner says why no shell
    /// can be opened.
    #[serde(default)]
    pub start_shell: bool,
    /// The supervisor has browsers and decodes `BrowserLink`. Additive within
    /// major 1, like the others: a client sends none without it.
    #[serde(default)]
    pub browser: bool,
    /// The fetch, fast-forward-only pull, push and publish of the git sync
    /// strip (`SyncStart`, `SyncStatus`). Additive within major 1: a
    /// companion that predates them omits the field, which reads as false; the
    /// client then sends no sync operation, shows the strip disabled and runs
    /// no automatic fetch.
    #[serde(default)]
    pub sync: bool,
    /// Reading the commit list, the files of a commit and their diffs
    /// (`HistoryRead` and the commit sides of `DiffRead`). A client sends none
    /// of them without it.
    #[serde(default)]
    pub git_history: bool,
    /// Reading bounded whole-working-tree change counts for sibling worktrees
    /// (`WorktreeCountsRead`). Additive within major 1: a companion that
    /// predates it omits the field, which reads as false, and is never sent
    /// `WorktreeCountsRead`.
    #[serde(default)]
    pub git_worktrees: bool,
    /// The form of the chat's channel that the supervisor has
    /// (`crate::chat_link::VERSION`), 0 for none. Additive within major 1, like
    /// the others. A client sends `ChatLink` and an `Open` for the chat only
    /// when it has the same one.
    #[serde(default)]
    pub chat: u32,
    /// The supervisor decodes `Leave`. Additive within major 1, like the
    /// others: a client sends it `Close` without it.
    #[serde(default)]
    pub leave: bool,
}
impl Capabilities {
    /// A helper that claims nothing: a literal built on this names only what
    /// it sets.
    pub fn new(target: RemoteTarget, helper_version: impl Into<String>) -> Self {
        Self {
            target,
            tmux: false,
            opencode: false,
            shell_cwd: false,
            helper_version: helper_version.into(),
            grok: false,
            codex: false,
            python3: false,
            watch_dirs: false,
            start_shell: false,
            browser: false,
            editing: false,
            media: false,
            file_ops: false,
            git_diff: false,
            git_branches: false,
            git_branch_delete: false,
            git_discard: false,
            document_image: false,
            link_resolve: false,
            outside_read: false,
            tui_roots: Vec::new(),
            sync: false,
            git_history: false,
            git_worktrees: false,
            chat: 0,
            leave: false,
        }
    }
}

/// Bounded Grok activity vocabulary shared by snapshots and events; mirrors the
/// shipped grok-made hook statuses (`idle`, `working`, `attention`, `error`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum GrokActivity {
    Idle,
    Working,
    Attention,
    Error,
}

/// Closed classification of one Grok event, carrying what the local Grok Build
/// contract needs: which session, what happened, and the resulting activity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum GrokEventKind {
    SessionStart,
    Prompt,
    Stop,
    Error,
    Cancel,
    SessionEnd,
}

/// One owned remote Grok session in a revisioned snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GrokSessionInfo {
    pub session_id: String,
    /// Absolute remote POSIX directory, byte-validated by `RemotePath`. Never
    /// canonicalized or opened by either side; root authorization is the
    /// owning tab's, like any other remote report.
    #[serde(default)]
    pub cwd: Option<RemotePath>,
    /// Companion-assigned attachment-order key. Only relative ordering within
    /// one snapshot is contractual; never wall-clock or cross-epoch semantics.
    pub opened_at: u64,
    pub activity: GrokActivity,
}

/// Complete revisioned Grok state for one tab: inventory plus activity. Grok
/// state never rides the OpenCode `SessionSnapshot` payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GrokSessionSnapshot {
    /// Monotonic revision within the current connection epoch. Must be positive.
    pub revision: u64,
    /// Whether the tab's managed child is a living Grok process, even before
    /// any session exists.
    pub running: bool,
    /// Whether the companion armed the installed plugin's status hooks. Older
    /// companions omit this additive field and retain inventory-only behavior.
    #[serde(default)]
    pub hooks_ready: bool,
    pub sessions: Vec<GrokSessionInfo>,
}
impl GrokSessionSnapshot {
    /// Wire-shape validation only. Envelope authority/tab/epoch/request and
    /// root-generation binding stay with `WireEnvelope`, and revision
    /// progression is the client's, never re-checked here.
    pub fn validate(&self) -> Result<(), ProtocolError> {
        if self.revision == 0 || self.sessions.len() > made_bridge::state::MAX_SESSIONS {
            return Err(ProtocolError::Malformed);
        }
        let mut seen = std::collections::HashSet::with_capacity(self.sessions.len());
        for session in &self.sessions {
            if !bounded_session_id(&session.session_id) || !seen.insert(session.session_id.as_str())
            {
                return Err(ProtocolError::Malformed);
            }
        }
        Ok(())
    }
}

/// One server-global Grok event the companion has filtered to sessions owned by
/// this tab's managed child, pushed unsolicited under the current attach id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GrokSessionEvent {
    pub kind: GrokEventKind,
    pub session_id: String,
    /// Absolute remote POSIX directory for explorer follow, when the event
    /// carries one. Absent keeps the current root.
    #[serde(default)]
    pub cwd: Option<RemotePath>,
    /// The activity dot implied by this event; `SessionEnd` removes the row.
    pub activity: GrokActivity,
}

/// Most agent-view background entries one Claude Code listing relays.
pub const MAX_CLAUDE_BACKGROUND: usize = 16;
/// Longest relayed Claude Code title or background name, in characters.
pub const MAX_CLAUDE_TITLE_CHARS: usize = 120;

/// Availability of the Made Codex plugin on the host owning the tab.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CodexSetup {
    #[default]
    Unknown,
    Installing,
    Available,
    Disabled,
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodexSessionInfo {
    pub hooks_observed: bool,
    pub cwd: RemotePath,
    pub title: Option<String>,
    pub working: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodexSessionSnapshot {
    pub revision: u64,
    pub setup: CodexSetup,
    pub session: Option<CodexSessionInfo>,
    /// Which conversation the terminal shows, for the browser panel.
    #[serde(default)]
    pub session_id: Option<String>,
}

impl CodexSessionSnapshot {
    fn validate(&self) -> Result<(), ProtocolError> {
        if self.revision == 0 || self.session_id.as_ref().is_some_and(|id| id.len() > 128) {
            return Err(ProtocolError::Malformed);
        }
        if let Some(session) = &self.session {
            session.cwd.to_utf8()?;
            if let Some(title) = &session.title {
                if title.is_empty() || crate::sanitize::sanitize_display(title, 120) != *title {
                    return Err(ProtocolError::Malformed);
                }
            }
        }
        Ok(())
    }
}

/// Dot status of one owned remote Antigravity session (SSH-14).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AntigravityActivity {
    Idle,
    Busy,
    Attention,
}

/// One live Antigravity session owned by the tab's managed process tree.
/// Metadata only: no prompt, message, tool, or transcript field exists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AntigravitySessionInfo {
    pub session_id: String,
    pub pid: u32,
    #[serde(default)]
    pub cwd: Option<RemotePath>,
    pub activity: AntigravityActivity,
    pub recency: u64,
    #[serde(default)]
    pub nested: bool,
}

/// Snapshot of a remote tab's owned Antigravity sessions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AntigravitySessionSnapshot {
    pub revision: u64,
    pub hooks_available: bool,
    pub sessions: Vec<AntigravitySessionInfo>,
}

impl AntigravitySessionSnapshot {
    pub fn validate(&self) -> Result<(), ProtocolError> {
        if self.revision == 0 || self.sessions.len() > made_bridge::state::MAX_SESSIONS {
            return Err(ProtocolError::Malformed);
        }
        let mut seen = std::collections::HashSet::with_capacity(self.sessions.len());
        for session in &self.sessions {
            if !bounded_session_id(&session.session_id)
                || !seen.insert(session.session_id.as_str())
                || session.pid == 0
            {
                return Err(ProtocolError::Malformed);
            }
            if let Some(cwd) = &session.cwd {
                cwd.to_utf8()?;
            }
        }
        Ok(())
    }
}

/// Dot status of one owned remote Claude Code session, derived on the server
/// from its hook records; the same three states as the local dots.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClaudeActivity {
    Idle,
    Busy,
    Attention,
}

/// One live Claude Code session owned by the tab's managed process tree.
/// Metadata only: no prompt, message, tool or transcript field exists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClaudeSessionInfo {
    pub session_id: String,
    /// The owned Claude Code process the session's hook ran under.
    pub pid: u32,
    /// The session's current remote directory: the latest hook record's, or
    /// the counted `claude agents --json` listing's for this pid. Never
    /// canonicalized or opened by either side; the client validates it on the
    /// owning remote authority before use.
    #[serde(default)]
    pub cwd: Option<RemotePath>,
    pub activity: ClaudeActivity,
    /// Sanitized hook session title; empty when none was reported.
    #[serde(default)]
    pub title: String,
    /// Orders sessions by their latest start, prompt or directory change.
    pub recency: u64,
    /// The session runs under another owned session, as a `claude -p` does.
    #[serde(default)]
    pub nested: bool,
}

/// Complete revisioned owned-session state for one tab, in attachment order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClaudeSessionSnapshot {
    /// Monotonic within the current connection epoch. Must be positive.
    pub revision: u64,
    /// Whether the staged Claude Code package and the tab's spool are bound.
    pub hooks_available: bool,
    pub sessions: Vec<ClaudeSessionInfo>,
}
impl ClaudeSessionSnapshot {
    /// Wire-shape validation only; identity, epoch and revision progression
    /// stay with the envelope and the client.
    pub fn validate(&self) -> Result<(), ProtocolError> {
        if self.revision == 0 || self.sessions.len() > made_bridge::state::MAX_SESSIONS {
            return Err(ProtocolError::Malformed);
        }
        let mut seen = std::collections::HashSet::with_capacity(self.sessions.len());
        for session in &self.sessions {
            if !bounded_session_id(&session.session_id)
                || !seen.insert(session.session_id.as_str())
                || session.pid == 0
                || !bounded_claude_text(&session.title, true)
            {
                return Err(ProtocolError::Malformed);
            }
        }
        Ok(())
    }
}

/// One agent-view background session of the latest listing: the normalized
/// name the client compares with its own terminal title, and its directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClaudeBackgroundEntry {
    pub name: String,
    pub cwd: RemotePath,
    /// Which conversation it is, for the browser panel.
    #[serde(default)]
    pub session_id: String,
}

/// The agent-view part of one fresh `claude agents --json` listing. The
/// owned pids' listed directories are already applied to the sessions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClaudeListingResult {
    /// The listings' own sequence, separate from the snapshots' and
    /// restarting at 1 after reattach. Must be positive.
    pub revision: u64,
    pub background: Vec<ClaudeBackgroundEntry>,
}
impl ClaudeListingResult {
    pub fn validate(&self) -> Result<(), ProtocolError> {
        if self.revision == 0
            || self.background.len() > MAX_CLAUDE_BACKGROUND
            || self
                .background
                .iter()
                .any(|entry| !bounded_claude_text(&entry.name, false))
        {
            return Err(ProtocolError::Malformed);
        }
        Ok(())
    }
}

fn bounded_claude_text(text: &str, empty_ok: bool) -> bool {
    (empty_ok || !text.is_empty())
        && text.chars().count() <= MAX_CLAUDE_TITLE_CHARS
        && !text.chars().any(char::is_control)
}

/// What a file looked like when the server read it or last wrote it, as the
/// server stamped it. The client only hands it back; the comparison runs on the
/// server, so a check and the write it guards are never split by a round trip.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileVersionWire {
    pub size: u64,
    /// Modification time as seconds and nanoseconds since the epoch. Recorded
    /// but not decisive, like the local version.
    pub modified: Option<(u64, u32)>,
    pub hash: u64,
}
impl FileVersionWire {
    pub fn from_version(version: &made_explorer::save::FileVersion) -> Self {
        Self {
            size: version.size(),
            modified: version
                .modified()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|elapsed| (elapsed.as_secs(), elapsed.subsec_nanos())),
            hash: version.content_hash(),
        }
    }
    pub fn to_version(&self) -> made_explorer::save::FileVersion {
        made_explorer::save::FileVersion::from_parts(
            self.size,
            self.modified.map(|(secs, nanos)| {
                std::time::UNIX_EPOCH + std::time::Duration::new(secs, nanos.min(999_999_999))
            }),
            self.hash,
        )
    }
}

/// The root that owned a document kept open across an automatic root change:
/// the generation it had and its path. The server honors it only when it is a
/// root this very tab held, so it cannot name a root the tab never had.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OwningRoot {
    pub generation: u64,
    pub path: RemotePath,
}

/// Classification of a media read, decided on the server by the extension and
/// the size cap. Decoding stays on the client.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MediaState {
    Loaded,
    NotMedia,
    TooLarge,
    Missing,
    Unreadable,
    NotRegular,
}

/// How the file on the server differs from the version a save was based on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DiskWire {
    Changed,
    Missing,
    Unreadable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SaveFailure {
    TooLarge,
    OutsideRoot,
    NotRegular,
    FolderMissing,
    ReadOnly,
    Io,
    /// The named owning root is not one this tab held.
    Unauthorized,
}

/// Result of one save. The file on the server is unchanged for every variant
/// but `Saved`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SaveWire {
    Saved {
        version: FileVersionWire,
        recreated: bool,
    },
    Conflict {
        disk: DiskWire,
    },
    Failed {
        reason: SaveFailure,
    },
}

/// Closed reasons a file operation or a delete was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FileFailure {
    InvalidName,
    OutsideRoot,
    RootNotOperable,
    SourceMissing,
    NotAFolder,
    NameTaken,
    MoveIntoSelf,
    CrossesFilesystem,
    PermissionDenied,
    ReadOnlyFilesystem,
    Io,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum FileOpWire {
    Created {
        path: RemotePath,
        directory: bool,
    },
    Moved {
        from: RemotePath,
        to: RemotePath,
        directory: bool,
    },
    NoChange,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum FileOpReply {
    Done { done: FileOpWire },
    Failed { reason: FileFailure },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum DeleteWire {
    Removed {
        path: RemotePath,
        removed: u64,
    },
    /// The determination repeated before the deletion was no longer
    /// recoverable: nothing was removed.
    NoLongerRecoverable,
    Refused {
        reason: FileFailure,
    },
    /// The deletion failed after removing part of the entry.
    Partial {
        removed: u64,
        failures: u64,
    },
}

/// How a diff read ended; the bytes that follow are the diff text, the reason
/// or nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DiffState {
    Text,
    TooLarge,
    Unavailable,
}

/// State of a branch write the server started.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum WriteState {
    /// Git is still running: not a failure and not an unknown outcome.
    Running,
    Finished {
        outcome: crate::git_branch::BranchOutcome,
    },
    /// The server has no record of the write.
    Unknown,
}

/// State of a sync operation the server started.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum SyncState {
    /// Git is still running: not a failure and not an unknown outcome.
    Running,
    Finished {
        outcome: crate::git_sync::SyncOutcome,
        /// An automatic fetch that changed nothing the strip shows (no count,
        /// upstream or reference): the client need not wake for it. Always
        /// false for a manual operation.
        quiet: bool,
    },
    /// The server has no record of it: the client reports the outcome as
    /// unknown until git state is read again, and retries nothing.
    Unknown,
}

/// Serialize a structured payload for a chunked reply.
pub fn encode_structured<T: Serialize>(value: &T, cap: u64) -> Result<Vec<u8>, ProtocolError> {
    let bytes = serde_json::to_vec(value).map_err(|_| ProtocolError::Malformed)?;
    if bytes.len() as u64 > cap {
        return Err(ProtocolError::Limit);
    }
    Ok(bytes)
}

/// Parse a structured payload gathered from a chunked reply, bounded first.
pub fn decode_structured<T: serde::de::DeserializeOwned>(
    bytes: &[u8],
    cap: u64,
) -> Result<T, ProtocolError> {
    if bytes.len() as u64 > cap {
        return Err(ProtocolError::Limit);
    }
    serde_json::from_slice(bytes).map_err(|_| ProtocolError::Malformed)
}

/// The session a launch opens.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionResume {
    pub id: String,
    /// What its program attaches to when the session is running; without it
    /// the session is resumed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attach: Option<String>,
}

/// One worktree's whole-working-tree change counts reported by the server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorktreeCountEntry {
    pub path: RemotePath,
    pub counts: Option<crate::git::ChangeCounts>,
}

/// Incremental serialized-size guard for [`Operation::WorktreeCountsResult`].
/// Stops adding entries before the serialized frame nears [`MAX_FRAME_BYTES`].
#[derive(Debug, Clone, Copy)]
pub struct WorktreeCountsFrameBudget {
    used_bytes: usize,
    max_payload_bytes: usize,
}

impl WorktreeCountsFrameBudget {
    pub const fn new(max_payload_bytes: usize) -> Self {
        Self {
            used_bytes: 0,
            max_payload_bytes,
        }
    }

    fn entry_wire_bytes(entry: &WorktreeCountEntry) -> Option<usize> {
        serde_json::to_vec(entry)
            .ok()
            .and_then(|bytes| bytes.len().checked_add(1))
    }

    /// Whether `entry` would fit within the remaining frame budget.
    pub fn can_fit(&self, entry: &WorktreeCountEntry) -> bool {
        Self::entry_wire_bytes(entry)
            .and_then(|size| self.used_bytes.checked_add(size))
            .is_some_and(|total| total <= self.max_payload_bytes)
    }

    /// Account for `entry` if it fits; returns `false` without advancing when
    /// adding it would exceed the remaining frame budget.
    pub fn try_push(&mut self, entry: &WorktreeCountEntry) -> bool {
        let Some(total) = Self::entry_wire_bytes(entry)
            .and_then(|size| self.used_bytes.checked_add(size))
            .filter(|total| *total <= self.max_payload_bytes)
        else {
            return false;
        };
        self.used_bytes = total;
        true
    }
}

/// Closed verbs and their replies. Content-bearing Debug is deliberately opaque.
/// Each streamed result keeps the request id, identity and an explicit final bit.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", content = "data", deny_unknown_fields)]
pub enum Operation {
    Capabilities,
    CapabilitiesResult {
        capabilities: Capabilities,
    },
    Open {
        directory: RemotePath,
        target: LaunchTarget,
        /// The session of the target's program to resume. Omitted from the
        /// wire when absent, so a plain launch is the frame it always was.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resume: Option<SessionResume>,
        rows: u16,
        cols: u16,
        /// The tab opens in the chat: nothing is started in its terminal.
        /// Omitted from the wire when false, like `resume`.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        chat: bool,
    },
    Attach {
        rows: u16,
        cols: u16,
    },
    /// Attach to a session that another Made opened, which then cannot come
    /// back to it by itself.
    TakeOver {
        rows: u16,
        cols: u16,
    },
    Attached,
    /// Made quits. A session whose agent works, or whose shell runs a command,
    /// goes on and answers `Left`; any other one closes.
    Leave,
    Left,
    Close,
    Closed {
        confirmed: bool,
        /// A branch write git has started keeps running under the lease after
        /// this close; its outcome is read at the next attach. Absent from
        /// older helpers, which read as false.
        #[serde(default)]
        write_continues: bool,
    },
    Heartbeat,
    Ack,
    Cancel {
        request_id: u64,
    },
    RootValidate {
        path: RemotePath,
    },
    RootSelect {
        path: RemotePath,
    },
    RootResult {
        requested: RemotePath,
        path: RemotePath,
        generation: u64,
    },
    List {
        path: RemotePath,
    },
    Listed {
        path: RemotePath,
        entries: Vec<DirectoryEntry>,
        truncated: bool,
        done: bool,
    },
    Preview {
        path: RemotePath,
        /// Folder outside the root the user allowed read-only for this Made
        /// session. Omitted for in-root reads.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        grant: Option<RemotePath>,
    },
    Refresh {
        path: RemotePath,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        grant: Option<RemotePath>,
    },
    PreviewResult {
        path: RemotePath,
        kind: PreviewKind,
        offset: u64,
        data: Chunk,
        done: bool,
    },
    Watch {
        path: RemotePath,
    },
    Rescan {
        path: RemotePath,
    },
    /// Reply to `Watch`, `WatchDir` and `Rescan`, and the unsolicited push
    /// that follows a `Watch`/`WatchDir` acknowledgement under the same
    /// request id. A `Watch` push names the watched path itself (anything
    /// beneath it may have changed). A `WatchDir` push names the entry that
    /// changed inside the watched directory, or the directory itself.
    Changed {
        path: RemotePath,
    },
    /// Subscribe to one directory, non-recursively; additive, so a tab holds
    /// one subscription per expanded folder (at most `MAX_DIR_WATCHES`).
    /// Acknowledged with `Changed { path }`, then every change inside the
    /// directory is pushed as `Changed` under this request id. Subscribing to
    /// the workspace root also subscribes to the repository metadata the root
    /// belongs to (`HEAD`, the index, refs), reported as `GitChanged` under the
    /// same request id. A companion that predates it treats an unknown
    /// operation as a fatal decode error, so it is sent only to a supervisor
    /// whose `Capabilities.watch_dirs` is true.
    WatchDir {
        path: RemotePath,
    },
    /// Release the `WatchDir` subscription of `path`. Answered with `Ack`.
    UnwatchDir {
        path: RemotePath,
    },
    /// Unsolicited, under the request id of the root's `WatchDir`: the Git
    /// state of the watched root (HEAD, index, refs) changed.
    GitChanged,
    GitRead {
        command: GitRead,
    },
    GitResult {
        command: GitRead,
        offset: u64,
        data: Chunk,
        done: bool,
    },
    SessionState,
    SessionSnapshot {
        snapshot: made_bridge::state::SessionSnapshot,
    },
    Focus {
        session_id: String,
    },
    FocusResult {
        session_id: String,
        accepted: bool,
    },
    GrokState,
    GrokSnapshot {
        snapshot: GrokSessionSnapshot,
    },
    GrokEvent {
        event: GrokSessionEvent,
    },
    /// Request the tab's owned remote Antigravity state (SSH-14).
    AntigravityState,
    /// Reply to `AntigravityState`.
    AntigravitySnapshot {
        snapshot: AntigravitySessionSnapshot,
    },
    /// Unsolicited owned-session state change under the attach request id.
    AntigravityEvent {
        snapshot: AntigravitySessionSnapshot,
    },
    /// Request the current Codex session metadata for this tab.
    CodexState,
    CodexSnapshot {
        snapshot: CodexSessionSnapshot,
    },
    CodexEvent {
        snapshot: CodexSessionSnapshot,
    },
    /// Request the tab's owned remote Claude Code state.
    ClaudeState,
    /// Reply to `ClaudeState`.
    ClaudeSnapshot {
        snapshot: ClaudeSessionSnapshot,
    },
    /// Unsolicited owned-session state change under the attach request id.
    ClaudeEvent {
        snapshot: ClaudeSessionSnapshot,
    },
    /// A client-detected listing trigger. It carries no input or title bytes.
    ClaudeTrigger,
    /// Unsolicited agent-view result of a fresh listing.
    ClaudeListing {
        listing: ClaudeListingResult,
    },
    ShellCwd {
        path: RemotePath,
    },
    /// Unsolicited, under the attach request id: a terminal child asked to
    /// open this URL. Shown to the user for confirmation, never opened
    /// automatically. Sent only to an attached client and never replayed.
    OpenUrlRequest {
        url: String,
    },
    TerminalInput {
        data: Chunk,
    },
    TerminalOutput {
        data: Chunk,
        /// Required. Missing is malformed, not completion. `false` frames must
        /// carry bytes. The single `true` frame ends a resnapshot and may be empty.
        done: bool,
    },
    TerminalResize {
        rows: u16,
        cols: u16,
    },
    TerminalExit {
        code: u32,
    },
    /// Start the remote interactive shell (the one `LaunchTarget::Shell`
    /// starts) in this attachment's terminal after a launch-bar TUI exited
    /// cleanly. The screen and scrollback the TUI left stay; the new shell
    /// runs at the terminal's current size in `directory`, or in `fallback`
    /// (the tab's launch folder) when `directory` is not a usable directory
    /// on the server. Refused while the child still runs. Answered with
    /// `ShellStarted`.
    StartShell {
        directory: RemotePath,
        fallback: RemotePath,
    },
    /// Reply to `StartShell`: the directory the new shell starts in.
    ShellStarted {
        path: RemotePath,
    },
    /// A piece of the browser's channel (`crate::browser_link`), in either
    /// direction: how many bytes the sender took, and the next ones. No reply.
    /// The client begins; the server's pieces ride the attach id.
    BrowserLink {
        credit: u32,
        data: Chunk,
    },
    /// The same for the channel of the chat (`crate::chat_link`), which can
    /// end and begin again: each has a higher number than the one before it,
    /// and a piece without anything in it tells that it ended.
    ChatLink {
        channel: u32,
        credit: u32,
        data: Chunk,
    },
    UploadBegin {
        upload_id: u64,
        total: u64,
    },
    UploadChunk {
        upload_id: u64,
        offset: u64,
        data: Chunk,
    },
    UploadCommit {
        upload_id: u64,
    },
    UploadResult {
        upload_id: u64,
        path: RemotePath,
    },
    UploadAbort {
        upload_id: u64,
    },
    /// Read a document for editing: the text plus the version the server
    /// stamped on it and whether the user can write it.
    DocumentOpen {
        path: RemotePath,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        grant: Option<RemotePath>,
    },
    DocumentResult {
        path: RemotePath,
        kind: PreviewKind,
        version: Option<FileVersionWire>,
        writable: bool,
        offset: u64,
        data: Chunk,
        done: bool,
    },
    /// Read image, SVG or font bytes under the 16 MiB cap.
    MediaRead {
        path: RemotePath,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        grant: Option<RemotePath>,
    },
    MediaResult {
        path: RemotePath,
        state: MediaState,
        /// File size in bytes; for `TooLarge` it is the size that was refused.
        size: u64,
        offset: u64,
        data: Chunk,
        done: bool,
    },
    /// Read the local image `target` of the rendered `document` under the same
    /// cap, whatever its name says it is: it is recognized by its content on
    /// the client. `target` and `owner` are as in `LinkResolve`.
    DocumentImageRead {
        document: RemotePath,
        target: LinkBytes,
        owner: Option<OwningRoot>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        grant: Option<RemotePath>,
    },
    DocumentImageResult {
        document: RemotePath,
        target: LinkBytes,
        state: MediaState,
        /// As in `MediaResult`.
        size: u64,
        offset: u64,
        data: Chunk,
        done: bool,
    },
    /// What the relative link `target` of `document` leads to. `owner` names
    /// the root of a retained document as in `SaveBegin`. Nothing is read.
    LinkResolve {
        document: RemotePath,
        target: LinkBytes,
        owner: Option<OwningRoot>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        grant: Option<RemotePath>,
    },
    /// Repeats what was asked: the client follows it only for that.
    LinkResolved {
        document: RemotePath,
        target: LinkBytes,
        answer: LinkAnswer,
    },
    /// Begin a save. The bytes follow in `SaveChunk` frames and the save runs
    /// on `SaveCommit`. `owner` names the root that owned a document kept open
    /// across an automatic root change; `None` is the tab's current root.
    SaveBegin {
        save_id: u64,
        path: RemotePath,
        expected: FileVersionWire,
        overwrite: bool,
        owner: Option<OwningRoot>,
        total: u64,
    },
    SaveChunk {
        save_id: u64,
        offset: u64,
        data: Chunk,
    },
    SaveCommit {
        save_id: u64,
    },
    SaveAbort {
        save_id: u64,
    },
    SaveResult {
        save_id: u64,
        outcome: SaveWire,
    },
    FileCreate {
        folder: RemotePath,
        name: String,
        directory: bool,
    },
    FileRename {
        path: RemotePath,
        name: String,
    },
    FileMove {
        path: RemotePath,
        destination: RemotePath,
    },
    FileOpResult {
        reply: FileOpReply,
    },
    /// The recoverability determination of a permanent delete.
    DeleteCheck {
        path: RemotePath,
    },
    DeleteChecked {
        path: RemotePath,
        recoverable: bool,
    },
    /// Delete permanently. With `recheck` the determination is repeated first
    /// and nothing is removed when it is no longer recoverable.
    DeletePermanent {
        path: RemotePath,
        recheck: bool,
    },
    DeleteResult {
        outcome: DeleteWire,
    },
    /// One file's change diff; `path` and `original` lie inside the root.
    DiffRead {
        side: crate::git_diff::DiffSide,
        path: RemotePath,
        original: Option<RemotePath>,
    },
    DiffResult {
        state: DiffState,
        offset: u64,
        data: Chunk,
        done: bool,
    },
    BranchRead,
    /// Serialized `BranchListRead`.
    BranchListResult {
        offset: u64,
        data: Chunk,
        done: bool,
    },
    /// Read the commit list or the files of one commit.
    HistoryRead {
        query: crate::git_history::HistoryQuery,
    },
    /// Serialized [`crate::git_history::HistoryRead`].
    HistoryResult {
        offset: u64,
        data: Chunk,
        done: bool,
    },
    /// Read bounded whole-working-tree change counts for resolved non-bare
    /// worktrees listed by the current root's repository. Takes no path
    /// operand: paths come exclusively from the current root's worktree list.
    WorktreeCountsRead,
    /// Bounded whole-working-tree change counts for listed non-bare worktrees.
    WorktreeCountsResult {
        entries: Vec<WorktreeCountEntry>,
        truncated: bool,
    },
    /// Start a branch write. Acknowledged at once; git runs to completion on
    /// the server whatever the connection does, and the client asks for the
    /// result with `BranchWriteStatus`.
    BranchWriteStart {
        write: crate::git_branch::BranchWrite,
    },
    BranchWriteStarted {
        write_id: u64,
        /// False when another write is still running: nothing was started.
        fresh: bool,
    },
    BranchWriteStatus {
        write_id: u64,
    },
    BranchWriteState {
        write_id: u64,
        state: WriteState,
    },
    /// Start a sync operation on the current branch of the repository at the
    /// tab's current root. Acknowledged at once; git runs to completion on the
    /// server, with the server user's own git, configuration and credentials,
    /// whatever the connection does, and the client asks for the result with
    /// `SyncStatus`. `automatic_bound_secs` is set only by an automatic fetch:
    /// the server stops git once it has run that long (at most
    /// [`crate::git_sync::AUTOMATIC_FETCH_BOUND`]), connected or not. A manual
    /// operation has none and is never stopped for its duration.
    SyncStart {
        op: crate::git_sync::SyncOp,
        #[serde(default)]
        automatic_bound_secs: Option<u32>,
    },
    SyncStarted {
        sync_id: u64,
        /// False when another write is still running, whose id this is:
        /// nothing was started.
        fresh: bool,
    },
    SyncStatus {
        sync_id: u64,
    },
    SyncProgress {
        sync_id: u64,
        state: SyncState,
    },
    /// Begin the one request transfer of a discard: `total` bytes in `parts`
    /// parts follow in `DiscardChunk` frames, and the work starts on
    /// `DiscardStart`. `root` is the tab's root and `toplevel` the top level of
    /// the working tree the paths are relative to: the request is refused when
    /// the tab shows another by then.
    DiscardBegin {
        transfer_id: u64,
        verb: DiscardVerb,
        root: RemotePath,
        toplevel: RemotePath,
        paths: u32,
        parts: u32,
        total: u64,
    },
    DiscardChunk {
        transfer_id: u64,
        part: u32,
        data: Chunk,
    },
    /// Start the job of a whole transfer. Acknowledged at once; the client asks
    /// for its end with `DiscardStatus`.
    DiscardStart {
        transfer_id: u64,
    },
    DiscardStarted {
        job_id: u64,
        /// False when another write is still running, whose id this is: nothing
        /// was started.
        fresh: bool,
    },
    DiscardAbort {
        transfer_id: u64,
    },
    DiscardStatus {
        job_id: u64,
    },
    DiscardState {
        job_id: u64,
        state: DiscardJobState,
    },
    /// Read the next part of a finished job's answer, one frame per request.
    DiscardRead {
        job_id: u64,
        part: u32,
    },
    DiscardPart {
        job_id: u64,
        part: u32,
        data: Chunk,
    },
    /// Drop a check, lookup or recording that is no longer wanted. A write is
    /// never cancelled.
    DiscardCancel {
        job_id: u64,
    },
    /// Which write runs on the server now, asked after the resnapshot.
    WriteQuery,
    WriteRunning {
        running: Option<RunningWrite>,
    },
    /// Keep the root the tab just left (or holds now) for a document that
    /// stays open under it, until `ReleaseRoot`. One root at a time: a new
    /// one replaces the old.
    RetainRoot {
        owner: OwningRoot,
    },
    /// The document that kept a root is gone: drop it.
    ReleaseRoot,
    Error {
        code: ErrorCode,
    },
}
impl fmt::Debug for Operation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Operation(<redacted>)")
    }
}

/// Session-identifier shape shared by OpenCode focus and the Grok surface:
/// non-empty, bounded in characters, no control bytes (NUL included).
fn bounded_session_id(session_id: &str) -> bool {
    !session_id.is_empty()
        && session_id.chars().count() <= made_bridge::state::MAX_SESSION_ID_CHARS
        && !session_id.chars().any(char::is_control)
}

/// Shape of one text frame of a document or preview stream. UTF-8 sequences
/// may span frames; `ReplyProgress` validates the complete byte stream
/// incrementally, including its final tail.
fn validate_text_frame(
    kind: PreviewKind,
    offset: u64,
    data: &Chunk,
    done: bool,
) -> Result<(), ProtocolError> {
    if offset
        .checked_add(data.0.len() as u64)
        .is_none_or(|n| n > MAX_PREVIEW_BYTES)
        || (kind != PreviewKind::Text && (!data.0.is_empty() || offset != 0 || !done))
    {
        return Err(ProtocolError::Limit);
    }
    let sniff = made_explorer::preview::BINARY_SNIFF_LEN;
    if kind == PreviewKind::Text && offset < sniff as u64 {
        let start = usize::try_from(offset).map_err(|_| ProtocolError::Limit)?;
        let n = (sniff - start).min(data.0.len());
        if data.0[..n].contains(&0) {
            return Err(ProtocolError::Malformed);
        }
    }
    Ok(())
}

fn branch_write_bounded(write: &crate::git_branch::BranchWrite) -> bool {
    use crate::git_branch::BranchWrite::*;
    match write {
        Switch { name } | Create { name } | Delete { name } | ForceDelete { name } => {
            name.len() <= MAX_WIRE_TEXT_BYTES
        }
        SwitchRemote { remote, name } | DeleteRemote { remote, name } => {
            remote.len() <= MAX_WIRE_TEXT_BYTES && name.len() <= MAX_WIRE_TEXT_BYTES
        }
    }
}

fn sync_start_valid(
    op: &crate::git_sync::SyncOp,
    automatic_bound_secs: Option<u32>,
) -> Result<(), ProtocolError> {
    use crate::git_sync::{SyncOp, AUTOMATIC_FETCH_BOUND};
    if let SyncOp::Publish { remote } = op {
        if remote.len() > MAX_WIRE_TEXT_BYTES {
            return Err(ProtocolError::Limit);
        }
    }
    match automatic_bound_secs {
        None => Ok(()),
        Some(secs) if secs == 0 || u64::from(secs) > AUTOMATIC_FETCH_BOUND.as_secs() => {
            Err(ProtocolError::Limit)
        }
        // Only a fetch runs without the user.
        Some(_) if *op != SyncOp::Fetch => Err(ProtocolError::Malformed),
        Some(_) => Ok(()),
    }
}

fn sync_state_bounded(state: &SyncState) -> bool {
    use crate::git_sync::SyncOutcome;
    match state {
        SyncState::Finished {
            outcome: SyncOutcome::Failed { message, .. },
            ..
        } => message.len() <= MAX_WIRE_TEXT_BYTES,
        _ => true,
    }
}

fn branch_outcome_bounded(outcome: &crate::git_branch::BranchOutcome) -> bool {
    use crate::git_branch::BranchOutcome::*;
    match outcome {
        Done | Unchanged | FileFilters => true,
        DoneWithWarning { message } | Refused { message } => message.len() <= MAX_WIRE_TEXT_BYTES,
        Invalid { reason } | Unavailable { reason } => reason.len() <= MAX_WIRE_TEXT_BYTES,
    }
}

impl Operation {
    pub fn validate(&self) -> Result<(), ProtocolError> {
        match self {
            Self::Open { rows, cols, .. }
            | Self::Attach { rows, cols }
            | Self::TakeOver { rows, cols }
            | Self::TerminalResize { rows, cols }
                if *rows == 0 || *cols == 0 =>
            {
                return Err(ProtocolError::Limit);
            }
            Self::Open {
                target,
                resume: Some(resume),
                ..
            } if *target == LaunchTarget::Shell
                || !valid_session_id(&resume.id)
                || resume
                    .attach
                    .as_ref()
                    .is_some_and(|id| !valid_session_id(id)) =>
            {
                return Err(ProtocolError::Limit);
            }
            Self::Cancel { request_id: 0 }
            | Self::RootResult { generation: 0, .. }
            | Self::UploadBegin { upload_id: 0, .. }
            | Self::UploadChunk { upload_id: 0, .. }
            | Self::UploadCommit { upload_id: 0 }
            | Self::UploadAbort { upload_id: 0 }
            | Self::UploadResult { upload_id: 0, .. } => return Err(ProtocolError::Identity),
            Self::UploadBegin { total, .. } if *total == 0 || *total > MAX_UPLOAD_BYTES => {
                return Err(ProtocolError::Limit);
            }
            Self::UploadChunk { offset, data, .. } => {
                if offset
                    .checked_add(data.0.len() as u64)
                    .is_none_or(|n| n > MAX_UPLOAD_BYTES)
                {
                    return Err(ProtocolError::Limit);
                }
            }
            Self::PreviewResult {
                kind,
                offset,
                data,
                done,
                ..
            } => validate_text_frame(*kind, *offset, data, *done)?,
            Self::DocumentResult {
                kind,
                version,
                writable,
                offset,
                data,
                done,
                ..
            } => {
                validate_text_frame(*kind, *offset, data, *done)?;
                // Only a text document has a version and can be written.
                if (*kind == PreviewKind::Text) != version.is_some()
                    || (*kind != PreviewKind::Text && *writable)
                {
                    return Err(ProtocolError::Malformed);
                }
                if version.is_some_and(|version| version.size > MAX_PREVIEW_BYTES) {
                    return Err(ProtocolError::Limit);
                }
            }
            // No image is refused for its name.
            Self::DocumentImageResult {
                state: MediaState::NotMedia,
                ..
            } => return Err(ProtocolError::Malformed),
            Self::MediaResult {
                state,
                size,
                offset,
                data,
                done,
                ..
            }
            | Self::DocumentImageResult {
                state,
                size,
                offset,
                data,
                done,
                ..
            } => {
                let end = offset.checked_add(data.0.len() as u64);
                let bounded = match state {
                    MediaState::Loaded => {
                        *size <= MAX_MEDIA_BYTES
                            && end.is_some_and(|end| end <= *size && (!*done || end == *size))
                    }
                    // Nothing but the classification travels for these.
                    _ => data.0.is_empty() && *offset == 0 && *done,
                };
                if !bounded {
                    return Err(ProtocolError::Limit);
                }
            }
            Self::SaveBegin {
                save_id,
                expected,
                total,
                owner,
                ..
            } => {
                if *save_id == 0 || owner.as_ref().is_some_and(|owner| owner.generation == 0) {
                    return Err(ProtocolError::Identity);
                }
                if *total > MAX_SAVE_BYTES || expected.size > MAX_SAVE_BYTES {
                    return Err(ProtocolError::Limit);
                }
            }
            Self::SaveChunk {
                save_id,
                offset,
                data,
            } => {
                if *save_id == 0 {
                    return Err(ProtocolError::Identity);
                }
                if offset
                    .checked_add(data.0.len() as u64)
                    .is_none_or(|n| n > MAX_SAVE_BYTES)
                {
                    return Err(ProtocolError::Limit);
                }
            }
            Self::SaveCommit { save_id }
            | Self::SaveAbort { save_id }
            | Self::SaveResult { save_id, .. }
                if *save_id == 0 =>
            {
                return Err(ProtocolError::Identity);
            }
            Self::FileCreate { name, .. } | Self::FileRename { name, .. }
                if name.len() > MAX_WIRE_TEXT_BYTES =>
            {
                return Err(ProtocolError::Limit);
            }
            Self::DiffResult {
                state,
                offset,
                data,
                done,
            } => {
                if offset
                    .checked_add(data.0.len() as u64)
                    .is_none_or(|n| n > MAX_DIFF_WIRE_BYTES)
                    || (*state == DiffState::TooLarge
                        && (!data.0.is_empty() || *offset != 0 || !done))
                {
                    return Err(ProtocolError::Limit);
                }
            }
            Self::BranchListResult { offset, data, .. }
                if offset
                    .checked_add(data.0.len() as u64)
                    .is_none_or(|n| n > MAX_BRANCH_WIRE_BYTES) =>
            {
                return Err(ProtocolError::Limit);
            }
            Self::HistoryResult { offset, data, .. }
                if offset
                    .checked_add(data.0.len() as u64)
                    .is_none_or(|n| n > MAX_HISTORY_WIRE_BYTES) =>
            {
                return Err(ProtocolError::Limit);
            }
            Self::HistoryRead {
                query: crate::git_history::HistoryQuery::Log { limit, .. },
            } if *limit > crate::git_history::MAX_HISTORY_COMMITS => {
                return Err(ProtocolError::Limit);
            }
            Self::WorktreeCountsResult { entries, .. } => {
                if entries.len() > MAX_WORKTREE_COUNTS {
                    return Err(ProtocolError::Limit);
                }
                let mut seen = std::collections::HashSet::new();
                for entry in entries {
                    if !seen.insert(&entry.path) {
                        return Err(ProtocolError::Path);
                    }
                }
            }
            Self::BranchWriteStart { write } if !branch_write_bounded(write) => {
                return Err(ProtocolError::Limit);
            }
            Self::RetainRoot { owner }
            | Self::DocumentImageRead {
                owner: Some(owner), ..
            }
            | Self::LinkResolve {
                owner: Some(owner), ..
            } if owner.generation == 0 => return Err(ProtocolError::Identity),
            Self::BranchWriteStarted { write_id: 0, .. }
            | Self::BranchWriteStatus { write_id: 0 }
            | Self::BranchWriteState { write_id: 0, .. }
            | Self::SyncStarted { sync_id: 0, .. }
            | Self::SyncStatus { sync_id: 0 }
            | Self::SyncProgress { sync_id: 0, .. } => return Err(ProtocolError::Identity),
            Self::SyncStart {
                op,
                automatic_bound_secs,
            } => sync_start_valid(op, *automatic_bound_secs)?,
            Self::SyncProgress { state, .. } if !sync_state_bounded(state) => {
                return Err(ProtocolError::Limit);
            }
            Self::BranchWriteState {
                state: WriteState::Finished { outcome },
                ..
            } if !branch_outcome_bounded(outcome) => return Err(ProtocolError::Limit),
            Self::DiscardBegin { transfer_id: 0, .. }
            | Self::DiscardChunk { transfer_id: 0, .. }
            | Self::DiscardStart { transfer_id: 0 }
            | Self::DiscardAbort { transfer_id: 0 }
            | Self::DiscardStarted { job_id: 0, .. }
            | Self::DiscardStatus { job_id: 0 }
            | Self::DiscardState { job_id: 0, .. }
            | Self::DiscardRead { job_id: 0, .. }
            | Self::DiscardPart { job_id: 0, .. }
            | Self::DiscardCancel { job_id: 0 }
            | Self::WriteRunning {
                running: Some(RunningWrite { write_id: 0, .. }),
            } => return Err(ProtocolError::Identity),
            Self::DiscardBegin {
                verb,
                root,
                toplevel,
                paths,
                parts,
                total,
                ..
            } => {
                if *paths > MAX_DISCARD_PATHS || !transfer_fits(*parts, *total, MAX_DISCARD_BYTES) {
                    return Err(ProtocolError::Limit);
                }
                // Only the check names no path, and every path takes bytes.
                if (*verb == DiscardVerb::Check) != (*paths == 0) || (*paths == 0) != (*total == 0)
                {
                    return Err(ProtocolError::Malformed);
                }
                if !root.is_within(toplevel) {
                    return Err(ProtocolError::Path);
                }
            }
            Self::DiscardChunk { part, data, .. } | Self::DiscardPart { part, data, .. } => {
                if *part >= MAX_DISCARD_PARTS {
                    return Err(ProtocolError::Limit);
                }
                if data.0.is_empty() {
                    return Err(ProtocolError::Malformed);
                }
            }
            Self::DiscardRead { part, .. } if *part >= MAX_DISCARD_PARTS => {
                return Err(ProtocolError::Limit);
            }
            Self::DiscardState {
                state: DiscardJobState::Finished { parts, total },
                ..
            } if *parts == 0 || !transfer_fits(*parts, *total, MAX_DISCARD_ANSWER_BYTES) => {
                return Err(ProtocolError::Limit);
            }
            Self::GitResult { offset, data, .. }
                if offset
                    .checked_add(data.0.len() as u64)
                    .is_none_or(|n| n > MAX_GIT_BYTES) =>
            {
                return Err(ProtocolError::Limit);
            }
            Self::Listed { path, entries, .. } => {
                if entries.len() > MAX_LIST_BATCH {
                    return Err(ProtocolError::Limit);
                }
                let mut seen = std::collections::HashSet::new();
                for entry in entries {
                    if !entry.path.is_direct_child_of(path) || !seen.insert(&entry.path) {
                        return Err(ProtocolError::Path);
                    }
                }
            }
            Self::SessionSnapshot { snapshot } => snapshot
                .validate_with_path_semantics(made_bridge::state::PathSemantics::RemotePosix)
                .map_err(|_| ProtocolError::Malformed)?,
            Self::Focus { session_id } | Self::FocusResult { session_id, .. } => {
                if !bounded_session_id(session_id) {
                    return Err(ProtocolError::Malformed);
                }
            }
            Self::GrokSnapshot { snapshot } => {
                snapshot.validate().map_err(|_| ProtocolError::Malformed)?
            }
            Self::GrokEvent { event } => {
                if !bounded_session_id(&event.session_id) {
                    return Err(ProtocolError::Malformed);
                }
            }
            Self::CodexSnapshot { snapshot } | Self::CodexEvent { snapshot } => {
                snapshot.validate()?
            }
            Self::AntigravitySnapshot { snapshot } | Self::AntigravityEvent { snapshot } => {
                snapshot.validate()?
            }
            Self::ClaudeSnapshot { snapshot } | Self::ClaudeEvent { snapshot } => {
                snapshot.validate()?
            }
            Self::ClaudeListing { listing } => listing.validate()?,
            // The same validator the helper and the client apply; the wire
            // value must already be in its normalized form.
            Self::OpenUrlRequest { url } => {
                if !made_platform::open_url::validate_url(url)
                    .is_ok_and(|safe| safe.as_str() == url)
                {
                    return Err(ProtocolError::Malformed);
                }
            }
            Self::UploadResult { path, .. } => {
                if path.to_utf8()?.chars().any(char::is_control) {
                    return Err(ProtocolError::Path);
                }
            }
            Self::CapabilitiesResult { capabilities }
                if capabilities.helper_version.is_empty()
                    || capabilities.helper_version.len() > 128
                    || capabilities.helper_version.chars().any(char::is_control)
                    || capabilities.tui_roots.len() > 16 =>
            {
                return Err(ProtocolError::Malformed);
            }
            // No serde default: a missing bit never deserializes as false.
            // An empty non-final frame is not a resnapshot end.
            Self::TerminalOutput { data, done: false } if data.as_bytes().is_empty() => {
                return Err(ProtocolError::Malformed);
            }
            _ => {}
        }
        Ok(())
    }
    /// True only for interactive terminal traffic; never send through the RPC
    /// retry queue. Unknown delivery after a break is not exactly-once delivery.
    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            Self::TerminalInput { .. }
                | Self::TerminalOutput { .. }
                | Self::TerminalResize { .. }
                | Self::TerminalExit { .. }
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireEnvelope {
    pub major: u16,
    pub identity: Identity,
    pub request_id: u64,
    pub operation: Operation,
}
impl WireEnvelope {
    pub fn new(identity: Identity, request_id: u64, operation: Operation) -> Self {
        Self {
            major: PROTOCOL_MAJOR,
            identity,
            request_id,
            operation,
        }
    }
    pub fn validate(&self) -> Result<(), ProtocolError> {
        if self.major != PROTOCOL_MAJOR {
            return Err(ProtocolError::Version);
        }
        self.identity.validate()?;
        if self.request_id == 0 {
            return Err(ProtocolError::Identity);
        }
        self.operation.validate()
    }
    /// Client request confinement. An outside-root transition needs an exact
    /// grant from the owning tab's explicit selection/validated cwd/session
    /// report. This is lexical authorization, NOT remote filesystem attestation;
    /// the server must still use PathGuard on the actual filesystem.
    pub fn validate_request(
        &self,
        root: &RemotePath,
        root_grant: Option<&RemotePath>,
    ) -> Result<(), ProtocolError> {
        self.validate()?;
        use Operation::*;
        match &self.operation {
            Open {
                directory: path, ..
            }
            | RootValidate { path }
            | RootSelect { path } => {
                if !path.is_within(root) && root_grant != Some(path) {
                    return Err(ProtocolError::Path);
                }
            }
            Preview { path, grant } | Refresh { path, grant } => {
                let granted = grant
                    .as_ref()
                    .is_some_and(|folder| path != folder && path.is_within(folder));
                if !path.is_within(root) && !granted {
                    return Err(ProtocolError::Path);
                }
            }
            DocumentOpen { path, grant } | MediaRead { path, grant } => {
                let granted = grant
                    .as_ref()
                    .is_some_and(|folder| path != folder && path.is_within(folder));
                if !path.is_within(root) && !granted {
                    return Err(ProtocolError::Path);
                }
            }
            List { path }
            | Watch { path }
            | WatchDir { path }
            | UnwatchDir { path }
            | Rescan { path }
            | FileRename { path, .. }
            | DeleteCheck { path }
            | DeletePermanent { path, .. } => {
                if !path.is_within(root) {
                    return Err(ProtocolError::Path);
                }
            }
            FileCreate { folder, .. } => {
                if !folder.is_within(root) {
                    return Err(ProtocolError::Path);
                }
            }
            FileMove { path, destination } => {
                if !path.is_within(root) || !destination.is_within(root) {
                    return Err(ProtocolError::Path);
                }
            }
            DiffRead { path, original, .. } => {
                if !path.is_within(root) || original.as_ref().is_some_and(|o| !o.is_within(root)) {
                    return Err(ProtocolError::Path);
                }
            }
            // A save, and what a rendered document reads, is confined to the
            // tab's current root or, for a document kept open across an
            // automatic root change, the root that owned it.
            SaveBegin { path, owner, .. } => {
                if !path.is_within(owner.as_ref().map_or(root, |owner| &owner.path)) {
                    return Err(ProtocolError::Path);
                }
            }
            DocumentImageRead {
                document: path,
                owner,
                grant,
                ..
            }
            | LinkResolve {
                document: path,
                owner,
                grant,
                ..
            } => {
                let granted = grant
                    .as_ref()
                    .is_some_and(|folder| path != folder && path.is_within(folder));
                if !path.is_within(owner.as_ref().map_or(root, |owner| &owner.path)) && !granted {
                    return Err(ProtocolError::Path);
                }
            }
            // A discard is asked for the tab's current root, never beneath it or
            // above it.
            DiscardBegin {
                root: discard_root, ..
            } => {
                if discard_root != root {
                    return Err(ProtocolError::Path);
                }
            }
            SaveChunk { .. }
            | SaveCommit { .. }
            | SaveAbort { .. }
            | DiscardChunk { .. }
            | DiscardStart { .. }
            | DiscardAbort { .. }
            | DiscardStatus { .. }
            | DiscardRead { .. }
            | DiscardCancel { .. }
            | WriteQuery
            | BranchRead
            | HistoryRead { .. }
            | WorktreeCountsRead
            | BranchWriteStart { .. }
            | BranchWriteStatus { .. }
            | SyncStart { .. }
            | SyncStatus { .. }
            | RetainRoot { .. }
            | ReleaseRoot
            | Capabilities
            | Attach { .. }
            | TakeOver { .. }
            | Leave
            | Close
            | Heartbeat
            | Cancel { .. }
            | GitRead { .. }
            | SessionState
            | Focus { .. }
            | GrokState
            | AntigravityState
            | CodexState
            | ClaudeState
            | ClaudeTrigger
            | TerminalInput { .. }
            | TerminalResize { .. }
            | StartShell { .. }
            | BrowserLink { .. }
            | ChatLink { .. }
            | UploadBegin { .. }
            | UploadChunk { .. }
            | UploadCommit { .. }
            | UploadAbort { .. } => {}
            _ => return Err(ProtocolError::UnexpectedResponse),
        }
        Ok(())
    }
    /// Validate ONE frame's routing and reply shape/path. This does not validate
    /// stream offsets, aggregate bounds, cross-batch uniqueness, completion or
    /// UTF-8 across chunks. Consumers MUST use ReplyProgress for each request
    /// before accepting/accumulating replies. Neither API attests provenance.
    pub fn validate_reply(&self, request: &Self) -> Result<(), ProtocolError> {
        self.validate()?;
        request.validate()?;
        if !self.identity.matches(&request.identity) || self.request_id != request.request_id {
            return Err(ProtocolError::Identity);
        }
        use Operation::*;
        let valid = match (&request.operation, &self.operation) {
            (_, Error { .. }) => true,
            (Capabilities, CapabilitiesResult { .. })
            | (Open { .. } | Attach { .. } | TakeOver { .. }, Attached)
            | (Leave, Left)
            | (Leave | Close, Closed { .. })
            | (
                Heartbeat
                | Cancel { .. }
                | TerminalResize { .. }
                | TerminalInput { .. }
                | UploadBegin { .. }
                | UploadChunk { .. }
                | UploadAbort { .. }
                | ClaudeTrigger,
                Ack,
            )
            | (UnwatchDir { .. }, Ack)
            | (StartShell { .. }, ShellStarted { .. })
            | (SessionState, SessionSnapshot { .. })
            | (GrokState, GrokSnapshot { .. })
            | (AntigravityState, AntigravitySnapshot { .. })
            | (CodexState, CodexSnapshot { .. })
            | (ClaudeState, ClaudeSnapshot { .. }) => true,
            (
                RootValidate { path: a },
                RootResult {
                    requested: b,
                    generation,
                    ..
                },
            ) => a == b && *generation == request.identity.generation,
            (
                RootSelect { path: a },
                RootResult {
                    requested: b,
                    generation,
                    ..
                },
            ) => a == b && *generation > request.identity.generation,
            (List { path: a }, Listed { path: b, .. })
            | (Preview { path: a, .. } | Refresh { path: a, .. }, PreviewResult { path: b, .. })
            | (
                Watch { path: a } | WatchDir { path: a } | Rescan { path: a },
                Changed { path: b },
            ) => a == b,
            (GitRead { command: a }, GitResult { command: b, .. }) => a == b,
            (DocumentOpen { path: a, .. }, DocumentResult { path: b, .. })
            | (MediaRead { path: a, .. }, MediaResult { path: b, .. })
            | (DeleteCheck { path: a }, DeleteChecked { path: b, .. }) => a == b,
            (
                SaveBegin { .. }
                | SaveChunk { .. }
                | SaveAbort { .. }
                | DiscardBegin { .. }
                | DiscardChunk { .. }
                | DiscardAbort { .. }
                | DiscardCancel { .. }
                | RetainRoot { .. }
                | ReleaseRoot,
                Ack,
            ) => true,
            // Whether it is the answer to what was asked is checked where it is
            // followed, so that one that is not is refused with a notice.
            (LinkResolve { .. }, LinkResolved { .. })
            | (DiscardStart { .. }, DiscardStarted { .. })
            | (WriteQuery, WriteRunning { .. }) => true,
            (DiscardStatus { job_id: a }, DiscardState { job_id: b, .. }) => a == b,
            (
                DiscardRead { job_id: a, part: c },
                DiscardPart {
                    job_id: b, part: d, ..
                },
            ) => a == b && c == d,
            (
                DocumentImageRead {
                    document: a,
                    target: c,
                    ..
                },
                DocumentImageResult {
                    document: b,
                    target: d,
                    ..
                },
            ) => a == b && c == d,
            (SaveCommit { save_id: a }, SaveResult { save_id: b, .. }) => a == b,
            (FileCreate { .. } | FileRename { .. } | FileMove { .. }, FileOpResult { .. })
            | (DeletePermanent { .. }, DeleteResult { .. })
            | (DiffRead { .. }, DiffResult { .. })
            | (BranchRead, BranchListResult { .. })
            | (HistoryRead { .. }, HistoryResult { .. })
            | (WorktreeCountsRead, WorktreeCountsResult { .. })
            | (BranchWriteStart { .. }, BranchWriteStarted { .. }) => true,
            (BranchWriteStatus { write_id: a }, BranchWriteState { write_id: b, .. }) => a == b,
            (SyncStart { .. }, SyncStarted { .. }) => true,
            (SyncStatus { sync_id: a }, SyncProgress { sync_id: b, .. }) => a == b,
            (Focus { session_id: a }, FocusResult { session_id: b, .. }) => a == b,
            (UploadCommit { upload_id: a }, UploadResult { upload_id: b, .. }) => a == b,
            _ => false,
        };
        if valid {
            Ok(())
        } else {
            Err(ProtocolError::UnexpectedResponse)
        }
    }
}

/// Four-byte big-endian length + UTF-8 JSON. Allocation is bounded by the prefix.
pub fn encode(frame: &WireEnvelope) -> Result<Vec<u8>, ProtocolError> {
    frame.validate()?;
    encode_payload(frame)
}

fn encode_payload(frame: &impl Serialize) -> Result<Vec<u8>, ProtocolError> {
    let payload = serde_json::to_vec(frame).map_err(|_| ProtocolError::Malformed)?;
    if payload.len() > MAX_FRAME_BYTES {
        return Err(ProtocolError::Limit);
    }
    let length = u32::try_from(payload.len()).map_err(|_| ProtocolError::Limit)?;
    let mut bytes = length.to_be_bytes().to_vec();
    bytes.extend(payload);
    Ok(bytes)
}

/// Shared one-frame-at-a-time parsing for the tab and browse decoders.
fn push_frame<T: serde::de::DeserializeOwned>(
    buffer: &mut Vec<u8>,
    expected: &mut Option<usize>,
    bytes: &[u8],
    validate: impl FnOnce(&T) -> Result<(), ProtocolError>,
) -> Result<(usize, Option<T>), ProtocolError> {
    let mut consumed = 0;
    if expected.is_none() {
        let n = (4 - buffer.len()).min(bytes.len());
        buffer.extend_from_slice(&bytes[..n]);
        consumed += n;
        if buffer.len() < 4 {
            return Ok((consumed, None));
        }
        let length = u32::from_be_bytes(
            buffer[..4]
                .try_into()
                .map_err(|_| ProtocolError::Malformed)?,
        ) as usize;
        if length == 0 {
            return Err(ProtocolError::Malformed);
        }
        if length > MAX_FRAME_BYTES {
            return Err(ProtocolError::Limit);
        }
        buffer.clear();
        *expected = Some(length);
    }
    let length = expected.ok_or(ProtocolError::Malformed)?;
    let n = (length - buffer.len()).min(bytes.len() - consumed);
    buffer.extend_from_slice(&bytes[consumed..consumed + n]);
    consumed += n;
    if buffer.len() != length {
        return Ok((consumed, None));
    }
    let frame: T = serde_json::from_slice(buffer).map_err(|_| ProtocolError::Malformed)?;
    validate(&frame)?;
    buffer.clear();
    *expected = None;
    Ok((consumed, Some(frame)))
}

/// Incremental one-frame-at-a-time parser. Feed only bytes consumed by `push`;
/// drain each returned frame before feeding the remaining input. Any error is
/// terminal for this transport: discard the decoder and disconnect.
#[derive(Default)]
pub struct FrameDecoder {
    buffer: Vec<u8>,
    length: Option<usize>,
}
impl fmt::Debug for FrameDecoder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FrameDecoder")
            .field("buffered_bytes", &self.buffer.len())
            .field("expected_bytes", &self.length)
            .finish()
    }
}
impl FrameDecoder {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn push(&mut self, bytes: &[u8]) -> Result<(usize, Option<WireEnvelope>), ProtocolError> {
        push_frame(
            &mut self.buffer,
            &mut self.length,
            bytes,
            WireEnvelope::validate,
        )
    }
    pub fn finish(&self) -> Result<(), ProtocolError> {
        if self.buffer.is_empty() && self.length.is_none() {
            Ok(())
        } else {
            Err(ProtocolError::Malformed)
        }
    }
}

/// Bounded validation state for one correlated response stream. Owns only the
/// original request, at most MAX_DIRECTORY_ENTRIES unique path keys and three
/// pending UTF-8 bytes, never an accumulated preview/Git payload. Consumers may
/// append accepted bytes under these caps, but must wait for successful finish
/// before treating preview text as a complete UTF-8 document. Any accept error
/// poisons this instance; discard it and the partial result, never retry a frame.
pub struct ReplyProgress {
    request: WireEnvelope,
    entries: std::collections::HashSet<RemotePath>,
    bytes: u64,
    /// Version and writability the first document frame stated; every later
    /// frame must repeat them.
    document: Option<(Option<FileVersionWire>, bool)>,
    /// Classification and size the first media frame stated.
    media: Option<(MediaState, u64)>,
    diff_state: Option<DiffState>,
    preview_kind: Option<PreviewKind>,
    utf8_tail: Vec<u8>,
    done: bool,
    failed: bool,
    truncated: bool,
}
impl fmt::Debug for ReplyProgress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReplyProgress")
            .field("entries", &self.entries.len())
            .field("bytes", &self.bytes)
            .field("pending_utf8_bytes", &self.utf8_tail.len())
            .field("done", &self.done)
            .field("failed", &self.failed)
            .field("truncated", &self.truncated)
            .finish()
    }
}
impl ReplyProgress {
    /// The request must be a request verb, not an event or reply. Root grants
    /// and current-tab authorization are still checked by validate_request.
    pub fn new(request: WireEnvelope) -> Result<Self, ProtocolError> {
        request.validate()?;
        use Operation::*;
        if !matches!(
            &request.operation,
            Capabilities
                | Open { .. }
                | Attach { .. }
                | TakeOver { .. }
                | Leave
                | Close
                | Heartbeat
                | Cancel { .. }
                | RootValidate { .. }
                | RootSelect { .. }
                | List { .. }
                | Preview { .. }
                | Refresh { .. }
                | Watch { .. }
                | WatchDir { .. }
                | UnwatchDir { .. }
                | Rescan { .. }
                | GitRead { .. }
                | SessionState
                | Focus { .. }
                | GrokState
                | AntigravityState
                | CodexState
                | ClaudeState
                | ClaudeTrigger
                | TerminalInput { .. }
                | TerminalResize { .. }
                | StartShell { .. }
                | UploadBegin { .. }
                | UploadChunk { .. }
                | UploadCommit { .. }
                | UploadAbort { .. }
                | DocumentOpen { .. }
                | MediaRead { .. }
                | DocumentImageRead { .. }
                | LinkResolve { .. }
                | SaveBegin { .. }
                | SaveChunk { .. }
                | SaveCommit { .. }
                | SaveAbort { .. }
                | FileCreate { .. }
                | FileRename { .. }
                | FileMove { .. }
                | DeleteCheck { .. }
                | DeletePermanent { .. }
                | DiffRead { .. }
                | BranchRead
                | HistoryRead { .. }
                | WorktreeCountsRead
                | BranchWriteStart { .. }
                | BranchWriteStatus { .. }
                | SyncStart { .. }
                | SyncStatus { .. }
                | DiscardBegin { .. }
                | DiscardChunk { .. }
                | DiscardStart { .. }
                | DiscardAbort { .. }
                | DiscardStatus { .. }
                | DiscardRead { .. }
                | DiscardCancel { .. }
                | WriteQuery
                | RetainRoot { .. }
                | ReleaseRoot
        ) {
            return Err(ProtocolError::UnexpectedResponse);
        }
        Ok(Self {
            request,
            entries: std::collections::HashSet::new(),
            bytes: 0,
            document: None,
            media: None,
            diff_state: None,
            preview_kind: None,
            utf8_tail: Vec::new(),
            done: false,
            failed: false,
            truncated: false,
        })
    }

    pub fn accept(&mut self, reply: &WireEnvelope) -> Result<(), ProtocolError> {
        if self.done || self.failed {
            self.failed = true;
            return Err(ProtocolError::Transfer);
        }
        let result = self.accept_inner(reply);
        if result.is_err() {
            self.failed = true;
        }
        result
    }

    fn accept_inner(&mut self, reply: &WireEnvelope) -> Result<(), ProtocolError> {
        reply.validate_reply(&self.request)?;
        match &reply.operation {
            Operation::Listed {
                entries,
                truncated,
                done,
                ..
            } => {
                if (!done && (entries.is_empty() || *truncated))
                    || self
                        .entries
                        .len()
                        .checked_add(entries.len())
                        .is_none_or(|n| n > MAX_DIRECTORY_ENTRIES)
                {
                    return Err(ProtocolError::Limit);
                }
                for entry in entries {
                    if !self.entries.insert(entry.path.clone()) {
                        return Err(ProtocolError::Path);
                    }
                }
                self.truncated = *truncated;
                self.done = *done;
            }
            Operation::PreviewResult {
                kind,
                offset,
                data,
                done,
                ..
            } => {
                if self.preview_kind.is_some_and(|previous| previous != *kind) {
                    return Err(ProtocolError::UnexpectedResponse);
                }
                self.check_chunk(*offset, data, *done, MAX_PREVIEW_BYTES)?;
                if *kind == PreviewKind::Text {
                    self.check_utf8(data.as_bytes(), *done)?;
                }
                self.preview_kind = Some(*kind);
                self.bytes += data.as_bytes().len() as u64;
                self.done = *done;
            }
            Operation::GitResult {
                offset, data, done, ..
            } => {
                self.check_chunk(*offset, data, *done, MAX_GIT_BYTES)?;
                self.bytes += data.as_bytes().len() as u64;
                self.done = *done;
            }
            Operation::DocumentResult {
                kind,
                version,
                writable,
                offset,
                data,
                done,
                ..
            } => {
                if self.preview_kind.is_some_and(|previous| previous != *kind)
                    || self
                        .document
                        .is_some_and(|stated| stated != (*version, *writable))
                {
                    return Err(ProtocolError::UnexpectedResponse);
                }
                self.check_chunk(*offset, data, *done, MAX_PREVIEW_BYTES)?;
                if *kind == PreviewKind::Text {
                    self.check_utf8(data.as_bytes(), *done)?;
                    // The stated size is the bytes read: a stream that ends
                    // anywhere else describes a different file.
                    if *done
                        && version.is_some_and(|version| {
                            version.size != self.bytes + data.as_bytes().len() as u64
                        })
                    {
                        return Err(ProtocolError::Transfer);
                    }
                }
                self.preview_kind = Some(*kind);
                self.document = Some((*version, *writable));
                self.bytes += data.as_bytes().len() as u64;
                self.done = *done;
            }
            Operation::MediaResult {
                state,
                size,
                offset,
                data,
                done,
                ..
            }
            | Operation::DocumentImageResult {
                state,
                size,
                offset,
                data,
                done,
                ..
            } => {
                if self.media.is_some_and(|stated| stated != (*state, *size)) {
                    return Err(ProtocolError::UnexpectedResponse);
                }
                self.check_chunk(*offset, data, *done, MAX_MEDIA_BYTES)?;
                self.media = Some((*state, *size));
                self.bytes += data.as_bytes().len() as u64;
                if *done && *state == MediaState::Loaded && self.bytes != *size {
                    return Err(ProtocolError::Transfer);
                }
                self.done = *done;
            }
            Operation::DiffResult {
                state,
                offset,
                data,
                done,
            } => {
                if self.diff_state.is_some_and(|previous| previous != *state) {
                    return Err(ProtocolError::UnexpectedResponse);
                }
                self.check_chunk(*offset, data, *done, MAX_DIFF_WIRE_BYTES)?;
                if *state != DiffState::TooLarge {
                    self.check_utf8(data.as_bytes(), *done)?;
                }
                self.diff_state = Some(*state);
                self.bytes += data.as_bytes().len() as u64;
                self.done = *done;
            }
            Operation::BranchListResult {
                offset, data, done, ..
            } => {
                self.check_chunk(*offset, data, *done, MAX_BRANCH_WIRE_BYTES)?;
                self.bytes += data.as_bytes().len() as u64;
                self.done = *done;
            }
            Operation::HistoryResult { offset, data, done } => {
                self.check_chunk(*offset, data, *done, MAX_HISTORY_WIRE_BYTES)?;
                self.bytes += data.as_bytes().len() as u64;
                self.done = *done;
            }
            // Unary replies (including errors) terminate exactly once. A Watch
            // subscription's subsequent notifications are events, not additional
            // replies to this completed request; route/authorize them separately.
            _ => self.done = true,
        }
        Ok(())
    }

    fn check_chunk(
        &self,
        offset: u64,
        data: &Chunk,
        done: bool,
        cap: u64,
    ) -> Result<(), ProtocolError> {
        if offset != self.bytes || (!done && data.as_bytes().is_empty()) {
            return Err(ProtocolError::Transfer);
        }
        if self
            .bytes
            .checked_add(data.as_bytes().len() as u64)
            .is_none_or(|n| n > cap)
        {
            return Err(ProtocolError::Limit);
        }
        Ok(())
    }

    fn check_utf8(&mut self, data: &[u8], done: bool) -> Result<(), ProtocolError> {
        // The temporary allocation is at most MAX_CHUNK_BYTES + 3. Keeping only
        // the incomplete suffix also rejects invalid overlong/surrogate input.
        let mut combined = std::mem::take(&mut self.utf8_tail);
        combined.extend_from_slice(data);
        match std::str::from_utf8(&combined) {
            Ok(_) => {}
            Err(error) if error.error_len().is_none() && !done => {
                self.utf8_tail
                    .extend_from_slice(&combined[error.valid_up_to()..]);
                if self.utf8_tail.len() > 3 {
                    return Err(ProtocolError::Malformed);
                }
            }
            Err(_) => return Err(ProtocolError::Malformed),
        }
        Ok(())
    }

    /// Call at end-of-response/EOF; absence of a final reply is not success.
    pub fn finish(&self) -> Result<(), ProtocolError> {
        if self.done && !self.failed && self.utf8_tail.is_empty() {
            Ok(())
        } else {
            Err(ProtocolError::Transfer)
        }
    }
    pub fn is_done(&self) -> bool {
        self.done && !self.failed
    }
    pub fn received_bytes(&self) -> u64 {
        self.bytes
    }
    pub fn entry_count(&self) -> usize {
        self.entries.len()
    }
    pub fn is_truncated(&self) -> bool {
        self.truncated
    }
}

/// Per-upload ordered byte accounting, independent of filesystem policy.
#[derive(Debug)]
pub struct UploadProgress {
    total: u64,
    received: u64,
}
impl UploadProgress {
    pub fn new(total: u64) -> Result<Self, ProtocolError> {
        if total == 0 || total > MAX_UPLOAD_BYTES {
            return Err(ProtocolError::Limit);
        }
        Ok(Self { total, received: 0 })
    }
    pub fn append(&mut self, offset: u64, bytes: &Chunk) -> Result<(), ProtocolError> {
        if offset != self.received || bytes.0.is_empty() {
            return Err(ProtocolError::Transfer);
        }
        let end = offset
            .checked_add(bytes.0.len() as u64)
            .filter(|end| *end <= self.total)
            .ok_or(ProtocolError::Transfer)?;
        self.received = end;
        Ok(())
    }
    pub fn commit(&self) -> Result<(), ProtocolError> {
        if self.received == self.total {
            Ok(())
        } else {
            Err(ProtocolError::Transfer)
        }
    }
    pub fn received(&self) -> u64 {
        self.received
    }
    pub fn total(&self) -> u64 {
        self.total
    }
}

/// Most entries one browse listing returns; the rest is reported as truncated.
pub const MAX_BROWSE_ENTRIES: usize = 1000;

/// Screen-scoped, read-only remote browse grant (SSH-12): random per Open
/// workspace screen instance and selected server. It is a distinct wire type
/// and field from every tab capability, so neither can address the other.
/// Never persist on the desktop or use in argv.
#[derive(Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct BrowseGrant([u8; 32]);
impl BrowseGrant {
    pub fn random() -> Result<Self, ProtocolError> {
        let mut bytes = [0; 32];
        getrandom::fill(&mut bytes).map_err(|_| ProtocolError::Random)?;
        Ok(Self(bytes))
    }
    /// Constant-work comparison, as for tab capabilities.
    pub fn authenticates(&self, other: &Self) -> bool {
        self.0
            .iter()
            .zip(other.0)
            .fold(0, |diff, (a, b)| diff | (a ^ b))
            == 0
    }
}
impl fmt::Debug for BrowseGrant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("BrowseGrant(<redacted>)")
    }
}

/// Routing for one browse grant. There is no tab and no root generation: the
/// grant owns no root, and the client discards replies for a stale root or
/// launch target by the echoed path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BrowseIdentity {
    pub authority: AuthorityId,
    pub grant: BrowseGrant,
    pub epoch: u64,
}
impl BrowseIdentity {
    pub fn validate(&self) -> Result<(), ProtocolError> {
        if self.epoch == 0 {
            Err(ProtocolError::Identity)
        } else {
            Ok(())
        }
    }
    pub fn matches(&self, expected: &Self) -> bool {
        self.grant.authenticates(&expected.grant)
            && self.authority == expected.authority
            && self.epoch == expected.epoch
    }
}

/// Server-side answer for one absolute path: a directory the server user can
/// list, with the server's canonical spelling, or why it is not one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum DirectoryCheck {
    Directory { path: RemotePath },
    Missing,
    Unreadable,
    NotDirectory,
}

/// What was found when a listed session is about to be resumed. A missing
/// folder does not stop it; the other findings do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResumeCheck {
    Ready,
    FolderMissing,
    FolderUnreadable,
    ProgramMissing,
}

/// The closed browse surface: directory listing, directory check, the existing
/// read-only Git reads, the branch list of the New worktree form, the session
/// list of the integrated programs (metadata only, as [`crate::sessions`]
/// reads it), the check before one is resumed, the deletion of a listed session
/// the user confirmed, the removal of a linked worktree the user confirmed and
/// the addition of a worktree the user asked for. No other content read, watch, other write, terminal or upload verb
/// exists here, and no tab verb is accepted.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", content = "data", deny_unknown_fields)]
pub enum BrowseOperation {
    BrowseOpen,
    /// The helper user's home, canonical and resolved on the server from the
    /// helper process's own environment; `None` when it is unset or is not a
    /// readable directory. The screen's start folder when the server record
    /// names no initial directory.
    BrowseOpened {
        home: Option<RemotePath>,
    },
    BrowseClose,
    BrowseClosed,
    BrowseList {
        path: RemotePath,
    },
    BrowseListed {
        path: RemotePath,
        entries: Vec<DirectoryEntry>,
        truncated: bool,
        done: bool,
    },
    BrowseCheck {
        path: RemotePath,
    },
    BrowseChecked {
        requested: RemotePath,
        result: DirectoryCheck,
    },
    BrowseGitRead {
        path: RemotePath,
        command: GitRead,
    },
    BrowseGitResult {
        path: RemotePath,
        command: GitRead,
        offset: u64,
        data: Chunk,
        done: bool,
    },
    /// Remove the linked worktree at `worktree` from the repository of the
    /// working tree at `path`, without forcing.
    BrowseWorktreeRemove {
        path: RemotePath,
        worktree: RemotePath,
    },
    BrowseWorktreeRemoved {
        worktree: RemotePath,
        outcome: crate::git_worktree::WorktreeRemoval,
    },
    /// Read the branch list of the repository of the working tree at `path`.
    BrowseBranchList {
        path: RemotePath,
    },
    /// The serialized [`crate::git_branch::BranchListRead`], chunked.
    BrowseBranchListResult {
        path: RemotePath,
        offset: u64,
        data: Chunk,
        done: bool,
    },
    /// Add a worktree with the new branch `name` at `base` to the repository
    /// of the working tree at `path`, at the path the server derives.
    BrowseWorktreeAdd {
        path: RemotePath,
        name: String,
        base: crate::git_worktree::WorktreeBase,
    },
    BrowseWorktreeAdded {
        name: String,
        outcome: crate::git_worktree::WorktreeAddition,
    },
    /// Read the recent sessions of `programs` for this server's user.
    BrowseSessions {
        programs: Vec<SessionProgram>,
        /// Those begun in Made's chat on this server, for a program that
        /// records them like runs without an interface. Only a server whose
        /// companion has the chat has any.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        chats: Vec<crate::sessions::Conversation>,
    },
    /// Ask which sessions of `program` are active for this server's user.
    BrowseActiveSessions {
        program: SessionProgram,
    },
    /// Ask which sessions of this server's user go on without the Made that
    /// opened them. The answer has what is needed to attach to them.
    BrowseKeptSessions,
    /// End the terminal without an agent that goes on as `tab`, last attached
    /// to with `epoch`.
    BrowseKeptEnd {
        tab: TabCapability,
        epoch: u64,
    },
    BrowseKeptEnded {
        tab: TabCapability,
        ended: bool,
    },
    /// The serialized [`crate::sessions::SessionList`],
    /// [`crate::sessions::ActiveList`] for active sessions or
    /// [`crate::kept::KeptList`] for kept ones, chunked.
    BrowseSessionsResult {
        offset: u64,
        data: Chunk,
        done: bool,
    },
    /// Whether `program` is present and `path` is a readable directory, right
    /// before a session is resumed there. Nothing is started.
    BrowseResumeCheck {
        program: SessionProgram,
        path: RemotePath,
    },
    BrowseResumeChecked {
        program: SessionProgram,
        path: RemotePath,
        result: ResumeCheck,
    },
    /// Delete session `id` of `program`, which the user confirmed, after
    /// stopping it as `start` says.
    BrowseSessionDelete {
        program: SessionProgram,
        id: String,
        start: crate::sessions::DeletionStart,
    },
    BrowseSessionDeleted {
        program: SessionProgram,
        id: String,
        outcome: crate::sessions::SessionDeletion,
    },
    Error {
        code: ErrorCode,
    },
}
impl fmt::Debug for BrowseOperation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("BrowseOperation(<redacted>)")
    }
}
impl BrowseOperation {
    pub fn validate(&self) -> Result<(), ProtocolError> {
        match self {
            Self::BrowseListed { path, entries, .. } => {
                if entries.len() > MAX_LIST_BATCH {
                    return Err(ProtocolError::Limit);
                }
                let mut seen = std::collections::HashSet::new();
                for entry in entries {
                    if !entry.path.is_direct_child_of(path) || !seen.insert(&entry.path) {
                        return Err(ProtocolError::Path);
                    }
                }
            }
            Self::BrowseGitResult { offset, data, .. }
                if offset
                    .checked_add(data.0.len() as u64)
                    .is_none_or(|n| n > MAX_GIT_BYTES) =>
            {
                return Err(ProtocolError::Limit);
            }
            Self::BrowseWorktreeRemoved { outcome, .. } if !outcome.is_bounded() => {
                return Err(ProtocolError::Limit);
            }
            Self::BrowseBranchListResult { offset, data, .. }
                if offset
                    .checked_add(data.0.len() as u64)
                    .is_none_or(|n| n > MAX_BRANCH_WIRE_BYTES) =>
            {
                return Err(ProtocolError::Limit);
            }
            Self::BrowseSessions { programs, chats }
                if programs.is_empty()
                    || chats.len() > MAX_SESSION_CHATS
                    || !chats
                        .iter()
                        .all(|(_, id)| crate::sessions::valid_session_id(id))
                    || programs.len() > 5
                    || (1..programs.len()).any(|i| programs[..i].contains(&programs[i])) =>
            {
                return Err(ProtocolError::Limit);
            }
            Self::BrowseSessionsResult { offset, data, .. }
                if offset
                    .checked_add(data.0.len() as u64)
                    .is_none_or(|n| n > MAX_SESSIONS_WIRE_BYTES) =>
            {
                return Err(ProtocolError::Limit);
            }
            Self::BrowseSessionDelete { id, .. } | Self::BrowseSessionDeleted { id, .. }
                if !crate::sessions::valid_session_id(id) =>
            {
                return Err(ProtocolError::Identity);
            }
            Self::BrowseKeptEnd {
                epoch: 0 | u64::MAX,
                ..
            } => {
                return Err(ProtocolError::Identity);
            }
            Self::BrowseWorktreeAdd { name, base, .. }
                if name.len() > crate::git_branch::MAX_MESSAGE_CHARS || !base.is_bounded() =>
            {
                return Err(ProtocolError::Limit);
            }
            Self::BrowseWorktreeAdded { name, outcome }
                if name.len() > crate::git_branch::MAX_MESSAGE_CHARS || !outcome.is_bounded() =>
            {
                return Err(ProtocolError::Limit);
            }
            _ => {}
        }
        Ok(())
    }
    fn is_request(&self) -> bool {
        matches!(
            self,
            Self::BrowseOpen
                | Self::BrowseClose
                | Self::BrowseList { .. }
                | Self::BrowseCheck { .. }
                | Self::BrowseGitRead { .. }
                | Self::BrowseWorktreeRemove { .. }
                | Self::BrowseBranchList { .. }
                | Self::BrowseWorktreeAdd { .. }
                | Self::BrowseSessions { .. }
                | Self::BrowseActiveSessions { .. }
                | Self::BrowseKeptSessions
                | Self::BrowseKeptEnd { .. }
                | Self::BrowseResumeCheck { .. }
                | Self::BrowseSessionDelete { .. }
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BrowseEnvelope {
    pub major: u16,
    pub identity: BrowseIdentity,
    pub request_id: u64,
    pub operation: BrowseOperation,
}
impl BrowseEnvelope {
    pub fn new(identity: BrowseIdentity, request_id: u64, operation: BrowseOperation) -> Self {
        Self {
            major: PROTOCOL_MAJOR,
            identity,
            request_id,
            operation,
        }
    }
    pub fn validate(&self) -> Result<(), ProtocolError> {
        if self.major != PROTOCOL_MAJOR {
            return Err(ProtocolError::Version);
        }
        self.identity.validate()?;
        if self.request_id == 0 {
            return Err(ProtocolError::Identity);
        }
        self.operation.validate()
    }
    /// A browse request is a request verb on an absolute path. `RemotePath`
    /// already refuses relative, empty, `.`/`..` and NUL-bearing paths; the
    /// server still validates every path on its own filesystem.
    pub fn validate_request(&self) -> Result<(), ProtocolError> {
        self.validate()?;
        if self.operation.is_request() {
            Ok(())
        } else {
            Err(ProtocolError::UnexpectedResponse)
        }
    }
    /// Validate ONE reply frame's routing and shape against its request.
    /// Streams use BrowseReplyProgress for aggregate bounds and completion.
    pub fn validate_reply(&self, request: &Self) -> Result<(), ProtocolError> {
        self.validate()?;
        request.validate_request()?;
        if !self.identity.matches(&request.identity) || self.request_id != request.request_id {
            return Err(ProtocolError::Identity);
        }
        use BrowseOperation::*;
        let valid = match (&request.operation, &self.operation) {
            (_, Error { .. }) | (BrowseOpen, BrowseOpened { .. }) | (BrowseClose, BrowseClosed) => {
                true
            }
            (
                BrowseWorktreeRemove { worktree: a, .. },
                BrowseWorktreeRemoved { worktree: b, .. },
            ) => a == b,
            (BrowseWorktreeAdd { name: a, .. }, BrowseWorktreeAdded { name: b, .. }) => a == b,
            (BrowseBranchList { path: a }, BrowseBranchListResult { path: b, .. }) => a == b,
            (
                BrowseSessions { .. } | BrowseActiveSessions { .. } | BrowseKeptSessions,
                BrowseSessionsResult { .. },
            ) => true,
            (
                BrowseResumeCheck {
                    program: a,
                    path: c,
                },
                BrowseResumeChecked {
                    program: b,
                    path: d,
                    ..
                },
            ) => a == b && c == d,
            (
                BrowseSessionDelete {
                    program: a, id: c, ..
                },
                BrowseSessionDeleted {
                    program: b, id: d, ..
                },
            ) => a == b && c == d,
            (BrowseKeptEnd { tab: a, .. }, BrowseKeptEnded { tab: b, .. }) => a == b,
            (BrowseList { path: a }, BrowseListed { path: b, .. })
            | (BrowseCheck { path: a }, BrowseChecked { requested: b, .. }) => a == b,
            (
                BrowseGitRead {
                    path: a,
                    command: c,
                },
                BrowseGitResult {
                    path: b,
                    command: d,
                    ..
                },
            ) => a == b && c == d,
            _ => false,
        };
        if valid {
            Ok(())
        } else {
            Err(ProtocolError::UnexpectedResponse)
        }
    }
}

/// Same framing as `encode`, for the browse grant.
pub fn encode_browse(frame: &BrowseEnvelope) -> Result<Vec<u8>, ProtocolError> {
    frame.validate()?;
    encode_payload(frame)
}

/// Same contract as `FrameDecoder`, for browse frames only. A tab frame never
/// decodes here, and a browse frame never decodes in `FrameDecoder`.
#[derive(Default)]
pub struct BrowseFrameDecoder {
    buffer: Vec<u8>,
    length: Option<usize>,
}
impl fmt::Debug for BrowseFrameDecoder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BrowseFrameDecoder")
            .field("buffered_bytes", &self.buffer.len())
            .field("expected_bytes", &self.length)
            .finish()
    }
}
impl BrowseFrameDecoder {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn push(&mut self, bytes: &[u8]) -> Result<(usize, Option<BrowseEnvelope>), ProtocolError> {
        push_frame(
            &mut self.buffer,
            &mut self.length,
            bytes,
            BrowseEnvelope::validate,
        )
    }
    pub fn finish(&self) -> Result<(), ProtocolError> {
        if self.buffer.is_empty() && self.length.is_none() {
            Ok(())
        } else {
            Err(ProtocolError::Malformed)
        }
    }
}

/// Bounded validation for one browse reply stream: at most
/// MAX_BROWSE_ENTRIES unique listing paths, a contiguous Git byte stream
/// under MAX_GIT_BYTES, or a contiguous branch-list or session-list stream
/// under MAX_BRANCH_WIRE_BYTES or MAX_SESSIONS_WIRE_BYTES. Any accept error poisons this instance.
pub struct BrowseReplyProgress {
    request: BrowseEnvelope,
    entries: std::collections::HashSet<RemotePath>,
    bytes: u64,
    done: bool,
    failed: bool,
    truncated: bool,
}
impl fmt::Debug for BrowseReplyProgress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BrowseReplyProgress")
            .field("entries", &self.entries.len())
            .field("bytes", &self.bytes)
            .field("done", &self.done)
            .field("failed", &self.failed)
            .field("truncated", &self.truncated)
            .finish()
    }
}
impl BrowseReplyProgress {
    pub fn new(request: BrowseEnvelope) -> Result<Self, ProtocolError> {
        request.validate_request()?;
        Ok(Self {
            request,
            entries: std::collections::HashSet::new(),
            bytes: 0,
            done: false,
            failed: false,
            truncated: false,
        })
    }
    pub fn accept(&mut self, reply: &BrowseEnvelope) -> Result<(), ProtocolError> {
        if self.done || self.failed {
            self.failed = true;
            return Err(ProtocolError::Transfer);
        }
        let result = self.accept_inner(reply);
        if result.is_err() {
            self.failed = true;
        }
        result
    }
    fn accept_inner(&mut self, reply: &BrowseEnvelope) -> Result<(), ProtocolError> {
        reply.validate_reply(&self.request)?;
        match &reply.operation {
            BrowseOperation::BrowseListed {
                entries,
                truncated,
                done,
                ..
            } => {
                if (!done && (entries.is_empty() || *truncated))
                    || self
                        .entries
                        .len()
                        .checked_add(entries.len())
                        .is_none_or(|n| n > MAX_BROWSE_ENTRIES)
                {
                    return Err(ProtocolError::Limit);
                }
                for entry in entries {
                    if !self.entries.insert(entry.path.clone()) {
                        return Err(ProtocolError::Path);
                    }
                }
                self.truncated = *truncated;
                self.done = *done;
            }
            BrowseOperation::BrowseGitResult {
                offset, data, done, ..
            } => {
                if *offset != self.bytes || (!done && data.as_bytes().is_empty()) {
                    return Err(ProtocolError::Transfer);
                }
                self.bytes = self
                    .bytes
                    .checked_add(data.as_bytes().len() as u64)
                    .filter(|n| *n <= MAX_GIT_BYTES)
                    .ok_or(ProtocolError::Limit)?;
                self.done = *done;
            }
            BrowseOperation::BrowseBranchListResult {
                offset, data, done, ..
            } => {
                if *offset != self.bytes || (!done && data.as_bytes().is_empty()) {
                    return Err(ProtocolError::Transfer);
                }
                self.bytes = self
                    .bytes
                    .checked_add(data.as_bytes().len() as u64)
                    .filter(|n| *n <= MAX_BRANCH_WIRE_BYTES)
                    .ok_or(ProtocolError::Limit)?;
                self.done = *done;
            }
            BrowseOperation::BrowseSessionsResult { offset, data, done } => {
                if *offset != self.bytes || (!done && data.as_bytes().is_empty()) {
                    return Err(ProtocolError::Transfer);
                }
                self.bytes = self
                    .bytes
                    .checked_add(data.as_bytes().len() as u64)
                    .filter(|n| *n <= MAX_SESSIONS_WIRE_BYTES)
                    .ok_or(ProtocolError::Limit)?;
                self.done = *done;
            }
            _ => self.done = true,
        }
        Ok(())
    }
    /// Call at end-of-response/EOF; absence of a final reply is not success.
    pub fn finish(&self) -> Result<(), ProtocolError> {
        if self.done && !self.failed {
            Ok(())
        } else {
            Err(ProtocolError::Transfer)
        }
    }
    pub fn is_done(&self) -> bool {
        self.done && !self.failed
    }
    pub fn received_bytes(&self) -> u64 {
        self.bytes
    }
    pub fn entry_count(&self) -> usize {
        self.entries.len()
    }
    pub fn is_truncated(&self) -> bool {
        self.truncated
    }
}

/// Asynchronous, nonblocking root port. Implementation enqueues; poll is the
/// completion boundary. Remote implementations never consult host filesystem.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RootRequest {
    pub identity: Identity,
    pub request_id: u64,
    pub path: RemotePath,
    pub select: bool,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RootResolution {
    pub identity: Identity,
    pub request_id: u64,
    pub result: Result<RemotePath, ErrorCode>,
    pub generation: u64,
}
impl RootRequest {
    pub fn into_envelope(self) -> WireEnvelope {
        let operation = if self.select {
            Operation::RootSelect { path: self.path }
        } else {
            Operation::RootValidate { path: self.path }
        };
        WireEnvelope::new(self.identity, self.request_id, operation)
    }
}
pub trait RootResolver: Send {
    fn resolve(&mut self, request: RootRequest) -> Result<(), ProtocolError>;
    fn poll(&mut self) -> Option<RootResolution>;
    fn cancel(&mut self, request_id: u64);
}
/// Same correlated asynchronous port for state/focus; no local BridgeHandle is
/// constructed for a remote tab. The remote runtime owns that handle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionCommand {
    State,
    Focus { session_id: String },
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionCommandRequest {
    pub identity: Identity,
    pub request_id: u64,
    pub command: SessionCommand,
}
impl SessionCommandRequest {
    pub fn into_envelope(self) -> WireEnvelope {
        let operation = match self.command {
            SessionCommand::State => Operation::SessionState,
            SessionCommand::Focus { session_id } => Operation::Focus { session_id },
        };
        WireEnvelope::new(self.identity, self.request_id, operation)
    }
}
pub trait SessionCommandSink: Send {
    fn submit(&mut self, request: SessionCommandRequest) -> Result<(), ProtocolError>;
    fn poll(&mut self) -> Option<WireEnvelope>;
    fn cancel(&mut self, request_id: u64);
}
