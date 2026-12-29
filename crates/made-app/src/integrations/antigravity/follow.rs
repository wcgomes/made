//! Antigravity session state: joins OSC 7501 (`app=antigravity`) status
//! and title with metadata records read from `<data_dir>/antigravity/status.jsonl`.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::Instant;

use made_platform::AppPaths;
use made_terminal::{ProtocolApp, ProtocolEvent, ProtocolState};
use serde::Deserialize;

use crate::integrations::shared::process_ancestry::process_belongs_to_with;
use crate::integrations::SubmittedInput;
use crate::session_map::SessionActivity;

/// Maximum JSONL line accepted from the shared event log.
const MAX_LINE_BYTES: usize = 4 * 1024;
/// Maximum bytes read per poll from the shared event log.
const MAX_READ_BYTES: u64 = 256 * 1024;
/// Maximum live owned sessions tracked per tab.
const MAX_SESSIONS: usize = 64;

/// Shared per-user Antigravity event log path.
pub(crate) fn event_log_path(paths: &AppPaths) -> PathBuf {
    paths.data_dir.join("antigravity").join("status.jsonl")
}

/// One metadata record written by `made-antigravity-status`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub(crate) struct HookRecord {
    #[serde(default)]
    pub(crate) ts: String,
    pub(crate) conversation_id: String,
    #[serde(default)]
    pub(crate) root_conversation_id: String,
    #[serde(default)]
    pub(crate) event: String,
    #[serde(default)]
    pub(crate) status: String,
    #[serde(default)]
    pub(crate) cwd: String,
    #[serde(default)]
    pub(crate) pids: Vec<u32>,
}

/// Activity derived from hook records or OSC 7501.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AgyActivity {
    Idle,
    Busy,
    Attention,
}

impl From<ProtocolState> for AgyActivity {
    fn from(state: ProtocolState) -> Self {
        match state {
            ProtocolState::Working => Self::Busy,
            ProtocolState::Blocked | ProtocolState::Error => Self::Attention,
            ProtocolState::Idle | ProtocolState::Done => Self::Idle,
        }
    }
}

impl From<AgyActivity> for SessionActivity {
    fn from(activity: AgyActivity) -> Self {
        match activity {
            AgyActivity::Idle => SessionActivity::Idle,
            AgyActivity::Busy => SessionActivity::Busy,
            AgyActivity::Attention => SessionActivity::Attention,
        }
    }
}

fn hook_activity(status: &str) -> AgyActivity {
    match status {
        "working" => AgyActivity::Busy,
        "attention" | "blocked" | "error" => AgyActivity::Attention,
        _ => AgyActivity::Idle,
    }
}

/// Tracked live session owned by one tab.
#[derive(Debug, Clone)]
pub(crate) struct OwnedSession {
    pub(crate) conversation_id: String,
    pub(crate) root_conversation_id: String,
    pub(crate) anchor_pid: u32,
    pub(crate) cwd: Option<PathBuf>,
    pub(crate) activity: AgyActivity,
    pub(crate) recency: u64,
    pub(crate) nested: bool,
}

/// Incremental reader for `<data_dir>/antigravity/status.jsonl` across rotations.
#[derive(Debug, Default)]
pub(crate) struct LogCursor {
    offset: u64,
    inode: Option<u64>,
    initialized: bool,
    partial: Vec<u8>,
}

impl LogCursor {
    /// Start reading at the current end of the file so pre-tab-start lines are ignored.
    pub(crate) fn seek_to_end(&mut self, path: &Path) {
        self.initialized = true;
        self.partial.clear();
        if let Ok(meta) = std::fs::symlink_metadata(path) {
            if meta.is_file() {
                self.offset = meta.len();
                self.inode = made_platform::file_inode(&meta);
            }
        }
    }

    /// Read any newly appended complete JSONL records.
    pub(crate) fn poll(&mut self, path: &Path) -> Vec<HookRecord> {
        if !self.initialized {
            self.seek_to_end(path);
            return Vec::new();
        }
        let Ok(meta) = std::fs::symlink_metadata(path) else {
            return Vec::new();
        };
        if !meta.is_file() {
            return Vec::new();
        }
        let ino = made_platform::file_inode(&meta);
        let rotated = match (self.inode, ino) {
            (Some(prev), Some(curr)) => prev != curr || meta.len() < self.offset,
            _ => meta.len() < self.offset,
        };
        self.inode = ino;

        if rotated {
            self.offset = 0;
            self.partial.clear();
        }
        if meta.len() == self.offset {
            return Vec::new();
        }
        let Ok(mut file) = File::open(path) else {
            return Vec::new();
        };
        if file.seek(SeekFrom::Start(self.offset)).is_err() {
            return Vec::new();
        }
        let to_read = (meta.len() - self.offset).min(MAX_READ_BYTES);
        let mut buf = Vec::with_capacity(to_read as usize);
        if file.take(to_read).read_to_end(&mut buf).is_err() {
            return Vec::new();
        }
        self.offset += buf.len() as u64;
        self.partial.extend_from_slice(&buf);
        let mut records = Vec::new();
        while let Some(pos) = self.partial.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = self.partial.drain(..=pos).collect();
            if line.len() > MAX_LINE_BYTES {
                continue;
            }
            if let Ok(record) = serde_json::from_slice::<HookRecord>(&line) {
                if !record.conversation_id.is_empty() {
                    records.push(record);
                }
            }
        }
        if self.partial.len() > MAX_LINE_BYTES {
            self.partial.clear();
        }
        records
    }
}

/// Joined OSC 7501 + hook state for one workspace tab.
#[derive(Debug)]
pub(crate) struct AntigravityTab {
    root_pid: u32,
    direct: bool,
    child_running: bool,
    protocol: Option<AgyActivity>,
    protocol_failed: bool,
    /// The conversations whose turn ended with an error.
    failed: HashSet<String>,
    protocol_title: Option<String>,
    protocol_observed: bool,
    sessions: HashMap<String, OwnedSession>,
    seq: u64,
    /// The conversation the user last started or prompted.
    shown: Option<String>,
    submitted: SubmittedInput,
}

impl AntigravityTab {
    pub(crate) fn new(root_pid: u32, direct: bool) -> Self {
        Self {
            root_pid,
            direct,
            child_running: true,
            protocol: None,
            protocol_failed: false,
            failed: HashSet::new(),
            protocol_title: None,
            protocol_observed: false,
            sessions: HashMap::new(),
            seq: 0,
            shown: None,
            submitted: SubmittedInput::default(),
        }
    }

    pub(crate) fn set_root(&mut self, pid: u32) {
        if pid > 0 {
            self.root_pid = pid;
        }
    }

    pub(crate) fn root_known(&self) -> bool {
        self.root_pid > 0
    }

    pub(crate) fn set_child_running(&mut self, running: bool) {
        self.child_running = running;
        if !running {
            self.protocol = None;
            self.protocol_title = None;
        }
    }

    /// Whether the turn of the latest conversation ended with an error.
    pub(crate) fn stopped_by_error(&self) -> bool {
        if self.protocol.is_some() {
            return self.protocol_failed;
        }
        self.latest_id().is_some_and(|id| self.failed.contains(id))
    }

    pub(crate) fn note_protocol(&mut self, event: ProtocolEvent) {
        match event {
            ProtocolEvent::Probe => {}
            ProtocolEvent::Status {
                app: ProtocolApp::Antigravity,
                state,
                title,
            } => {
                self.protocol_observed = true;
                self.protocol = Some(state.into());
                self.protocol_failed = state == ProtocolState::Error;
                if let Some(title) = title {
                    self.protocol_title = Some(title);
                }
            }
            ProtocolEvent::Status { .. } => {}
            ProtocolEvent::Clear {
                app: None | Some(ProtocolApp::Antigravity),
            } => {
                self.protocol = None;
                self.protocol_title = None;
            }
            ProtocolEvent::Clear { .. } => {}
            // Drawn after the program exits: it ends the status before it.
            ProtocolEvent::Prompt => {
                self.protocol = None;
                self.protocol_title = None;
            }
        }
    }

    /// Ingest hook records, claiming only those whose ancestry reaches this tab.
    pub(crate) fn ingest(
        &mut self,
        records: Vec<HookRecord>,
        mut parent_of: impl FnMut(u32) -> Option<u32>,
    ) {
        if self.root_pid == 0 {
            return;
        }
        for record in records {
            let Some(anchor_pid) = owned_anchor(&record.pids, self.root_pid, &mut parent_of) else {
                continue;
            };
            self.seq = self.seq.saturating_add(1);
            let nested = !record.root_conversation_id.is_empty()
                && record.root_conversation_id != record.conversation_id;
            let cwd = (!record.cwd.is_empty()).then(|| PathBuf::from(&record.cwd));
            let activity = hook_activity(&record.status);
            if record.status == "error" {
                self.failed.insert(record.conversation_id.clone());
            } else {
                self.failed.remove(&record.conversation_id);
            }
            let root_id = if record.root_conversation_id.is_empty() {
                record.conversation_id.clone()
            } else {
                record.root_conversation_id.clone()
            };
            // Antigravity reports no prompt: the turn that starts after the
            // user submitted input is its answer.
            let starts_turn = record.event == "PreInvocation"
                && self
                    .sessions
                    .get(&record.conversation_id)
                    .is_none_or(|session| session.activity == AgyActivity::Idle);
            if !nested && (record.event == "SessionStart" || (starts_turn && self.submitted.take()))
            {
                self.shown = Some(record.conversation_id.clone());
            }
            if let Some(existing) = self.sessions.get_mut(&record.conversation_id) {
                existing.anchor_pid = anchor_pid;
                if cwd.is_some() {
                    existing.cwd = cwd;
                }
                existing.activity = activity;
                existing.recency = self.seq;
                existing.nested = nested;
                existing.root_conversation_id = root_id;
            } else {
                if self.sessions.len() >= MAX_SESSIONS {
                    if let Some(oldest) = self
                        .sessions
                        .iter()
                        .min_by_key(|(_, s)| s.recency)
                        .map(|(k, _)| k.clone())
                    {
                        self.sessions.remove(&oldest);
                    }
                }
                self.sessions.insert(
                    record.conversation_id.clone(),
                    OwnedSession {
                        conversation_id: record.conversation_id,
                        root_conversation_id: root_id,
                        anchor_pid,
                        cwd,
                        activity,
                        recency: self.seq,
                        nested,
                    },
                );
            }
        }
    }

    /// Replace session state from a remote companion snapshot.
    pub(crate) fn apply_remote_sessions(&mut self, sessions: Vec<OwnedSession>) {
        self.sessions.clear();
        for session in sessions.into_iter().take(MAX_SESSIONS) {
            self.sessions
                .insert(session.conversation_id.clone(), session);
        }
    }

    /// Prune sessions whose anchor process is no longer live.
    pub(crate) fn prune_dead(&mut self, mut alive: impl FnMut(u32) -> bool) {
        self.sessions
            .retain(|_, session| session.anchor_pid == 0 || alive(session.anchor_pid));
    }

    pub(crate) fn present(&self) -> bool {
        (self.direct && self.child_running) || !self.sessions.is_empty() || self.protocol.is_some()
    }

    pub(crate) fn live_session(&self) -> bool {
        !self.sessions.is_empty()
    }

    pub(crate) fn protocol_observed(&self) -> bool {
        self.protocol_observed
    }

    pub(crate) fn latest(&self) -> Option<&OwnedSession> {
        self.sessions
            .values()
            .filter(|s| !s.nested)
            .max_by_key(|s| s.recency)
            .or_else(|| self.sessions.values().max_by_key(|s| s.recency))
    }

    /// Record when the user last submitted input in the terminal.
    pub(crate) fn note_submitted(&mut self, at: Option<Instant>) {
        self.submitted.note(at);
    }

    /// The live conversation the user last started or prompted, else the
    /// current one.
    pub(crate) fn displayed_id(&self) -> Option<&str> {
        self.shown
            .as_deref()
            .filter(|shown| self.sessions.contains_key(*shown))
            .or_else(|| self.latest_id())
    }

    /// The identifier of [`Self::latest`].
    pub(crate) fn latest_id(&self) -> Option<&str> {
        let latest = self.latest()?;
        self.sessions
            .iter()
            .find(|(_, session)| std::ptr::eq(*session, latest))
            .map(|(id, _)| id.as_str())
    }

    pub(crate) fn directory(&self) -> Option<&Path> {
        self.latest().and_then(|s| s.cwd.as_deref())
    }

    pub(crate) fn tooltip_title(&self) -> Option<String> {
        if self.protocol.is_some() {
            self.protocol_title.clone()
        } else {
            None
        }
    }

    /// Status dots, one per root conversation lineage (nested conversations
    /// fold into their root's dot). OSC 7501 status wins for the current
    /// session's lineage.
    pub(crate) fn dots(&self) -> Vec<SessionActivity> {
        if self.sessions.is_empty() {
            return self.protocol.map(|p| vec![p.into()]).unwrap_or_default();
        }
        let current_root = self.latest().map(|s| s.root_conversation_id.clone());
        let mut by_root: HashMap<String, (u64, AgyActivity)> = HashMap::new();
        for session in self.sessions.values() {
            let entry = by_root
                .entry(session.root_conversation_id.clone())
                .or_insert((session.recency, session.activity));
            if session.recency >= entry.0 {
                entry.0 = session.recency;
            }
            if urgency(session.activity) > urgency(entry.1) {
                entry.1 = session.activity;
            }
        }
        if let (Some(root), Some(proto)) = (current_root.as_deref(), self.protocol) {
            if let Some(entry) = by_root.get_mut(root) {
                entry.1 = proto;
            }
        }
        let mut rows: Vec<(u64, AgyActivity)> = by_root.into_values().collect();
        rows.sort_by_key(|(recency, _)| *recency);
        rows.into_iter().map(|(_, a)| a.into()).collect()
    }
}

fn urgency(activity: AgyActivity) -> u8 {
    match activity {
        AgyActivity::Idle => 0,
        AgyActivity::Busy => 1,
        AgyActivity::Attention => 2,
    }
}

fn owned_anchor(
    pids: &[u32],
    root_pid: u32,
    parent_of: &mut impl FnMut(u32) -> Option<u32>,
) -> Option<u32> {
    if pids.is_empty() || root_pid == 0 {
        return None;
    }
    let mut seen = HashSet::new();
    for &pid in pids.iter().take(32) {
        if pid == 0 || !seen.insert(pid) {
            continue;
        }
        if pid == root_pid || process_belongs_to_with(pid, root_pid, &mut *parent_of) {
            return Some(pid);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_conversation_shares_root_dot_and_protocol_wins() {
        let mut tab = AntigravityTab::new(100, false);
        let parent_of = |pid: u32| match pid {
            200 => Some(100),
            201 => Some(200),
            _ => None,
        };
        tab.ingest(
            vec![
                HookRecord {
                    ts: "2026-12-20T00:00:00Z".into(),
                    conversation_id: "root-1".into(),
                    root_conversation_id: "root-1".into(),
                    event: "SessionStart".into(),
                    status: "idle".into(),
                    cwd: "/work/service".into(),
                    pids: vec![200, 100],
                },
                HookRecord {
                    ts: "2026-12-20T00:00:01Z".into(),
                    conversation_id: "child-1".into(),
                    root_conversation_id: "root-1".into(),
                    event: "PreInvocation".into(),
                    status: "working".into(),
                    cwd: "/work/service".into(),
                    pids: vec![201, 200, 100],
                },
            ],
            parent_of,
        );
        assert_eq!(tab.dots(), vec![SessionActivity::Busy]);
        assert_eq!(tab.directory(), Some(Path::new("/work/service")));
        tab.note_protocol(ProtocolEvent::Status {
            app: ProtocolApp::Antigravity,
            state: ProtocolState::Blocked,
            title: Some("Fix login".into()),
        });
        assert_eq!(tab.dots(), vec![SessionActivity::Attention]);
        assert_eq!(tab.tooltip_title().as_deref(), Some("Fix login"));
    }

    #[test]
    fn a_conversation_in_the_background_never_becomes_the_shown_one() {
        let mut tab = AntigravityTab::new(100, true);
        let send = |tab: &mut AntigravityTab, id: &str, root: &str, event: &str| {
            let status = match event {
                "SessionStart" | "Stop" => "idle",
                _ => "working",
            };
            let record = HookRecord {
                ts: String::new(),
                conversation_id: id.into(),
                root_conversation_id: root.into(),
                event: event.into(),
                status: status.into(),
                cwd: String::new(),
                pids: vec![100],
            };
            tab.ingest(vec![record], |_| Some(1));
        };
        send(&mut tab, "a", "a", "SessionStart");
        tab.note_submitted(Some(Instant::now()));
        send(&mut tab, "a", "a", "PreInvocation");
        send(&mut tab, "b", "b", "SessionStart");
        assert_eq!(tab.displayed_id(), Some("b"));
        // `a` goes on, also with a new turn and a subagent of its own.
        for event in ["PostToolUse", "Stop", "PreInvocation"] {
            send(&mut tab, "a", "a", event);
        }
        send(&mut tab, "a-child", "a", "SessionStart");
        assert_eq!(tab.latest_id(), Some("a"));
        assert_eq!(tab.displayed_id(), Some("b"));
        // The user goes back to `a` and writes there.
        send(&mut tab, "a", "a", "Stop");
        tab.note_submitted(Some(Instant::now()));
        send(&mut tab, "a", "a", "PreInvocation");
        assert_eq!(tab.displayed_id(), Some("a"));
    }

    #[test]
    fn unowned_record_is_ignored() {
        let mut tab = AntigravityTab::new(100, false);
        let parent_of = |pid: u32| match pid {
            999 => Some(1),
            _ => None,
        };
        tab.ingest(
            vec![HookRecord {
                ts: "2026-12-20T00:00:00Z".into(),
                conversation_id: "ext".into(),
                root_conversation_id: "ext".into(),
                event: "SessionStart".into(),
                status: "working".into(),
                cwd: "/outside".into(),
                pids: vec![999],
            }],
            parent_of,
        );
        assert!(!tab.present());
        assert!(tab.directory().is_none());
        assert!(tab.dots().is_empty());
    }
}
