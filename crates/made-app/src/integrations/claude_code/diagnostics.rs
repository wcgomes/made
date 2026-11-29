//! Claude Code app-wide state: PATH detection for the diagnostics row.

use std::any::Any;

use std::borrow::Cow;

use crate::diagnostics::DiagnosticsPill;
use crate::integrations::{AppCtx, AppInit, AppState, RowReport, WorkspaceTabs, CLAUDE_CODE};

/// The Claude Code pill plus its one fixed sentence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaudeDiagnosticsReport {
    /// Pill beside the sentence.
    pub pill: DiagnosticsPill,
    /// The one Claude Code sentence. Fixed product wording; it never carries
    /// prompt, message or title content.
    pub sentence: String,
}

impl ClaudeDiagnosticsReport {
    pub(crate) fn new(pill: DiagnosticsPill, sentence: &str) -> Self {
        Self {
            pill,
            sentence: sentence.to_owned(),
        }
    }
}

impl From<ClaudeDiagnosticsReport> for RowReport {
    fn from(report: ClaudeDiagnosticsReport) -> Self {
        Self {
            pill: report.pill,
            sentence: Cow::Owned(report.sentence),
        }
    }
}

/// How long after Claude Code becomes present a missing channel still reads as
/// starting rather than unavailable.
pub const CLAUDE_GRACE: std::time::Duration = std::time::Duration::from_secs(10);

/// What PATH detection says about Claude Code for the whole app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClaudeDiagnosticsPhase {
    /// PATH detection is still running.
    Checking,
    /// Detection finished without finding `claude`, or an explicit catalog
    /// omits it.
    NotOnPath,
    /// `claude` was detected, or an explicit catalog lists it without
    /// detection. Plugin loading does not depend on detection.
    Available,
}

/// Inputs of the Claude Code diagnostics row for one workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClaudeDiagnosticsInputs {
    /// App-wide detection state; for a remote workspace, its server's.
    pub phase: ClaudeDiagnosticsPhase,
    /// The shipped plugin is missing or unreadable; for a remote workspace,
    /// the server-staged package is unavailable for its tab.
    pub plugin_missing: bool,
    /// Claude Code is present in this workspace, whoever owns the tab label.
    pub present: bool,
    /// How long it has been present.
    pub present_for: std::time::Duration,
    /// This workspace has at least one live owned Claude Code session.
    pub live_session: bool,
    /// A session-level `app=claude-code` emission arrived since that Claude
    /// Code started. A capability probe alone does not count.
    pub protocol_observed: bool,
    /// A remote tab attached to a Claude Code session that was already live
    /// before the attach. Always false for a local tab and for a remote
    /// Claude Code that started after the attach.
    pub live_at_attach: bool,
    /// How long ago the first hook-derived event arrived after that attach;
    /// `None` until one does.
    pub hook_event_age: Option<std::time::Duration>,
}

/// The Claude Code row: the first state that applies.
pub fn claude_diagnostics_row(inputs: &ClaudeDiagnosticsInputs) -> ClaudeDiagnosticsReport {
    use crate::diagnostics::DiagnosticsPill::{Degraded, Inactive, Ready};
    const HOOKS: &str = "Claude Code session-status hooks are unavailable.";
    // A session live before the attach emits nothing until its next state
    // change; the wait ends at a protocol status, or one grace period after
    // the first hook-derived event of the attachment.
    let awaiting_status = inputs.live_at_attach
        && inputs.live_session
        && !inputs.protocol_observed
        && inputs.hook_event_age.is_none_or(|age| age < CLAUDE_GRACE);
    let waiting = !inputs.live_session || !inputs.protocol_observed;
    let (pill, sentence) = match inputs.phase {
        ClaudeDiagnosticsPhase::Checking => (Inactive, "Checking for Claude Code."),
        ClaudeDiagnosticsPhase::NotOnPath => (Inactive, "Claude Code is not on PATH."),
        ClaudeDiagnosticsPhase::Available if inputs.plugin_missing => (Degraded, HOOKS),
        ClaudeDiagnosticsPhase::Available if !inputs.present => {
            (Inactive, "Claude Code is not running.")
        }
        ClaudeDiagnosticsPhase::Available if awaiting_status => (
            Inactive,
            "Waiting for Claude Code status; it appears after the next interaction.",
        ),
        ClaudeDiagnosticsPhase::Available if waiting && inputs.present_for < CLAUDE_GRACE => {
            (Inactive, "Claude Code is starting.")
        }
        ClaudeDiagnosticsPhase::Available if !inputs.live_session => (Degraded, HOOKS),
        ClaudeDiagnosticsPhase::Available if !inputs.protocol_observed => {
            (Degraded, "Claude Code status protocol is unavailable.")
        }
        ClaudeDiagnosticsPhase::Available => (Ready, "Claude Code session follow is ready."),
    };
    ClaudeDiagnosticsReport::new(pill, sentence)
}

/// Claude Code PATH detection state for every workspace's diagnostics row.
pub(crate) struct ClaudeAppState {
    phase: ClaudeDiagnosticsPhase,
}

impl ClaudeAppState {
    pub(crate) fn new(init: &AppInit<'_>) -> Self {
        Self {
            phase: initial_claude_phase(
                init.detecting,
                init.detection_started,
                init.catalog.contains(&CLAUDE_CODE),
            ),
        }
    }
}

fn initial_claude_phase(
    detecting: bool,
    detection_started: bool,
    catalog_has_claude: bool,
) -> ClaudeDiagnosticsPhase {
    if detecting {
        if detection_started {
            ClaudeDiagnosticsPhase::Checking
        } else {
            ClaudeDiagnosticsPhase::NotOnPath
        }
    } else if catalog_has_claude {
        // Plugin loading does not depend on detection.
        ClaudeDiagnosticsPhase::Available
    } else {
        ClaudeDiagnosticsPhase::NotOnPath
    }
}

impl AppState for ClaudeAppState {
    fn on_detection(&mut self, detected: bool, _ctx: &mut AppCtx) {
        self.phase = if detected {
            ClaudeDiagnosticsPhase::Available
        } else {
            ClaudeDiagnosticsPhase::NotOnPath
        };
    }

    fn on_detection_failed(&mut self, ctx: &mut AppCtx) {
        if self.phase == ClaudeDiagnosticsPhase::Checking {
            self.phase = ClaudeDiagnosticsPhase::NotOnPath;
            ctx.mark_diagnostics_changed();
        }
    }

    fn publish(&self, workspace: &mut WorkspaceTabs<'_>) {
        if let Some(state) = super::tab_state_mut(workspace.list, workspace.tab_states) {
            state.set_phase(self.phase);
        }
    }

    fn shutdown(&mut self) {
        super::agents::shutdown();
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}
