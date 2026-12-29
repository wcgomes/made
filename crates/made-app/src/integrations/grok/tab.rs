//! Grok Build state of one tab: the hook and inventory channels, the sessions
//! open in the tab's terminal, and the tab's diagnostics row.

use std::any::Any;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::diagnostics::GrokDiagnosticsRow;
use crate::integrations::{
    Presentation, PresentationCtx, RowReport, TabIo, TabReport, TabState, GROK,
};
use crate::session_map::SessionActivity;
use crate::terminal_view::TerminalPane;
use crate::tui::TerminalTarget;

/// One Grok session open in this terminal, with the latest hook status.
#[derive(Debug, Clone)]
pub(crate) struct GrokLiveSession {
    pub(crate) id: String,
    pub(crate) cwd: PathBuf,
    pub(crate) opened_at: String,
    pub(crate) activity: SessionActivity,
    pub(crate) touched: Instant,
}

/// Grok Build state of one tab.
pub(crate) struct GrokTabState {
    log_offset: u64,
    sessions: Vec<GrokLiveSession>,
    /// Session ids removed by a session-end hook. Inventory must not put the
    /// dot back while Grok's file still lists that row.
    closed: HashSet<String>,
    /// Session ids whose turn ended with an error.
    failed: HashSet<String>,
    /// Hook session moved before the inventory could prove it belongs here.
    provisional_id: Option<String>,
    /// Explorer root after that provisional move. A later release restores the
    /// saved directory only while the explorer is still here.
    provisional_cwd: Option<PathBuf>,
    /// Grok directory to restore if that provisional session is not ours.
    /// `None` while a provisional move is active means the shell owned the root.
    restore_root: Option<PathBuf>,
    file_newest_id: Option<String>,
    /// Sessions the user started or prompted, the last one at the end. Only
    /// one the inventory lists for this terminal counts as shown.
    prompted: Vec<String>,
    /// Grok Build pill and sentence attached to the diagnostics snapshot.
    diagnostics: GrokDiagnosticsRow,
    /// Grok's files as the shared watcher sees them; subscribed by the first
    /// poll.
    files: Option<super::follow::GrokFiles>,
    /// The rows of this terminal in the inventory, as of the last change.
    open: Vec<super::follow::OpenSession>,
    /// When a hook moved the explorer to a session the inventory did not list
    /// yet: if it still does not list it a second later, the move is undone.
    provisional_since: Option<Instant>,
}

impl GrokTabState {
    pub(crate) fn new() -> Self {
        Self {
            log_offset: u64::MAX,
            sessions: Vec::new(),
            closed: HashSet::new(),
            failed: HashSet::new(),
            provisional_id: None,
            provisional_cwd: None,
            restore_root: None,
            file_newest_id: None,
            prompted: Vec::new(),
            diagnostics: GrokDiagnosticsRow::NOT_ON_PATH,
            files: None,
            open: Vec::new(),
            provisional_since: None,
        }
    }

    /// Whether Grok is running in this tab.
    ///
    /// Running means the terminal target is Grok and that process is still
    /// alive, or the inventory has confirmed at least one open Grok session
    /// for this terminal. A hook row starts with an empty `opened_at` and does
    /// not count until that confirmation. The tab label is not part of the
    /// check: OpenCode can own the label while Grok runs.
    pub(crate) fn follow_running(&self, target: TerminalTarget, terminal_running: bool) -> bool {
        let living_target = target == TerminalTarget::Tui(GROK) && terminal_running;
        let confirmed = self
            .sessions
            .iter()
            .any(|session| !session.opened_at.is_empty());
        living_target || confirmed
    }

    /// Status dots for Grok sessions confirmed open in this terminal.
    pub(crate) fn tab_activities(&self) -> Vec<SessionActivity> {
        let mut sessions: Vec<&GrokLiveSession> = self
            .sessions
            .iter()
            .filter(|session| !session.opened_at.is_empty())
            .collect();
        sessions.sort_by(|left, right| left.opened_at.cmp(&right.opened_at));
        sessions
            .into_iter()
            .map(|session| session.activity)
            .collect()
    }

    /// Keep the diagnostics row for the next snapshot. `remote_hooks_ready` is
    /// whether the tab's remote Grok is running with its hooks ready.
    pub(crate) fn set_diagnostics(&mut self, row: GrokDiagnosticsRow, remote_hooks_ready: bool) {
        // Hooks a user installed supply full activity before Made's own install
        // has run. Keep transport, detection, install and not-running rows
        // unchanged.
        let hooks_ready = remote_hooks_ready && row == GrokDiagnosticsRow::REMOTE_INSTALL_PENDING;
        self.diagnostics = if hooks_ready {
            GrokDiagnosticsRow::READY
        } else {
            row
        };
    }

    /// The Grok Build pill and sentence currently shown in About.
    pub(crate) fn diagnostics(&self) -> GrokDiagnosticsRow {
        self.diagnostics.clone()
    }

    /// The sessions open in the tab's terminal.
    #[cfg(test)]
    pub(crate) fn sessions_mut(&mut self) -> &mut Vec<GrokLiveSession> {
        &mut self.sessions
    }

    /// Apply hook lines as soon as they are appended.
    fn poll_hooks(&mut self, now: Instant, io: &mut TabIo<'_>) {
        let (offset, events) = super::follow::read_hook_events(self.log_offset);
        self.log_offset = offset;
        for event in events {
            let moves_explorer = matches!(
                event.event.to_ascii_lowercase().as_str(),
                "session_start" | "sessionstart" | "user_prompt_submit" | "userpromptsubmit"
            );
            if event.event.eq_ignore_ascii_case("session_end")
                || event.event.eq_ignore_ascii_case("sessionend")
            {
                let ended = event.session_id.clone();
                let was_provisional = self.provisional_id.as_deref() == Some(ended.as_str());
                self.closed.insert(ended.clone());
                self.sessions.retain(|session| session.id != ended);
                if was_provisional {
                    self.release_provisional_move(io);
                } else if self.sessions.is_empty() {
                    self.file_newest_id = None;
                    io.follow.follow_directory(GROK, None);
                }
                continue;
            }
            // The log is global. Re-read inventory before moving so a session
            // this tab owns is not delayed, and a foreign pid is not followed.
            let ownership = Self::hook_session_ownership(io, &event.session_id);
            if ownership == super::follow::SessionOwnership::Foreign {
                let id = event.session_id.clone();
                let was_provisional = self.provisional_id.as_deref() == Some(id.as_str());
                self.sessions.retain(|session| session.id != id);
                if was_provisional {
                    self.release_provisional_move(io);
                }
                continue;
            }
            let already_known = self
                .sessions
                .iter()
                .any(|session| session.id == event.session_id);
            // The hook log is global. Ignore non-moving events (such as `Stop`)
            // for sessions not yet confirmed in inventory and not already owned
            // by this tab, so a stray line never creates a phantom session.
            if ownership == super::follow::SessionOwnership::Unknown
                && !moves_explorer
                && !already_known
            {
                continue;
            }
            self.closed.remove(&event.session_id);
            if moves_explorer && !event.session_id.is_empty() {
                self.note_prompted(&event.session_id);
            }
            if event.status == "error" {
                self.failed.insert(event.session_id.clone());
            } else {
                self.failed.remove(&event.session_id);
            }
            let activity = match event.status.as_str() {
                "working" => SessionActivity::Busy,
                "attention" | "error" => SessionActivity::Attention,
                _ => SessionActivity::Idle,
            };
            let cwd = PathBuf::from(&event.cwd);
            if let Some(session) = self
                .sessions
                .iter_mut()
                .find(|session| session.id == event.session_id)
            {
                session.activity = activity;
                session.touched = now;
                if cwd.is_absolute() {
                    session.cwd = cwd.clone();
                }
            } else if !event.session_id.is_empty() {
                self.sessions.push(GrokLiveSession {
                    id: event.session_id.clone(),
                    cwd: cwd.clone(),
                    opened_at: String::new(),
                    activity,
                    touched: now,
                });
            }
            if moves_explorer && cwd.is_absolute() {
                if ownership == super::follow::SessionOwnership::Owned {
                    // A prompt in a session this tab owns replaces any earlier
                    // provisional move, including one for a different session.
                    self.clear_provisional_slot();
                    io.follow.follow_directory(GROK, Some(cwd.as_path()));
                } else {
                    self.begin_provisional_move(io, &event.session_id, cwd.as_path());
                }
            }
            io.follow.note_activity();
        }
    }

    fn note_prompted(&mut self, session_id: &str) {
        const MAX_PROMPTED: usize = 64;
        self.prompted.retain(|id| id != session_id);
        if self.prompted.len() >= MAX_PROMPTED {
            self.prompted.remove(0);
        }
        self.prompted.push(session_id.to_owned());
    }

    fn hook_session_ownership(io: &TabIo<'_>, session_id: &str) -> super::follow::SessionOwnership {
        let Some(pid) = io.terminal.as_deref().and_then(TerminalPane::pid) else {
            return super::follow::SessionOwnership::Unknown;
        };
        super::follow::session_ownership(pid, session_id)
    }

    /// Remember the directory this tab was following, then follow `cwd` until
    /// inventory confirms the session.
    fn begin_provisional_move(&mut self, io: &mut TabIo<'_>, session_id: &str, cwd: &Path) {
        if self.provisional_id.is_none() {
            self.restore_root = io.follow.root_held_by(GROK);
        }
        self.provisional_id = Some(session_id.to_owned());
        self.provisional_since = Some(Instant::now());
        io.follow.follow_directory(GROK, Some(cwd));
        self.provisional_cwd = io.follow.explorer_root().map(Path::to_path_buf);
    }

    fn clear_provisional_slot(&mut self) {
        self.provisional_id = None;
        self.provisional_since = None;
        self.provisional_cwd = None;
        self.restore_root = None;
    }

    fn release_provisional_move(&mut self, io: &mut TabIo<'_>) {
        if self.provisional_id.is_none() {
            return;
        }
        let restore = self.restore_root.take();
        let provisional_cwd = self.provisional_cwd.take();
        self.provisional_id = None;
        self.provisional_since = None;
        // An owned prompt after this move already left the provisional
        // directory. Restoring would undo that prompt.
        let still_there = provisional_cwd
            .as_ref()
            .is_some_and(|cwd| io.follow.explorer_root() == Some(cwd.as_path()));
        if !still_there {
            return;
        }
        match restore {
            Some(path) => io.follow.follow_directory(GROK, Some(&path)),
            None => io.follow.follow_directory(GROK, None),
        }
    }

    /// Apply the open-session inventory and follow a newly attached session.
    /// The shared watcher reads the inventory off the UI thread and wakes the
    /// window when this terminal's rows change; the explorer follows at once.
    fn poll_directory(&mut self, now: Instant, io: &mut TabIo<'_>) {
        let files = self.files.get_or_insert_with(|| {
            let wake = crate::wake::ambient();
            super::follow::GrokFiles::subscribe(move || wake.wake())
        });
        let pid = io.terminal.as_deref().and_then(TerminalPane::pid);
        files.set_terminal(pid);
        files.set_running(
            io.target == TerminalTarget::Tui(GROK)
                && io.terminal.as_deref().is_some_and(TerminalPane::is_running),
        );
        if pid.is_none() {
            return;
        }
        let changed = files.take_open();
        // A hook moved the explorer to a session the inventory did not list.
        // Grok gets a second to list it; after that the move is undone.
        let provisional_due = self.provisional_since.is_some_and(|since| {
            let waited = now.saturating_duration_since(since);
            if waited < Duration::from_secs(1) {
                crate::wake::ambient().wake_after(Duration::from_secs(1) - waited);
            }
            waited >= Duration::from_secs(1)
        });
        match changed {
            Some(open) => self.open = open,
            None if provisional_due => {}
            None => return,
        }
        let open = self.open.clone();
        let open_ids: Vec<&str> = open.iter().map(|row| row.session_id.as_str()).collect();
        self.closed.retain(|id| open_ids.contains(&id.as_str()));
        for row in &open {
            if self.closed.contains(&row.session_id) {
                continue;
            }
            let cwd = PathBuf::from(&row.cwd);
            if let Some(session) = self
                .sessions
                .iter_mut()
                .find(|session| session.id == row.session_id)
            {
                session.opened_at = row.opened_at.clone();
                if cwd.is_absolute() {
                    session.cwd = cwd;
                }
            } else {
                self.sessions.push(GrokLiveSession {
                    id: row.session_id.clone(),
                    cwd,
                    opened_at: row.opened_at.clone(),
                    activity: SessionActivity::Idle,
                    touched: now,
                });
            }
        }
        let mut reverted_provisional = false;
        if let Some(id) = self.provisional_id.clone() {
            let confirmed = open_ids.contains(&id.as_str());
            if confirmed {
                self.clear_provisional_slot();
            } else {
                // Pid is missing, or the row belongs to another process and was
                // filtered out. Drop the dot and undo only that session's move.
                self.sessions.retain(|session| session.id != id);
                self.release_provisional_move(io);
                reverted_provisional = true;
            }
        }
        self.sessions.retain(|session| {
            !self.closed.contains(&session.id) && open_ids.contains(&session.id.as_str())
        });
        if reverted_provisional {
            return;
        }
        let newest = open
            .iter()
            .rev()
            .find(|row| !self.closed.contains(&row.session_id));
        match newest {
            Some(row) if self.file_newest_id.as_deref() != Some(row.session_id.as_str()) => {
                self.file_newest_id = Some(row.session_id.clone());
                let path = PathBuf::from(&row.cwd);
                if path.is_absolute() {
                    io.follow.follow_directory(GROK, Some(path.as_path()));
                }
            }
            None if open.is_empty() && self.file_newest_id.is_some() => {
                self.file_newest_id = None;
                io.follow.follow_directory(GROK, None);
            }
            _ => {}
        }
    }
}

impl TabState for GrokTabState {
    fn reported_session(&self) -> Option<String> {
        self.sessions
            .iter()
            .filter(|session| !session.opened_at.is_empty())
            .max_by(|left, right| left.opened_at.cmp(&right.opened_at))
            .map(|session| session.id.clone())
    }

    fn stopped_by_error(&self) -> bool {
        let latest = self.reported_session();
        latest.is_some_and(|id| self.failed.contains(&id))
    }

    fn displayed_conversation(&self) -> Option<String> {
        self.prompted
            .iter()
            .rev()
            .find(|id| {
                self.sessions
                    .iter()
                    .any(|session| session.id == **id && !session.opened_at.is_empty())
            })
            .cloned()
            .or_else(|| self.reported_session())
    }

    fn row(&self, _remote: bool) -> Option<RowReport> {
        Some(self.diagnostics().into())
    }

    /// Grok Build brands a local tab while its TUI runs or while the terminal
    /// has open Grok sessions. A remote tab's branding comes from its own
    /// server state.
    fn presentation(&self, ctx: &PresentationCtx<'_>) -> Option<Presentation> {
        if ctx.remote {
            return None;
        }
        let dots = self.tab_activities();
        super::workspace_grok_branded(false, ctx.target, ctx.terminal_running, dots.len())
            .then_some(Presentation { dots, title: None })
    }

    /// Apply the hook lines, then refresh the inventory. The directories they
    /// follow reach the coordinator through the poll's follow port.
    fn poll(&mut self, now: Instant, io: &mut TabIo<'_>) -> TabReport {
        self.poll_hooks(now, io);
        self.poll_directory(now, io);
        TabReport::default()
    }

    /// Drop the sessions of the terminal that went away, so neither their
    /// dots nor a provisional restore carry over to the next terminal.
    fn teardown(&mut self) {
        self.sessions.clear();
        self.failed.clear();
        self.open.clear();
        self.file_newest_id = None;
        self.prompted.clear();
        self.clear_provisional_slot();
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shown_session_is_the_one_prompted_last_not_the_one_opened_last() {
        let mut state = GrokTabState::new();
        for (id, opened_at) in [("a", "1"), ("b", "2"), ("foreign", "")] {
            state.sessions.push(GrokLiveSession {
                id: id.to_owned(),
                cwd: PathBuf::from("/tmp"),
                opened_at: opened_at.to_owned(),
                activity: SessionActivity::Idle,
                touched: Instant::now(),
            });
        }
        let shown = |state: &GrokTabState| state.displayed_conversation();
        assert_eq!(shown(&state).as_deref(), Some("b"), "nothing prompted yet");
        state.note_prompted("b");
        state.note_prompted("a");
        assert_eq!(shown(&state).as_deref(), Some("a"));
        assert_eq!(state.reported_session().as_deref(), Some("b"));
        // One the inventory does not list for this terminal does not count.
        state.note_prompted("foreign");
        assert_eq!(shown(&state).as_deref(), Some("a"));
        state.sessions.retain(|session| session.id != "a");
        assert_eq!(shown(&state).as_deref(), Some("b"));
    }

    #[test]
    fn teardown_drops_the_sessions_and_the_provisional_move_of_the_terminal() {
        let mut state = GrokTabState::new();
        state.sessions.push(GrokLiveSession {
            id: "open".to_owned(),
            cwd: PathBuf::from("/tmp"),
            opened_at: "2024-01-01T00:00:01Z".to_owned(),
            activity: SessionActivity::Busy,
            touched: Instant::now(),
        });
        state.file_newest_id = Some("open".to_owned());
        state.provisional_id = Some("provisional".to_owned());
        state.provisional_cwd = Some(PathBuf::from("/tmp/provisional"));
        state.restore_root = Some(PathBuf::from("/tmp/restore"));
        let log_offset = state.log_offset;

        state.teardown();
        assert!(state.tab_activities().is_empty(), "no dots survive");
        assert!(!state.follow_running(TerminalTarget::Shell, true));
        assert_eq!(state.file_newest_id, None);
        assert_eq!(state.provisional_id, None);
        assert_eq!(state.provisional_cwd, None);
        assert_eq!(state.restore_root, None);
        assert_eq!(
            state.log_offset, log_offset,
            "the global hook log is not re-read"
        );
        // Idempotent.
        state.teardown();
        assert!(state.tab_activities().is_empty());
    }

    #[test]
    fn unconfirmed_hook_session_does_not_brand_a_shell_tab() {
        let mut state = GrokTabState::new();
        state.sessions.push(GrokLiveSession {
            id: "s".to_owned(),
            cwd: PathBuf::from("/w"),
            opened_at: String::new(),
            activity: SessionActivity::Idle,
            touched: Instant::now(),
        });
        let session_map = crate::session_map::SessionMap::default();
        let ctx = PresentationCtx {
            remote: false,
            target: TerminalTarget::Shell,
            terminal_running: true,
            terminal_title: None,
            connected: false,
            session_map: &session_map,
        };
        assert!(
            state.presentation(&ctx).is_none(),
            "a hook row without inventory confirmation must not brand a shell tab as Grok Build"
        );
    }
}
