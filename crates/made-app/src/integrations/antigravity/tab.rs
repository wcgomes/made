//! Antigravity per-tab state: joins OSC 7501 and `<data_dir>/antigravity/status.jsonl`.

use std::any::Any;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use super::diagnostics::{diagnostics_row, AntigravityDiagnosticsInputs, AntigravityPhase};
use super::follow::{event_log_path, AntigravityTab, LogCursor, OwnedSession};
use crate::integrations::{
    Presentation, PresentationCtx, RowReport, TabInit, TabIo, TabReport, TabState, ANTIGRAVITY,
};
use crate::session_follow::{SessionFollowOutcome, SessionFollowUpdate};
use crate::tui::TerminalTarget;

/// How often owned Antigravity anchor processes are checked for exit.
const LIVENESS_INTERVAL: Duration = Duration::from_secs(1);

pub(crate) struct AntigravityTabState {
    log_path: Option<PathBuf>,
    phase: AntigravityPhase,
    plugin_missing: bool,
    remote_detected: Option<bool>,
    remote_transport_down: bool,
    remote_install_failed_reason: Option<String>,
    remote_hooks: Option<bool>,
    remote_live_at_attach: bool,
    remote_hook_event_at: Option<Instant>,
    tab: Option<AntigravityTab>,
    cursor: LogCursor,
    protocol_cursor: u64,
    cwd_reports_seen: u64,
    liveness_checked_at: Instant,
    present_since: Option<Instant>,
    applied_directory: Option<PathBuf>,
    rejected_directory: Option<PathBuf>,
    reported: Option<Option<PathBuf>>,
    launching_direct: bool,
}

impl AntigravityTabState {
    pub(crate) fn new(init: &TabInit<'_>) -> Self {
        let log_path = if init.remote {
            None
        } else {
            init.paths.map(event_log_path)
        };
        let mut cursor = LogCursor::default();
        if let Some(path) = log_path.as_deref() {
            cursor.seek_to_end(path);
        }
        Self {
            log_path,
            phase: AntigravityPhase::NotOnPath,
            plugin_missing: false,
            remote_detected: None,
            remote_transport_down: false,
            remote_install_failed_reason: None,
            remote_hooks: None,
            remote_live_at_attach: false,
            remote_hook_event_at: None,
            tab: None,
            cursor,
            protocol_cursor: 0,
            cwd_reports_seen: 0,
            liveness_checked_at: Instant::now(),
            present_since: None,
            applied_directory: None,
            rejected_directory: None,
            reported: None,
            launching_direct: false,
        }
    }

    pub(crate) fn set_phase(&mut self, phase: AntigravityPhase) {
        self.phase = phase;
    }

    #[allow(dead_code)]
    pub(crate) fn set_remote_detection(&mut self, detected: Option<bool>) {
        self.remote_detected = detected;
    }

    #[allow(dead_code)]
    pub(crate) fn set_remote_transport_down(&mut self, down: bool) {
        self.remote_transport_down = down;
    }

    #[allow(dead_code)]
    pub(crate) fn set_remote_install_phase(
        &mut self,
        phase: AntigravityPhase,
        failed_reason: Option<String>,
    ) {
        self.phase = phase;
        self.remote_install_failed_reason = failed_reason;
    }

    #[allow(dead_code)]
    pub(crate) fn set_remote_hooks(&mut self, available: Option<bool>) {
        self.remote_hooks = available;
    }

    #[allow(dead_code)]
    pub(crate) fn set_remote_live_at_attach(&mut self, live: bool) {
        self.remote_live_at_attach = live;
        self.remote_hook_event_at = None;
    }

    #[allow(dead_code)]
    pub(crate) fn note_remote_hook_event(&mut self, now: Instant) {
        if self.remote_live_at_attach && self.remote_hook_event_at.is_none() {
            self.remote_hook_event_at = Some(now);
        }
    }

    #[allow(dead_code)]
    pub(crate) fn apply_remote_sessions(&mut self, sessions: Vec<OwnedSession>) {
        let tab = self
            .tab
            .get_or_insert_with(|| AntigravityTab::new(0, false));
        tab.apply_remote_sessions(sessions);
    }

    fn effective_diagnostics(&self, remote: bool) -> RowReport {
        let phase = if remote {
            match self.remote_detected {
                None => AntigravityPhase::Checking,
                Some(false) => AntigravityPhase::NotOnPath,
                Some(true) => self.phase,
            }
        } else {
            self.phase
        };
        let plugin_missing = if remote {
            self.remote_hooks == Some(false)
        } else {
            self.plugin_missing
        };
        let present = self.tab.as_ref().is_some_and(AntigravityTab::present);
        let live_session = self.tab.as_ref().is_some_and(AntigravityTab::live_session);
        let protocol_observed = self
            .tab
            .as_ref()
            .is_some_and(AntigravityTab::protocol_observed);
        let present_for = self
            .present_since
            .map(|since| since.elapsed())
            .unwrap_or(Duration::ZERO);
        let hook_event_age = self.remote_hook_event_at.map(|at| at.elapsed());
        diagnostics_row(&AntigravityDiagnosticsInputs {
            phase,
            remote,
            remote_transport_down: self.remote_transport_down,
            remote_install_failed_reason: self.remote_install_failed_reason.as_deref(),
            plugin_missing,
            present,
            present_for,
            live_session,
            protocol_observed,
            live_at_attach: remote && self.remote_live_at_attach,
            hook_event_age,
        })
    }
}

impl TabState for AntigravityTabState {
    fn reported_session(&self) -> Option<String> {
        Some(self.tab.as_ref()?.latest_id()?.to_owned())
    }

    fn displayed_conversation(&self) -> Option<String> {
        Some(self.tab.as_ref()?.displayed_id()?.to_owned())
    }

    fn row(&self, remote: bool) -> Option<RowReport> {
        Some(self.effective_diagnostics(remote))
    }

    fn presentation(&self, _ctx: &PresentationCtx<'_>) -> Option<Presentation> {
        let tab = self.tab.as_ref().filter(|t| t.present())?;
        Some(Presentation {
            dots: tab.dots(),
            title: tab.tooltip_title(),
        })
    }

    fn prepare_launch(
        &mut self,
        target: TerminalTarget,
        _covered: bool,
        _ctx: &mut crate::integrations::LaunchCtx<'_>,
    ) -> crate::integrations::EnvContribution {
        self.launching_direct = target == TerminalTarget::Tui(ANTIGRAVITY);
        crate::integrations::EnvContribution::default()
    }

    fn on_spawned(&mut self, pid: Option<u32>) {
        self.protocol_cursor = 0;
        self.cwd_reports_seen = 0;
        if let Some(path) = self.log_path.as_deref() {
            self.cursor.seek_to_end(path);
        }
        self.tab = Some(AntigravityTab::new(pid.unwrap_or(0), self.launching_direct));
        self.launching_direct = false;
        self.present_since = None;
        self.applied_directory = None;
        self.rejected_directory = None;
        self.reported = None;
    }

    fn on_launch_failed(&mut self) {
        self.launching_direct = false;
    }

    fn poll(&mut self, now: Instant, io: &mut TabIo<'_>) -> TabReport {
        if self.tab.is_none() && io.remote {
            self.tab = Some(AntigravityTab::new(0, false));
        }
        let Some(tab) = self.tab.as_mut() else {
            return TabReport::default();
        };
        if let Some(terminal) = io.terminal.as_deref_mut() {
            if let Some(pid) = terminal.pid() {
                tab.set_root(pid);
            }
            tab.note_submitted(terminal.input_submitted_at());
            let prompt_reported = terminal.cwd_report_since(&mut self.cwd_reports_seen);
            tab.apply_terminal_reports(
                terminal.protocol_events_since(&mut self.protocol_cursor),
                prompt_reported,
            );
            tab.set_child_running(terminal.is_running());
        }
        if !io.remote && tab.root_known() {
            if let Some(path) = self.log_path.as_deref() {
                let records = self.cursor.poll(path);
                if !records.is_empty() {
                    let parents = made_platform::process_parent_map();
                    tab.ingest(records, |pid| parents.get(&pid).copied());
                }
            }
            if now.saturating_duration_since(self.liveness_checked_at) >= LIVENESS_INTERVAL {
                self.liveness_checked_at = now;
                let parents = made_platform::process_parent_map();
                tab.prune_dead(|pid| parents.contains_key(&pid));
                self.rejected_directory = None;
            }
        }
        if tab.present() {
            if self.present_since.is_none() {
                self.present_since = Some(now);
            }
        } else {
            self.present_since = None;
            if io.remote {
                self.remote_live_at_attach = false;
                self.remote_hook_event_at = None;
            }
        }
        let desired = tab.directory().map(PathBuf::from);
        if desired != self.applied_directory
            && (desired.is_none() || desired != self.rejected_directory)
        {
            self.reported = Some(desired.clone());
            return TabReport {
                directory: Some(desired),
            };
        }
        TabReport::default()
    }

    fn on_follow_outcome(&mut self, outcome: Option<&SessionFollowOutcome>) {
        let Some(reported) = self.reported.take() else {
            return;
        };
        match outcome.map(|o| &o.update) {
            Some(SessionFollowUpdate::RejectedSnapshot { .. }) => {
                self.rejected_directory = reported;
            }
            _ => {
                self.applied_directory = reported;
                self.rejected_directory = None;
            }
        }
    }

    fn teardown(&mut self) {
        self.tab = None;
        self.present_since = None;
        self.applied_directory = None;
        self.rejected_directory = None;
        self.reported = None;
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}
