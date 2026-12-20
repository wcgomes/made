//! Antigravity CLI app-wide state and diagnostics row wording.

use std::any::Any;
use std::borrow::Cow;
use std::sync::mpsc::Receiver;
use std::time::Duration;

use made_platform::AppPaths;

use super::plugin::{spawn_ensure, EnsureOutcome};
use crate::diagnostics::DiagnosticsPill;
use crate::integrations::{AppCtx, AppInit, AppState, RowReport, WorkspaceTabs, ANTIGRAVITY};

/// Grace period after Antigravity CLI becomes present before missing channels
/// degrade from starting to unavailable.
pub(crate) const ANTIGRAVITY_GRACE: Duration = Duration::from_secs(10);

/// App-wide detection and plugin-install state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AntigravityPhase {
    Checking,
    NotOnPath,
    Installing,
    Installed,
    Skipped,
    Unavailable,
}

impl AntigravityPhase {
    fn smoke_value(self) -> &'static str {
        match self {
            Self::Checking => "checking",
            Self::NotOnPath => "absent",
            Self::Installing => "installing",
            Self::Installed | Self::Skipped => "ready",
            Self::Unavailable => "unavailable",
        }
    }
}

/// Inputs that determine the diagnostics row for one workspace tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AntigravityDiagnosticsInputs<'a> {
    pub(crate) phase: AntigravityPhase,
    pub(crate) remote: bool,
    pub(crate) remote_transport_down: bool,
    pub(crate) remote_install_failed_reason: Option<&'a str>,
    pub(crate) plugin_missing: bool,
    pub(crate) present: bool,
    pub(crate) present_for: Duration,
    pub(crate) live_session: bool,
    pub(crate) protocol_observed: bool,
    pub(crate) live_at_attach: bool,
    pub(crate) hook_event_age: Option<Duration>,
}

/// Compute the exact Antigravity CLI diagnostics row per spec.
pub(crate) fn diagnostics_row(inputs: &AntigravityDiagnosticsInputs<'_>) -> RowReport {
    use DiagnosticsPill::{Degraded, Inactive, Ready};
    const HOOKS: &str = "Antigravity CLI session-status hooks are unavailable.";
    const REMOTE_DISCLOSURE: &str =
        "Plugin hooks apply only to Antigravity CLI sessions started after the install.";
    let awaiting_status = inputs.live_at_attach
        && inputs.live_session
        && !inputs.protocol_observed
        && inputs
            .hook_event_age
            .is_none_or(|age| age < ANTIGRAVITY_GRACE);
    let waiting = !inputs.live_session || !inputs.protocol_observed;

    match inputs.phase {
        AntigravityPhase::Checking => RowReport::new(Inactive, "Checking for Antigravity CLI."),
        AntigravityPhase::NotOnPath => RowReport::new(Inactive, "Antigravity CLI is not on PATH."),
        _ if inputs.remote && inputs.remote_transport_down => {
            RowReport::new(Inactive, "Antigravity CLI remote status unavailable.")
        }
        AntigravityPhase::Installing => {
            if inputs.remote {
                RowReport {
                    pill: Inactive,
                    sentence: Cow::Owned(format!(
                        "Installing Antigravity CLI hooks. {REMOTE_DISCLOSURE}"
                    )),
                }
            } else {
                RowReport::new(Inactive, "Installing Antigravity CLI hooks.")
            }
        }
        _ if inputs.remote && inputs.remote_install_failed_reason.is_some() => {
            let reason = inputs
                .remote_install_failed_reason
                .unwrap_or("install-failed");
            RowReport {
                pill: Degraded,
                sentence: Cow::Owned(format!(
                    "Antigravity CLI session-status hooks are unavailable ({reason})."
                )),
            }
        }
        AntigravityPhase::Unavailable => RowReport::new(Degraded, HOOKS),
        _ if inputs.plugin_missing => RowReport::new(Degraded, HOOKS),
        _ if !inputs.present => RowReport::new(Inactive, "Antigravity CLI is not running."),
        _ if awaiting_status => RowReport::new(
            Inactive,
            "Waiting for Antigravity CLI status; it appears after the next interaction.",
        ),
        _ if waiting && inputs.present_for < ANTIGRAVITY_GRACE => {
            RowReport::new(Inactive, "Antigravity CLI is starting.")
        }
        _ if !inputs.live_session => RowReport::new(Degraded, HOOKS),
        _ if !inputs.protocol_observed => {
            RowReport::new(Degraded, "Antigravity CLI status protocol is unavailable.")
        }
        _ => {
            if inputs.remote {
                RowReport {
                    pill: Ready,
                    sentence: Cow::Owned(format!(
                        "Antigravity CLI session follow is ready. {REMOTE_DISCLOSURE}"
                    )),
                }
            } else {
                RowReport::new(Ready, "Antigravity CLI session follow is ready.")
            }
        }
    }
}

/// App-wide state for Antigravity CLI detection and one-shot plugin install.
pub(crate) struct AntigravityAppState {
    phase: AntigravityPhase,
    detecting: bool,
    worker: Option<Receiver<EnsureOutcome>>,
}

impl AntigravityAppState {
    pub(crate) fn new(init: &AppInit<'_>) -> Self {
        let phase = if init.detecting {
            if init.detection_started {
                AntigravityPhase::Checking
            } else {
                AntigravityPhase::NotOnPath
            }
        } else if init.catalog.contains(&ANTIGRAVITY) {
            AntigravityPhase::Skipped
        } else {
            AntigravityPhase::NotOnPath
        };
        Self {
            phase,
            detecting: init.detecting,
            worker: None,
        }
    }
}

impl AppState for AntigravityAppState {
    fn on_detection(&mut self, detected: bool, ctx: &mut AppCtx) {
        if !detected {
            self.phase = AntigravityPhase::NotOnPath;
            return;
        }
        if !self.detecting {
            // Explicit catalog without detection must never install the plugin.
            self.phase = AntigravityPhase::Skipped;
            return;
        }
        self.worker = spawn_ensure();
        self.phase = if self.worker.is_some() {
            AntigravityPhase::Installing
        } else {
            AntigravityPhase::Skipped
        };
        ctx.mark_diagnostics_changed();
    }

    fn on_detection_failed(&mut self, ctx: &mut AppCtx) {
        if self.phase == AntigravityPhase::Checking {
            self.phase = AntigravityPhase::NotOnPath;
            ctx.mark_diagnostics_changed();
        }
    }

    fn poll(&mut self, ctx: &mut AppCtx) {
        let Some(rx) = self.worker.as_ref() else {
            return;
        };
        match rx.try_recv() {
            Ok(outcome) => {
                self.worker = None;
                self.phase = match outcome {
                    EnsureOutcome::Installed => AntigravityPhase::Installed,
                    EnsureOutcome::Skipped => AntigravityPhase::Skipped,
                    EnsureOutcome::Unavailable => AntigravityPhase::Unavailable,
                };
                ctx.mark_diagnostics_changed();
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.worker = None;
                self.phase = AntigravityPhase::Unavailable;
                ctx.mark_diagnostics_changed();
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
        }
    }

    fn publish(&self, workspace: &mut WorkspaceTabs<'_>) {
        if let Some(state) = super::tab_state_mut(workspace.list, workspace.tab_states) {
            state.set_phase(self.phase);
        }
    }

    fn smoke_marker(&self, _paths: Option<&AppPaths>) -> Option<(&'static str, String)> {
        Some(("antigravity", self.phase.smoke_value().to_owned()))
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

    fn base() -> AntigravityDiagnosticsInputs<'static> {
        AntigravityDiagnosticsInputs {
            phase: AntigravityPhase::Installed,
            remote: false,
            remote_transport_down: false,
            remote_install_failed_reason: None,
            plugin_missing: false,
            present: true,
            present_for: Duration::from_secs(20),
            live_session: true,
            protocol_observed: true,
            live_at_attach: false,
            hook_event_age: None,
        }
    }

    #[test]
    fn exact_wording_and_pills_match_spec() {
        let mut inp = base();
        assert_eq!(
            diagnostics_row(&inp),
            RowReport::new(
                DiagnosticsPill::Ready,
                "Antigravity CLI session follow is ready."
            )
        );
        inp.remote = true;
        assert_eq!(
            diagnostics_row(&inp).sentence,
            "Antigravity CLI session follow is ready. Plugin hooks apply only to Antigravity CLI sessions started after the install."
        );
        inp.phase = AntigravityPhase::Installing;
        assert_eq!(
            diagnostics_row(&inp).sentence,
            "Installing Antigravity CLI hooks. Plugin hooks apply only to Antigravity CLI sessions started after the install."
        );
        inp.phase = AntigravityPhase::Installed;
        inp.remote_install_failed_reason = Some("timeout");
        let failed = diagnostics_row(&inp);
        assert_eq!(failed.pill, DiagnosticsPill::Degraded);
        assert_eq!(
            failed.sentence,
            "Antigravity CLI session-status hooks are unavailable (timeout)."
        );
        inp.remote_install_failed_reason = None;
        inp.protocol_observed = false;
        inp.live_at_attach = true;
        assert_eq!(
            diagnostics_row(&inp).sentence,
            "Waiting for Antigravity CLI status; it appears after the next interaction."
        );
        inp.hook_event_age = Some(ANTIGRAVITY_GRACE);
        assert_eq!(
            diagnostics_row(&inp).sentence,
            "Antigravity CLI status protocol is unavailable."
        );
    }
}
