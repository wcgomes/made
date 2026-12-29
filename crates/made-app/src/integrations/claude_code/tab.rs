//! Claude Code state of one tab: the shipped plugin, the tab's spool, the
//! joined hook and protocol channels, and the directory bookkeeping that
//! retries a rejected directory at the next liveness check.

use std::any::Any;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use super::agents::AgentCwd;
use super::diagnostics::ClaudeDiagnosticsReport;
use super::diagnostics::{claude_diagnostics_row, ClaudeDiagnosticsInputs, ClaudeDiagnosticsPhase};
use super::follow::{ready_claude_plugin_dir, shared_instance, ClaudeTab, TabSpool};
use super::launch::{
    claude_launch_env, shipped_claude_plugin_dir, ClaudeLaunchEnv, CLAUDE_CODE_PLUGIN_DIRS_ENV,
    CLAUDE_SPOOL_ENV,
};
use crate::diagnostics::LogLevel;
use crate::integrations::{
    EnvContribution, LaunchCtx, Presentation, PresentationCtx, RowReport, TabInit, TabIo,
    TabReport, TabState, CLAUDE_CODE,
};
use crate::session_follow::{SessionFollowOutcome, SessionFollowUpdate};
use crate::tui::TerminalTarget;

/// How often owned Claude Code processes are checked for exit.
const CLAUDE_LIVENESS_INTERVAL: Duration = Duration::from_secs(1);

/// Claude Code state of one tab: the joined hook and protocol channels, and
/// the tab's spool.
struct ClaudeRuntime {
    tab: ClaudeTab,
    /// `None` when the spool could not be created; hooks are then unavailable.
    spool: Option<TabSpool>,
    liveness_checked_at: Instant,
    /// When Claude Code last became present in this tab.
    present_since: Option<Instant>,
    /// Directory last handed to the follow coordinator and accepted by it.
    applied_directory: Option<PathBuf>,
    /// Directory the coordinator rejected, retried on the liveness tick.
    rejected_directory: Option<PathBuf>,
    /// Per-tab OSC 7501 fan-out cursor.
    protocol_cursor: u64,
}

/// A launch prepared for a target that loads the plugin, until the terminal
/// child starts or fails to.
struct Launching {
    direct: bool,
    spool: Option<TabSpool>,
}

/// Claude Code state of one tab.
pub(crate) struct ClaudeTabState {
    /// The shipped Claude Code plugin when it is usable, looked up once per
    /// launch so the per-frame diagnostics row never touches the filesystem.
    plugin: Option<PathBuf>,
    /// App-wide Claude Code detection state for the diagnostics row.
    phase: ClaudeDiagnosticsPhase,
    /// A remote tab's own `claude` detection: `None` while its probe is
    /// pending. The host PATH is never consulted for a remote tab.
    remote_detected: Option<bool>,
    /// Present for local shell and direct Claude Code tabs, and for remote
    /// tabs once they poll.
    runtime: Option<ClaudeRuntime>,
    launching: Option<Launching>,
    /// The directory the last poll handed to the follow coordinator, until
    /// the coordinator's answer arrives.
    reported: Option<Option<PathBuf>>,
    /// A remote tab's staged Claude Code package state: `None` until the
    /// server reports it, `Some(false)` when hooks are unavailable there.
    remote_hooks: Option<bool>,
    /// The remote tab owned a live session at its last poll.
    remote_owned: bool,
    /// A listing trigger detected for the remote tab, until it is sent.
    remote_trigger: bool,
    /// The remote tab's attach-time snapshot already held a live owned
    /// session, which emits no protocol status until its next state change.
    remote_live_at_attach: bool,
    /// When the first hook-derived event arrived after that attach.
    remote_hook_event_at: Option<Instant>,
}

impl ClaudeTabState {
    pub(crate) fn new(init: &TabInit<'_>) -> Self {
        Self {
            plugin: init.paths.and_then(|paths| {
                ready_claude_plugin_dir(shipped_claude_plugin_dir(paths).as_deref())
            }),
            phase: ClaudeDiagnosticsPhase::NotOnPath,
            remote_detected: None,
            runtime: None,
            launching: None,
            reported: None,
            remote_hooks: None,
            remote_owned: false,
            remote_trigger: false,
            remote_live_at_attach: false,
            remote_hook_event_at: None,
        }
    }

    /// Claude Code state of this tab: presence, dots and title inputs. `None`
    /// for tabs that do not load Made's Claude Code plugin.
    pub(crate) fn tab(&self) -> Option<&ClaudeTab> {
        self.runtime.as_ref().map(|runtime| &runtime.tab)
    }

    /// Record the app-wide Claude Code detection state for the diagnostics row.
    pub(crate) fn set_phase(&mut self, phase: ClaudeDiagnosticsPhase) {
        self.phase = phase;
    }

    /// Record this remote tab's own `claude` detection: `None` while its probe
    /// is pending.
    pub(crate) fn set_remote_detection(&mut self, detected: Option<bool>) {
        self.remote_detected = detected;
    }

    /// Record whether the attach-time snapshot of this remote tab held a live
    /// owned session. The flag intentionally stays set after that session
    /// ends: `live_session` guards the row and the presence-loss reset in
    /// `poll` clears it.
    pub(crate) fn note_remote_attach_snapshot(&mut self, live: bool) {
        self.remote_live_at_attach = live;
        self.remote_hook_event_at = None;
    }

    /// Record a hook-derived status change; only the first one after an attach
    /// to a live session counts.
    pub(crate) fn note_remote_hook_event(&mut self, now: Instant) {
        if self.remote_live_at_attach {
            self.remote_hook_event_at.get_or_insert(now);
        }
    }

    /// Apply the server's owned-session state to a remote tab: its sessions,
    /// a fresh agent-view listing (selected by the tab's own `window_title`)
    /// and whether the staged package is bound for it.
    pub(crate) fn apply_remote(
        &mut self,
        sessions: &[made_remote::protocol::ClaudeSessionInfo],
        listing: Option<&made_remote::protocol::ClaudeListingResult>,
        window_title: Option<&str>,
        hooks: Option<bool>,
    ) {
        self.remote_hooks = hooks;
        let Some(runtime) = self.runtime.as_mut() else {
            return;
        };
        runtime.tab.apply_remote_sessions(sessions);
        if let Some(listing) = listing {
            let entries: Vec<AgentCwd> = listing
                .background
                .iter()
                .filter_map(|entry| {
                    Some(AgentCwd {
                        pid: 0,
                        cwd: entry.cwd.to_utf8().ok()?.to_owned(),
                        background: true,
                        name: entry.name.clone(),
                        session_id: entry.session_id.clone(),
                    })
                })
                .collect();
            runtime
                .tab
                .apply_attached_title(Some(&entries), window_title);
        }
    }

    /// Take the listing trigger detected for this remote tab, if any.
    pub(crate) fn take_remote_trigger(&mut self) -> bool {
        std::mem::take(&mut self.remote_trigger)
    }

    /// The remote directory this tab's Claude Code state selects: the
    /// agent-view selection, else the live owned session's, exactly as the
    /// server reported it. Callers validate it on the owning server.
    pub(crate) fn remote_directory(&self) -> Option<String> {
        self.runtime.as_ref()?.tab.directory()
    }

    /// The Claude Code diagnostics row for this tab, which is `remote` when it
    /// belongs to a remote workspace.
    pub(crate) fn diagnostics(&self, remote: bool) -> ClaudeDiagnosticsReport {
        let runtime = self.runtime.as_ref();
        let present = runtime.is_some_and(|runtime| runtime.tab.present());
        // A remote workspace reports its own server's detection and staged
        // package with the local states; the host's plugin and PATH never apply.
        let (phase, plugin_missing) = if remote {
            (
                match self.remote_detected {
                    None => ClaudeDiagnosticsPhase::Checking,
                    Some(false) => ClaudeDiagnosticsPhase::NotOnPath,
                    Some(true) => ClaudeDiagnosticsPhase::Available,
                },
                self.remote_hooks == Some(false),
            )
        } else {
            (self.phase, self.plugin.is_none())
        };
        claude_diagnostics_row(&ClaudeDiagnosticsInputs {
            phase,
            plugin_missing,
            present,
            present_for: runtime
                .and_then(|runtime| runtime.present_since)
                .map_or(Duration::ZERO, |since| {
                    Instant::now().saturating_duration_since(since)
                }),
            live_session: runtime.is_some_and(|runtime| runtime.tab.session_count() > 0),
            protocol_observed: runtime.is_some_and(|runtime| runtime.tab.protocol_status_seen()),
            live_at_attach: remote && self.remote_live_at_attach,
            hook_event_age: self
                .remote_hook_event_at
                .map(|at| Instant::now().saturating_duration_since(at)),
        })
    }

    /// Replace the cached plugin lookup.
    #[cfg(test)]
    pub(crate) fn set_plugin(&mut self, plugin: Option<PathBuf>) {
        self.plugin = plugin;
    }

    /// When the first hook-derived status change arrived after the attach.
    #[cfg(test)]
    pub(crate) fn remote_hook_event_at(&self) -> Option<Instant> {
        self.remote_hook_event_at
    }

    /// Whether the tab attached to a session that was already live.
    #[cfg(test)]
    pub(crate) fn remote_live_at_attach(&self) -> bool {
        self.remote_live_at_attach
    }

    /// Replace when the first hook-derived event arrived after the attach.
    #[cfg(test)]
    pub(crate) fn set_remote_hook_event_at(&mut self, at: Option<Instant>) {
        self.remote_hook_event_at = at;
    }

    /// Replace when Claude Code last became present in this tab.
    #[cfg(test)]
    pub(crate) fn set_present_since(&mut self, since: Option<Instant>) {
        if let Some(runtime) = self.runtime.as_mut() {
            runtime.present_since = since;
        }
    }

    fn open_spool(ctx: &mut LaunchCtx<'_>) -> Option<TabSpool> {
        let temp_dir = ctx.paths?.temp_dir.clone();
        let wake = ctx.wake.callback();
        let opened = shared_instance(&temp_dir)
            .and_then(|instance| TabSpool::open(instance, ctx.pane_id, move || wake()));
        match opened {
            Ok(spool) => Some(spool),
            Err(error) => {
                ctx.log.record(
                    LogLevel::Warn,
                    format!("Claude Code spool could not be created: {error}"),
                );
                None
            }
        }
    }
}

/// What a covered Claude Code launch adds to a terminal child's environment. A
/// launch with no spool binding also removes an inherited one, so a copied
/// variable can never point a tab at another tab's spool. The core removes it
/// from every target the policy does not cover.
fn launch_contribution(launch: &ClaudeLaunchEnv) -> EnvContribution {
    let policy = CLAUDE_CODE.env_policy();
    let binds_spool = launch.env.iter().any(|(key, _)| key == CLAUDE_SPOOL_ENV);
    EnvContribution {
        set: launch.env.clone(),
        strip: if binds_spool {
            Vec::new()
        } else {
            policy.strip.to_vec()
        },
    }
}

impl TabState for ClaudeTabState {
    fn reported_session(&self) -> Option<String> {
        self.tab()?.session_id().map(str::to_owned)
    }

    fn displayed_conversation(&self) -> Option<String> {
        self.tab()?.displayed_session_id().map(str::to_owned)
    }

    /// An earlier session of the tab can be the one used last.
    fn reported_dot(&self, dots: usize) -> Option<usize> {
        self.tab()?.latest_dot().filter(|dot| *dot < dots)
    }

    fn stopped_by_error(&self) -> bool {
        self.tab().is_some_and(ClaudeTab::stopped_by_error)
    }

    fn row(&self, remote: bool) -> Option<RowReport> {
        Some(self.diagnostics(remote).into())
    }

    /// Claude Code brands a tab while it is present, with its dots and the
    /// title of its latest session.
    fn presentation(&self, ctx: &PresentationCtx<'_>) -> Option<Presentation> {
        let tab = self.tab().filter(|tab| tab.present())?;
        Some(Presentation {
            dots: tab.dots().into_iter().map(Into::into).collect(),
            title: Some(tab.tooltip_title(ctx.terminal_title)),
        })
    }

    /// Create this tab's spool and compose its Claude Code environment. Only
    /// local shell and direct Claude Code tabs get one.
    fn prepare_launch(
        &mut self,
        target: TerminalTarget,
        covered: bool,
        ctx: &mut LaunchCtx<'_>,
    ) -> EnvContribution {
        if !covered {
            return EnvContribution::default();
        }
        self.plugin = ctx
            .paths
            .and_then(|paths| ready_claude_plugin_dir(shipped_claude_plugin_dir(paths).as_deref()));
        let shipped = self.plugin.clone();
        let spool = if shipped.is_some() {
            Self::open_spool(ctx)
        } else {
            None
        };
        let existing = std::env::var_os(CLAUDE_CODE_PLUGIN_DIRS_ENV);
        let launch = claude_launch_env(
            target,
            shipped.as_deref(),
            existing.as_deref(),
            spool.as_ref().map(TabSpool::path),
        );
        if launch.hooks_unavailable {
            ctx.log.record(
                LogLevel::Warn,
                "Claude Code session-status hooks are unavailable for this tab",
            );
        }
        self.launching = Some(Launching {
            direct: target == TerminalTarget::Tui(CLAUDE_CODE),
            spool,
        });
        launch_contribution(&launch)
    }

    /// The plugin with its skills and hooks, without a spool: the connection
    /// tells what the hooks would.
    fn prepare_chat(&mut self, ctx: &mut LaunchCtx<'_>) -> EnvContribution {
        self.plugin = ctx
            .paths
            .and_then(|paths| ready_claude_plugin_dir(shipped_claude_plugin_dir(paths).as_deref()));
        let existing = std::env::var_os(CLAUDE_CODE_PLUGIN_DIRS_ENV);
        launch_contribution(&claude_launch_env(
            TerminalTarget::Tui(CLAUDE_CODE),
            self.plugin.as_deref(),
            existing.as_deref(),
            None,
        ))
    }

    fn on_spawned(&mut self, pid: Option<u32>) {
        let Some(launching) = self.launching.take() else {
            return;
        };
        let mut tab = ClaudeTab::new(pid.unwrap_or(0), launching.direct);
        tab.set_child_running(true);
        self.runtime = Some(ClaudeRuntime {
            tab,
            spool: launching.spool,
            liveness_checked_at: Instant::now(),
            present_since: None,
            applied_directory: None,
            rejected_directory: None,
            protocol_cursor: 0,
        });
    }

    fn on_launch_failed(&mut self) {
        self.launching = None;
    }

    /// Apply this tab's Claude Code channels: terminal protocol events and the
    /// shell-prompt report, spool records read off the UI thread, the
    /// one-second liveness check and the session directory.
    fn poll(&mut self, now: Instant, io: &mut TabIo<'_>) -> TabReport {
        // A remote tab has no spool, no hook sessions and no process anchor: its
        // runtime exists to carry the status protocol of its remote terminal.
        if self.runtime.is_none() && io.remote {
            let direct = matches!(io.target, TerminalTarget::RemoteClaude { .. });
            self.runtime = Some(ClaudeRuntime {
                tab: ClaudeTab::new(0, direct),
                spool: None,
                liveness_checked_at: now,
                present_since: None,
                applied_directory: None,
                rejected_directory: None,
                protocol_cursor: 0,
            });
        }
        let Some(runtime) = self.runtime.as_mut() else {
            return TabReport::default();
        };
        let Some(terminal) = io.terminal.as_deref_mut() else {
            return TabReport::default();
        };
        if let Some(pid) = terminal.pid() {
            runtime.tab.set_root(pid);
        }
        for event in terminal.protocol_events_since(&mut runtime.protocol_cursor) {
            runtime.tab.note_protocol(event);
        }
        runtime.tab.set_child_running(terminal.is_running());
        // One process map serves every ancestry and liveness check of this
        // poll. It is built only when a check needs it, and records stay
        // queued until the terminal process is known. A remote tab's sessions
        // are owned and checked on its server, never against host processes.
        let tick_due = !io.remote
            && (runtime.spool.as_ref().is_some_and(TabSpool::take_check_due)
                || now.saturating_duration_since(runtime.liveness_checked_at)
                    >= CLAUDE_LIVENESS_INTERVAL);
        let records = if runtime.tab.root_known() {
            runtime
                .spool
                .as_ref()
                .map(TabSpool::drain)
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let had_sessions = runtime.tab.session_count() > 0;
        runtime.tab.note_submitted(terminal.input_submitted_at());
        let mut parents = None;
        let mut parent_of = |pid: u32| -> Option<u32> {
            parents
                .get_or_insert_with(made_platform::process_parent_map)
                .get(&pid)
                .copied()
        };
        if !records.is_empty() {
            runtime.tab.ingest(records, &mut parent_of);
        }
        if tick_due {
            runtime.liveness_checked_at = now;
            runtime.tab.check_liveness(&mut parent_of);
        }
        // Claude Code fires no hook for `/cd`: follow it through the agents
        // snapshot while this local tab owns a live session.
        let submitted = terminal.take_input_submitted();
        let listed = !io.remote && runtime.tab.session_count() > 0;
        let snapshot = listed.then(super::agents::latest).flatten();
        if let Some(snapshot) = &snapshot {
            runtime
                .tab
                .apply_agent_cwds(&snapshot.entries, snapshot.started_at);
        }
        if let Some(left) = runtime.tab.accept_unlisted(now) {
            crate::wake::ambient().wake_after(left);
        }
        // A background session opened from the agent view is named only by
        // the window title.
        let title_changed = runtime.tab.apply_attached_title(
            snapshot
                .as_deref()
                .map(|snapshot| snapshot.entries.as_slice()),
            terminal.title(),
        );
        // A `/cd` is submitted input, and an agent-view switch changes the
        // title. A hook record may name a folder in which only a command ran.
        // Only these and a session start start a burst of listings.
        let unconfirmed = runtime.tab.take_wants_listing();
        if listed && (!had_sessions || submitted || title_changed || unconfirmed) {
            super::agents::trigger();
        }
        // A remote tab's listing runs on its server: the same triggers are
        // detected here and sent as a bounded trigger with no input or title.
        if io.remote {
            let owned = runtime.tab.session_count() > 0;
            if owned && (!self.remote_owned || submitted || title_changed) {
                self.remote_trigger = true;
            }
            self.remote_owned = owned;
        }
        if runtime.tab.present() {
            runtime.present_since.get_or_insert(now);
        } else if runtime.present_since.take().is_some() {
            runtime.tab.reset_observations();
            // A Claude Code that starts later is not the one attached to.
            self.remote_live_at_attach = false;
            self.remote_hook_event_at = None;
        }
        // A remote directory goes to the remote workspace, never to the host
        // follow coordinator.
        if io.remote {
            return TabReport::default();
        }
        let directory = runtime.tab.directory().map(PathBuf::from);
        if let Some(spool) = runtime.spool.as_ref() {
            // The spool's thread checks for exited processes and wakes the
            // window; a rejected directory is retried at its next check.
            spool.watch(
                runtime.tab.anchors(),
                directory.is_some() && directory == runtime.rejected_directory,
                runtime.tab.present(),
            );
            if submitted {
                spool.expect_session();
            }
        }
        if directory == runtime.applied_directory {
            return TabReport::default();
        }
        if !tick_due && directory.is_some() && directory == runtime.rejected_directory {
            return TabReport::default();
        }
        self.reported = Some(directory.clone());
        TabReport {
            directory: Some(directory),
        }
    }

    /// Remember whether the coordinator accepted the directory this tab
    /// reported; a rejected directory is not remembered as applied.
    fn on_follow_outcome(&mut self, outcome: Option<&SessionFollowOutcome>) {
        let Some(directory) = self.reported.take() else {
            return;
        };
        let accepted = outcome.is_none_or(|outcome| {
            !matches!(outcome.update, SessionFollowUpdate::RejectedSnapshot { .. })
        });
        if let Some(runtime) = self.runtime.as_mut() {
            if accepted {
                runtime.applied_directory.clone_from(&directory);
                runtime.rejected_directory = None;
            } else {
                runtime.rejected_directory = directory;
            }
        }
    }

    fn teardown(&mut self) {
        self.runtime = None;
        self.remote_owned = false;
        self.remote_trigger = false;
        self.remote_live_at_attach = false;
        self.remote_hook_event_at = None;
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
    use std::fs;

    use super::super::follow::{HookStatus, Record};
    use super::*;
    use crate::integrations::FollowPort;
    use crate::session_follow::SessionFollowCoordinator;
    use crate::terminal_view::TerminalPane;
    use made_terminal::PtyOptions;

    #[test]
    fn a_rejected_unusable_directory_is_retried_only_at_the_next_liveness_check() {
        if crate::isolated_home::isolated("integrations::claude_code::tab::tests::a_rejected_unusable_directory_is_retried_only_at_the_next_liveness_check") {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let usable = temp.path().join("usable");
        fs::create_dir(&usable).unwrap();
        let session_dir = temp.path().join("session-dir");
        let platform = made_platform::host_platform();
        let mut pane = TerminalPane::spawn(&platform, PtyOptions::new(temp.path())).unwrap();
        let pid = pane.pid().expect("a terminal process");
        let mut coordinator = SessionFollowCoordinator::new(&usable, temp.path()).unwrap();

        // A live session whose working directory does not exist yet.
        let mut tab = ClaudeTab::new(pid, true);
        let parents = made_platform::process_parent_map();
        tab.ingest(
            vec![Record {
                session_id: "s".to_owned(),
                cwd: session_dir.to_string_lossy().into_owned(),
                event: "SessionStart".to_owned(),
                status: Some(HookStatus::Idle),
                title: String::new(),
                pids: vec![pid],
            }],
            |pid| parents.get(&pid).copied(),
        );
        let start = Instant::now();
        let mut state = ClaudeTabState {
            plugin: None,
            phase: ClaudeDiagnosticsPhase::NotOnPath,
            remote_detected: None,
            runtime: Some(ClaudeRuntime {
                tab,
                spool: None,
                liveness_checked_at: start,
                present_since: None,
                applied_directory: None,
                rejected_directory: None,
                protocol_cursor: 0,
            }),
            launching: None,
            reported: None,
            remote_hooks: None,
            remote_owned: false,
            remote_trigger: false,
            remote_live_at_attach: false,
            remote_hook_event_at: None,
        };
        let mut poll = |state: &mut ClaudeTabState, after: Duration| {
            let mut io = TabIo {
                terminal: Some(&mut pane),
                target: TerminalTarget::Shell,
                remote: false,
                launch_session_id: None,
                follow: FollowPort::new(None, None),
            };
            state.poll(start + after, &mut io)
        };
        let answer = |state: &mut ClaudeTabState,
                      coordinator: &mut SessionFollowCoordinator,
                      report: TabReport| {
            let directory = report.directory.expect("a directory report").unwrap();
            let outcome = coordinator.follow_directory(CLAUDE_CODE, Some(&directory));
            state.on_follow_outcome(Some(&outcome));
            outcome.update
        };

        // The first poll reports the directory and the coordinator rejects it.
        let first = poll(&mut state, Duration::from_millis(10));
        assert_eq!(first.directory, Some(Some(session_dir.clone())));
        assert!(matches!(
            answer(&mut state, &mut coordinator, first),
            SessionFollowUpdate::RejectedSnapshot { .. }
        ));

        // Before the next liveness check the rejected directory is not retried.
        let between = poll(&mut state, Duration::from_millis(500));
        assert_eq!(between, TabReport::default());

        // The liveness check is due again: the directory is retried, and
        // accepted once it exists.
        fs::create_dir(&session_dir).unwrap();
        let retried = poll(
            &mut state,
            CLAUDE_LIVENESS_INTERVAL + Duration::from_millis(20),
        );
        assert_eq!(retried.directory, Some(Some(session_dir.clone())));
        assert!(!matches!(
            answer(&mut state, &mut coordinator, retried),
            SessionFollowUpdate::RejectedSnapshot { .. }
        ));

        // An accepted directory is not reported again, even at a liveness check.
        let settled = poll(
            &mut state,
            CLAUDE_LIVENESS_INTERVAL * 2 + Duration::from_millis(40),
        );
        assert_eq!(settled, TabReport::default());
    }
}
