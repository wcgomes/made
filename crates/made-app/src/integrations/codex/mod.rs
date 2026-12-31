//! Codex integration and session presentation.

use std::any::Any;
use std::ffi::OsStr;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::time::{Duration, Instant, SystemTime};

use made_chat::OptionKind;
use made_platform::{
    find_executable_on_path, host_platform, AppPaths, Environment, Platform, PlatformFamily,
};
use made_remote::codex::{install, Spool, Tracker, SPOOL_ENV};
use made_remote::protocol::{CodexSessionSnapshot, CodexSetup};
use made_remote::sessions::{codex_turn_in_made, read_codex_status, ActiveStatus, SessionProgram};
use made_terminal::{ResumeToken, RESUME_TOKEN_ENV};

use super::{
    AppCtx, AppInit, AppState, ChatDecl, ChatProcess, Descriptor, DiagnosticsDecl, EnvContribution,
    EnvPolicy, FollowKind, FollowPolicy, Integration, IntegrationList, LaunchCtx, Mark, OnUnusable,
    PermissionScope, Presentation, PresentationCtx, Rank, RowDecl, RowReport, Slots, TabInit,
    TabIo, TabReport, TabState, WhileOutranked, WorkspaceTabs, CODEX,
};
use crate::diagnostics::DiagnosticsPill;
use crate::session_follow::SessionFollowOutcome;
use crate::session_map::SessionActivity;
use crate::tui::TerminalTarget;
use crate::wake::{AppWake, WakingSender};

pub(super) struct Codex;

/// Made cannot tell hooks that wait for approval from those that run apart
/// from the tab, so this only says what the user can check.
const APPROVE_HOOKS: &str = "Codex has not reported its status yet. If the Made plugin hooks wait for approval, approve them in /hooks.";

static DESCRIPTOR: Descriptor = Descriptor {
    key: "codex",
    program: "codex",
    label: "Codex",
    menu_item_id: "codex",
    scope_id: "codex",
    scope_name: "Codex",
    root_source_id: Some("codex"),
    mark: Mark::Image {
        uri: "bytes://codex.svg",
        bytes: include_bytes!("../../../assets/codex.svg"),
    },
    rank: Rank(275),
};

const NOT_DETECTED: RowReport = RowReport::new(DiagnosticsPill::Inactive, "Codex is not on PATH.");

impl Integration for Codex {
    fn descriptor(&self) -> &'static Descriptor {
        &DESCRIPTOR
    }

    fn session_program(&self) -> Option<SessionProgram> {
        Some(SessionProgram::Codex)
    }

    /// Effort and approvals are configuration keys of the program, not options
    /// of their own.
    fn chat(&self) -> Option<ChatDecl> {
        Some(ChatDecl {
            open: made_chat::codex::open_lasting,
            watch: None,
            look: Some(made_chat::codex::look),
            prompt: &[],
            process: ChatProcess::OfTab,
            options: &[(OptionKind::Model, "--model")],
            permission: PermissionScope::Process,
            background: None,
            recorded: None,
        })
    }

    fn conversation_variable(&self) -> Option<&'static str> {
        Some("CODEX_SESSION_ID")
    }

    fn turn_start(&self) -> Option<fn(&str, Duration) -> Option<SystemTime>> {
        Some(|id, apart| {
            const LIMIT: Duration = Duration::from_secs(1);
            codex_turn_in_made(&Environment::current(), id, apart, LIMIT).ok()?
        })
    }

    fn follow(&self) -> FollowKind {
        FollowKind::Directory(FollowPolicy {
            on_unusable: OnUnusable::Reject("Codex directory is not usable"),
            under_session_channel: WhileOutranked::Retain,
            under_higher_directory: WhileOutranked::Retain,
        })
    }

    fn env_policy(&self) -> EnvPolicy {
        EnvPolicy {
            shell: true,
            own_direct: true,
            strip: &[SPOOL_ENV, RESUME_TOKEN_ENV],
        }
    }

    fn new_app_state(&self, init: &AppInit<'_>) -> Option<Box<dyn AppState>> {
        let detected = if init.detecting && init.detection_started {
            None
        } else {
            Some(init.catalog.contains(&CODEX))
        };
        Some(Box::new(CodexAppState {
            detected,
            detecting: init.detecting,
            setup: CodexSetup::Unknown,
            worker: None,
        }))
    }

    fn new_tab_state(
        &self,
        _target: TerminalTarget,
        _init: &TabInit<'_>,
    ) -> Option<Box<dyn TabState>> {
        Some(Box::new(CodexTabState::default()))
    }

    fn polls_remote_tabs(&self) -> bool {
        true
    }

    fn diagnostics(&self) -> DiagnosticsDecl {
        DiagnosticsDecl::Row(RowDecl {
            status_key: "codex status",
            sentence_key: "codex",
            initial: NOT_DETECTED,
        })
    }

    fn waits_for_user(&self, sentence: &str) -> bool {
        sentence == APPROVE_HOOKS
    }
}

fn detected_program() -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    find_executable_on_path(OsStr::new(DESCRIPTOR.program), &path)
}

fn install_shipped_plugin() -> CodexSetup {
    let inputs = (|| {
        let program = detected_program()?;
        let paths = host_platform().app_paths().ok()?;
        Some((
            program,
            paths.plugin_package_dir("codex-made")?,
            paths.data_dir,
        ))
    })();
    match inputs {
        Some((program, shipped, data)) => install(&program, &shipped, &data),
        None => CodexSetup::Unavailable,
    }
}

struct CodexAppState {
    detected: Option<bool>,
    detecting: bool,
    setup: CodexSetup,
    worker: Option<Receiver<CodexSetup>>,
}

impl AppState for CodexAppState {
    fn on_detection(&mut self, detected: bool, ctx: &mut AppCtx) {
        self.detected = Some(detected);
        if detected && self.detecting && self.setup == CodexSetup::Unknown {
            let (sender, receiver) = WakingSender::channel(crate::wake::ambient());
            let worker = std::thread::Builder::new()
                .name("made-codex-plugin".to_owned())
                .spawn(move || {
                    let _ = sender.send(install_shipped_plugin());
                });
            match worker {
                Ok(_) => {
                    self.worker = Some(receiver);
                    self.setup = CodexSetup::Installing;
                }
                Err(_) => self.setup = CodexSetup::Unavailable,
            }
        }
        ctx.mark_diagnostics_changed();
    }

    fn on_detection_failed(&mut self, ctx: &mut AppCtx) {
        self.detected = Some(false);
        ctx.mark_diagnostics_changed();
    }

    fn poll(&mut self, ctx: &mut AppCtx) {
        if let Some(worker) = self.worker.as_ref() {
            self.setup = match worker.try_recv() {
                Ok(setup) => setup,
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => CodexSetup::Unavailable,
            };
            self.worker = None;
            ctx.mark_diagnostics_changed();
        }
    }

    fn publish(&self, workspace: &mut WorkspaceTabs<'_>) {
        if let Some(tab) = tab_state_mut(workspace.list, workspace.tab_states) {
            tab.set_detection(self.detected);
            tab.local_setup = Some(self.setup);
        }
    }

    fn smoke_marker(&self, _paths: Option<&AppPaths>) -> Option<(&'static str, String)> {
        let marker = match self.detected {
            None => "checking",
            Some(false) => "not-on-path",
            Some(true) => match self.setup {
                CodexSetup::Unknown => "detected",
                CodexSetup::Installing => "installing",
                CodexSetup::Available => "available",
                CodexSetup::Disabled => "disabled",
                CodexSetup::Unavailable => "hooks-unavailable",
            },
        };
        Some(("codex", marker.to_owned()))
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

#[derive(Default)]
pub(crate) struct CodexTabState {
    tracker: Option<Tracker>,
    wake: AppWake,
    detected: Option<bool>,
    local_setup: Option<CodexSetup>,
    local_binding_failed: bool,
    remote_supported: Option<bool>,
    remote: Option<CodexSessionSnapshot>,
    direct_running: bool,
    followed: Option<PathBuf>,
    reported: Option<Option<PathBuf>>,
    server_status: Option<ServerStatus>,
}

struct ServerStatus {
    id: String,
    activity: Option<SessionActivity>,
    updates: Receiver<Option<SessionActivity>>,
    _stop: Sender<()>,
}

impl CodexTabState {
    pub(crate) fn set_detection(&mut self, detected: Option<bool>) {
        self.detected = detected;
    }

    pub(crate) fn set_remote(
        &mut self,
        supported: Option<bool>,
        snapshot: Option<&CodexSessionSnapshot>,
    ) {
        self.remote_supported = supported;
        if snapshot.map(|snapshot| snapshot.revision)
            != self.remote.as_ref().map(|old| old.revision)
        {
            self.remote = snapshot.cloned();
        }
    }

    fn session_presentation(&self) -> Option<Presentation> {
        let observed = self
            .remote
            .as_ref()
            .and_then(|snapshot| snapshot.session.as_ref())
            .map(|session| (session.working, session.title.clone()))
            .or_else(|| {
                let session = self.tracker.as_ref()?.session()?;
                Some((session.working, session.title.clone()))
            });
        let activity = self
            .server_status
            .as_ref()
            .and_then(|status| status.activity);
        if observed.is_none() && activity.is_none() {
            return None;
        }
        let (working, title) = observed.unwrap_or_default();
        Some(Presentation {
            dots: vec![activity.unwrap_or(if working {
                SessionActivity::Busy
            } else {
                SessionActivity::Idle
            })],
            title,
        })
    }

    fn poll_server_status(&mut self, id: Option<String>) {
        if self.server_status.as_ref().map(|status| status.id.as_str()) != id.as_deref() {
            self.server_status = id.and_then(|id| {
                let (sender, updates) = WakingSender::channel(self.wake.clone());
                let (stop, stopped) = mpsc::channel();
                let thread_id = id.clone();
                std::thread::Builder::new()
                    .name("made-codex-status".to_owned())
                    .spawn(move || {
                        let environment = Environment::current();
                        let mut previous = None;
                        loop {
                            let activity = match read_codex_status(&thread_id, &environment) {
                                Some(ActiveStatus::Running) => Some(SessionActivity::Busy),
                                Some(ActiveStatus::Attention) => Some(SessionActivity::Attention),
                                Some(ActiveStatus::Idle) => Some(SessionActivity::Idle),
                                Some(ActiveStatus::Open) | None => None,
                            };
                            if activity != previous {
                                if sender.send(activity).is_err() {
                                    break;
                                }
                                previous = activity;
                            }
                            if stopped.recv_timeout(Duration::from_secs(1))
                                != Err(RecvTimeoutError::Timeout)
                            {
                                break;
                            }
                        }
                    })
                    .ok()?;
                Some(ServerStatus {
                    id,
                    activity: None,
                    updates,
                    _stop: stop,
                })
            });
        }
        if let Some(status) = self.server_status.as_mut() {
            for activity in status.updates.try_iter() {
                status.activity = activity;
            }
        }
    }

    fn setup(&self, remote: bool) -> CodexSetup {
        if remote {
            if self.remote_supported == Some(false) {
                return CodexSetup::Unavailable;
            }
            self.remote
                .as_ref()
                .map_or(CodexSetup::Unknown, |state| state.setup)
        } else if self.local_binding_failed {
            CodexSetup::Unavailable
        } else {
            self.local_setup.unwrap_or(CodexSetup::Unknown)
        }
    }
}

impl TabState for CodexTabState {
    fn reported_session(&self) -> Option<String> {
        if let Some(remote) = &self.remote {
            return remote.session_id.clone();
        }
        self.tracker.as_ref()?.session_id().map(str::to_owned)
    }

    fn displayed_conversation(&self) -> Option<String> {
        if let Some(remote) = &self.remote {
            return remote.session_id.clone();
        }
        self.tracker
            .as_ref()?
            .displayed_session_id()
            .map(str::to_owned)
    }

    fn prepare_launch(
        &mut self,
        _target: TerminalTarget,
        covered: bool,
        ctx: &mut LaunchCtx<'_>,
    ) -> EnvContribution {
        if !covered {
            return EnvContribution::default();
        }
        self.wake = ctx.wake.clone();
        if self.tracker.is_none() {
            if let Some(program) = detected_program() {
                self.tracker = ctx.paths.and_then(|paths| {
                    let spool = Spool::new(&paths.temp_dir).ok()?;
                    let mut tracker = Tracker::new(spool, Some(program));
                    tracker.set_wake(self.wake.callback());
                    Some(tracker)
                });
                self.local_binding_failed = self.tracker.is_none();
            }
        }
        let Some(tracker) = self.tracker.as_ref() else {
            return EnvContribution {
                strip: vec![SPOOL_ENV, RESUME_TOKEN_ENV],
                ..EnvContribution::default()
            };
        };
        let mut contribution = EnvContribution {
            set: vec![(SPOOL_ENV.into(), tracker.spool_path().as_os_str().into())],
            ..EnvContribution::default()
        };
        if let Some(token) = (PlatformFamily::current() != PlatformFamily::Windows)
            .then(ResumeToken::generate)
            .flatten()
        {
            contribution
                .set
                .push((RESUME_TOKEN_ENV.into(), token.as_env_value().into()));
        } else {
            contribution.strip.push(RESUME_TOKEN_ENV);
        }
        contribution
    }

    fn on_launch_failed(&mut self) {
        self.tracker = None;
    }

    fn poll(&mut self, now: Instant, io: &mut TabIo<'_>) -> TabReport {
        let running = io
            .terminal
            .as_ref()
            .is_some_and(|terminal| terminal.is_running());
        self.direct_running = running
            && (io.target == TerminalTarget::Tui(CODEX)
                || matches!(io.target, TerminalTarget::RemoteCodex { .. }));
        if io.remote {
            return TabReport::default();
        }
        let mut session_id = None;
        let mut directory = None;
        if let Some(tracker) = self.tracker.as_mut() {
            tracker.set_direct(self.direct_running);
            let terminal = io.terminal.as_deref_mut();
            tracker.set_root(
                terminal
                    .as_ref()
                    .filter(|_| running)
                    .and_then(|pane| pane.pid()),
            );
            if let Some(terminal) = terminal {
                tracker.observe_resume(terminal.take_resume_reports());
            }
            tracker.poll(now);
            if let Some(wake) = tracker.next_wake(now) {
                self.wake.wake_after(wake.saturating_duration_since(now));
            }
            session_id = tracker.displayed_session_id().map(str::to_owned);
            directory = tracker.session().map(|session| session.cwd.clone());
        }
        if self.direct_running
            && session_id.is_none()
            && self
                .tracker
                .as_ref()
                .is_none_or(|tracker| !tracker.has_identified_session())
        {
            session_id = io.launch_session_id.map(str::to_owned);
        }
        self.poll_server_status(session_id);
        if directory == self.followed {
            return TabReport::default();
        }
        self.reported = Some(directory.clone());
        TabReport {
            directory: Some(directory),
        }
    }

    fn on_follow_outcome(&mut self, _outcome: Option<&SessionFollowOutcome>) {
        let Some(reported) = self.reported.take() else {
            return;
        };
        self.followed = reported;
    }

    fn row(&self, remote: bool) -> Option<RowReport> {
        use DiagnosticsPill::{Degraded, Inactive, Ready};
        let observed = if remote {
            self.remote
                .as_ref()
                .and_then(|state| state.session.as_ref())
                .map(|s| s.hooks_observed)
        } else {
            self.tracker
                .as_ref()
                .and_then(Tracker::session)
                .map(|s| s.hooks_observed)
        };
        let running = self.direct_running || observed.is_some();
        let row = if observed == Some(true) && self.setup(remote) != CodexSetup::Disabled {
            RowReport::new(Ready, "Codex session follow is ready.")
        } else if self.detected == Some(false) {
            NOT_DETECTED
        } else {
            match self.setup(remote) {
                CodexSetup::Installing => {
                    RowReport::new(Inactive, "Installing Codex session-status hooks.")
                }
                CodexSetup::Disabled => {
                    RowReport::new(Degraded, "The Made plugin is disabled in Codex.")
                }
                CodexSetup::Unavailable => {
                    RowReport::new(Degraded, "Codex session-status hooks are unavailable.")
                }
                CodexSetup::Available if running => RowReport::new(Inactive, APPROVE_HOOKS),
                _ if self.detected.is_none() && !running => {
                    RowReport::new(Inactive, "Checking for Codex.")
                }
                _ if running => RowReport::new(Inactive, "Waiting for Codex session status."),
                _ => RowReport::new(Inactive, "Codex is not running."),
            }
        };
        Some(row)
    }

    fn presentation(&self, ctx: &PresentationCtx<'_>) -> Option<Presentation> {
        self.session_presentation().or_else(|| {
            (ctx.terminal_running
                && (ctx.target == TerminalTarget::Tui(CODEX)
                    || matches!(ctx.target, TerminalTarget::RemoteCodex { .. })))
            .then(|| Presentation {
                dots: vec![SessionActivity::Idle],
                title: None,
            })
        })
    }

    fn teardown(&mut self) {
        self.tracker = None;
        self.remote = None;
        self.server_status = None;
        self.direct_running = false;
        self.local_binding_failed = false;
        self.followed = None;
        self.reported = None;
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

pub(crate) fn tab_state_mut(
    list: IntegrationList,
    slots: &mut Slots<Box<dyn TabState>>,
) -> Option<&mut CodexTabState> {
    super::tab_state_mut(list, slots, CODEX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tab_on_a_server_reports_the_session_the_server_names() {
        let tab = CodexTabState {
            remote: Some(CodexSessionSnapshot {
                revision: 1,
                setup: CodexSetup::Unknown,
                session: None,
                session_id: Some("thread".to_owned()),
            }),
            ..CodexTabState::default()
        };
        assert_eq!(tab.reported_session().as_deref(), Some("thread"));
    }

    #[test]
    fn direct_codex_tab_shows_idle_then_server_activity() {
        let sessions = crate::session_map::SessionMap::default();
        let ctx = PresentationCtx {
            target: TerminalTarget::Tui(CODEX),
            remote: false,
            terminal_running: true,
            terminal_title: None,
            connected: false,
            session_map: &sessions,
        };
        let mut tab = CodexTabState::default();
        assert_eq!(
            tab.presentation(&ctx).unwrap().dots,
            [SessionActivity::Idle]
        );

        let (sender, updates) = mpsc::channel();
        let (stop, _) = mpsc::channel();
        tab.server_status = Some(ServerStatus {
            id: "thread".to_owned(),
            activity: None,
            updates,
            _stop: stop,
        });
        sender.send(Some(SessionActivity::Busy)).unwrap();
        tab.poll_server_status(Some("thread".to_owned()));
        assert_eq!(
            tab.presentation(&ctx).unwrap().dots,
            [SessionActivity::Busy]
        );

        tab.poll_server_status(None);
        assert_eq!(
            tab.presentation(&ctx).unwrap().dots,
            [SessionActivity::Idle]
        );
    }
}
