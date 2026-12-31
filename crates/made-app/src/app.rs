//! Application model and eframe composition.
//!
//! [`AppModel`] owns the launch state, the folder-picker transition, and the
//! workbench runtime. It is deliberately usable without a display for the UI
//! model test: only [`AppModel::logic`] starts the runtime, while
//! [`AppModel::ui`] renders whichever surface the launch state selects.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use eframe::egui;
use made_platform::native_backdrop::NativeBackdropStatus;
use made_platform::{Platform, PlatformFamily};

use crate::cli::LaunchArgs;
use crate::git_sync::{SyncCoordinator, SyncStore, SyncTiming, SystemClock};
use crate::integrations::{
    AppCtx, AppInit, AppState, IntegrationList, IntegrationRef, Slots, PRODUCT,
};
use crate::open_workspace::{
    ConnectionState as HostConnection, HostButton, HostId, LaunchKind, OpenWorkspace,
};
use crate::recent_sessions::{Availability, RecentSessions, SessionKey, TabSession};
use crate::ssh_servers::{PrivateMetadataStorage, ProbeAttempt, ServerMetadata, ServerRegistry};
use crate::tab_mode::{Claim, TabMode, TabModes};
use crate::tab_strip::{Slot, TabMember, TabStrip};
use crate::theme;
use crate::tui::{ResumeSession, TerminalTarget};
use crate::ui;
use crate::updates::{UpdateAction, UpdatePanel, UpdateScheduler};
use crate::wake::AppWake;
use crate::window_chrome::{self, ChromeLayout, ViewportFacts, WindowRequest};
use crate::workbench::{platform_family_label, LeftSurface, RunningWrites, Workbench};
use crate::workspace::{
    LaunchPlan, WorkspaceError, WorkspaceLaunch, WorkspaceSelection, WorkspaceSource,
};
use crate::workspace_picker::{AddressError, WorkspacePicker};
use crate::{APP_NAME, APP_VERSION};
use made_remote::kept::KeptSession;
use made_remote::protocol::{AuthorityId, RemotePath, TabCapability};
use made_remote::sessions::{
    ActiveList, ActiveStatus, DeletionStart, SessionDeletion, SessionList, SessionProgram,
};

/// How long the unfinished remote cleanup notice stays at the window corner.
const REMOTE_CLOSE_NOTICE_TTL: Duration = Duration::from_secs(8);

/// The window and Dock icon, embedded at build time.
///
/// eframe sets it at runtime, which on macOS replaces the bundle's `.icns`, so
/// macOS gets the artwork inset to Apple's icon grid; other platforms get the
/// full-bleed tile. An undecodable PNG yields eframe's "no icon" value.
pub fn app_icon() -> egui::IconData {
    const MACOS_PNG: &[u8] = include_bytes!("../assets/app-icon/made-icon-macos-512.png");
    const FULL_BLEED_PNG: &[u8] = include_bytes!("../assets/app-icon/made-icon-256.png");
    let png = match PlatformFamily::current() {
        PlatformFamily::MacOs => MACOS_PNG,
        PlatformFamily::Linux | PlatformFamily::Windows => FULL_BLEED_PNG,
    };
    eframe::icon_data::from_png_bytes(png).unwrap_or_default()
}

/// Native window options shared by the binary and tests.
///
/// `clipboard_shortcuts` must stay disabled: egui-winit otherwise consumes
/// Ctrl/Cmd+C/X/V before the terminal input encoder sees them.
pub fn native_options() -> eframe::NativeOptions {
    native_options_for(PlatformFamily::current())
}

/// [`native_options`] for one platform family.
///
/// The main window shows no operating-system title bar: the header band is the
/// title bar (`window_chrome`). macOS keeps its decorations, so the native
/// traffic lights, resize edges and fullscreen stay, and extends the content
/// under a transparent title bar with the title text hidden. Windows and Linux
/// have no decorations and draw their own caption buttons and resize ring. The
/// window keeps the title `Made` on every family so the task bar and window
/// switchers name it.
fn native_options_for(family: PlatformFamily) -> eframe::NativeOptions {
    let viewport = egui::ViewportBuilder::default()
        .with_title("Made")
        .with_icon(app_icon())
        .with_inner_size([1280.0, 800.0])
        .with_min_inner_size([720.0, 480.0])
        .with_transparent(theme::TRANSLUCENT_WINDOW);
    let viewport = match family {
        PlatformFamily::MacOs => viewport
            .with_fullsize_content_view(true)
            .with_titlebar_shown(false)
            .with_title_shown(false),
        PlatformFamily::Windows | PlatformFamily::Linux => viewport.with_decorations(false),
    };
    eframe::NativeOptions {
        viewport,
        clipboard_shortcuts: false,
        wgpu_options: wgpu_options(),
        ..Default::default()
    }
}

/// GPU surface options.
///
/// Where the platform needs a composition swapchain for per-pixel alpha
/// ([`made_platform::native_backdrop::requires_composition_swapchain`], Windows)
/// the DX12 backend with a DirectComposition swapchain is requested; Vulkan is
/// not guaranteed to expose a transparent surface there. Explicit `WGPU_BACKEND`
/// and `WGPU_DX12_PRESENTATION_SYSTEM` overrides still win.
fn wgpu_options() -> eframe::egui_wgpu::WgpuConfiguration {
    use eframe::egui_wgpu::{WgpuConfiguration, WgpuSetup, WgpuSetupCreateNew};
    use eframe::wgpu::{Backends, Dx12SwapchainKind};

    if !made_platform::native_backdrop::requires_composition_swapchain() {
        return WgpuConfiguration::default();
    }
    let mut setup = WgpuSetupCreateNew::without_display_handle();
    if Backends::from_env().is_none() {
        // Vulkan is intentionally dropped here: DX12 first, GL as the fallback.
        setup.instance_descriptor.backends = Backends::DX12 | Backends::GL;
    }
    setup
        .instance_descriptor
        .backend_options
        .dx12
        .presentation_system =
        Dx12SwapchainKind::from_env().unwrap_or(Dx12SwapchainKind::DxgiFromVisual);
    WgpuConfiguration {
        wgpu_setup: WgpuSetup::CreateNew(setup),
        ..Default::default()
    }
}

/// Runtime options that are not part of the workspace selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppOptions {
    /// Headless CI smoke mode: create the real window, pump frames, then exit.
    pub smoke_test: Option<Duration>,
    /// Legacy process-start instant retained for callers that construct
    /// [`AppOptions`] directly. Per-workspace startup is measured from the
    /// moment that workspace's preparation is scheduled, so a tab opened much
    /// later never inherits the application's launch age.
    pub started_at: Instant,
    /// Compatible TUIs offered by the `+` new-tab menu.
    ///
    /// The default is deliberately empty so tests and direct callers cannot
    /// launch a real TUI by accident. The binary enables a background `PATH`
    /// lookup with [`AppOptions::with_compatible_tui_detection`]. Tests that
    /// opt in must isolate `PATH`.
    pub compatible_tuis: Vec<IntegrationRef>,
    /// Whether to detect compatible TUIs on a background thread at startup.
    ///
    /// Detection reads executable metadata only. The window, shell, and
    /// explorer never wait for it.
    pub detect_compatible_tuis: bool,
}

impl AppOptions {
    /// Default options with no smoke run and no detected TUIs.
    pub fn new() -> Self {
        Self {
            smoke_test: None,
            started_at: Instant::now(),
            compatible_tuis: Vec::new(),
            detect_compatible_tuis: false,
        }
    }

    /// Enable the smoke run.
    pub fn with_smoke(mut self, duration: Duration) -> Self {
        self.smoke_test = Some(duration);
        self
    }

    /// Set the compatible TUIs offered by the `+` menu.
    ///
    /// An explicit list disables background detection.
    pub fn with_compatible_tuis(mut self, tuis: impl IntoIterator<Item = IntegrationRef>) -> Self {
        self.compatible_tuis = tuis.into_iter().collect();
        self.detect_compatible_tuis = false;
        self
    }

    /// Detect compatible TUIs on a background thread started at launch.
    ///
    /// This clears any explicit list; the last builder call wins. The lookup
    /// stays metadata-only. When it reports grok, a separate worker may install
    /// the shipped plugin, and the Open workspace screen reads the session
    /// stores of what it finds. An explicit catalog never does either.
    pub fn with_compatible_tui_detection(mut self) -> Self {
        self.compatible_tuis.clear();
        self.detect_compatible_tuis = true;
        self
    }
}

impl Default for AppOptions {
    fn default() -> Self {
        Self::new()
    }
}

// BEGIN remote-path (AIA-02)
/// The owning remote tab's Grok Build row from resolved per-server state plus
/// the tab's own remote state. The host detection phase never applies.
fn remote_grok_row_for(
    install: Option<crate::diagnostics::RemoteGrokInstallOutcome>,
    workbench: &Workbench,
) -> crate::integrations::grok::diagnostics::GrokDiagnosticsRow {
    let report = crate::diagnostics::remote_grok_row(
        workbench.remote_transport_failed(),
        workbench.remote_attached(),
        workbench.remote_failure_detail(),
        workbench.remote_grok_detected(),
        install,
        workbench.remote_grok_running(),
    );
    crate::integrations::grok::diagnostics::GrokDiagnosticsRow {
        pill: report.pill,
        sentence: report.sentence.into(),
    }
}

/// Recorded outcome of one server's automatic remote Grok plugin install.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteGrokInstallState {
    /// The bounded install attempt is still running.
    Running,
    /// The official installer reported installed or already-current.
    Succeeded,
    /// The attempt failed with the companion's bounded machine reason.
    Failed { reason: Option<&'static str> },
}

/// Test-only hold for one server's remote Grok install outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteGrokInstallHold {
    /// The bounded attempt is still running.
    Running,
    /// The official installer reported installed or already-current.
    Succeeded,
    /// The attempt failed; `reason` is the companion's bounded machine reason.
    Failed { reason: Option<&'static str> },
}

/// Map the companion's bounded install reasons to the ones diagnostics name.
/// Unknown or absent reasons degrade to the generic failed row.
fn known_install_reason(reason: &str) -> Option<&'static str> {
    match reason {
        "grok-missing" => Some("grok-missing"),
        "staged-plugin-missing" => Some("staged-plugin-missing"),
        "install-failed" => Some("install-failed"),
        "timeout" => Some("timeout"),
        "lock-unavailable" => Some("lock-unavailable"),
        "lock-timeout" => Some("lock-timeout"),
        _ => None,
    }
}

/// Map a failed install attempt's SSH failure class to a bounded reason.
/// The raw failure detail is never reported.
fn install_error_reason(class: crate::remote_session::SshFailureClass) -> &'static str {
    use crate::remote_session::SshFailureClass;
    match class {
        SshFailureClass::Timeout => "timeout",
        SshFailureClass::Cancelled => "cancelled",
        SshFailureClass::AuthFailed => "auth-failed",
        SshFailureClass::UnknownHost | SshFailureClass::ChangedHostKey => "host-key-unverified",
        SshFailureClass::MissingCapability
        | SshFailureClass::UpdateRequired
        | SshFailureClass::SessionUnavailable
        | SshFailureClass::Other => "ssh-failed",
    }
}

impl RemoteGrokInstallState {
    /// Diagnostics outcome for the owning tab's Grok Build row.
    pub fn outcome(self) -> crate::diagnostics::RemoteGrokInstallOutcome {
        match self {
            RemoteGrokInstallState::Running => {
                crate::diagnostics::RemoteGrokInstallOutcome::Running
            }
            RemoteGrokInstallState::Succeeded => {
                crate::diagnostics::RemoteGrokInstallOutcome::Succeeded
            }
            RemoteGrokInstallState::Failed { reason } => {
                crate::diagnostics::RemoteGrokInstallOutcome::Failed { reason }
            }
        }
    }
}
// END remote-path

struct SmokeState {
    started: Option<Instant>,
    duration: Duration,
    frames: u64,
    reported: bool,
}

/// Stable process-local workspace identity; never reused after close.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WorkspaceId(pub(crate) u64);

impl WorkspaceId {
    /// Numeric identity for diagnostics and widget scopes.
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// One background workspace preparation owned by the app.
struct PendingStart {
    generation: u64,
    cancel: Arc<AtomicBool>,
    receiver: Receiver<Workbench>,
    source: WorkspaceSource,
}

/// Start the runtime of a validated plan, for a stored session when there is
/// one.
fn start_planned(
    integrations: IntegrationList,
    plan: LaunchPlan,
    target: TerminalTarget,
    resume: Option<ResumeSession>,
    modes: TabModes,
    prepared_at: Instant,
) -> Workbench {
    let mode = mode_for(&modes, resume.as_ref());
    Workbench::start_in_mode(integrations, plan, target, resume, modes, mode, prepared_at)
}

/// Where an agent starts.
enum LaunchPlace {
    Here(LaunchPlan),
    OnServer {
        target: TerminalTarget,
        directory: RemotePath,
        /// The folder is gone, and the home folder takes its place.
        missing: Option<Option<RemotePath>>,
    },
}

/// The mode in which an agent opens, for a stored session when there is one.
fn mode_for(modes: &TabModes, resume: Option<&ResumeSession>) -> TabMode {
    let is_branch =
        resume.is_some_and(|resume| modes.is_arriving(&(resume.program, resume.id.clone())));
    if is_branch {
        return TabMode::Chat;
    }
    // Without an answer yet there is no chat for this program.
    modes.next().unwrap_or(TabMode::Terminal)
}

/// A launch of an agent that waits for the choice between the terminal and the
/// chat. Nothing else has changed for it.
struct ModeQuestion {
    tui: IntegrationRef,
    place: LaunchPlace,
    resume: Option<ResumeSession>,
    group_origin: Option<TabMember>,
}

/// Look up which integrations of `list` have their program on `PATH`, in list
/// order. Metadata only; nothing is spawned.
fn detect_integrations(list: IntegrationList) -> Vec<IntegrationRef> {
    let found = made_platform::detect_programs(list.iter().map(|tui| tui.descriptor().program));
    list.iter()
        .copied()
        .filter(|tui| found.contains(&tui.descriptor().program))
        .collect()
}

/// Start the optional metadata-only TUI lookup off the UI thread.
///
/// The receiver is polled by [`AppModel::logic`]; a failure to spawn a thread
/// leaves the menu in its no-TUI state rather than blocking startup.
fn spawn_compatible_tui_detection(
    list: IntegrationList,
    wake: AppWake,
) -> Option<Receiver<Vec<IntegrationRef>>> {
    let (sender, receiver) = mpsc::channel();
    match thread::Builder::new()
        .name("made-tui-detection".to_owned())
        .spawn(move || {
            let _ = sender.send(detect_integrations(list));
            wake.wake();
        }) {
        Ok(_) => Some(receiver),
        Err(error) => {
            eprintln!("made: compatible TUI detection thread could not start ({error})");
            None
        }
    }
}

fn load_ssh_registry() -> Result<ServerRegistry<PrivateMetadataStorage>, String> {
    let storage = PrivateMetadataStorage::from_app_paths()
        .map_err(|_| "SSH server list is unavailable. Local workspaces still open.".to_owned())?;
    ServerRegistry::load(storage).map_err(|error| match error {
        crate::ssh_servers::RegistryError::Corrupt => {
            "The SSH server list is unreadable. The original file was kept. Local workspaces still open."
                .to_owned()
        }
        crate::ssh_servers::RegistryError::Version(version) => {
            format!("The SSH server list uses schema {version}, which this version does not rewrite.")
        }
        other => format!("SSH server list: {other}"),
    })
}

/// How long an agent in the background is at rest before its tab ends.
const BACKGROUND_REST: std::time::Duration = std::time::Duration::from_secs(5);
/// How long a terminal in the background stays after its command, so that what
/// it shows can be read. The same as on a server (SSH-20).
const TERMINAL_REST: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);

/// The app model for one process.
pub struct AppModel {
    /// Wakes the window from the app's workers; bound by the first pass.
    wake: AppWake,
    launch: WorkspaceLaunch,
    workspaces: Vec<(WorkspaceId, Workbench)>,
    /// Those of [`Self::workspaces`] whose tab was closed while their agent
    /// works on, with the time since when it rests. They are not in the strip.
    background: Vec<(WorkspaceId, Option<Instant>)>,
    /// Strip order and groups of the open workspaces; `workspaces` keeps
    /// creation order.
    tab_strip: TabStrip,
    /// The tab whose context menu started the workspace being prepared: the
    /// new tab joins its group (or makes one with it) when it is inserted.
    group_origin: Option<TabMember>,
    /// The platform family whose window chrome is drawn; tests set it to
    /// exercise every family on any host.
    chrome_family: PlatformFamily,
    /// Measured macOS strip inset; `None` until the traffic lights have been
    /// positioned and read, then the fallback span applies.
    traffic_light_inset: Option<f32>,
    /// Requests for the native window, drained by the shell after the frame.
    window_requests: Vec<WindowRequest>,
    workspace_sources: Vec<(WorkspaceId, WorkspaceSource)>,
    active: Option<WorkspaceId>,
    next_workspace: u64,
    start_pending: bool,
    pending_start: Option<PendingStart>,
    start_generation: u64,
    reset_ui_focus: bool,
    show_about: bool,
    shutdown_done: bool,
    frame_count: u64,
    ui_frames: u64,
    theme_ready: bool,
    native_backdrop: NativeBackdropStatus,
    compatible_tuis: Vec<IntegrationRef>,
    /// What the sessions side shows for this computer instead of reading any
    /// store: always set with an explicit catalog.
    held_sessions: Option<SessionList>,
    /// Active sessions that stand in for this computer's, for tests.
    held_active: Option<ActiveList>,
    session_delete: SessionDelete,
    compatible_tui_receiver: Option<Receiver<Vec<IntegrationRef>>>,
    // BEGIN remote-path (AIA-02)
    /// Per-server remote Grok plugin install outcome, from the bounded
    /// automatic attempt or a test hold.
    remote_grok_installs: Vec<(made_remote::protocol::AuthorityId, RemoteGrokInstallState)>,
    /// In-flight remote Grok install SSH attempts, at most one per authority.
    /// Attempts are independent: starting one server's never cancels or
    /// replaces another server's attempt.
    remote_grok_install_attempts: Vec<(
        made_remote::protocol::AuthorityId,
        crate::ssh_servers::GrokInstallAttempt,
        crate::credential_cache::AttemptSecret,
    )>,
    /// Authorities whose private companion was staged or verified in this
    /// session. The Grok plugin installer needs that helper on the server, so
    /// the automatic install starts only when an authority joins this set.
    remote_grok_provisioned: Vec<made_remote::protocol::AuthorityId>,
    /// How many automatic installs were started per authority, observable by
    /// tests that assert the trigger without an SSH server.
    remote_grok_install_requests: Vec<(made_remote::protocol::AuthorityId, u32)>,
    /// Automatic remote Antigravity plugin installs (SSH-14).
    remote_antigravity_installs: Vec<(made_remote::protocol::AuthorityId, RemoteGrokInstallState)>,
    remote_antigravity_install_attempts: Vec<(
        made_remote::protocol::AuthorityId,
        crate::ssh_servers::GrokInstallAttempt,
        crate::credential_cache::AttemptSecret,
    )>,
    // END remote-path
    /// The integrations this model was built with, in catalog order.
    integrations: IntegrationList,
    /// App-wide integration state, parallel to `integrations`.
    app_states: Slots<Box<dyn AppState>>,
    terminal_target: TerminalTarget,
    /// The stored session the scheduled local start resumes.
    resume: Option<ResumeSession>,
    smoke: Option<SmokeState>,
    ssh: Result<ServerRegistry<PrivateMetadataStorage>, String>,
    ssh_selected: Option<made_remote::protocol::AuthorityId>,
    ssh_notice: Option<String>,
    /// The last success or neutral SSH notice, never shown on the screen.
    ssh_info: Option<String>,
    ssh_host_key_changed: bool,
    probe: Option<ProbeAttempt>,
    /// Password handling of the running connection test.
    probe_secret: crate::credential_cache::AttemptSecret,
    /// The shown SSH card of a connection test or an install, with its owner.
    ssh_card: Option<PromptCard>,
    /// Owner and id of the prompt the draft was typed for.
    draft_for: Option<PromptIdentity>,
    prompt_draft: String,
    remote_closes: Vec<Receiver<crate::remote_session::CloseReport>>,
    /// Git writes that closed tabs left running, which quitting stops.
    closed_writes: Vec<RunningWrites>,
    /// Git sync operations, automatic fetch choices and schedule of every tab.
    sync: SyncCoordinator,
    remote_close_notice: Option<String>,
    /// When the floating cleanup notice leaves the screen.
    remote_close_notice_until: Option<Instant>,
    /// The Open workspace screen while it is shown.
    screen: Option<Screen>,
    /// Servers whose companion the screen staged or verified this session.
    screen_staged: Vec<AuthorityId>,
    /// Connection epoch of the screen's browse grants.
    screen_epoch: u64,
    /// Unit tests: the scripted ends of the SSH attempts started instead of
    /// OpenSSH.
    #[cfg(test)]
    seams: Seams,
    /// Update scheduling and state. Non-installed and smoke builds hold an
    /// unavailable scheduler that never makes a request.
    updates: UpdateScheduler,
    /// Where the REL-10 choice is stored; `None` keeps it in memory only.
    update_store: Option<crate::preferences::PreferenceStore>,
    /// What the tabs share about their modes.
    modes: TabModes,
    mode_question: Option<ModeQuestion>,
    /// The inline `Restart to update` confirmation is shown.
    update_confirming: bool,
    /// Set once `Restart now` handed the update to the updater; the window
    /// then closes so the updater can apply and relaunch.
    update_restarting: bool,
    /// Recent update log lines, replayed into workspaces opened later.
    update_history: Vec<(crate::diagnostics::LogLevel, String)>,
    /// Why the last `Restart now` did not start.
    update_notice: Option<String>,
    /// The last command-line apply outcome, shown in Diagnostics.
    update_apply_outcome: Option<String>,
    /// The application's quit prompt, while documents have unsaved edits.
    quit: Option<QuitPrompt>,
    /// Why the quit prompt is open again after Save All could not finish.
    quit_note: Option<String>,
    /// The user's choice let the window close: a close request is not asked
    /// about again.
    quit_confirmed: bool,
}

/// Where the quit prompt is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QuitPrompt {
    /// Waiting for Save All, Don't Save or Cancel.
    Asking,
    /// Save All was chosen and the documents are being written.
    Saving,
}

/// The user's answer to the quit prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuitChoice {
    /// Save every document with unsaved edits, then quit.
    SaveAll,
    /// Quit without saving.
    DontSave,
    /// Keep the application and every document open.
    Cancel,
}

/// A document with unsaved edits, and the workspace it is open in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsavedDocument {
    /// The workspace tab that holds the document.
    pub workspace: WorkspaceId,
    /// The path the document saves to.
    pub path: PathBuf,
}

impl std::fmt::Debug for AppModel {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AppModel")
            .field("launch", &self.launch)
            .field("start_pending", &self.start_pending)
            .field("about_open", &self.show_about)
            .field("workspaces", &self.workspaces)
            .finish_non_exhaustive()
    }
}

impl AppModel {
    /// Build from parsed launch arguments.
    ///
    /// The hidden smoke harness without a folder keeps its pre-home picker
    /// behavior: automated checks must not start a real shell in the user's
    /// home directory. Product startup (no smoke) opens the platform home.
    pub fn new(args: LaunchArgs, options: AppOptions) -> Self {
        let selection =
            if args.smoke_test.is_some() && matches!(args.workspace, WorkspaceSelection::None) {
                WorkspaceSelection::Picker
            } else {
                args.workspace
            };
        let launch = WorkspaceLaunch::from_selection(selection);
        Self::from_launch(launch, options)
    }

    /// Build from an already constructed launch state. Used by the headless UI
    /// model test and by the binary.
    pub fn from_launch(launch: WorkspaceLaunch, options: AppOptions) -> Self {
        let smoke = options.smoke_test.map(|duration| SmokeState {
            started: None,
            duration,
            frames: 0,
            reported: false,
        });
        let start_pending = launch.surfaces().has_terminal();
        let wake = AppWake::new();
        let compatible_tui_receiver = if options.detect_compatible_tuis {
            spawn_compatible_tui_detection(PRODUCT, wake.clone())
        } else {
            None
        };
        let app_states = Slots::from_list(PRODUCT, |entry| {
            entry.new_app_state(&AppInit {
                detecting: options.detect_compatible_tuis,
                detection_started: compatible_tui_receiver.is_some(),
                catalog: &options.compatible_tuis,
            })
        });
        let sync = SyncCoordinator::new(
            Arc::new(SystemClock),
            wake.clone(),
            SyncStore::from_app_paths().unwrap_or_else(SyncStore::in_memory),
            SyncTiming::default(),
        );
        Self {
            wake,
            launch,
            workspaces: Vec::new(),
            background: Vec::new(),
            tab_strip: TabStrip::default(),
            group_origin: None,
            chrome_family: PlatformFamily::current(),
            traffic_light_inset: None,
            window_requests: Vec::new(),
            workspace_sources: Vec::new(),
            active: None,
            next_workspace: 1,
            start_pending,
            pending_start: None,
            start_generation: 0,
            reset_ui_focus: false,
            show_about: false,
            shutdown_done: false,
            frame_count: 0,
            ui_frames: 0,
            theme_ready: false,
            native_backdrop: NativeBackdropStatus::default(),
            compatible_tuis: options.compatible_tuis,
            session_delete: SessionDelete::default(),
            held_active: None,
            held_sessions: (!options.detect_compatible_tuis).then(|| SessionList {
                now_ms: crate::recent_sessions::now_ms(),
                home: None,
                records: Vec::new(),
                truncated: false,
                failures: Vec::new(),
            }),
            compatible_tui_receiver,
            integrations: PRODUCT,
            app_states,
            // BEGIN remote-path (AIA-02)
            remote_grok_installs: Vec::new(),
            remote_grok_install_attempts: Vec::new(),
            remote_grok_provisioned: Vec::new(),
            remote_grok_install_requests: Vec::new(),
            remote_antigravity_installs: Vec::new(),
            remote_antigravity_install_attempts: Vec::new(),
            // END remote-path
            terminal_target: TerminalTarget::Shell,
            resume: None,
            modes: TabModes::default(),
            mode_question: None,
            smoke,
            ssh: load_ssh_registry(),
            ssh_selected: None,
            ssh_notice: None,
            ssh_info: None,
            ssh_host_key_changed: false,
            probe: None,
            probe_secret: crate::credential_cache::AttemptSecret::default(),
            ssh_card: None,
            draft_for: None,
            prompt_draft: String::new(),
            remote_closes: Vec::new(),
            closed_writes: Vec::new(),
            sync,
            remote_close_notice: None,
            remote_close_notice_until: None,
            screen: None,
            screen_staged: Vec::new(),
            screen_epoch: 0,
            #[cfg(test)]
            seams: Seams::default(),
            updates: UpdateScheduler::unavailable(false),
            update_store: None,
            update_confirming: false,
            update_restarting: false,
            update_history: Vec::new(),
            update_notice: None,
            update_apply_outcome: None,
            quit: None,
            quit_note: None,
            quit_confirmed: false,
        }
    }

    /// Build over a given integration list instead of the product's. Call it
    /// before the model runs: it replaces the app-wide integration state and
    /// every workspace started afterwards is built over `list`.
    #[doc(hidden)]
    pub fn with_integrations(mut self, list: IntegrationList) -> Self {
        debug_assert_eq!(crate::integrations::validate(list), Ok(()));
        // A live worker has not answered yet; a model without one is not
        // detecting.
        let detecting = self.compatible_tui_receiver.is_some();
        // The lookup is over the list's programs, so a pending one restarts.
        if detecting {
            self.compatible_tui_receiver = spawn_compatible_tui_detection(list, self.wake.clone());
        }
        let detecting = self.compatible_tui_receiver.is_some();
        self.app_states = Slots::from_list(list, |entry| {
            entry.new_app_state(&AppInit {
                detecting,
                detection_started: detecting,
                catalog: &self.compatible_tuis,
            })
        });
        self.integrations = list;
        self
    }

    /// The integrations this model was built over, in catalog order.
    #[doc(hidden)]
    pub fn integrations(&self) -> IntegrationList {
        self.integrations
    }

    /// Launch state.
    pub fn launch(&self) -> &WorkspaceLaunch {
        &self.launch
    }

    /// Mutable launch state.
    pub fn launch_mut(&mut self) -> &mut WorkspaceLaunch {
        &mut self.launch
    }

    /// Which surfaces the current launch state selects.
    pub fn surfaces(&self) -> crate::workspace::Surfaces {
        self.launch.surfaces()
    }

    /// Whether the picker is the only visible surface.
    pub fn is_picker(&self) -> bool {
        self.launch.surfaces().has_picker()
    }

    /// The workbench runtime, once started.
    pub fn workbench(&self) -> Option<&Workbench> {
        self.active.and_then(|id| self.workspace(id))
    }

    /// Mutable workbench runtime.
    pub fn workbench_mut(&mut self) -> Option<&mut Workbench> {
        let id = self.active?;
        self.workspace_mut(id)
    }

    /// All live workspace identities, in creation order. The strip order is
    /// [`Self::tab_slots`].
    pub fn workspace_ids(&self) -> impl Iterator<Item = WorkspaceId> + '_ {
        self.workspaces.iter().map(|(id, _)| *id)
    }

    /// The tabs of the strip in order: plain workspaces and groups.
    pub fn tab_slots(&self) -> &[Slot] {
        self.tab_strip.slots()
    }

    /// Move the tab at `slot` before the tab at `before` (`tab_slots().len()`
    /// for the end). Presentation only: no workspace or selection changes.
    pub fn reorder_tab(&mut self, slot: usize, before: usize) -> bool {
        self.tab_strip.reorder(slot, before)
    }

    /// Exchange the tabs at two positions. Presentation only, like
    /// [`Self::reorder_tab`].
    pub fn swap_tabs(&mut self, a: usize, b: usize) -> bool {
        self.tab_strip.swap(a, b)
    }

    /// The selected member: the active workspace's file member while its
    /// file surface shows, else its terminal member.
    pub fn active_member(&self) -> Option<TabMember> {
        let id = self.active?;
        Some(self.restored_member(id))
    }

    /// The member `switch_workspace` restores for `id`: its file member
    /// while the file surface is showing and the strip holds that member,
    /// else its terminal member.
    fn restored_member(&self, id: WorkspaceId) -> TabMember {
        let file_showing = self
            .workspace(id)
            .is_some_and(|workbench| workbench.left_surface() == LeftSurface::Preview)
            && self.tab_strip.contains(TabMember::File(id));
        if file_showing {
            TabMember::File(id)
        } else {
            TabMember::Workspace(id)
        }
    }

    /// Reconcile the strip's file members with the workspaces' open files:
    /// a newly opened file joins its workspace's tab as the focused member,
    /// and a closed file's member leaves the strip wherever it was dragged.
    /// When the closed file was the selected member, the workspace's
    /// terminal member takes its place.
    pub fn sync_file_tab_members(&mut self) {
        let ids: Vec<WorkspaceId> = self.workspace_ids().collect();
        for id in ids {
            if self.background.iter().any(|(hidden, _)| *hidden == id) {
                continue;
            }
            let has_file = self
                .workspace(id)
                .is_some_and(|workbench| workbench.file_tab_member().is_some());
            let file = TabMember::File(id);
            let present = self.tab_strip.contains(file);
            match (has_file, present) {
                (true, false) => {
                    self.tab_strip.ensure_file_member(id);
                }
                (true, true) => {
                    // The surface can change outside the strip (the Explorer
                    // opens a file while the terminal member is focused):
                    // keep the active workspace's focused member aligned
                    // with the surface it shows.
                    if self.active == Some(id) {
                        let desired = self.restored_member(id);
                        self.tab_strip.focus(desired);
                    }
                }
                (false, true) => {
                    let was_selected = self.active_member() == Some(file)
                        || self.tab_strip.slot_of(file).is_some_and(|index| {
                            self.tab_strip.slots()[index].focused() == file
                                && self.active == Some(id)
                        });
                    self.tab_strip.remove_file_member(id);
                    if was_selected && self.active == Some(id) {
                        self.switch_tab_member(TabMember::Workspace(id));
                    }
                }
                _ => {}
            }
        }
    }

    /// Merge the tab at `source` into the tab at `target`. The selected
    /// member stays focused in its group.
    pub fn group_tabs(&mut self, source: usize, target: usize) -> bool {
        let selected = self.active_member();
        self.tab_strip.group(source, target, selected)
    }

    /// Move one member of a group into the tab at `target`.
    pub fn join_tab_group(&mut self, member: TabMember, target: usize) -> bool {
        let selected = self.active_member();
        self.tab_strip.join(member, target, selected)
    }

    /// Make a group member a plain tab before the tab at `before`.
    pub fn extract_tab_member(&mut self, member: TabMember, before: usize) -> bool {
        self.tab_strip.extract(member, before)
    }

    /// Make a group member a plain tab right after its group.
    pub fn remove_from_group(&mut self, member: TabMember) -> bool {
        self.tab_strip.remove_from_group(member)
    }

    /// Turn the group at `slot` into plain tabs in member order.
    pub fn ungroup_tab(&mut self, slot: usize) -> bool {
        self.tab_strip.ungroup(slot)
    }

    /// Number of live workspace owners.
    pub fn workspace_count(&self) -> usize {
        self.workspaces.len()
    }

    /// Selected workspace, including while the add-folder picker is open.
    pub fn active_workspace_id(&self) -> Option<WorkspaceId> {
        self.active
    }

    /// Compatible TUIs offered by the `+` new-tab menu.
    pub fn compatible_tuis(&self) -> &[IntegrationRef] {
        &self.compatible_tuis
    }

    /// What the context menu of tab `id` can open in the tab's current
    /// folder: a Terminal, then each TUI detected where the tab runs (this
    /// computer, or the tab's SSH server). Empty when the tab has no folder.
    pub fn tab_launch_kinds(&self, id: WorkspaceId) -> Vec<LaunchKind> {
        let Some(workbench) = self.workspace(id) else {
            return Vec::new();
        };
        match workbench.remote_authority() {
            Some(authority) => {
                if workbench.remote_session_path_label().is_none() {
                    return Vec::new();
                }
                let Ok(registry) = self.ssh.as_ref() else {
                    return Vec::new();
                };
                // The Terminal too only while the tab's server is still saved.
                std::iter::once(LaunchKind::Terminal)
                    .chain(self.integrations.iter().copied().map(LaunchKind::Tui))
                    .filter(|kind| {
                        registry.can_launch_target(crate::remote_workspace::remote_launch_target(
                            *kind, authority,
                        ))
                    })
                    .collect()
            }
            None if workbench.explorer_root().is_some() => std::iter::once(LaunchKind::Terminal)
                .chain(self.compatible_tuis.iter().copied().map(LaunchKind::Tui))
                .collect(),
            None => Vec::new(),
        }
    }

    /// Open a Terminal or a TUI from tab `id`'s context menu in the folder the
    /// tab shows now (its explorer root), on the same computer or server. The
    /// new tab is grouped with tab `id` once it starts. A refusal starts
    /// nothing and says why.
    pub fn launch_from_tab(&mut self, id: WorkspaceId, kind: LaunchKind) -> Result<(), String> {
        self.launch_from_member(TabMember::Workspace(id), kind)
    }

    /// Like [`Self::launch_from_tab`], launched from `member`: the new tab
    /// joins the slot that member belongs to (an extracted file member's
    /// own tab included).
    pub(crate) fn launch_from_member(
        &mut self,
        member: TabMember,
        kind: LaunchKind,
    ) -> Result<(), String> {
        let id = member.workspace();
        if !self.tab_launch_kinds(id).contains(&kind) {
            return Err(
                "That program is not available for this tab. Nothing was started.".to_owned(),
            );
        }
        let workbench = self.workspace(id).expect("a tab with launch kinds exists");
        if let Some(authority) = workbench.remote_authority() {
            let directory = workbench
                .remote_workspace()
                .map(|remote| remote.session_root().clone())
                .ok_or_else(|| {
                    "This tab has no folder on the server. Nothing was started.".to_owned()
                })?;
            self.group_origin = Some(member);
            let started = self.begin_remote_workspace_in(
                crate::remote_workspace::remote_launch_target(kind, authority),
                directory,
            );
            self.group_origin = None;
            if let Some(question) = self.mode_question.as_mut() {
                question.group_origin = Some(member);
            }
            return started;
        }
        let path = workbench
            .session_root()
            .or_else(|| workbench.explorer_root())
            .expect("a local tab with launch kinds has a root")
            .to_path_buf();
        match kind {
            LaunchKind::Terminal => self.begin_terminal_workspace_in(&path),
            LaunchKind::Tui(tui) => self.begin_tui_workspace_in(tui, &path),
        }
        .map_err(|error| error.message())?;
        match self.mode_question.as_mut() {
            Some(question) => question.group_origin = Some(member),
            None => self.group_origin = Some(member),
        }
        Ok(())
    }

    // BEGIN remote-path (AIA-02)
    /// Record a finished probe outcome for one server without an SSH attempt.
    ///
    /// Test-only seam: the product flow arrives through [`Self::poll_ssh_probe`]
    /// with a live attempt.
    pub fn hold_ssh_probe_result(
        &mut self,
        id: made_remote::protocol::AuthorityId,
        result: Result<made_remote::protocol::Capabilities, made_remote::protocol::ErrorCode>,
    ) -> Result<(), String> {
        let registry = self.ssh.as_mut().map_err(|error| error.clone())?;
        registry
            .record_probe_result(id, result)
            .map_err(|error| error.to_string())
    }

    /// Record whether one server's finished probe detected claude, without an
    /// SSH attempt.
    ///
    /// Test-only seam: the product flow records it from the live probe.
    pub fn hold_ssh_claude_detection(
        &mut self,
        id: made_remote::protocol::AuthorityId,
        detected: bool,
    ) -> Result<(), String> {
        let registry = self.ssh.as_mut().map_err(|error| error.clone())?;
        registry.record_claude_detection(id, detected);
        Ok(())
    }

    /// Whether this server's own probe detected remote claude. Absent or
    /// failed probes never count as detection.
    pub fn remote_claude_detected_on(
        &self,
        id: made_remote::protocol::AuthorityId,
    ) -> Result<bool, String> {
        let registry = self.ssh.as_ref().map_err(|error| error.clone())?;
        Ok(registry.can_launch_claude(id))
    }

    /// Hold the remote Grok plugin install outcome for one server.
    ///
    /// Test-only seam: the product flow arrives through
    /// [`Self::poll_remote_grok_install`]. Holds do not spawn SSH, stage
    /// files, or invoke any installer.
    pub fn hold_remote_grok_install(
        &mut self,
        id: made_remote::protocol::AuthorityId,
        hold: RemoteGrokInstallHold,
    ) {
        let state = match hold {
            RemoteGrokInstallHold::Running => RemoteGrokInstallState::Running,
            RemoteGrokInstallHold::Succeeded => RemoteGrokInstallState::Succeeded,
            RemoteGrokInstallHold::Failed { reason } => RemoteGrokInstallState::Failed { reason },
        };
        if let Some((_, slot)) = self
            .remote_grok_installs
            .iter_mut()
            .find(|(key, _)| *key == id)
        {
            *slot = state;
        } else {
            self.remote_grok_installs.push((id, state));
        }
        self.push_integration_diagnostics();
    }

    /// Whether this server's own probe detected remote grok. Absent or failed
    /// probes never count as detection.
    pub fn remote_grok_detected_on(
        &self,
        id: made_remote::protocol::AuthorityId,
    ) -> Result<bool, String> {
        let registry = self.ssh.as_ref().map_err(|error| error.clone())?;
        Ok(registry.can_launch_grok(id))
    }

    /// Whether the initial per-server/version provisioning consent is granted.
    pub fn remote_provision_consent_granted(
        &self,
        id: made_remote::protocol::AuthorityId,
    ) -> Result<bool, String> {
        let registry = self.ssh.as_ref().map_err(|error| error.clone())?;
        let snapshot = registry.snapshot(id).map_err(|error| error.to_string())?;
        Ok(snapshot.server().allows_provision(crate::APP_VERSION))
    }

    /// Recorded remote Grok install outcome for one server, if any.
    pub fn remote_grok_install_state(
        &self,
        id: made_remote::protocol::AuthorityId,
    ) -> Option<RemoteGrokInstallState> {
        self.remote_grok_installs
            .iter()
            .find(|(key, _)| *key == id)
            .map(|(_, state)| *state)
    }

    /// Whether this server's own Grok install attempt is still bounded-busy.
    pub fn remote_grok_install_running(&self, id: made_remote::protocol::AuthorityId) -> bool {
        self.remote_grok_install_attempts
            .iter()
            .any(|(authority, ..)| *authority == id)
    }

    /// How many automatic Grok installs were started for this server in this
    /// session. A failed install is never retried in a loop, so a server's
    /// count grows only by a later explicit attach or companion verification.
    #[doc(hidden)]
    pub fn remote_grok_install_requests(&self, id: made_remote::protocol::AuthorityId) -> u32 {
        self.remote_grok_install_requests
            .iter()
            .find(|(key, _)| *key == id)
            .map_or(0, |(_, count)| *count)
    }

    /// Record that a server's private companion was staged or verified, or
    /// that it no longer is (for example a same-version mismatch awaiting
    /// `Update companion`).
    ///
    /// Test-only seam for the owning tab's companion state: it applies this
    /// server's own probe detection and target, as the product flow applies
    /// the tab's. Production records this from the owning remote tab's
    /// completed stage in [`Self::push_integration_diagnostics`].
    pub fn hold_remote_companion_provisioned(
        &mut self,
        id: made_remote::protocol::AuthorityId,
        provisioned: bool,
    ) {
        if !provisioned {
            self.remote_grok_provisioned.retain(|key| *key != id);
            return;
        }
        if self.remote_grok_provisioned.contains(&id) {
            return;
        }
        self.remote_grok_provisioned.push(id);
        let target = match self.ssh.as_ref().map(|registry| registry.probe_state(id)) {
            Ok(crate::ssh_servers::ProbeState::Complete(capabilities)) if capabilities.grok => {
                Some(match capabilities.target {
                    made_remote::protocol::RemoteTarget::LinuxX64 => "x86_64-unknown-linux-gnu",
                    made_remote::protocol::RemoteTarget::LinuxArm64 => "aarch64-unknown-linux-gnu",
                    made_remote::protocol::RemoteTarget::MacosArm64 => "aarch64-apple-darwin",
                })
            }
            _ => None,
        };
        if let Some(target) = target {
            self.start_remote_grok_install(id, target);
        }
        let agy_target = match self.ssh.as_ref().map(|registry| registry.probe_state(id)) {
            Ok(crate::ssh_servers::ProbeState::Complete(capabilities))
                if self
                    .ssh
                    .as_ref()
                    .is_ok_and(|r| r.can_launch_antigravity(id)) =>
            {
                Some(match capabilities.target {
                    made_remote::protocol::RemoteTarget::LinuxX64 => "x86_64-unknown-linux-gnu",
                    made_remote::protocol::RemoteTarget::LinuxArm64 => "aarch64-unknown-linux-gnu",
                    made_remote::protocol::RemoteTarget::MacosArm64 => "aarch64-apple-darwin",
                })
            }
            _ => None,
        };
        if let Some(target) = agy_target {
            self.start_remote_antigravity_install(id, target);
        }
    }

    /// Start the official Grok plugin install for one server on a worker, as
    /// soon as the owning tab's companion was staged or verified and its own
    /// detection found grok. There is no prompt or approval: staging consent
    /// already authorized the private companion, and a server whose consent
    /// was refused or whose update is unapproved never reaches this. The
    /// remote side is idempotent and failure is recorded, not retried here.
    fn start_remote_antigravity_install(
        &mut self,
        id: made_remote::protocol::AuthorityId,
        target: &str,
    ) {
        if self
            .remote_antigravity_install_attempts
            .iter()
            .any(|(key, ..)| *key == id)
        {
            return;
        }
        let Some(metadata) = self
            .ssh
            .as_ref()
            .ok()
            .and_then(|registry| registry.snapshot(id).ok())
            .map(|snapshot| snapshot.server().metadata().clone())
        else {
            return;
        };
        if !matches!(
            self.remote_antigravity_installs
                .iter()
                .find(|(key, _)| *key == id)
                .map(|(_, s)| *s),
            Some(RemoteGrokInstallState::Succeeded)
        ) {
            if let Some((_, slot)) = self
                .remote_antigravity_installs
                .iter_mut()
                .find(|(key, _)| *key == id)
            {
                *slot = RemoteGrokInstallState::Running;
            } else {
                self.remote_antigravity_installs
                    .push((id, RemoteGrokInstallState::Running));
            }
        }
        let secret = crate::credential_cache::AttemptSecret::new(
            crate::credential_cache::CacheKey::new(id, &metadata),
        );
        self.remote_antigravity_install_attempts.push((
            id,
            crate::ssh_servers::spawn_antigravity_install(
                metadata,
                crate::APP_VERSION.to_owned(),
                target.to_owned(),
            ),
            secret,
        ));
    }

    fn start_remote_grok_install(&mut self, id: made_remote::protocol::AuthorityId, target: &str) {
        if self
            .remote_grok_install_attempts
            .iter()
            .any(|(key, ..)| *key == id)
        {
            return;
        }
        let Some(metadata) = self
            .ssh
            .as_ref()
            .ok()
            .and_then(|registry| registry.snapshot(id).ok())
            .map(|snapshot| snapshot.server().metadata().clone())
        else {
            return;
        };
        // A re-run only re-verifies: an installed plugin is never shown as
        // installing again. Only a missing or failed outcome becomes Running.
        if !matches!(
            self.remote_grok_install_state(id),
            Some(RemoteGrokInstallState::Succeeded)
        ) {
            self.upsert_remote_grok_install(id, RemoteGrokInstallState::Running);
        }
        let secret = crate::credential_cache::AttemptSecret::new(
            crate::credential_cache::CacheKey::new(id, &metadata),
        );
        self.remote_grok_install_attempts.push((
            id,
            crate::ssh_servers::spawn_grok_install(
                metadata,
                crate::APP_VERSION.to_owned(),
                target.to_owned(),
            ),
            secret,
        ));
        if let Some((_, count)) = self
            .remote_grok_install_requests
            .iter_mut()
            .find(|(key, _)| *key == id)
        {
            *count = count.saturating_add(1);
        } else {
            self.remote_grok_install_requests.push((id, 1));
        }
        self.push_integration_diagnostics();
    }

    fn upsert_remote_grok_install(
        &mut self,
        id: made_remote::protocol::AuthorityId,
        state: RemoteGrokInstallState,
    ) {
        if let Some((_, slot)) = self
            .remote_grok_installs
            .iter_mut()
            .find(|(key, _)| *key == id)
        {
            *slot = state;
        } else {
            self.remote_grok_installs.push((id, state));
        }
    }

    /// Record a finished attempt's outcome. A failed re-verification never
    /// overwrites a recorded success: Made never uninstalls, so the plugin an
    /// earlier run installed is still there.
    fn record_remote_grok_install_result(
        &mut self,
        id: made_remote::protocol::AuthorityId,
        state: RemoteGrokInstallState,
    ) {
        if matches!(state, RemoteGrokInstallState::Failed { .. })
            && matches!(
                self.remote_grok_install_state(id),
                Some(RemoteGrokInstallState::Succeeded)
            )
        {
            return;
        }
        self.upsert_remote_grok_install(id, state);
    }

    /// Poll every bounded remote Grok install attempt without waiting for any.
    /// Attempts are per-authority and independent: one finishing, prompting,
    /// or failing never touches another server's attempt or recorded outcome.
    /// The outcome is reported only through the Grok diagnostics row.
    fn poll_remote_antigravity_install(&mut self) {
        let mut interactive = Vec::new();
        for (authority, attempt, secret) in &mut self.remote_antigravity_install_attempts {
            let Some(prompt) = attempt.poll_prompt() else {
                continue;
            };
            if let Some(answer) = secret.on_prompt(&prompt) {
                attempt.answer(prompt.id, Some(answer));
            } else {
                attempt.cancel();
                interactive.push(*authority);
            }
        }
        let mut finished = Vec::new();
        self.remote_antigravity_install_attempts
            .retain_mut(|(authority, attempt, secret)| {
                if interactive.contains(authority) {
                    secret.failed(None);
                    return false;
                }
                match attempt.poll() {
                    Some(result) => {
                        match &result {
                            Ok(_) => secret.authenticated(),
                            Err(error) => secret.failed(Some(error.class)),
                        }
                        finished.push((*authority, result));
                        false
                    }
                    None => true,
                }
            });
        for authority in interactive {
            self.record_remote_antigravity_install(
                authority,
                RemoteGrokInstallState::Failed {
                    reason: Some("needs-interactive-auth"),
                },
            );
        }
        for (authority, result) in finished {
            let state = match result {
                Ok(report) => match report.outcome {
                    crate::ssh_servers::GrokInstallOutcome::Installed
                    | crate::ssh_servers::GrokInstallOutcome::Skipped => {
                        RemoteGrokInstallState::Succeeded
                    }
                    crate::ssh_servers::GrokInstallOutcome::Failed => {
                        RemoteGrokInstallState::Failed {
                            reason: report.reason.as_deref().and_then(known_install_reason),
                        }
                    }
                },
                Err(error) => RemoteGrokInstallState::Failed {
                    reason: Some(install_error_reason(error.class)),
                },
            };
            self.record_remote_antigravity_install(authority, state);
        }
    }

    fn record_remote_antigravity_install(
        &mut self,
        authority: made_remote::protocol::AuthorityId,
        state: RemoteGrokInstallState,
    ) {
        if let Some((_, slot)) = self
            .remote_antigravity_installs
            .iter_mut()
            .find(|(key, _)| *key == authority)
        {
            *slot = state;
        } else {
            self.remote_antigravity_installs.push((authority, state));
        }
        self.push_integration_diagnostics();
    }

    fn poll_remote_grok_install(&mut self) {
        // A background install never asks the user anything and never takes
        // the SSH card slot: a cached server password answers its own login,
        // and any other prompt (key passphrase, host key, one-time code)
        // cancels it with a bounded reason.
        let mut interactive = Vec::new();
        for (authority, attempt, secret) in &mut self.remote_grok_install_attempts {
            let Some(prompt) = attempt.poll_prompt() else {
                continue;
            };
            if let Some(answer) = secret.on_prompt(&prompt) {
                attempt.answer(prompt.id, Some(answer));
            } else {
                attempt.cancel();
                interactive.push(*authority);
            }
        }
        let mut finished = Vec::new();
        self.remote_grok_install_attempts
            .retain_mut(|(authority, attempt, secret)| {
                if interactive.contains(authority) {
                    secret.failed(None);
                    return false;
                }
                match attempt.poll() {
                    Some(result) => {
                        // A typed password is cached only after authentication.
                        match &result {
                            Ok(_) => secret.authenticated(),
                            Err(error) => secret.failed(Some(error.class)),
                        }
                        finished.push((*authority, result));
                        false
                    }
                    None => true,
                }
            });
        let any_finished = !finished.is_empty() || !interactive.is_empty();
        for authority in interactive {
            self.record_remote_grok_install_result(
                authority,
                RemoteGrokInstallState::Failed {
                    reason: Some("needs-interactive-auth"),
                },
            );
        }
        for (authority, result) in finished {
            let state = match result {
                Ok(report) => match report.outcome {
                    crate::ssh_servers::GrokInstallOutcome::Installed
                    | crate::ssh_servers::GrokInstallOutcome::Skipped => {
                        RemoteGrokInstallState::Succeeded
                    }
                    crate::ssh_servers::GrokInstallOutcome::Failed => {
                        RemoteGrokInstallState::Failed {
                            reason: report.reason.as_deref().and_then(known_install_reason),
                        }
                    }
                },
                Err(error) => RemoteGrokInstallState::Failed {
                    reason: Some(install_error_reason(error.class)),
                },
            };
            self.record_remote_grok_install_result(authority, state);
        }
        if any_finished {
            self.push_integration_diagnostics();
        }
    }
    // END remote-path

    /// The app-wide integration states, parallel to [`Self::integrations`].
    pub(crate) fn app_states_mut(&mut self) -> &mut Slots<Box<dyn AppState>> {
        &mut self.app_states
    }

    /// Hand every workspace its rows from the app-wide integration states.
    pub(crate) fn push_integration_diagnostics(&mut self) {
        let mut provisioned = Vec::new();
        let mut unprovisioned = Vec::new();
        // Tabs whose staged or verified companion and own grok detection make
        // the automatic install applicable, with the tab's own target.
        let mut installable = Vec::new();
        for (id, workbench) in &mut self.workspaces {
            if workbench.is_remote() {
                // BEGIN remote-path (AIA-02)
                if let Some(authority) = workbench.remote_authority() {
                    if workbench.remote_companion_provisioned() {
                        provisioned.push(authority);
                        if workbench.remote_grok_detected() {
                            if let Some(target) = workbench.remote_target() {
                                installable.push((authority, target.to_owned()));
                            }
                        }
                    } else {
                        unprovisioned.push(authority);
                    }
                }
                // A remote tab's Grok Build row is driven by its own server
                // state: its launch detection, this tab's transport and the
                // per-server install outcome. The host phase never applies
                // to it.
                let install = workbench
                    .remote_authority()
                    .and_then(|authority| {
                        self.remote_grok_installs
                            .iter()
                            .find(|(key, _)| *key == authority)
                            .map(|(_, state)| *state)
                    })
                    .map(RemoteGrokInstallState::outcome);
                workbench.set_remote_grok_row(remote_grok_row_for(install, workbench));
                // END remote-path
                continue;
            }
            for state in self.app_states.iter() {
                workbench.publish_app_state(*id, state.as_ref());
            }
        }
        // BEGIN remote-path (AIA-02)
        // A failed or update-required transition is not a provisioned path for
        // the Grok installer, even if an earlier attempt succeeded.
        self.remote_grok_provisioned.retain(|authority| {
            !unprovisioned.contains(authority) || provisioned.contains(authority)
        });
        let mut newly_provisioned = Vec::new();
        for authority in provisioned {
            if !self.remote_grok_provisioned.contains(&authority) {
                self.remote_grok_provisioned.push(authority);
                newly_provisioned.push(authority);
            }
        }
        // The install follows a newly staged or verified companion only, so a
        // failed attempt is never retried in a loop; a later attach or
        // verification that provisions the companion again may run it once
        // more, and the remote side skips it when nothing is missing.
        for (authority, target) in installable {
            if newly_provisioned.contains(&authority) {
                self.start_remote_grok_install(authority, &target);
            }
        }
        // END remote-path
    }

    /// PTY child selected for the next workspace preparation.
    pub fn terminal_target(&self) -> TerminalTarget {
        self.terminal_target
    }

    pub(crate) fn set_ssh_notice(&mut self, notice: impl Into<String>) {
        self.ssh_notice = Some(notice.into());
    }

    /// Record a success or neutral SSH notice. The Open workspace screen
    /// shows only failures, so this text never reaches its notice line.
    fn ssh_info(&mut self, notice: impl Into<String>) {
        let notice = notice.into();
        self.ssh_info = Some(notice.clone());
        self.ssh_notice = Some(notice);
    }

    pub fn ssh_notice(&self) -> Option<&str> {
        self.ssh_notice.as_deref()
    }

    pub fn remote_close_notice(&self) -> Option<&str> {
        self.remote_close_notice.as_deref()
    }

    pub fn approve_remote_provision(&mut self) -> Result<(), String> {
        let id = self
            .workbench()
            .and_then(Workbench::remote_authority)
            .ok_or_else(|| "No remote workspace is waiting for consent.".to_owned())?;
        self.ssh
            .as_mut()
            .map_err(|error| error.clone())?
            .set_consent(id, Some(APP_VERSION.to_owned()))
            .map_err(|error| error.to_string())?;
        if let Some(workbench) = self.workbench_mut() {
            workbench.grant_remote_consent();
        }
        self.ssh_info(
            "Provisioning approved for this server and version. No password was written to disk.",
        );
        Ok(())
    }

    pub fn deny_remote_provision(&mut self) {
        if let Some(workbench) = self.workbench_mut() {
            workbench.deny_remote_consent();
        }
    }

    /// Approve this attempt's same-version companion update. The baseline
    /// provisioning consent is not touched or granted by this action.
    pub fn approve_remote_companion_update(&mut self) -> Result<(), String> {
        let approved = self
            .workbench_mut()
            .is_some_and(Workbench::approve_remote_update);
        if approved {
            self.ssh_info(
                "Companion update approved for this attempt only. Running sessions are not signalled.",
            );
            Ok(())
        } else {
            Err("No remote workspace is waiting for a companion update.".to_owned())
        }
    }

    pub fn refuse_remote_companion_update(&mut self) {
        if let Some(workbench) = self.workbench_mut() {
            workbench.refuse_remote_update();
        }
    }

    pub fn retry_remote_companion_update(&mut self) -> Result<(), String> {
        let retried = self
            .workbench_mut()
            .is_some_and(Workbench::retry_remote_update);
        if retried {
            Ok(())
        } else {
            Err("No failed update is available to retry.".to_owned())
        }
    }

    pub fn submit_remote_auth(&mut self, accept: bool) {
        if let Some(workbench) = self.workbench_mut() {
            workbench.submit_remote_auth(accept);
        }
    }

    pub fn reconnect_remote(&mut self) -> bool {
        self.workbench_mut()
            .is_some_and(Workbench::reconnect_remote)
    }

    fn persist_remote_consent(&mut self) {
        let pending: Vec<made_remote::protocol::AuthorityId> = self
            .workspaces
            .iter_mut()
            .filter_map(|(_, workbench)| workbench.take_consent_persist())
            .collect();
        for id in pending {
            if let Ok(registry) = self.ssh.as_mut() {
                let _ = registry.set_consent(id, Some(APP_VERSION.to_owned()));
            }
        }
    }

    fn show_remote_close_notice(&mut self, notice: String) {
        self.remote_close_notice = Some(notice.clone());
        self.remote_close_notice_until = Some(Instant::now() + REMOTE_CLOSE_NOTICE_TTL);
        self.ssh_notice = Some(notice);
    }

    fn clear_remote_close_notice(&mut self) {
        if let Some(notice) = self.remote_close_notice.take() {
            if self.ssh_notice.as_deref() == Some(notice.as_str()) {
                self.ssh_notice = None;
            }
        }
        self.remote_close_notice_until = None;
    }

    fn poll_remote_closes(&mut self) {
        if self
            .remote_close_notice_until
            .is_some_and(|until| Instant::now() >= until)
        {
            self.clear_remote_close_notice();
        }
        let mut notices = Vec::new();
        let had_reports = !self.remote_closes.is_empty();
        self.remote_closes.retain(|watch| match watch.try_recv() {
            Ok(crate::remote_session::CloseReport::Confirmed) => false,
            Ok(report) => {
                notices.push(report.label().to_owned());
                false
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => true,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                notices.push(
                    crate::remote_session::CloseReport::Unconfirmed
                        .label()
                        .to_owned(),
                );
                false
            }
        });
        if let Some(notice) = notices.last() {
            self.show_remote_close_notice(notice.clone());
        } else if had_reports && self.remote_closes.is_empty() {
            self.clear_remote_close_notice();
        }
        // Asked again every pass like the per-tab notice: a delayed repaint
        // from an earlier frame is overwritten by the next frame that runs.
        if let Some(until) = self.remote_close_notice_until {
            let now = Instant::now();
            if until > now {
                self.wake
                    .wake_after(until - now + Duration::from_millis(10));
            }
        }
    }

    pub(crate) fn ssh_selected(&self) -> Option<made_remote::protocol::AuthorityId> {
        self.ssh_selected
    }

    pub fn select_ssh_server(&mut self, id: made_remote::protocol::AuthorityId) {
        let Ok(registry) = self.ssh.as_ref() else {
            return;
        };
        if registry.snapshot(id).is_err() {
            return;
        }
        self.ssh_selected = Some(id);
        self.ssh_host_key_changed = false;
    }

    pub(crate) fn prompt_draft(&mut self) -> &mut String {
        &mut self.prompt_draft
    }

    /// Save non-secret server metadata. Passwords are not accepted by the type.
    pub fn add_ssh_metadata(
        &mut self,
        metadata: ServerMetadata,
    ) -> Result<made_remote::protocol::AuthorityId, String> {
        let registry = self.ssh.as_mut().map_err(|error| error.clone())?;
        let id = registry.add(metadata).map_err(|error| error.to_string())?;
        self.ssh_selected = Some(id);
        self.ssh_host_key_changed = false;
        Ok(id)
    }

    // BEGIN remote-path (AIA-02)
    /// Attach a remote model without starting a host shell. A missing live SSH
    /// process is not reported as a successful connection.
    pub fn attach_remote_model(
        &mut self,
        id: made_remote::protocol::AuthorityId,
        workspace: crate::remote_workspace::RemoteWorkspace,
        opencode: bool,
    ) -> Result<(), String> {
        let snapshot = self
            .ssh
            .as_ref()
            .map_err(|error| error.clone())?
            .snapshot(id)
            .map_err(|error| error.to_string())?;
        let target = if opencode {
            TerminalTarget::RemoteOpenCode { authority: id }
        } else {
            TerminalTarget::RemoteShell { authority: id }
        };
        let mut workbench =
            Workbench::bind_remote_model(snapshot, workspace, target, "Remote model attached");
        // A bound test model inherits the server's own probe detection; the
        // real launch path re-probes and records its own result.
        if let Ok(registry) = self.ssh.as_ref() {
            if let crate::ssh_servers::ProbeState::Complete(capabilities) = registry.probe_state(id)
            {
                workbench.set_remote_grok_detection(capabilities.grok);
                workbench.set_remote_claude_detection(Some(registry.can_launch_claude(id)));
                workbench
                    .set_remote_antigravity_detection(Some(registry.can_launch_antigravity(id)));
            }
        }
        let source = self.launch.source();
        self.leave_picker_for_remote();
        self.insert_workbench(workbench, source);
        self.start_pending = false;
        Ok(())
    }

    /// Attach a remote model as a directly launched `Claude Code SSH` tab
    /// without starting SSH, for tests of the pre-attach states.
    pub fn attach_remote_claude_model(
        &mut self,
        id: made_remote::protocol::AuthorityId,
        workspace: crate::remote_workspace::RemoteWorkspace,
    ) -> Result<(), String> {
        let snapshot = self
            .ssh
            .as_ref()
            .map_err(|error| error.clone())?
            .snapshot(id)
            .map_err(|error| error.to_string())?;
        let mut workbench = Workbench::bind_remote_model(
            snapshot,
            workspace,
            TerminalTarget::RemoteClaude { authority: id },
            "Remote model attached",
        );
        if let Ok(registry) = self.ssh.as_ref() {
            workbench.set_remote_claude_detection(Some(registry.can_launch_claude(id)));
        }
        let source = self.launch.source();
        self.leave_picker_for_remote();
        self.insert_workbench(workbench, source);
        self.start_pending = false;
        Ok(())
    }

    /// Attach a remote model as a directly launched `Grok SSH` tab: the target
    /// is the server's grok process, never a host binary. A missing live SSH
    /// process is not reported as a successful connection.
    pub fn attach_remote_grok_model(
        &mut self,
        id: made_remote::protocol::AuthorityId,
        workspace: crate::remote_workspace::RemoteWorkspace,
    ) -> Result<(), String> {
        let snapshot = self
            .ssh
            .as_ref()
            .map_err(|error| error.clone())?
            .snapshot(id)
            .map_err(|error| error.to_string())?;
        let mut workbench = Workbench::bind_remote_model(
            snapshot,
            workspace,
            TerminalTarget::RemoteGrok { authority: id },
            "Remote model attached",
        );
        if let Ok(registry) = self.ssh.as_ref() {
            if let crate::ssh_servers::ProbeState::Complete(capabilities) = registry.probe_state(id)
            {
                workbench.set_remote_grok_detection(capabilities.grok);
                workbench.set_remote_claude_detection(Some(registry.can_launch_claude(id)));
                workbench
                    .set_remote_antigravity_detection(Some(registry.can_launch_antigravity(id)));
            }
        }
        let source = self.launch.source();
        self.leave_picker_for_remote();
        self.insert_workbench(workbench, source);
        self.start_pending = false;
        Ok(())
    }

    pub(crate) fn test_selected_ssh_server(&mut self) -> Result<(), String> {
        let id = self
            .ssh_selected
            .ok_or_else(|| "Save the server before testing it.".to_owned())?;
        let registry = self.ssh.as_mut().map_err(|error| error.clone())?;
        let (request, _) = registry
            .begin_probe(id)
            .map_err(|error| error.to_string())?;
        if let Some(previous) = self.probe.take() {
            previous.cancel();
        }
        self.drop_card(PromptCard::is_probe);
        self.probe_secret = crate::credential_cache::AttemptSecret::new(
            crate::credential_cache::CacheKey::new(id, request.server.server().metadata()),
        );
        self.probe = Some(self.spawn_probe(request));
        self.ssh_host_key_changed = false;
        self.ssh_notice = None; // a running test shows only the Connecting state
        Ok(())
    }

    pub(crate) fn ssh_host_key_changed(&self) -> bool {
        self.ssh_host_key_changed
    }

    /// Forget the app-owned host key for the selected server. The next Test is
    /// an unknown-host approval, so the new fingerprint is shown explicitly.
    pub(crate) fn forget_selected_ssh_host_key(&mut self) -> Result<(), String> {
        let id = self
            .ssh_selected
            .ok_or_else(|| "Select a server first.".to_owned())?;
        let metadata = self
            .ssh
            .as_ref()
            .map_err(|error| error.clone())?
            .snapshot(id)
            .map_err(|error| error.to_string())?
            .server()
            .metadata()
            .clone();
        crate::ssh_servers::forget_saved_host_key(&metadata).map_err(|error| error.detail)?;
        self.ssh_host_key_changed = false;
        self.ssh_info(
            "Old host key forgotten. Test again to check and approve the new fingerprint.",
        );
        Ok(())
    }

    pub(crate) fn cancel_ssh_probe(&mut self) {
        if let Some(probe) = self.probe.as_ref() {
            let ticket = probe.ticket();
            probe.cancel();
            if let Ok(registry) = self.ssh.as_mut() {
                registry.cancel_probe(ticket);
            }
        }
        self.probe = None;
        self.drop_card(PromptCard::is_probe);
        self.ssh_info("Connection test cancelled.");
    }

    pub(crate) fn submit_ssh_prompt(&mut self, accept: bool) {
        // Answer, decline and cancel go only to the attempt that emitted it.
        let Some(card) = self.ssh_card.take() else {
            return;
        };
        let text = std::mem::take(&mut self.prompt_draft);
        let reply = CardReply::new(card.prompt(), accept, &text);
        match card {
            PromptCard::Probe(ticket, prompt) => {
                self.answer_probe_card(
                    ticket,
                    &prompt,
                    reply.answer,
                    reply.typed,
                    reply.stop,
                    &text,
                );
            }
        }
        crate::credential_cache::wipe(text);
        self.note_card_reply(reply.class, accept);
    }

    fn leave_picker_for_remote(&mut self) {
        if !self.is_picker() {
            return;
        }
        self.launch = crate::workspace::WorkspaceLaunch::TerminalFallback {
            error: crate::workspace::WorkspaceError::new(
                crate::workspace::WorkspaceErrorKind::InvalidPath,
                std::path::PathBuf::new(),
                "remote workspace",
            ),
            cwd: std::path::PathBuf::new(),
            source: crate::workspace::WorkspaceSource::Picker,
        };
    }

    fn poll_ssh_probe(&mut self) {
        if self.ssh_card.is_none() {
            if let Some(probe) = self.probe.as_ref() {
                if let Some(prompt) = probe.poll_prompt() {
                    self.ssh_card = Some(PromptCard::Probe(probe.ticket(), prompt));
                    self.try_cached_ssh_password();
                }
            }
        }
        let finished = self.probe.as_ref().and_then(ProbeAttempt::poll);
        if let Some(result) = finished {
            let ticket = self.probe.as_ref().map(ProbeAttempt::ticket);
            self.probe = None;
            self.drop_card(PromptCard::is_probe);
            match &result {
                Ok(_) => self.probe_secret.authenticated(),
                Err(error) => self.probe_secret.failed(Some(error.class)),
            }
            if let (Some(ticket), Ok(registry)) = (ticket, self.ssh.as_mut()) {
                let stored = match &result {
                    Ok(report) => Ok(report.capabilities.clone()),
                    Err(error) => Err(error.protocol_code()),
                };
                let finished = registry.finish_probe(ticket, stored).is_ok();
                if let (true, Ok(report)) = (finished, &result) {
                    registry.record_claude_detection(ticket.authority, report.claude);
                    registry.record_antigravity_detection(ticket.authority, report.antigravity);
                }
            }
            self.ssh_host_key_changed = matches!(
                &result,
                Err(error)
                    if error.class == crate::remote_session::SshFailureClass::ChangedHostKey
            );
            // Success shows only as the host's Connected state and marks.
            if let (Some(ticket), Some(screen)) = (ticket, self.screen.as_mut()) {
                if result.is_ok() || screen.passed == Some(ticket.authority) {
                    screen.passed = result.is_ok().then_some(ticket.authority);
                }
            }
            self.ssh_notice = result.err().map(|error| match error.fingerprint {
                Some(fingerprint) => format!("{}\n{fingerprint}", error.detail),
                None => error.detail,
            });
        }
    }

    /// Answer a password prompt from the process-lifetime cache. The card is
    /// suppressed only when a password is already available for this server
    /// and was not already sent, and rejected, in this attempt.
    fn try_cached_ssh_password(&mut self) {
        let (Some(PromptCard::Probe(ticket, prompt)), Some(probe)) =
            (self.ssh_card.as_ref(), self.probe.as_ref())
        else {
            return;
        };
        if *ticket != probe.ticket() {
            return;
        }
        let Some(answer) = self.probe_secret.on_prompt(prompt) else {
            return;
        };
        let _ = probe.answer(prompt.id, Some(answer));
        self.ssh_card = None;
    }
    // END remote-path

    /// Look up a live owner; closed identities never resolve again.
    pub fn workspace(&self, id: WorkspaceId) -> Option<&Workbench> {
        self.workspaces
            .iter()
            .find(|(key, _)| *key == id)
            .map(|(_, value)| value)
    }

    /// Mutate a live owner without changing selection.
    pub fn workspace_mut(&mut self, id: WorkspaceId) -> Option<&mut Workbench> {
        self.workspaces
            .iter_mut()
            .find(|(key, _)| *key == id)
            .map(|(_, value)| value)
    }

    /// Where a live workspace tab was launched from.
    ///
    /// Retained separately from [`Workbench`] so a terminal fallback without a
    /// validated root still reports `default-home`, `launch-argument`, or
    /// `picker` honestly.
    pub fn workspace_source(&self, id: WorkspaceId) -> Option<WorkspaceSource> {
        self.workspace_sources
            .iter()
            .find(|(key, _)| *key == id)
            .map(|(_, source)| *source)
    }

    /// Open the existing picker without stopping any workspace.
    pub fn begin_new_workspace(&mut self) {
        self.cancel_pending_start();
        self.reset_ui_focus = true;
        if let Some(workbench) = self.workbench_mut() {
            workbench.set_visible(false);
        }
        self.terminal_target = TerminalTarget::Shell;
        self.launch = WorkspaceLaunch::waiting_for_picker();
        self.start_pending = false;
    }

    /// Start a new tab whose PTY child is `tui` in `path`, the Open workspace
    /// screen's effective launch path, which is also its explorer root.
    ///
    /// The current tab keeps running and the new tab is selected only when its
    /// runtime is ready. A path that fails validation changes nothing, so the
    /// screen stays open with the error.
    pub fn begin_tui_workspace_in(
        &mut self,
        tui: IntegrationRef,
        path: &Path,
    ) -> Result<(), WorkspaceError> {
        self.begin_tui_plan(tui, LaunchPlan::open(path, WorkspaceSource::Picker)?, None);
        Ok(())
    }

    /// Start `tui`, or first ask how agents are to open when the user never
    /// chose. An agent without a chat, and a session that only its own
    /// interface reaches, open in the terminal without the question.
    fn begin_tui_plan(
        &mut self,
        tui: IntegrationRef,
        plan: LaunchPlan,
        resume: Option<ResumeSession>,
    ) {
        let outside = resume.as_ref().is_some_and(ResumeSession::needs_interface);
        let can_chat = tui.session_program().and(tui.chat()).is_some() && !outside;
        if can_chat && self.modes.next().is_none() {
            self.mode_question = Some(ModeQuestion {
                tui,
                place: LaunchPlace::Here(plan),
                resume,
                group_origin: None,
            });
            return;
        }
        self.start_tui_plan(tui, plan, resume);
    }

    fn start_tui_plan(
        &mut self,
        tui: IntegrationRef,
        plan: LaunchPlan,
        resume: Option<ResumeSession>,
    ) {
        self.mode_question = None;
        self.cancel_pending_start();
        self.reset_ui_focus = true;
        self.terminal_target = TerminalTarget::Tui(tui);
        self.launch = WorkspaceLaunch::from_plan(plan);
        self.resume = resume;
        self.start_pending = true;
    }

    /// Open the branch that an agent made of a chat in a tab of its own. One
    /// launch goes at a time.
    fn open_branches(&mut self) {
        if self.start_pending || self.shutdown_done {
            return;
        }
        let mut tabs = self.workspaces.iter_mut();
        let branch = tabs.find_map(|(_, tab)| Some((tab.take_branch()?, tab.remote_authority())));
        let Some(((session, folder), server)) = branch else {
            return;
        };
        if let Some(server) = server {
            let folder = folder.to_str().and_then(|path| RemotePath::new(path).ok());
            let started = folder
                .ok_or_else(|| "The folder of the branch is not known.".to_owned())
                .and_then(|folder| self.begin_remote_session_in(server, session, folder));
            if let (Err(error), Some(workbench)) = (started, self.workbench_mut()) {
                workbench.set_notice(error);
            }
            return;
        }
        let Some(tui) = self.session_integration(session.program) else {
            return;
        };
        match LaunchPlan::for_session(&folder) {
            Ok(plan) => self.start_tui_plan(tui, plan, Some(session)),
            Err(error) => {
                if let Some(workbench) = self.workbench_mut() {
                    workbench.set_notice(error.message());
                }
            }
        }
    }

    /// The program that waits for the choice between the terminal and the chat.
    pub fn mode_question(&self) -> Option<&'static str> {
        let question = self.mode_question.as_ref()?;
        Some(question.tui.descriptor().label)
    }

    /// Answer the question about the mode. `None` opens nothing, and the next
    /// launch asks again.
    pub fn answer_mode_question(&mut self, mode: Option<TabMode>) {
        let Some(question) = self.mode_question.take() else {
            return;
        };
        let Some(mode) = mode else {
            return;
        };
        if let Err(note) = self.modes.choose(mode) {
            self.record_update_note(crate::diagnostics::LogLevel::Warn, note);
        }
        match question.place {
            LaunchPlace::Here(plan) => {
                self.start_tui_plan(question.tui, plan, question.resume);
                self.group_origin = question.group_origin;
            }
            LaunchPlace::OnServer {
                target,
                directory,
                missing,
            } => {
                self.group_origin = question.group_origin;
                let started = self.start_remote_launch(target, directory, question.resume);
                self.group_origin = None;
                match (started, missing) {
                    (Err(error), _) => {
                        if let Some(screen) = self.screen.as_mut() {
                            screen.launch_error = Some(error);
                        } else if let Some(workbench) = self.workbench_mut() {
                            workbench.set_notice(error);
                        }
                    }
                    (Ok(()), Some(home)) => {
                        if let Some(workbench) = self.workbench_mut() {
                            workbench.mark_remote_folder_missing(home);
                        }
                    }
                    (Ok(()), None) => {}
                }
            }
        }
    }

    /// Share the choice of the mode and the trusted folders. The default opens
    /// every agent in the terminal without a question.
    pub fn set_tab_modes(&mut self, modes: TabModes) {
        for (_, workbench) in &mut self.workspaces {
            workbench.share_modes(&modes);
        }
        self.modes = modes;
    }

    /// The integration of this app that lists and resumes `program`'s sessions.
    fn session_integration(&self, program: SessionProgram) -> Option<IntegrationRef> {
        self.integrations
            .iter()
            .copied()
            .find(|tui| tui.session_program() == Some(program))
    }

    /// The tab of `host` known to have session `id` of `program` open, if any.
    fn session_tab(&self, host: HostId, program: SessionProgram, id: &str) -> Option<WorkspaceId> {
        self.workspaces
            .iter()
            .find(|(_, workbench)| {
                workbench.remote_authority() == authority_of(host)
                    && workbench.has_session(program, id)
            })
            .map(|(id, _)| *id)
    }

    /// Select the tab of `host` known to have `session` open, if any.
    pub(crate) fn select_session_tab(&mut self, host: HostId, session: &ResumeSession) -> bool {
        match self.session_tab(host, session.program, &session.id) {
            Some(id) => self.switch_workspace(id),
            None => false,
        }
    }

    /// Start a new local tab whose PTY child resumes `session` in `path`, its
    /// own folder, or in the home folder when that one no longer exists.
    /// Nothing is started when the folder is not readable or the program is
    /// gone; the error says which.
    pub(crate) fn begin_session_in(
        &mut self,
        session: ResumeSession,
        path: &Path,
    ) -> Result<(), String> {
        let tui = self
            .session_integration(session.program)
            .ok_or_else(|| "That program is not available. Nothing was started.".to_owned())?;
        if detect_integrations(self.integrations)
            .iter()
            .all(|found| *found != tui)
        {
            return Err(format!(
                "{} was not found. Nothing was started.",
                tui.descriptor().label
            ));
        }
        // The chat waits for that end by itself.
        let key = (session.program, session.id.clone());
        if self.modes.next() != Some(TabMode::Chat) && self.modes.check("", &key) == Claim::Ending {
            return Err("That session is still ending. Try again in a moment.".to_owned());
        }
        let plan = LaunchPlan::for_session(path).map_err(|error| error.message())?;
        self.begin_tui_plan(tui, plan, Some(session));
        Ok(())
    }

    /// Start a new SSH tab that resumes `session` in `directory`, which the
    /// server just checked.
    pub(crate) fn begin_remote_session_in(
        &mut self,
        id: AuthorityId,
        session: ResumeSession,
        directory: RemotePath,
    ) -> Result<(), String> {
        let tui = self
            .session_integration(session.program)
            .ok_or_else(|| "That program is not available. Nothing was started.".to_owned())?;
        let target = crate::remote_workspace::remote_launch_target(LaunchKind::Tui(tui), id);
        self.begin_remote_launch(target, directory, Some(session))
    }

    /// Open a shell workspace in `path`, the Open workspace screen's effective
    /// launch path, with the folder picker's confirmation semantics. A path
    /// that fails validation changes nothing, so the screen stays open with
    /// the error.
    pub fn begin_terminal_workspace_in(&mut self, path: &Path) -> Result<(), WorkspaceError> {
        let plan = LaunchPlan::open(path, WorkspaceSource::Picker)?;
        self.open_plan(plan);
        Ok(())
    }

    /// Start an SSH launch of the Open workspace screen: a new tab bound to
    /// the target's server and to `directory`, the effective launch path the
    /// server just revalidated. Nothing runs on this computer, no other server
    /// is substituted, and a refusal leaves the screen open.
    pub fn begin_remote_workspace_in(
        &mut self,
        target: TerminalTarget,
        directory: made_remote::protocol::RemotePath,
    ) -> Result<(), String> {
        self.begin_remote_launch(target, directory, None)
    }

    /// Start the target, or first ask as [`Self::begin_tui_plan`] does.
    fn begin_remote_launch(
        &mut self,
        target: TerminalTarget,
        directory: RemotePath,
        resume: Option<ResumeSession>,
    ) -> Result<(), String> {
        let tui = target
            .agent()
            .and_then(|program| self.session_integration(program));
        let outside = resume.as_ref().is_some_and(ResumeSession::needs_interface);
        let asks =
            |tui: &IntegrationRef| tui.chat().is_some() && !outside && self.modes.next().is_none();
        if let Some(tui) = tui.filter(asks) {
            self.launch_snapshot(target)?;
            self.mode_question = Some(ModeQuestion {
                tui,
                place: LaunchPlace::OnServer {
                    target,
                    directory,
                    missing: None,
                },
                resume,
                group_origin: None,
            });
            return Ok(());
        }
        self.start_remote_launch(target, directory, resume)
    }

    /// The saved server of `target`, when it can start there.
    fn launch_snapshot(
        &self,
        target: TerminalTarget,
    ) -> Result<crate::ssh_servers::ServerSnapshot, String> {
        let Some(authority) = target.authority() else {
            return Err("Choose a saved server for an SSH launch.".to_owned());
        };
        let registry = self.ssh.as_ref().map_err(|error| error.clone())?;
        let snapshot = registry
            .snapshot(authority)
            .map_err(|_| "That server is no longer saved. Nothing was started.".to_owned())?;
        if !registry.can_launch_target(target) {
            let label = self
                .integrations
                .iter()
                .find(|tui| {
                    crate::remote_workspace::remote_launch_target(LaunchKind::Tui(**tui), authority)
                        == target
                })
                .map_or(target.program_label(), |tui| tui.descriptor().label);
            return Err(format!(
                "{label} was not detected on that server. Nothing was started locally."
            ));
        }
        Ok(snapshot)
    }

    fn start_remote_launch(
        &mut self,
        target: TerminalTarget,
        directory: RemotePath,
        resume: Option<ResumeSession>,
    ) -> Result<(), String> {
        let snapshot = self.launch_snapshot(target)?;
        let modes = self.modes.on(target.authority());
        let mode = mode_for(&modes, resume.as_ref());
        let start = crate::workbench::RemoteStart {
            resume,
            modes,
            mode,
            kept: None,
        };
        self.open_remote_tab(snapshot, target, directory, start)
    }

    /// Go on in a new tab with `kept`, which another Made left on server `id`.
    /// Its agent stays where it is, in the chat or in the terminal.
    fn take_over_session(&mut self, id: AuthorityId, kept: KeptSession) -> Result<(), String> {
        let registry = self.ssh.as_ref().map_err(|error| error.clone())?;
        let snapshot = registry
            .snapshot(id)
            .map_err(|_| "That server is no longer saved. Nothing was started.".to_owned())?;
        let own = SessionProgram::of(kept.target);
        let tui = own.and_then(|program| self.session_integration(program));
        let kind = tui.map_or(LaunchKind::Terminal, LaunchKind::Tui);
        let resume = kept
            .program
            .filter(|program| own == Some(*program))
            .zip(kept.conversation.clone())
            .map(|(program, id)| ResumeSession {
                program,
                id,
                attach: None,
            });
        let start = crate::workbench::RemoteStart {
            resume,
            modes: self.modes.on(Some(id)),
            mode: match kept.chat {
                Some(_) => TabMode::Chat,
                None => TabMode::Terminal,
            },
            kept: Some(kept.clone()),
        };
        let target = crate::remote_workspace::remote_launch_target(kind, id);
        self.open_remote_tab(snapshot, target, kept.folder, start)
    }

    fn open_remote_tab(
        &mut self,
        snapshot: crate::ssh_servers::ServerSnapshot,
        target: TerminalTarget,
        directory: RemotePath,
        start: crate::workbench::RemoteStart,
    ) -> Result<(), String> {
        let workbench = Workbench::start_remote_in(
            self.integrations,
            snapshot,
            directory,
            target,
            start,
            Instant::now(),
        )?;
        let source = self.launch.source();
        self.leave_picker_for_remote();
        self.insert_workbench(workbench, source);
        self.start_pending = false;
        Ok(())
    }

    /// Return from the picker to the selected running workspace.
    pub fn cancel_picker(&mut self) -> bool {
        self.active.is_some_and(|id| self.switch_workspace(id))
    }

    /// Dismiss the picker. With a live workspace, return to it; without one,
    /// open the default home workspace instead of trapping the user in the
    /// picker. Home resolution keeps the same terminal-only fallback behavior
    /// as normal no-argument startup when the home is unavailable.
    pub fn close_picker(&mut self) -> bool {
        if self.cancel_picker() {
            return true;
        }
        self.cancel_pending_start();
        self.reset_ui_focus = true;
        self.terminal_target = TerminalTarget::Shell;
        self.launch = WorkspaceLaunch::from_selection_with_home(
            WorkspaceSelection::None,
            made_platform::host_platform().home_dir(),
        );
        self.start_pending = self.launch.surfaces().has_terminal();
        true
    }

    /// Activate a tab and explicitly reset terminal focus/composition state.
    /// The workspace's last surface is restored: its file member takes focus
    /// while the file surface shows, else its terminal member.
    pub fn switch_workspace(&mut self, id: WorkspaceId) -> bool {
        if self.workspace(id).is_none() {
            return false;
        }
        self.bring_back(id);
        // Every selection path keeps a group's selected member focused.
        let member = self.restored_member(id);
        self.tab_strip.focus(member);
        self.select_workspace(id)
    }

    /// Activate `member`: select its workspace, focus the member in its
    /// group, and show its surface (terminal or file/diff) without moving
    /// keyboard focus into the surface.
    pub fn switch_tab_member(&mut self, member: TabMember) -> bool {
        let id = member.workspace();
        if self.workspace(id).is_none() {
            return false;
        }
        self.tab_strip.focus(member);
        if !self.select_workspace(id) {
            return false;
        }
        if let Some(workbench) = self.workspace_mut(id) {
            match member {
                TabMember::Workspace(_) => workbench.show_terminal_surface(),
                TabMember::File(_) => workbench.show_file_surface(false),
            }
        }
        true
    }

    fn select_workspace(&mut self, id: WorkspaceId) -> bool {
        if self.workspace(id).is_some_and(Workbench::is_remote) {
            if let Some(workbench) = self.workbench_mut() {
                workbench.set_visible(false);
            }
            self.active = Some(id);
            // A remote tab has no local launch plan to restore, so leaving
            // the picker surface is explicit: otherwise `launch` stays on the
            // picker and the Open workspace card never closes.
            self.leave_picker_for_remote();
            self.reset_ui_focus = true;
            if let Some(workbench) = self.workbench_mut() {
                workbench.set_visible(true);
            }
            self.start_pending = false;
            return true;
        }
        let Some(source) = self.workspace_source(id) else {
            return false;
        };
        let (plan, error, cwd) = {
            let workbench = self.workspace(id).expect("selected owner exists");
            (
                workbench.launch_plan().cloned(),
                workbench.workspace_error().cloned(),
                workbench.shell_cwd().to_path_buf(),
            )
        };
        if let Some(workbench) = self.workbench_mut() {
            workbench.set_visible(false);
        }
        self.active = Some(id);
        self.reset_ui_focus = true;
        let workbench = self.workbench_mut().expect("selected owner exists");
        workbench.set_visible(true);
        self.launch = if let Some(plan) = plan {
            WorkspaceLaunch::Ready(plan)
        } else {
            WorkspaceLaunch::TerminalFallback {
                error: error.expect("fallback owner retains launch error"),
                cwd,
                source,
            }
        };
        self.start_pending = false;
        true
    }

    /// Close this tab. One whose agent works, or whose shell runs a command,
    /// leaves the strip, and that goes on in the background. A document with
    /// unsaved edits is asked about first: the tab is brought forward and its
    /// own unsaved-changes dialog opens, and the tab closes only once the
    /// user's choice allows it. Returns whether the tab closed now.
    pub fn close_workspace(&mut self, id: WorkspaceId) -> bool {
        let Some(workbench) = self.workspace_mut(id) else {
            return false;
        };
        if workbench.has_unsaved_edits() {
            workbench.request_close_tab();
            self.switch_workspace(id);
            return false;
        }
        self.leave_workspace(id)
    }

    /// Close tab `id`, or let what works in it go on without it.
    fn leave_workspace(&mut self, id: WorkspaceId) -> bool {
        if self.workspace(id).is_some_and(Workbench::works) {
            self.hide_workspace(id);
            return true;
        }
        self.force_close_workspace(id)
    }

    /// Take tab `id` out of the strip while what works in it goes on. Opening
    /// it in the session list brings it back.
    fn hide_workspace(&mut self, id: WorkspaceId) {
        let Some(workbench) = self.workspace_mut(id) else {
            return;
        };
        workbench.set_visible(false);
        self.background.push((id, None));
        let outcome = self.tab_strip.close(id);
        self.select_after(id, outcome.selected_after);
    }

    /// Put a tab that works in the background into the strip again.
    fn bring_back(&mut self, id: WorkspaceId) {
        let before = self.background.len();
        self.background.retain(|(hidden, _)| *hidden != id);
        if self.background.len() < before {
            self.tab_strip.open(id);
        }
    }

    /// The tabs that work in the background.
    pub fn background_workspaces(&self) -> impl Iterator<Item = WorkspaceId> + '_ {
        self.background.iter().map(|(id, _)| *id)
    }

    /// End what worked in the background and has finished. Its conversation is
    /// in the session list.
    fn end_finished_background(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        let mut finished = Vec::new();
        for (id, rests_since) in &mut self.background {
            let tab = self.workspaces.iter().find(|(key, _)| key == id);
            let tab = tab.map(|(_, workbench)| workbench);
            if tab.is_some_and(Workbench::works) {
                *rests_since = None;
                continue;
            }
            let limit = if tab.is_some_and(Workbench::is_plain_shell) {
                TERMINAL_REST
            } else {
                BACKGROUND_REST
            };
            let rested = now.saturating_duration_since(*rests_since.get_or_insert(now));
            if rested >= limit {
                finished.push(*id);
            } else {
                ctx.request_repaint_after(limit - rested);
            }
        }
        for id in finished {
            self.force_close_workspace(id);
        }
    }

    fn select_after(&mut self, id: WorkspaceId, next: Option<TabMember>) {
        if self.active == Some(id) {
            self.reset_ui_focus = true;
            self.active = None;
            if let Some(next) = next {
                self.switch_tab_member(next);
            } else {
                self.begin_new_workspace();
            }
        }
    }

    /// Shut down only this tab. Closing the final tab returns to the picker.
    fn force_close_workspace(&mut self, id: WorkspaceId) -> bool {
        let Some((selected_after, watch)) = self.end_workspace(id, Workbench::close_remote_session)
        else {
            return false;
        };
        self.remote_closes.extend(watch);
        self.select_after(id, selected_after);
        true
    }

    /// Shut down tab `id` while the Open workspace screen stays shown. The
    /// answer of its server, for an SSH tab that is connected.
    fn close_behind_screen(
        &mut self,
        id: WorkspaceId,
    ) -> Option<Receiver<crate::remote_session::CloseReport>> {
        let (selected_after, watch) = self.end_workspace(id, Workbench::take_remote_close)?;
        if self.active == Some(id) {
            self.active = selected_after.map(TabMember::workspace);
        }
        watch
    }

    /// Shut down tab `id` and take it out of the strip: the member to select
    /// after it, and the answer to come of the server that ran it, whose
    /// session ends by `close`.
    fn end_workspace(
        &mut self,
        id: WorkspaceId,
        close: fn(&mut Workbench) -> Option<Receiver<crate::remote_session::CloseReport>>,
    ) -> Option<(
        Option<TabMember>,
        Option<Receiver<crate::remote_session::CloseReport>>,
    )> {
        let index = self.workspaces.iter().position(|(key, _)| *key == id)?;
        let (_, mut workbench) = self.workspaces.remove(index);
        self.background.retain(|(hidden, _)| *hidden != id);
        let outcome = self.tab_strip.close(id);
        self.workspace_sources.retain(|(key, _)| *key != id);
        let watch = close(&mut workbench);
        for state in self.app_states.iter_mut() {
            state.on_workspace_closed(id);
        }
        self.closed_writes.retain(RunningWrites::is_running);
        self.closed_writes.extend(workbench.take_running_writes());
        workbench.shutdown();
        Some((outcome.selected_after, watch))
    }

    fn insert_workbench(&mut self, mut workbench: Workbench, source: WorkspaceSource) {
        if let Some(current) = self.workbench_mut() {
            current.set_visible(false);
        }
        for (level, message) in &self.update_history {
            workbench.diag.log_mut().record(*level, message.clone());
        }
        workbench
            .diag
            .set_update_apply_outcome(self.update_apply_outcome.clone());
        let id = WorkspaceId(self.next_workspace);
        self.next_workspace = self
            .next_workspace
            .checked_add(1)
            .expect("workspace identity exhausted");
        if workbench.is_remote() {
            // BEGIN remote-path (AIA-02)
            let install = workbench
                .remote_authority()
                .and_then(|authority| {
                    self.remote_grok_installs
                        .iter()
                        .find(|(key, _)| *key == authority)
                        .map(|(_, state)| *state)
                })
                .map(RemoteGrokInstallState::outcome);
            workbench.set_remote_grok_row(remote_grok_row_for(install, &workbench));
            // END remote-path
        } else {
            for state in self.app_states.iter() {
                workbench.publish_app_state(id, state.as_ref());
            }
        }
        for state in self.app_states.iter() {
            workbench.notify_from(state.as_ref());
        }
        workbench.set_benchmark_frames(self.smoke.is_some());
        workbench.attach_sync(&self.sync);
        workbench.share_modes(&self.modes);
        workbench.set_visible(false);
        workbench.set_visible(true);
        self.workspaces.push((id, workbench));
        self.tab_strip.open(id);
        if let Some(origin) = self.group_origin.take() {
            if let (Some(source), Some(target)) = (
                self.tab_strip.slot_of_workspace(id),
                self.tab_strip.slot_of(origin),
            ) {
                self.tab_strip
                    .group(source, target, Some(TabMember::Workspace(id)));
            }
        }
        self.workspace_sources.push((id, source));
        self.active = Some(id);
        self.reset_ui_focus = true;
        self.start_pending = false;
    }

    /// Whether the runtime still needs to start.
    pub fn start_pending(&self) -> bool {
        self.start_pending
    }

    /// Native backdrop status recorded from the real window.
    ///
    /// Until the shell's first frame this is the in-app fallback with a
    /// "not checked" reason. The status is owned by the app rather than
    /// re-queried from the window every frame.
    pub fn native_backdrop(&self) -> &NativeBackdropStatus {
        &self.native_backdrop
    }

    /// Store the one-shot native backdrop result supplied by the window shell.
    pub fn set_native_backdrop(&mut self, status: NativeBackdropStatus) {
        self.native_backdrop = status;
    }

    /// The family whose title-bar chrome is drawn. Tests set another family to
    /// exercise the caption buttons and the resize ring on any host.
    pub fn set_chrome_family(&mut self, family: PlatformFamily) {
        self.chrome_family = family;
    }

    /// Publish the measured macOS strip inset (`window_chrome::traffic_light_inset`).
    pub fn set_traffic_light_inset(&mut self, inset: f32) {
        self.traffic_light_inset = Some(inset);
    }

    /// The title-bar geometry of this frame, from the window size and state.
    pub fn chrome_layout(&self, ctx: &egui::Context) -> ChromeLayout {
        let window = ctx.content_rect();
        let layout = theme::Layout::for_window(window.width(), window.height());
        ChromeLayout::new(
            self.chrome_family,
            window,
            &layout,
            ViewportFacts::read(ctx),
            self.traffic_light_inset,
        )
    }

    /// Drain the requests that need the native window (zoom on macOS).
    pub fn take_window_requests(&mut self) -> Vec<WindowRequest> {
        std::mem::take(&mut self.window_requests)
    }

    /// Open an already validated plan, for example a selected picker entry.
    pub fn open_plan(&mut self, plan: LaunchPlan) {
        self.cancel_pending_start();
        self.launch.open_plan(plan);
        self.terminal_target = TerminalTarget::Shell;
        self.start_pending = true;
        if let Some(workbench) = self.workbench_mut() {
            workbench.set_visible(true);
        }
    }

    /// Toggle expansion of a picker row.
    pub fn picker_toggle(
        &mut self,
        index: usize,
    ) -> Result<(), crate::workspace_picker::PickerError> {
        let result = self.launch.picker_toggle(index);
        self.mirror_local_picker();
        result
    }

    /// Toggle expansion of the selected picker row.
    pub fn picker_toggle_selected(&mut self) -> Result<(), crate::workspace_picker::PickerError> {
        let result = self.launch.picker_toggle_selected();
        self.mirror_local_picker();
        result
    }

    /// Expand the selected picker row, or select its first child.
    pub fn picker_expand_selected(&mut self) -> Result<(), crate::workspace_picker::PickerError> {
        let result = self.launch.picker_expand_selected();
        self.mirror_local_picker();
        result
    }

    /// Collapse the selected picker row, or select its parent row.
    pub fn picker_collapse_selected(&mut self) -> Result<(), crate::workspace_picker::PickerError> {
        let result = self.launch.picker_collapse_selected();
        self.mirror_local_picker();
        result
    }

    /// Navigate the picker to the parent folder.
    pub fn picker_up(&mut self) -> Result<(), crate::workspace_picker::PickerError> {
        let result = self.launch.picker_up();
        self.mirror_local_picker();
        result
    }

    /// Move the picker selection.
    pub fn picker_move(&mut self, delta: isize) {
        self.launch.picker_move(delta);
        self.mirror_local_picker();
    }

    /// Select a picker row.
    pub fn picker_select(
        &mut self,
        index: usize,
    ) -> Result<(), crate::workspace_picker::PickerError> {
        let result = self.launch.picker_select(index);
        self.mirror_local_picker();
        result
    }

    /// Refresh the picker listing.
    pub fn picker_refresh(&mut self) -> Result<(), WorkspaceError> {
        let result = self.launch.picker_refresh();
        self.mirror_local_picker();
        result
    }

    /// Start the runtime synchronously.
    ///
    /// UI callers should let [`AppModel::logic`] prepare in the background; this
    /// entry point remains for headless tests and callers that explicitly want
    /// the runtime before returning.
    pub fn ensure_workbench(&mut self) {
        // The scheduled start itself goes on here, with the session it resumes.
        let resume = self.resume.take();
        self.cancel_pending_start();
        self.resume = resume;
        self.start_workbench_now();
    }

    /// Whether a workspace runtime is currently being prepared off the UI
    /// thread.
    pub fn preparation_in_flight(&self) -> bool {
        self.pending_start.is_some()
    }

    fn start_workbench_now(&mut self) {
        if !self.start_pending || self.shutdown_done {
            return;
        }
        let prepared_at = Instant::now();
        let source = self.launch.source();
        match &self.launch {
            WorkspaceLaunch::Ready(plan) => {
                let workbench = start_planned(
                    self.integrations,
                    plan.clone(),
                    self.terminal_target,
                    self.resume.clone(),
                    self.modes.clone(),
                    prepared_at,
                );
                self.insert_workbench(workbench, source);
            }
            WorkspaceLaunch::TerminalFallback { error, cwd, .. } => {
                let workbench = Workbench::start_in(
                    self.integrations,
                    None,
                    Some(error.clone()),
                    cwd.clone(),
                    self.terminal_target,
                    prepared_at,
                );
                self.insert_workbench(workbench, source);
            }
            WorkspaceLaunch::Picker { .. } => {}
        }
    }

    /// Prepare the next workspace off the UI thread.
    ///
    /// The worker owns bridge creation, config composition, shell startup, and
    /// explorer initialization. Only the finished owner is inserted on the UI
    /// thread; a superseded or cancelled preparation is shut down off-thread.
    fn begin_pending_start(&mut self) {
        if !self.start_pending || self.shutdown_done || self.pending_start.is_some() {
            return;
        }
        let source = self.launch.source();
        let planned = match &self.launch {
            WorkspaceLaunch::Ready(plan) => Ok(plan.clone()),
            WorkspaceLaunch::TerminalFallback { error, cwd, .. } => {
                Err((error.clone(), cwd.clone()))
            }
            WorkspaceLaunch::Picker { .. } => {
                self.start_pending = false;
                return;
            }
        };

        self.start_generation = self.start_generation.wrapping_add(1);
        let generation = self.start_generation;
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        let terminal_target = self.terminal_target;
        let resume = self.resume.clone();
        let modes = self.modes.clone();
        let integrations = self.integrations;
        let prepared_at = Instant::now();
        let (sender, receiver) = mpsc::sync_channel(1);
        let wake = self.wake.clone();
        let spawn = thread::Builder::new()
            .name("made-workspace-prepare".to_owned())
            .spawn(move || {
                if worker_cancel.load(Ordering::Acquire) {
                    return;
                }
                let mut workbench = match planned {
                    Ok(plan) => start_planned(
                        integrations,
                        plan,
                        terminal_target,
                        resume,
                        modes,
                        prepared_at,
                    ),
                    Err((error, cwd)) => Workbench::start_in(
                        integrations,
                        None,
                        Some(error),
                        cwd,
                        terminal_target,
                        prepared_at,
                    ),
                };
                if worker_cancel.load(Ordering::Acquire) {
                    workbench.shutdown();
                    return;
                }
                if let Err(mut error) = sender.send(workbench) {
                    error.0.shutdown();
                } else {
                    wake.wake();
                }
            });
        match spawn {
            Ok(_) => {
                self.pending_start = Some(PendingStart {
                    generation,
                    cancel,
                    receiver,
                    source,
                });
            }
            Err(error) => {
                // Thread creation failure is exceptional. Keep the app usable
                // by falling back to synchronous preparation and report it.
                eprintln!(
                    "made: workspace preparation thread could not start ({error}); preparing synchronously"
                );
                self.start_workbench_now();
            }
        }
    }

    fn poll_pending_start(&mut self) {
        let Some((generation, source, received)) = self.pending_start.as_ref().map(|pending| {
            (
                pending.generation,
                pending.source,
                pending.receiver.try_recv(),
            )
        }) else {
            return;
        };
        match received {
            Ok(workbench) => {
                self.pending_start = None;
                if self.start_pending && !self.shutdown_done && generation == self.start_generation
                {
                    self.insert_workbench(workbench, source);
                } else {
                    retire_workbench(workbench);
                }
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                self.pending_start = None;
                if generation == self.start_generation {
                    self.start_pending = false;
                    self.group_origin = None;
                    eprintln!("made: workspace preparation ended without a runtime");
                }
            }
        }
    }

    /// Cancel an in-flight preparation. The returned owner, if the worker
    /// already finished, is shut down on a helper thread rather than the UI
    /// thread.
    fn cancel_pending_start(&mut self) {
        self.group_origin = None;
        self.resume = None;
        let Some(pending) = self.pending_start.take() else {
            return;
        };
        pending.cancel.store(true, Ordering::Release);
        self.start_generation = self.start_generation.wrapping_add(1);
        retire_preparation(pending.receiver);
    }

    /// Adopt the background TUI detection result once it is ready.
    ///
    /// The worker wakes the window when it ends, so an otherwise idle window
    /// still updates its `+` menu. OpenCode stays on the inactive
    /// not-running sentence until that result arrives. A disconnected worker
    /// leaves the current (empty) list in place and records both TUIs as not
    /// on PATH.
    fn poll_compatible_tui_detection(&mut self) {
        if self.app_states.iter().any(|state| state.holds_detection()) {
            return;
        }
        let Some(receiver) = self.compatible_tui_receiver.as_ref() else {
            return;
        };
        match receiver.try_recv() {
            Ok(tuis) => {
                self.notify_detection(&tuis);
                self.compatible_tuis = tuis;
                self.compatible_tui_receiver = None;
                self.announce_notices();
                self.push_integration_diagnostics();
            }
            // The worker wakes the window when it has an answer.
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                self.compatible_tui_receiver = None;
                if self.notify_detection_failed().diagnostics_changed() {
                    self.push_integration_diagnostics();
                }
                self.announce_notices();
            }
        }
    }

    /// Tell every open workspace what the app-wide states that have a pending
    /// notice know, once.
    fn announce_notices(&mut self) {
        for state in self.app_states.iter_mut() {
            if state.take_pending_notice() {
                for (_, workbench) in &mut self.workspaces {
                    workbench.notify_from(state.as_ref());
                }
            }
        }
    }

    /// Tell every integration's app-wide state what PATH detection found.
    fn notify_detection(&mut self, found: &[IntegrationRef]) -> AppCtx {
        let mut ctx = AppCtx::default();
        for (index, entry) in self.integrations.iter().enumerate() {
            if let Some(state) = self.app_states.get_mut(index) {
                state.on_detection(found.contains(entry), &mut ctx);
            }
        }
        ctx
    }

    /// Tell every integration's app-wide state that PATH detection ended
    /// without a result.
    fn notify_detection_failed(&mut self) -> AppCtx {
        let mut ctx = AppCtx::default();
        for state in self.app_states.iter_mut() {
            state.on_detection_failed(&mut ctx);
        }
        ctx
    }

    /// Apply every integration's app-wide background work.
    fn poll_app_states(&mut self) -> AppCtx {
        let mut ctx = AppCtx::default();
        for state in self.app_states.iter_mut() {
            state.poll(&mut ctx);
        }
        ctx
    }

    /// Poll runtime work and drive the smoke run.
    pub fn logic(&mut self, ctx: &egui::Context) {
        self.wake.bind(ctx);
        self.wake.frame_started();
        let _ambient = self.wake.enter();
        self.poll_compatible_tui_detection();
        let polled = self.poll_app_states();
        if let Some(delay) = polled.repaint_after() {
            ctx.request_repaint_after(delay);
        }
        self.announce_notices();
        if polled.diagnostics_changed() {
            self.push_integration_diagnostics();
        }
        self.poll_ssh_probe();
        // BEGIN remote-path (AIA-02)
        self.poll_remote_grok_install();
        self.poll_remote_antigravity_install();
        // END remote-path
        self.poll_remote_closes();
        self.persist_remote_consent();
        self.open_branches();
        self.sync_screen(ctx);
        self.apply_focus_reset(ctx);
        self.poll_pending_start();
        self.begin_pending_start();
        // Automatic fetch runs only in a focused window; a window that has
        // not reported its focus yet counts as focused.
        self.sync
            .set_window_focus(ctx.input(|input| input.viewport().focused).unwrap_or(true));
        for (_, workbench) in &mut self.workspaces {
            workbench.tick(ctx);
        }
        // A tab whose shell exited cleanly closes by itself, but never over
        // unsaved edits: the document stays until the user decides.
        let exited: Vec<WorkspaceId> = self
            .workspaces
            .iter()
            .filter(|(_, workbench)| {
                workbench.shell_exited_cleanly() && !workbench.has_unsaved_edits()
            })
            .map(|(id, _)| *id)
            .collect();
        for id in exited {
            self.force_close_workspace(id);
        }
        // Tabs whose unsaved-changes dialog ended in a choice that lets them close.
        let ready: Vec<WorkspaceId> = self
            .workspaces
            .iter_mut()
            .filter_map(|(id, workbench)| workbench.take_close_tab_ready().then_some(*id))
            .collect();
        for id in ready {
            self.leave_workspace(id);
        }
        self.end_finished_background(ctx);
        self.push_integration_diagnostics();
        self.poll_updates(ctx);
        self.poll_quit(ctx);
        self.frame_count = self.frame_count.saturating_add(1);
        self.pump_smoke(ctx);
    }

    /// Documents with unsaved edits in every workspace, in tab order.
    pub fn unsaved_documents(&self) -> Vec<UnsavedDocument> {
        self.workspaces
            .iter()
            .filter_map(|(id, workbench)| {
                workbench
                    .unsaved_document_path()
                    .map(|path| UnsavedDocument {
                        workspace: *id,
                        path: path.to_path_buf(),
                    })
            })
            .collect()
    }

    /// Whether the quit prompt is open: the window asked to close while
    /// documents have unsaved edits.
    pub fn quit_prompt_open(&self) -> bool {
        self.quit.is_some()
    }

    /// Why the quit prompt is open again after Save All could not finish.
    pub fn quit_note(&self) -> Option<&str> {
        self.quit_note.as_deref()
    }

    /// Whether Save All is writing the documents before quitting.
    pub fn quit_is_saving(&self) -> bool {
        self.quit == Some(QuitPrompt::Saving)
    }

    /// The user answered the quit prompt.
    pub fn answer_quit(&mut self, ctx: &egui::Context, choice: QuitChoice) {
        if self.quit != Some(QuitPrompt::Asking) {
            return;
        }
        self.quit_note = None;
        match choice {
            QuitChoice::Cancel => self.quit = None,
            QuitChoice::DontSave => self.finish_quit(ctx),
            QuitChoice::SaveAll => {
                for (_, workbench) in &mut self.workspaces {
                    workbench.save_for_quit();
                }
                self.quit = Some(QuitPrompt::Saving);
            }
        }
    }

    /// Everything the user chose to keep is settled: close the window.
    fn finish_quit(&mut self, ctx: &egui::Context) {
        self.quit = None;
        self.quit_confirmed = true;
        self.shutdown();
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    /// Handle a window close request and a running Save All.
    ///
    /// Closing the window with unsaved edits does not close it: the quit prompt
    /// asks once, naming every document, and the window closes when the user's
    /// choice allows it.
    fn poll_quit(&mut self, ctx: &egui::Context) {
        if ctx.input(|input| input.viewport().close_requested()) {
            if self.quit_confirmed || self.unsaved_documents().is_empty() {
                self.shutdown();
            } else {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                if self.quit.is_none() {
                    self.quit = Some(QuitPrompt::Asking);
                }
            }
        }
        if self.quit != Some(QuitPrompt::Saving) {
            return;
        }
        if self.unsaved_documents().is_empty() {
            self.finish_quit(ctx);
            return;
        }
        let attention = self
            .workspaces
            .iter()
            .find(|(_, workbench)| {
                // A failure still on show from an earlier save says nothing
                // about the write that is under way.
                workbench.save_needs_attention() && !workbench.save_in_flight()
            })
            .map(|(id, _)| *id);
        let writing = self
            .workspaces
            .iter()
            .any(|(_, workbench)| workbench.save_in_flight());
        if attention.is_some() || !writing {
            // A save failed or conflicted, or one could not even start: the
            // application stays open and the tab that needs the user is shown.
            self.quit = None;
            if let Some(id) = attention {
                self.switch_workspace(id);
            } else {
                // Every write finished, yet a document still has edits: the
                // user typed while it was being saved. Say so, and ask again.
                let names: Vec<String> = self
                    .unsaved_documents()
                    .iter()
                    .filter_map(|document| document.path.file_name())
                    .map(|name| crate::sanitize::sanitize_display(&name.to_string_lossy(), 120))
                    .collect();
                self.quit_note = Some(format!(
                    "{} changed while it was being saved, so Save All did not finish.",
                    names.join(", ")
                ));
                self.quit = Some(QuitPrompt::Asking);
            }
        }
    }

    fn pump_smoke(&mut self, ctx: &egui::Context) {
        let (frames, elapsed) = {
            let Some(smoke) = self.smoke.as_mut() else {
                return;
            };
            smoke.frames = smoke.frames.saturating_add(1);
            let started = *smoke.started.get_or_insert_with(Instant::now);
            if smoke.reported
                || smoke.frames < 2
                || self.ui_frames == 0
                || started.elapsed() < smoke.duration
            {
                ctx.request_repaint_after(crate::metrics::ACTIVE_REPAINT_INTERVAL);
                return;
            }
            smoke.reported = true;
            (smoke.frames, started.elapsed())
        };
        let status = self.smoke_summary();
        println!(
            "made smoke: window_ready=1 ui_frames={} frames={frames} elapsed_ms={} platform={} {status} {}",
            self.ui_frames,
            elapsed.as_millis(),
            platform_family_label(),
            self.smoke_layout_markers()
        );
        println!("made smoke: OK");
        self.shutdown();
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    fn smoke_summary(&self) -> String {
        match self.workbench() {
            Some(workbench) => workbench.smoke_summary(),
            None if self.is_picker() => {
                "surface=picker status=degraded reason=no_workbench terminal=[absent] explorer=[absent]"
                    .to_owned()
            }
            None => {
                "surface=starting status=degraded reason=no_workbench terminal=[absent] explorer=[absent]"
                    .to_owned()
            }
        }
    }

    /// Render the current surface.
    pub fn ui(&mut self, ui: &mut egui::Ui) {
        // eframe calls `ui` in the same frame that `logic` handles the window
        // close request. Shutdown has already dropped the terminal, so
        // rendering now would paint the terminal-unavailable card into the
        // closing frame.
        if self.shutdown_done {
            return;
        }
        let _ambient = self.wake.enter();
        // Every frame notes the font atlas before anything paints, so the
        // terminal renderers of tabs that do not paint still learn when egui
        // replaced it (only a pass's start does).
        crate::render::font_atlas_generation(ui.ctx());
        self.apply_focus_reset(ui.ctx());
        self.prepare_clipboard_keys(ui.ctx());
        theme::track_focus_visible(ui.ctx());
        self.ui_frames = self.ui_frames.saturating_add(1);
        if !self.theme_ready {
            theme::install(ui.ctx());
            self.theme_ready = true;
        }
        theme::sync_text_color_transfer(ui.ctx());
        ui::install_ssh_field_focus(ui.ctx());
        self.sync_screen(ui.ctx());
        let chrome = self.chrome_layout(ui.ctx());
        window_chrome::paint_outline(ui, &chrome);
        self.screen_ui(ui, &chrome);
        // Registered last, so the ring beats whatever card, tab or terminal
        // reaches into its 6px; popups and tooltips sit in higher layers.
        window_chrome::resize_ring(ui, &chrome);
        // The GPU grid's glyphs, laid out by every pane in this pass, get
        // their texels once, for all panes.
        crate::grid_gpu::GridShared::end_frame(ui.ctx());
        // A browse request this frame queued (an action on the screen, or
        // its sync) goes out with the next pump, which nothing else asks for.
        if self.browse_has_unsent() {
            self.wake.wake();
        }
    }

    /// Whether the Open workspace screen's browse connection holds a request
    /// its next pump writes.
    fn browse_has_unsent(&self) -> bool {
        self.screen
            .as_ref()
            .and_then(|screen| screen.remote.as_ref())
            .is_some_and(|session| match &session.link {
                RemoteLink::Browsing(connection) => connection.has_unsent(),
                _ => false,
            })
    }

    /// The current screen under the title bar.
    fn screen_ui(&mut self, ui: &mut egui::Ui, chrome: &ChromeLayout) {
        // First, so that its keys do not reach what is below it.
        let ctx = ui.ctx().clone();
        ui::mode_question_ui(self, &ctx);
        if self.is_picker() {
            ui::picker_ui(self, ui);
            self.finish_band(ui, chrome, &[]);
            return;
        }
        let strip = ui::workspace_strip(self, ui, chrome);
        if strip.about {
            self.show_about = !self.show_about;
        }
        // The caption buttons follow the strip, so they come after the
        // Explorer toggle in Tab order.
        self.finish_band(ui, chrome, &strip.extents);
        self.sync_screen(ui.ctx());
        if self.is_picker() {
            return;
        }
        let active = self.active;
        let native_backdrop_applied = self.native_backdrop.is_applied();
        let mut panel = self.update_panel();
        if let Some((id, workbench)) = self
            .workspaces
            .iter_mut()
            .find(|(id, _)| Some(*id) == active)
        {
            ui.push_id(*id, |ui| {
                workbench.ui(
                    ui,
                    &mut self.show_about,
                    &mut panel,
                    native_backdrop_applied,
                )
            });
        } else {
            ui::starting_ui(self, ui);
        }
        if !self.show_about {
            self.update_confirming = false;
        }
        let ctx = ui.ctx().clone();
        ui::quit_prompt_ui(self, &ctx);
        let actions = std::mem::take(&mut panel.actions);
        if !actions.is_empty() {
            let ctx = ui.ctx().clone();
            self.handle_update_actions(&ctx, &actions);
        }
    }

    /// Register the window-drag handles and the caption buttons.
    fn finish_band(&mut self, ui: &mut egui::Ui, chrome: &ChromeLayout, extents: &[egui::Rect]) {
        if let Some(request) = window_chrome::after_strip(ui, chrome, extents) {
            self.window_requests.push(request);
        }
    }

    fn apply_focus_reset(&mut self, ctx: &egui::Context) {
        if !std::mem::take(&mut self.reset_ui_focus) {
            return;
        }
        ctx.memory_mut(|memory| {
            if let Some(id) = memory.focused() {
                memory.surrender_focus(id);
            }
        });
    }

    /// egui-winit leaves the clipboard keys alone for the terminal
    /// ([`native_options`]): when anything else has the keyboard, a text field
    /// or a rendered document, they become the events it understands. The editor
    /// does it itself.
    fn prepare_clipboard_keys(&self, ctx: &egui::Context) {
        let Some(focused) = ctx.memory(egui::Memory::focused) else {
            return;
        };
        let own = self.workspaces.iter().any(|(_, workbench)| {
            workbench
                .terminal()
                .and_then(|terminal| terminal.focus_id())
                == Some(focused)
                || workbench.explorer().map(|explorer| explorer.editor_id()) == Some(focused)
        });
        if !own {
            // The chat takes images too: it hears of a paste without text as
            // an empty one.
            let chat = self
                .workbench()
                .is_some_and(|workbench| workbench.mode() == TabMode::Chat);
            crate::editor_view::prepare_events(ctx, &|| {
                crate::explorer_view::system_clipboard_text().or(chat.then(String::new))
            });
        }
    }

    /// Terminate children, stop the bridge, verify config, and log. Idempotent.
    pub fn shutdown(&mut self) {
        if self.shutdown_done {
            return;
        }
        self.shutdown_done = true;
        self.cancel_pending_start();
        // Every SSH tab is closed at the same time and has the time of one:
        // the process ends with the threads that close them.
        let closed_by = Instant::now() + crate::remote_session::CLOSE_TIMEOUT;
        let chats_closed_by = Instant::now() + crate::tab_mode::CLOSED_BY;
        for (_, workbench) in &mut self.workspaces {
            if let Some(watch) = workbench.leave_remote_session() {
                self.remote_closes.push(watch);
            }
        }
        for (_, workbench) in &mut self.workspaces {
            // Quitting is the only place a running branch write is stopped.
            workbench.abandon_branch_writes();
            workbench.abandon_discard_writes();
            workbench.leave_work();
            workbench.shutdown();
        }
        if let Some(screen) = &mut self.screen {
            end_remote(screen);
        }
        crate::browser::end_all();
        for writes in &mut self.closed_writes {
            writes.abandon_on_quit();
        }
        self.sync.abandon_on_quit();
        for state in self.app_states.iter_mut() {
            state.shutdown();
        }
        self.await_remote_closes(closed_by);
        self.modes.await_ends(chats_closed_by);
        let left = closed_by.saturating_duration_since(Instant::now());
        made_platform::ssh::end_all(SSH_END_LIMIT.min(left));
        let _ = made_platform::host_platform().cleanup();
    }

    /// Wait for the closes of SSH tabs that are under way, also of tabs closed
    /// before, all together and until `limit` at the latest. Until its close is
    /// sent, a server goes on with a deletion that quitting must stop.
    fn await_remote_closes(&mut self, limit: Instant) {
        use crate::remote_session::CloseReport;
        for watch in std::mem::take(&mut self.remote_closes) {
            let left = limit.saturating_duration_since(Instant::now());
            let report = watch.recv_timeout(left).unwrap_or(CloseReport::Unconfirmed);
            if report != CloseReport::Confirmed {
                self.show_remote_close_notice(report.label().to_owned());
            }
        }
    }

    /// Number of frames processed. Used by the smoke marker and performance
    /// evidence.
    pub fn frame_count(&self) -> u64 {
        self.frame_count
    }

    /// Number of rendered egui frames.
    pub fn ui_frame_count(&self) -> u64 {
        self.ui_frames
    }

    /// Smoke mode enabled.
    pub fn smoke_mode(&self) -> bool {
        self.smoke.is_some()
    }

    /// The git sync coordinator the tabs share.
    pub fn sync_coordinator(&self) -> &SyncCoordinator {
        &self.sync
    }

    /// Replace the sync coordinator by one on `clock` with `store` and
    /// `timing`, waking this window; the workspaces already open join it. For
    /// tests that control time or the timing.
    #[doc(hidden)]
    pub fn set_sync_backend(
        &mut self,
        clock: Arc<dyn crate::git_sync::Clock>,
        store: SyncStore,
        timing: SyncTiming,
    ) -> SyncCoordinator {
        self.sync = SyncCoordinator::new(clock, self.wake.clone(), store, timing);
        for (_, workbench) in &mut self.workspaces {
            workbench.attach_sync(&self.sync);
        }
        self.sync.clone()
    }

    /// Install the update scheduler and the REL-10 preference store. The
    /// default is an unavailable scheduler (non-installed build).
    pub fn set_updates(
        &mut self,
        scheduler: UpdateScheduler,
        store: Option<crate::preferences::PreferenceStore>,
    ) {
        self.updates = scheduler;
        self.update_store = store;
    }

    /// The last command-line apply outcome (fixed wording), shown in the
    /// Diagnostics VERSIONS section and copied report.
    pub fn set_update_apply_outcome(&mut self, outcome: Option<String>) {
        self.update_apply_outcome = outcome;
        for (_, workbench) in &mut self.workspaces {
            workbench
                .diag
                .set_update_apply_outcome(self.update_apply_outcome.clone());
        }
    }

    /// Record an update-related line in every workspace's diagnostics log,
    /// now and for workspaces opened later (bounded).
    pub fn record_update_note(&mut self, level: crate::diagnostics::LogLevel, message: String) {
        let message = crate::sanitize::sanitize_log_text(&message);
        for (_, workbench) in &mut self.workspaces {
            workbench.diag.log_mut().record(level, message.clone());
        }
        self.update_history.push((level, message));
        if self.update_history.len() > 32 {
            self.update_history.remove(0);
        }
    }

    /// The update scheduler.
    pub fn updates(&self) -> &UpdateScheduler {
        &self.updates
    }

    /// Whether a verified update is ready (the wordmark indicator).
    pub fn update_ready(&self) -> bool {
        self.updates.ready_version().is_some()
    }

    /// Whether `Restart now` handed the update to the updater.
    pub fn update_restarting(&self) -> bool {
        self.update_restarting
    }

    fn update_panel(&self) -> UpdatePanel {
        UpdatePanel {
            controls: self.updates.available(),
            status_line: self
                .updates
                .status()
                .line(crate::updates::format_check_time),
            busy: self.updates.busy(),
            automatic: self.updates.automatic(),
            ready: self.updates.ready_version().map(str::to_owned),
            confirming: self.update_confirming && self.updates.ready_version().is_some(),
            notice: self.update_notice.clone(),
            actions: Vec::new(),
        }
    }

    fn poll_updates(&mut self, ctx: &egui::Context) {
        self.updates.wake().bind(ctx);
        let now = Instant::now();
        self.updates.tick(now);
        let events = self.updates.take_events();
        if !events.is_empty() {
            for event in &events {
                let (level, message) = crate::diagnostics::update_log_message(event);
                self.record_update_note(level, message);
            }
            ctx.request_repaint();
        }
        // The worker wakes the window when it ends; a scheduled check needs
        // a frame at its own deadline.
        if let Some(due) = self.updates.next_deadline() {
            ctx.request_repaint_after(due.saturating_duration_since(now));
        }
    }

    /// Apply About Updates actions taken in this frame.
    pub fn handle_update_actions(&mut self, ctx: &egui::Context, actions: &[UpdateAction]) {
        for action in actions {
            match action {
                UpdateAction::CheckNow => self.updates.check_now(),
                UpdateAction::SetAutomatic(enabled) => {
                    self.updates.set_automatic(*enabled, Instant::now());
                    let saved = self
                        .update_store
                        .as_ref()
                        .map(|store| store.set_automatic_checks(*enabled));
                    if let Some(Err(error)) = saved {
                        self.record_update_note(crate::diagnostics::LogLevel::Warn, error);
                    }
                }
                UpdateAction::RequestRestart => {
                    self.update_notice = None;
                    self.update_confirming = self.updates.ready_version().is_some();
                }
                UpdateAction::Dismiss => self.update_confirming = false,
                UpdateAction::RestartNow => self.restart_to_update(ctx),
            }
        }
    }

    /// `Restart now`: close every workspace, then hand the verified update to
    /// the updater and close the window so it can apply and relaunch.
    fn restart_to_update(&mut self, ctx: &egui::Context) {
        self.update_confirming = false;
        if self.updates.ready_version().is_none() {
            return;
        }
        // Restarting closes the application: it does not get to discard
        // unsaved edits the quit prompt would have asked about.
        if !self.unsaved_documents().is_empty() {
            self.update_notice =
                Some("Save or discard unsaved edits before restarting to update.".to_owned());
            return;
        }
        // Refuse before anything closes, for example while another window
        // of this install is open.
        if let Err(reason) = self.updates.restart_check() {
            self.update_notice = Some(reason);
            return;
        }
        self.update_notice = None;
        self.show_about = false;
        self.shutdown();
        match self.updates.restart() {
            Ok(_) => {
                self.update_restarting = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Err(error) => {
                eprintln!("made: could not start the update: {error}");
            }
        }
    }

    /// Smoke markers for the installed-layout check (REL-03, REL-11): the
    /// marker of each integration in list order (the OpenCode plugin source
    /// and `made-grok-status` for the product), companion and askpass
    /// resolution, the update state, the production update repository and
    /// whether the test-only update seam was compiled in.
    pub fn smoke_layout_markers(&self) -> String {
        const COMPANION_TARGETS: [&str; 3] = [
            "x86_64-unknown-linux-gnu",
            "aarch64-unknown-linux-gnu",
            "aarch64-apple-darwin",
        ];
        let paths = made_platform::host_platform().app_paths().ok();
        let markers: String = self
            .app_states
            .iter()
            .filter_map(|state| state.smoke_marker(paths.as_ref()))
            .map(|(name, value)| format!("{name}={value} "))
            .collect();
        let companions = COMPANION_TARGETS
            .iter()
            .filter(|target| crate::ssh_servers::companion_artifact(target).is_some())
            .count();
        let askpass = std::env::current_exe()
            .ok()
            .and_then(|exe| {
                exe.parent()
                    .map(|dir| dir.join(made_platform::askpass_file_name()))
            })
            .is_some_and(|path| path.is_file());
        format!(
            "version={APP_VERSION} {markers}companions={companions}/3 askpass={} browser={} updates={} update_repo={} update_seam={}",
            if askpass { "found" } else { "missing" },
            if crate::browser::BrowserTools::packaged().is_some() { "found" } else { "missing" },
            if self.updates.available() { "enabled" } else { "disabled" },
            made_platform::update::UPDATE_REPOSITORY,
            u8::from(made_platform::update::TEST_SEAM_ENABLED),
        )
    }

    /// Version banner.
    pub fn version_banner() -> String {
        format!("{APP_NAME} {APP_VERSION}")
    }
}

// ── Open workspace screen ───────────────────────────────────────────────────

/// One folder row of the Open workspace tree, Local or SSH.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenRow {
    /// Sanitized folder name.
    pub name: String,
    /// Full path, for the tooltip.
    pub path: String,
    /// Depth below the root.
    pub depth: usize,
    /// Whether the folder is expanded.
    pub expanded: bool,
}

/// One selectable host of the host bar as the screen renders it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenHost {
    /// The host.
    pub id: HostId,
    /// `Local` or the saved display name.
    pub name: String,
    /// This computer's host name, or `[user@]host[:port]`.
    pub address: String,
    /// Catalog TUIs detected there, `None` while detection is pending.
    pub detected: Option<Vec<IntegrationRef>>,
    /// Connection state of an SSH host; `None` for Local.
    pub connection: Option<HostConnection>,
}

/// The add/edit host form of the host bar.
#[derive(Debug, Clone)]
pub struct ScreenForm {
    /// `None` adds a host; `Some` edits that record.
    pub editing: Option<AuthorityId>,
    /// The draft. It has no credential field.
    pub form: crate::ssh_servers::HostForm,
    /// One error per invalid field after Save.
    pub errors: Vec<(crate::ssh_servers::HostField, &'static str)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PromptOwner {
    Stage,
    Browse,
}

/// One folder row of an SSH host's tree.
#[derive(Debug)]
struct RemoteRow {
    path: RemotePath,
    /// Sanitized display name.
    name: String,
    /// Depth below the root.
    depth: usize,
    /// Its children are shown.
    expanded: bool,
    /// Its listing was asked for to expand it; a listing that arrives
    /// without this (or `expanded`) is late and dropped.
    expanding: bool,
}

impl RemoteRow {
    fn new(folder: crate::remote_workspace::RemoteFolder, depth: usize) -> Self {
        Self {
            path: folder.path,
            name: folder.name,
            depth,
            expanded: false,
            expanding: false,
        }
    }
}

/// The folder tree of an SSH host, filled from bounded server listings.
#[derive(Debug, Default)]
struct RemoteTree {
    rows: Vec<RemoteRow>,
    selection: Option<usize>,
    truncated: bool,
    error: Option<String>,
    revision: u64,
}

impl RemoteTree {
    fn reset(&mut self) {
        let revision = self.revision.wrapping_add(1);
        *self = Self::default();
        self.revision = revision;
    }

    fn subtree_end(&self, index: usize) -> usize {
        let depth = self.rows[index].depth;
        self.rows[index + 1..]
            .iter()
            .position(|row| row.depth <= depth)
            .map_or(self.rows.len(), |offset| index + 1 + offset)
    }

    fn collapse(&mut self, index: usize) {
        let end = self.subtree_end(index);
        self.rows.drain(index + 1..end);
        self.rows[index].expanded = false;
        self.rows[index].expanding = false;
        self.revision = self.revision.wrapping_add(1);
        if self
            .selection
            .is_some_and(|selected| selected > index && selected < end)
        {
            self.selection = Some(index);
        } else if let Some(selected) = self.selection.filter(|selected| *selected >= end) {
            self.selection = Some(selected - (end - index - 1));
        }
    }
}

/// Where the screen's SSH browse grant for the selected host stands.
enum RemoteLink {
    /// The connection test (with its host-key and auth prompts) is running.
    Probing,
    /// Waiting for the SSH-06 staging consent.
    Consent { target: String },
    /// Staging or verifying the companion.
    Staging {
        target: String,
        attempt: crate::ssh_servers::StageAttempt,
    },
    /// The open browse grant.
    Browsing(Box<crate::remote_workspace::BrowseConnection<crate::ssh_servers::BrowseStream>>),
    /// Nothing more happens for this selection.
    Stopped(HostConnection),
}

struct RemoteSession {
    id: AuthorityId,
    link: RemoteLink,
    /// Why Made's helper could not be used there, once that is known.
    helper: Option<HelperProblem>,
    /// Password handling of the current staging or browse attempt.
    secret: crate::credential_cache::AttemptSecret,
}

/// Why a reachable SSH host has no usable helper.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HelperProblem {
    /// Its staging was refused or failed.
    Missing,
    /// Another build of it is there and its update is not approved.
    Outdated,
}

/// A contextual notice kind of the Open workspace screen's notice line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreenNotice {
    /// The address bar's navigation error.
    Address,
    /// Consent refusal, missing home or an ended browse connection.
    Notice,
    /// A listing failure.
    Tree,
    /// A launch that failed validation.
    Launch,
}

impl ScreenNotice {
    /// Every kind, in notice-line order.
    pub const ALL: [Self; 4] = [Self::Address, Self::Notice, Self::Tree, Self::Launch];
}

/// Deleting a worktree from the Open workspace screen.
#[derive(Default)]
pub(crate) struct WorktreeDelete {
    /// The worktree whose row asks for confirmation.
    pub(crate) confirming: Option<PathBuf>,
    /// The confirmation takes the keyboard on the next frame.
    pub(crate) focus_pending: bool,
    /// The list gets the keyboard back on the next frame.
    pub(crate) restore_focus: bool,
    /// Whether the check has been seen for long enough to act.
    pub(crate) arming: crate::git_discard_view::Arming,
    /// The removal that runs: its host and worktree.
    running: Option<(HostId, PathBuf)>,
    /// The answer of a local removal.
    receiver: Option<std::sync::mpsc::Receiver<crate::worktree::WorktreeRemoval>>,
}

impl WorktreeDelete {
    /// Whether the worktree at `path` is being deleted on `host`.
    pub(crate) fn is_running(&self, host: HostId, path: &Path) -> bool {
        self.running
            .as_ref()
            .is_some_and(|(at, running)| *at == host && running == path)
    }

    /// Whether any worktree is being deleted.
    pub(crate) fn is_busy(&self) -> bool {
        self.running.is_some()
    }
}

/// Whether the process of a closed chat still has the session.
fn chat_ends(modes: &TabModes, key: &SessionKey) -> bool {
    key.program
        .is_some_and(|program| modes.check("", &(program, key.id.clone())) == Claim::Ending)
}

/// Deleting a session from the Open workspace screen. A deletion that runs
/// outlives the screen.
#[derive(Default)]
pub(crate) struct SessionDelete {
    /// The session whose row asks for confirmation, and its host.
    confirming: Option<(HostId, SessionKey)>,
    /// The question said that the session is stopped too.
    stops: bool,
    /// The confirmation takes the keyboard on the next frame.
    pub(crate) focus_pending: bool,
    /// The list gets the keyboard back on the next frame.
    pub(crate) restore_focus: bool,
    /// Whether the check has been seen for long enough to act.
    pub(crate) arming: crate::git_discard_view::Arming,
    /// The deletion that runs, and its host.
    running: Option<(HostId, SessionKey)>,
    /// The tab attached to it, which closes once the session stopped. By then
    /// the tab may no longer say that it has it.
    tab: Option<WorkspaceId>,
    /// The answer of a local deletion.
    receiver: Option<Receiver<SessionDeletion>>,
    /// The answer of the server that ends the session's tab, before the
    /// deletion starts.
    ending: Option<Receiver<crate::remote_session::CloseReport>>,
    /// The deletion starts when the process of the session's chat is gone.
    chat_ends: bool,
}

impl SessionDelete {
    /// Whether the row of `key` asks for confirmation.
    pub(crate) fn is_confirming(&self, key: &SessionKey) -> bool {
        self.confirming.as_ref().is_some_and(|(_, at)| at == key)
    }

    /// Whether the question says that the session is stopped too.
    pub(crate) fn stops(&self) -> bool {
        self.stops
    }

    /// Whether session `key` is being deleted on `host`.
    pub(crate) fn is_running(&self, host: HostId, key: &SessionKey) -> bool {
        self.running
            .as_ref()
            .is_some_and(|(at, running)| *at == host && running == key)
    }

    /// Forget the question, as its screen is gone.
    fn dismiss(&mut self) {
        self.confirming = None;
        self.focus_pending = false;
        self.restore_focus = false;
    }

    /// Whether any session is being deleted.
    pub(crate) fn is_busy(&self) -> bool {
        self.running.is_some()
    }
}

/// The branch list the New worktree form chooses its base from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) enum WorktreeBranches {
    /// Being read.
    #[default]
    Loading,
    /// Read.
    Ready(crate::worktree::BranchList),
    /// The read failed; the reason is in the notice line.
    Failed,
}

/// Creating a worktree from the Open workspace screen.
#[derive(Default)]
pub(crate) struct WorktreeCreate {
    /// The form is open for this host and working tree.
    form: Option<(HostId, PathBuf)>,
    /// The new branch name as typed.
    pub(crate) name: String,
    /// The chosen base.
    pub(crate) base: Option<crate::worktree::WorktreeBase>,
    /// The branches to choose from.
    pub(crate) branches: WorktreeBranches,
    /// The name field takes the keyboard on the next frame.
    pub(crate) focus_pending: bool,
    /// The answer of a local branch read.
    branch_receiver: Option<std::sync::mpsc::Receiver<crate::worktree::BranchListRead>>,
    /// The creation that runs: its host, working tree and branch name.
    running: Option<(HostId, PathBuf, String)>,
    /// The answer of a local creation.
    receiver: Option<std::sync::mpsc::Receiver<crate::worktree::WorktreeAddition>>,
}

impl WorktreeCreate {
    /// Whether the form is open.
    pub(crate) fn is_open(&self) -> bool {
        self.form.is_some()
    }

    /// Whether a creation runs.
    pub(crate) fn is_busy(&self) -> bool {
        self.running.is_some()
    }

    /// Why the typed name is refused, when it is not empty.
    pub(crate) fn name_problem(&self) -> Option<String> {
        if self.name.is_empty() {
            return None;
        }
        crate::worktree::check_worktree_name(&self.name).err()
    }

    /// Whether Create may be activated.
    pub(crate) fn can_create(&self) -> bool {
        self.is_open()
            && !self.is_busy()
            && crate::worktree::check_worktree_name(&self.name).is_ok()
            && self.base.is_some()
            && matches!(self.branches, WorktreeBranches::Ready(_))
    }

    fn close(&mut self) {
        self.form = None;
        self.name.clear();
        self.base = None;
        self.branches = WorktreeBranches::Loading;
        self.focus_pending = false;
        self.branch_receiver = None;
    }
}

/// How long quitting waits for the ssh of what it closed to end by themselves, so
/// that the server reaps what they ran, within the time of the closes. Only a
/// stuck connection takes it all.
const SSH_END_LIMIT: Duration = Duration::from_secs(1);

/// What a refused deletion of a worktree in use says.
const WORKTREE_IN_USE: &str =
    "This worktree is open in a tab. Close that tab before deleting the worktree.";

/// Open workspace screen state, alive while the screen is shown.
struct Screen {
    model: OpenWorkspace,
    worktree_delete: WorktreeDelete,
    worktree_create: WorktreeCreate,
    git: crate::worktree::WorktreeReads,
    address_error: Option<AddressError>,
    /// The address error is that the SSH host is not connected.
    address_offline: bool,
    /// The SSH address the server is checking; a reply for any other path,
    /// or after the user navigated elsewhere, is stale.
    address_check: Option<RemotePath>,
    remote: Option<RemoteSession>,
    remote_tree: RemoteTree,
    prompt: Option<(made_platform::ssh_askpass::PromptRequest, PromptOwner)>,
    form: Option<ScreenForm>,
    removal: Option<crate::ssh_servers::RemovalPrompt>,
    notice: Option<String>,
    launch_error: Option<String>,
    tested: Option<AuthorityId>,
    /// The host whose explicit connection test last succeeded: its button
    /// shows Connected, the only success feedback of a test.
    passed: Option<AuthorityId>,
    /// The selected host's connection failure was dismissed; it shows again
    /// after the host leaves the failed state.
    failure_dismissed: bool,
    /// The dismissed text of each contextual notice kind; a notice shows
    /// again once its text changes or clears.
    dismissed: [Option<String>; 4],
    rows: (RowsKey, Arc<Vec<ScreenRow>>),
    picker_key: Option<(u64, u64, Option<usize>, PathBuf)>,
    sessions: RecentSessions,
    /// The compact layout shows the sessions side instead of the folder side.
    sessions_shown: bool,
    /// The answer of a local session read.
    session_read: Option<Receiver<SessionList>>,
    /// The questions to this computer's programs about what is active.
    local_active: Option<crate::recent_sessions::LocalActive>,
    /// Those to the selected server's: what they said, and when to ask next.
    server_active: crate::recent_sessions::ActiveRounds,
    server_active_due: Option<Instant>,
    /// The session whose folder and program the server is checking, and what
    /// its program attaches to when it runs.
    resuming: Option<(SessionKey, Option<String>)>,
    /// The home folder the selected server reported.
    server_home: Option<RemotePath>,
}

impl Screen {
    /// Whether the server is checking session `key` to open it.
    fn is_resuming(&self, key: &SessionKey) -> bool {
        self.resuming
            .as_ref()
            .is_some_and(|(waiting, _)| waiting == key)
    }
}

/// The server a tab of `host` is bound to.
fn authority_of(host: HostId) -> Option<AuthorityId> {
    match host {
        HostId::Local => None,
        HostId::Ssh(id) => Some(id),
    }
}

/// Identity of the rendered rows: host, picker instance, revision and root,
/// or the remote tree revision.
type RowsKey = Option<(HostId, u64, u64, PathBuf)>;

fn picker_key(picker: &WorkspacePicker) -> (u64, u64, Option<usize>, PathBuf) {
    (
        picker.instance_id(),
        picker.revision(),
        picker.selection(),
        picker.current_dir().to_path_buf(),
    )
}

/// Take the branch list read for the open New worktree form, and choose the
/// branch of the selected worktree as the base when it is a local branch.
fn apply_worktree_branches(screen: &mut Screen, read: crate::worktree::BranchListRead) {
    let create = &mut screen.worktree_create;
    if !create.is_open() {
        return;
    }
    match read {
        crate::worktree::BranchListRead::Ready(list) => {
            let selected = screen
                .model
                .worktree_selection()
                .and_then(|index| screen.model.worktrees().get(index))
                .and_then(|item| item.label.clone());
            if create.base.is_none() {
                create.base = selected
                    .filter(|label| list.locals.iter().any(|branch| &branch.name == label))
                    .map(|name| crate::worktree::WorktreeBase::Local { name });
            }
            create.branches = WorktreeBranches::Ready(list);
        }
        crate::worktree::BranchListRead::Unavailable { reason } => {
            create.branches = WorktreeBranches::Failed;
            screen.launch_error = Some(format!("The branches could not be read: {reason}"));
        }
    }
}

fn remote_path(path: &Path) -> Option<RemotePath> {
    RemotePath::new(path.to_str()?.as_bytes().to_vec()).ok()
}

fn remote_parent(path: &RemotePath) -> Option<RemotePath> {
    let bytes = path.as_bytes();
    if bytes == b"/" {
        return None;
    }
    let index = bytes.iter().rposition(|byte| *byte == b'/')?;
    RemotePath::new(if index == 0 {
        b"/".to_vec()
    } else {
        bytes[..index].to_vec()
    })
    .ok()
}

fn remote_target_triple(target: &made_remote::protocol::RemoteTarget) -> &'static str {
    match target {
        made_remote::protocol::RemoteTarget::LinuxX64 => "x86_64-unknown-linux-gnu",
        made_remote::protocol::RemoteTarget::LinuxArm64 => "aarch64-unknown-linux-gnu",
        made_remote::protocol::RemoteTarget::MacosArm64 => "aarch64-apple-darwin",
    }
}

/// This computer's host name, read once off the UI thread. `None` until the
/// read finishes or when it fails; the screen then shows `This computer`.
pub fn local_host_name() -> Option<String> {
    static NAME: std::sync::OnceLock<Mutex<Option<String>>> = std::sync::OnceLock::new();
    let cell = NAME.get_or_init(|| {
        let wake = crate::wake::ambient();
        let _ = thread::Builder::new()
            .name("made-host-name".to_owned())
            .spawn(move || {
                let name = std::env::var("COMPUTERNAME")
                    .ok()
                    .or_else(|| {
                        std::process::Command::new("hostname")
                            .stdin(std::process::Stdio::null())
                            .stderr(std::process::Stdio::null())
                            .output()
                            .ok()
                            .filter(|output| output.status.success())
                            .and_then(|output| String::from_utf8(output.stdout).ok())
                    })
                    .map(|name| name.trim().to_owned())
                    .filter(|name| !name.is_empty());
                if let Some(cell) = NAME.get() {
                    if let Ok(mut slot) = cell.lock() {
                        *slot = name;
                    }
                }
                wake.wake();
            });
        Mutex::new(None)
    });
    cell.lock().ok().and_then(|name| name.clone())
}

impl AppModel {
    /// The Open workspace screen model while the screen is shown.
    pub fn open_workspace(&self) -> Option<&OpenWorkspace> {
        self.screen.as_ref().map(|screen| &screen.model)
    }

    /// Build the screen when the picker surface shows, drop it (ending any
    /// browse grant) when it closes, and bring its model up to date. Never
    /// blocks: git and SSH work runs elsewhere and is only polled here.
    pub(crate) fn sync_screen(&mut self, ctx: &egui::Context) {
        self.wake.bind(ctx);
        self.sync_draft();
        if !self.is_picker() {
            if let Some(mut screen) = self.screen.take() {
                end_remote(&mut screen);
                self.session_delete.dismiss();
            }
            return;
        }
        if self.screen.is_none() {
            let Some(picker) = self.launch.picker() else {
                return;
            };
            let start = picker.current_dir().to_path_buf();
            let hosts = self
                .ssh
                .as_ref()
                .map(|registry| registry.screen_hosts())
                .unwrap_or_default();
            let active = self
                .workbench()
                .map(|workbench| match workbench.remote_authority() {
                    Some(id) => HostId::Ssh(id),
                    None => HostId::Local,
                });
            let model = OpenWorkspace::new(self.integrations, hosts, active, start);
            self.screen = Some(Screen {
                model,
                worktree_delete: WorktreeDelete::default(),
                worktree_create: WorktreeCreate::default(),
                git: crate::worktree::WorktreeReads::with_wake(
                    crate::worktree::GitRunner::from_env(),
                    self.wake.clone(),
                ),
                address_error: None,
                address_offline: false,
                address_check: None,
                remote: None,
                remote_tree: RemoteTree::default(),
                prompt: None,
                form: None,
                removal: None,
                notice: None,
                launch_error: None,
                tested: None,
                passed: None,
                failure_dismissed: false,
                dismissed: Default::default(),
                rows: (None, Arc::new(Vec::new())),
                picker_key: None,
                sessions: RecentSessions::new(self.integrations),
                sessions_shown: false,
                session_read: None,
                local_active: None,
                server_active: Default::default(),
                server_active_due: None,
                resuming: None,
                server_home: None,
            });
            let selected = self
                .screen
                .as_ref()
                .map(|screen| screen.model.selected_host());
            if let Some(selected @ HostId::Ssh(_)) = selected {
                self.start_remote(selected);
            }
        }
        self.mirror_local_picker();
        self.refresh_host_states();
        self.pump_remote();
        self.sync_sessions();
        self.sync_active(ctx);
        self.poll_session_delete();
        self.poll_worktree_delete();
        self.poll_worktree_create();
        let Some(screen) = self.screen.as_mut() else {
            return;
        };
        if let Some(request) = screen.model.sync() {
            match request.host {
                HostId::Local => screen.git.request(request.generation, request.target),
                HostId::Ssh(_) => {
                    if let (
                        Some(RemoteSession {
                            link: RemoteLink::Browsing(connection),
                            ..
                        }),
                        Some(target),
                    ) = (screen.remote.as_mut(), remote_path(&request.target))
                    {
                        let _ = connection.browse_mut().read_git(request.generation, target);
                    }
                }
            }
        }
        for update in screen.git.poll() {
            match update {
                crate::worktree::WorktreeReadUpdate::Target { generation, state } => {
                    screen.model.apply_git(generation, state);
                }
                crate::worktree::WorktreeReadUpdate::Counts {
                    generation,
                    path,
                    counts,
                } => {
                    screen.model.apply_counts(generation, &path, counts);
                }
            }
        }
        // A prompt that arrived while pumping gets its own draft.
        self.sync_draft();
    }

    /// Keep the screen's Local tree equal to the launch picker, which the
    /// tree's keyboard and pointer actions drive.
    fn mirror_local_picker(&mut self) {
        let (Some(screen), Some(picker)) = (self.screen.as_mut(), self.launch.picker()) else {
            return;
        };
        if screen.model.selected_host() != HostId::Local {
            return;
        }
        let key = picker_key(picker);
        if screen.picker_key.as_ref() == Some(&key) {
            return;
        }
        if let Some(local) = screen.model.local_picker_mut() {
            *local = picker.clone();
        }
        screen.picker_key = Some(key);
    }

    fn refresh_host_states(&mut self) {
        let Some(screen) = self.screen.as_mut() else {
            return;
        };
        if !matches!(
            screen.remote.as_ref().map(|session| &session.link),
            Some(RemoteLink::Stopped(HostConnection::Failed(_)))
        ) {
            screen.failure_dismissed = false;
        }
        let current = ScreenNotice::ALL.map(|kind| self.screen_notice_text(kind));
        if let Some(screen) = self.screen.as_mut() {
            for (dismissed, current) in screen.dismissed.iter_mut().zip(current) {
                if current.is_none() {
                    *dismissed = None;
                }
            }
        }
        let Some(screen) = self.screen.as_mut() else {
            return;
        };
        screen
            .model
            .set_detected(HostId::Local, self.compatible_tuis.clone());
        let Ok(registry) = self.ssh.as_ref() else {
            return;
        };
        for server in registry.servers() {
            let id = server.id();
            if let crate::ssh_servers::ProbeState::Complete(_) = registry.probe_state(id) {
                let found = self
                    .integrations
                    .iter()
                    .copied()
                    .filter(|tui| {
                        registry.can_launch_target(crate::remote_workspace::remote_launch_target(
                            LaunchKind::Tui(*tui),
                            id,
                        ))
                    })
                    .collect();
                screen.model.set_detected(HostId::Ssh(id), found);
            }
            let state = match (&screen.remote, registry.probe_state(id)) {
                (Some(session), _) if session.id == id => match &session.link {
                    RemoteLink::Probing => {
                        if self
                            .ssh_card
                            .as_ref()
                            .filter(|card| card.is_probe())
                            .is_some_and(|card| {
                                matches!(
                                    crate::remote_session::classify_prompt(&card.prompt().text),
                                    crate::remote_session::SshPromptClass::UnknownHost { .. }
                                )
                            })
                        {
                            HostConnection::HostKeyApprovalNeeded
                        } else {
                            HostConnection::Connecting
                        }
                    }
                    RemoteLink::Consent { .. } | RemoteLink::Staging { .. } => {
                        HostConnection::Connecting
                    }
                    RemoteLink::Browsing(connection) => {
                        if connection.browse().phase() == crate::remote_workspace::BrowsePhase::Open
                        {
                            HostConnection::Connected
                        } else {
                            HostConnection::Connecting
                        }
                    }
                    RemoteLink::Stopped(state) => state.clone(),
                },
                (_, crate::ssh_servers::ProbeState::Running(_)) => HostConnection::Connecting,
                (_, crate::ssh_servers::ProbeState::Failed(code)) => HostConnection::Failed(
                    crate::ssh_servers::probe_failure_detail(code).to_owned(),
                ),
                (_, crate::ssh_servers::ProbeState::Cancelled) => {
                    HostConnection::AuthenticationCancelled
                }
                (_, crate::ssh_servers::ProbeState::Complete(_)) if screen.passed == Some(id) => {
                    HostConnection::Connected
                }
                _ => HostConnection::NotConnected,
            };
            screen.model.set_connection(id, state);
        }
    }

    /// Host bar entries in display order, without `+ Add host`.
    pub fn screen_hosts(&self) -> Vec<ScreenHost> {
        let Some(screen) = self.screen.as_ref() else {
            return Vec::new();
        };
        let entries = self
            .ssh
            .as_ref()
            .map(|registry| registry.host_entries())
            .unwrap_or_default();
        screen
            .model
            .host_buttons()
            .into_iter()
            .filter_map(|button| match button {
                HostButton::Host(HostId::Local) => Some(ScreenHost {
                    id: HostId::Local,
                    name: "Local".to_owned(),
                    address: local_host_name().unwrap_or_else(|| "This computer".to_owned()),
                    detected: (self.compatible_tui_receiver.is_none())
                        .then(|| self.compatible_tuis.clone()),
                    connection: None,
                }),
                HostButton::Host(HostId::Ssh(id)) => {
                    let entry = entries.iter().find(|entry| entry.id == id)?;
                    let detected = self.ssh.as_ref().ok().and_then(|registry| {
                        matches!(
                            registry.probe_state(id),
                            crate::ssh_servers::ProbeState::Complete(_)
                        )
                        .then(|| {
                            self.integrations
                                .iter()
                                .copied()
                                .filter(|tui| {
                                    registry.can_launch_target(
                                        crate::remote_workspace::remote_launch_target(
                                            LaunchKind::Tui(*tui),
                                            id,
                                        ),
                                    )
                                })
                                .collect()
                        })
                    });
                    Some(ScreenHost {
                        id: HostId::Ssh(id),
                        name: entry.name.clone(),
                        address: entry.address.clone(),
                        detected,
                        connection: Some(screen.model.connection(id)),
                    })
                }
                HostButton::AddHost => None,
            })
            .collect()
    }

    /// Select a host: navigation resets to its start folder and an SSH host
    /// starts connecting for browsing only.
    pub fn screen_select_host(&mut self, host: HostId) {
        let Some(screen) = self.screen.as_mut() else {
            return;
        };
        if screen.model.selected_host() == host {
            return;
        }
        if !screen.model.select_host(host) {
            return;
        }
        end_remote(screen);
        screen.remote_tree.reset();
        screen.address_error = None;
        screen.notice = None;
        screen.failure_dismissed = false;
        // A host change clears the previous host's test report.
        self.ssh_notice = None;
        screen.launch_error = None;
        screen.resuming = None;
        screen.picker_key = None;
        match host {
            HostId::Local => {
                if let (Some(local), Some(picker)) =
                    (screen.model.local_picker(), self.launch.picker_mut())
                {
                    *picker = local.clone();
                }
            }
            HostId::Ssh(_) => self.start_remote(host),
        }
    }

    fn start_remote(&mut self, host: HostId) {
        let HostId::Ssh(id) = host else {
            return;
        };
        self.ssh_selected = Some(id);
        let complete = self
            .ssh
            .as_ref()
            .ok()
            .and_then(|registry| match registry.probe_state(id) {
                crate::ssh_servers::ProbeState::Complete(capabilities) => {
                    Some(remote_target_triple(&capabilities.target).to_owned())
                }
                _ => None,
            });
        let link = match complete {
            Some(target) => self.consent_link(id, target),
            None => match self.test_selected_ssh_server() {
                Ok(()) => RemoteLink::Probing,
                Err(error) => RemoteLink::Stopped(HostConnection::Failed(error)),
            },
        };
        let secret = self.attempt_secret(id);
        if let Some(screen) = self.screen.as_mut() {
            screen.remote = Some(RemoteSession {
                id,
                link,
                helper: None,
                secret,
            });
        }
    }

    /// Password handling for a new attempt to the saved record `id` as it is
    /// now.
    fn attempt_secret(&self, id: AuthorityId) -> crate::credential_cache::AttemptSecret {
        self.ssh
            .as_ref()
            .ok()
            .and_then(|registry| registry.snapshot(id).ok())
            .map(|snapshot| {
                crate::credential_cache::AttemptSecret::new(crate::credential_cache::CacheKey::new(
                    id,
                    snapshot.server().metadata(),
                ))
            })
            .unwrap_or_default()
    }

    fn consent_link(&mut self, id: AuthorityId, target: String) -> RemoteLink {
        let consented = self.ssh.as_ref().ok().is_some_and(|registry| {
            registry
                .snapshot(id)
                .is_ok_and(|snapshot| snapshot.server().allows_provision(APP_VERSION))
        });
        match crate::remote_workspace::browse_consent(consented, None) {
            crate::remote_workspace::BrowseConsent::Proceed => self.stage_link(id, target),
            crate::remote_workspace::BrowseConsent::Ask => RemoteLink::Consent { target },
            crate::remote_workspace::BrowseConsent::Refused(reason) => {
                if let Some(screen) = self.screen.as_mut() {
                    screen.notice = Some(reason.to_owned());
                }
                RemoteLink::Stopped(HostConnection::NotConnected)
            }
        }
    }

    fn stage_link(&mut self, id: AuthorityId, target: String) -> RemoteLink {
        let Ok(snapshot) = self
            .ssh
            .as_ref()
            .map_err(|_| ())
            .and_then(|registry| registry.snapshot(id).map_err(|_| ()))
        else {
            return RemoteLink::Stopped(HostConnection::NotConnected);
        };
        let metadata = snapshot.server().metadata().clone();
        if self.screen_staged.contains(&id) {
            return self.browse_link(id, &metadata, &target);
        }
        RemoteLink::Staging {
            attempt: self.spawn_stage(metadata, target.clone()),
            target,
        }
    }

    fn browse_link(
        &mut self,
        id: AuthorityId,
        metadata: &ServerMetadata,
        target: &str,
    ) -> RemoteLink {
        self.screen_epoch = self.screen_epoch.wrapping_add(1);
        let browse = match crate::remote_workspace::RemoteBrowse::open(id, self.screen_epoch) {
            Ok(browse) => browse,
            Err(_) => {
                return RemoteLink::Stopped(HostConnection::Failed(
                    "Could not start browsing.".to_owned(),
                ))
            }
        };
        match self.connect_browse(metadata, target, browse) {
            Ok(connection) => RemoteLink::Browsing(Box::new(connection)),
            Err(error) => RemoteLink::Stopped(HostConnection::Failed(error.detail)),
        }
    }

    /// Whether the selected SSH host waits for the staging consent.
    pub fn screen_consent_pending(&self) -> bool {
        self.screen.as_ref().is_some_and(|screen| {
            matches!(
                screen.remote.as_ref().map(|session| &session.link),
                Some(RemoteLink::Consent { .. })
            )
        })
    }

    /// Answer the staging consent. Refusal writes nothing and shows the
    /// reason in the folder area; the host stays listed and selectable.
    pub fn screen_answer_consent(&mut self, approve: bool) {
        let Some((id, target)) = self.screen.as_ref().and_then(|screen| {
            let session = screen.remote.as_ref()?;
            match &session.link {
                RemoteLink::Consent { target } => Some((session.id, target.clone())),
                _ => None,
            }
        }) else {
            return;
        };
        let link = match crate::remote_workspace::browse_consent(false, Some(approve)) {
            crate::remote_workspace::BrowseConsent::Proceed => {
                let saved = self
                    .ssh
                    .as_mut()
                    .map_err(|error| error.clone())
                    .and_then(|registry| {
                        registry
                            .set_consent(id, Some(APP_VERSION.to_owned()))
                            .map_err(|error| error.to_string())
                    });
                match saved {
                    Ok(()) => self.stage_link(id, target),
                    Err(error) => RemoteLink::Stopped(HostConnection::Failed(error)),
                }
            }
            crate::remote_workspace::BrowseConsent::Refused(reason) => {
                if let Some(screen) = self.screen.as_mut() {
                    screen.notice = Some(reason.to_owned());
                }
                RemoteLink::Stopped(HostConnection::NotConnected)
            }
            crate::remote_workspace::BrowseConsent::Ask => RemoteLink::Consent { target },
        };
        if let Some(session) = self
            .screen
            .as_mut()
            .and_then(|screen| screen.remote.as_mut())
        {
            session.link = link;
            session.helper = (!approve).then_some(HelperProblem::Missing);
        }
    }

    fn pump_remote(&mut self) {
        let Some((id, phase)) = self.screen.as_ref().and_then(|screen| {
            let session = screen.remote.as_ref()?;
            Some((
                session.id,
                match &session.link {
                    RemoteLink::Probing => 0,
                    RemoteLink::Staging { .. } => 1,
                    RemoteLink::Browsing(_) => 2,
                    RemoteLink::Consent { .. } | RemoteLink::Stopped(_) => 3,
                },
            ))
        }) else {
            return;
        };
        match phase {
            0 => {
                let state = self
                    .ssh
                    .as_ref()
                    .ok()
                    .map(|registry| registry.probe_state(id));
                let next = match state {
                    Some(crate::ssh_servers::ProbeState::Complete(capabilities)) => {
                        Some(self.consent_link(
                            id,
                            remote_target_triple(&capabilities.target).to_owned(),
                        ))
                    }
                    Some(crate::ssh_servers::ProbeState::Failed(code)) => {
                        Some(RemoteLink::Stopped(HostConnection::Failed(
                            self.ssh_notice.clone().unwrap_or_else(|| {
                                crate::ssh_servers::probe_failure_detail(code).to_owned()
                            }),
                        )))
                    }
                    Some(crate::ssh_servers::ProbeState::Cancelled) | None => {
                        Some(RemoteLink::Stopped(HostConnection::AuthenticationCancelled))
                    }
                    _ => None,
                };
                if let Some(next) = next {
                    if let Some(session) = self
                        .screen
                        .as_mut()
                        .and_then(|screen| screen.remote.as_mut())
                    {
                        session.link = next;
                    }
                }
            }
            1 => self.pump_stage(id),
            2 => self.pump_browse(),
            _ => {}
        }
    }

    fn pump_stage(&mut self, id: AuthorityId) {
        let Some(screen) = self.screen.as_mut() else {
            return;
        };
        let Some(RemoteSession {
            link: RemoteLink::Staging { attempt, target },
            secret,
            ..
        }) = screen.remote.as_mut()
        else {
            return;
        };
        if screen.prompt.is_none() {
            if let Some(prompt) = attempt.poll_prompt() {
                if let Some(answer) = secret.on_prompt(&prompt) {
                    attempt.answer(prompt.id, Some(answer));
                } else {
                    screen.prompt = Some((prompt, PromptOwner::Stage));
                }
            }
        }
        let Some(result) = attempt.poll() else {
            return;
        };
        let target = target.clone();
        screen.prompt = None;
        match result {
            Ok(()) => {
                secret.authenticated();
                self.screen_staged.push(id);
                let metadata = self
                    .ssh
                    .as_ref()
                    .ok()
                    .and_then(|registry| registry.snapshot(id).ok())
                    .map(|snapshot| snapshot.server().metadata().clone());
                let link = match metadata {
                    Some(metadata) => self.browse_link(id, &metadata, &target),
                    None => RemoteLink::Stopped(HostConnection::NotConnected),
                };
                let secret = self.attempt_secret(id);
                if let Some(session) = self
                    .screen
                    .as_mut()
                    .and_then(|screen| screen.remote.as_mut())
                {
                    session.link = link;
                    session.secret = secret;
                }
            }
            Err(error) => {
                secret.failed(Some(error.class));
                let state = match error.class {
                    crate::remote_session::SshFailureClass::Cancelled => {
                        HostConnection::AuthenticationCancelled
                    }
                    crate::remote_session::SshFailureClass::ChangedHostKey => {
                        self.ssh_host_key_changed = true;
                        self.ssh_notice = Some(error.detail.clone());
                        HostConnection::Failed(error.detail)
                    }
                    _ => HostConnection::Failed(error.detail),
                };
                use crate::remote_session::SshFailureClass as Class;
                let helper = match error.class {
                    Class::UpdateRequired => Some(HelperProblem::Outdated),
                    Class::MissingCapability | Class::Other => Some(HelperProblem::Missing),
                    _ => None,
                };
                if let Some(session) = screen.remote.as_mut() {
                    session.link = RemoteLink::Stopped(state);
                    session.helper = helper;
                }
            }
        }
    }

    fn pump_browse(&mut self) {
        let tabs = self.workspaces.iter();
        let own: Vec<TabCapability> = tabs
            .filter_map(|(_, workbench)| workbench.remote_session().cloned())
            .collect();
        let Some(screen) = self.screen.as_mut() else {
            return;
        };
        let Some(RemoteSession {
            id,
            link: RemoteLink::Browsing(connection),
            secret,
            ..
        }) = screen.remote.as_mut()
        else {
            return;
        };
        let id = *id;
        if screen.prompt.is_none() {
            if let Some(prompt) = connection.poll_prompt() {
                if let Some(answer) = secret.on_prompt(&prompt) {
                    let _ = connection.answer_prompt(prompt.id, Some(answer));
                } else {
                    screen.prompt = Some((prompt, PromptOwner::Browse));
                }
            }
        }
        let now = Instant::now();
        let events = connection.pump(now);
        let ended = connection.browse().phase() == crate::remote_workspace::BrowsePhase::Ended;
        let end_failure = connection.end_failure();
        // The stream wakes the window when data arrives. What it cannot
        // announce: data the pump's budget left queued, a frame it could not
        // write yet, and a request's timeout.
        if !ended {
            if connection.wants_pump() {
                self.wake
                    .wake_after(crate::metrics::ACTIVE_REPAINT_INTERVAL);
            }
            if let Some(deadline) = connection.next_deadline() {
                self.wake
                    .wake_after(deadline.saturating_duration_since(now));
            }
        }
        let mut new_root: Option<RemotePath> = None;
        let mut launch: Option<(LaunchKind, RemotePath)> = None;
        let mut removed = None;
        let mut added = None;
        let mut resumed = None;
        let mut session_deleted = None;
        let mut authenticated = false;
        for event in events {
            use crate::remote_workspace::BrowseEvent;
            match event {
                BrowseEvent::Opened { home } => {
                    authenticated = true;
                    screen.server_home.clone_from(&home);
                    let home = home.as_ref().and_then(crate::open_workspace::remote_key);
                    if let Err(reason) = screen.model.apply_remote_home(home) {
                        screen.notice = Some(reason.to_owned());
                    }
                    new_root = screen.model.remote_root().and_then(remote_path);
                    // A git read asked for before the grant opened was dropped.
                    screen.model.invalidate_git();
                }
                BrowseEvent::Listed {
                    path,
                    folders,
                    truncated,
                } => apply_listing(screen, path, folders, truncated),
                BrowseEvent::ListFailed { path } => {
                    if let Some(row) = screen
                        .remote_tree
                        .rows
                        .iter_mut()
                        .find(|row| row.path == path)
                    {
                        row.expanding = false;
                    }
                    let root = screen.model.remote_root().and_then(remote_path);
                    screen.remote_tree.error = Some(if root.as_ref() == Some(&path) {
                        "This folder could not be listed on the server.".to_owned()
                    } else {
                        "A folder could not be read; it stays collapsed.".to_owned()
                    });
                }
                BrowseEvent::AddressChecked { requested, result } => {
                    // Only the latest address the user is still waiting on applies.
                    if screen.address_check.as_ref() != Some(&requested) {
                        continue;
                    }
                    screen.address_check = None;
                    match result {
                        Ok(path) => {
                            if let Some(key) = crate::open_workspace::remote_key(&path) {
                                screen.model.set_remote_root(key);
                                screen.remote_tree.reset();
                                screen.address_error = None;
                                new_root = Some(path);
                            }
                        }
                        Err(error) => screen.address_error = Some(error),
                    }
                }
                BrowseEvent::LaunchChecked {
                    kind,
                    requested,
                    result,
                } => match revalidated_launch(&screen.model, kind, requested, result) {
                    LaunchCheck::Stale => {}
                    LaunchCheck::Launch(path) => launch = Some((kind, path)),
                    LaunchCheck::Failed(error) => screen.launch_error = Some(error),
                },
                BrowseEvent::Git { generation, state } => {
                    screen.model.apply_git(generation, state);
                }
                BrowseEvent::Counts {
                    generation,
                    path,
                    counts,
                } => {
                    screen.model.apply_counts(generation, &path, counts);
                }
                BrowseEvent::WorktreeRemoved { path, outcome } => removed = Some((path, outcome)),
                BrowseEvent::Branches { path, read } => {
                    let current = crate::open_workspace::remote_key(&path).and_then(|path| {
                        screen
                            .worktree_create
                            .form
                            .as_ref()
                            .filter(|(host, at)| *host == HostId::Ssh(id) && *at == path)
                    });
                    if current.is_some() {
                        apply_worktree_branches(screen, read);
                    }
                }
                BrowseEvent::WorktreeAdded { name, outcome } => added = Some((name, outcome)),
                BrowseEvent::Sessions { list } => {
                    screen
                        .sessions
                        .apply(list, crate::recent_sessions::now_ms());
                }
                BrowseEvent::ActiveSessions { program, list } => {
                    screen.server_active_due =
                        Some(Instant::now() + crate::recent_sessions::ACTIVE_INTERVAL);
                    let now = crate::recent_sessions::now_ms();
                    let list =
                        list.unwrap_or_else(|| crate::recent_sessions::no_answer(program, now));
                    if let Some(list) = screen.server_active.settle(program, list) {
                        screen.sessions.apply_active(list, now);
                    }
                }
                BrowseEvent::KeptSessions { list } => {
                    screen.server_active_due =
                        Some(Instant::now() + crate::recent_sessions::ACTIVE_INTERVAL);
                    if let Some(mut list) = list {
                        // One that a tab lost for a moment is still its own.
                        let own = |tab: &TabCapability| own.iter().any(|it| it == tab);
                        list.sessions.retain(|kept| !own(&kept.tab));
                        let now = crate::recent_sessions::now_ms();
                        screen.sessions.apply_kept(list, now);
                    }
                }
                BrowseEvent::ResumeChecked {
                    program,
                    id: session,
                    path,
                    result,
                } => {
                    let key = SessionKey::of(program, session);
                    // Only the session the user is still waiting for opens.
                    if let Some((key, attach)) =
                        screen.resuming.take_if(|(waiting, _)| *waiting == key)
                    {
                        resumed = Some((key, attach, path, result));
                    }
                }
                BrowseEvent::SessionDeleted {
                    program,
                    id: session,
                    outcome,
                } => {
                    let key = SessionKey::of(program, session);
                    session_deleted = Some((key, outcome));
                }
                BrowseEvent::KeptEnded { key, ended } => {
                    let outcome = if ended {
                        SessionDeletion::Deleted
                    } else {
                        SessionDeletion::NotStopped
                    };
                    session_deleted = Some((key, outcome));
                }
                BrowseEvent::Ended => {}
            }
        }
        if let Some(session) = screen.remote.as_mut() {
            if authenticated {
                session.secret.authenticated();
            }
            if ended {
                // The version stored there may be gone: another computer with a
                // newer Made removes it. The next try stores it again.
                self.screen_staged.retain(|staged| *staged != id);
                screen.resuming = None;
                session.secret.failed(end_failure);
                if screen
                    .prompt
                    .as_ref()
                    .is_some_and(|(_, owner)| *owner == PromptOwner::Browse)
                {
                    screen.prompt = None;
                }
                let state = match end_failure {
                    Some(class @ crate::remote_session::SshFailureClass::ChangedHostKey) => {
                        self.ssh_host_key_changed = true;
                        self.ssh_selected = Some(id);
                        self.ssh_notice = Some(class.detail().to_owned());
                        HostConnection::Failed(class.detail().to_owned())
                    }
                    _ => HostConnection::Failed(
                        "The browse connection to this server ended. Select the host again to reconnect."
                            .to_owned(),
                    ),
                };
                session.link = RemoteLink::Stopped(state);
            } else if let (Some(root), RemoteLink::Browsing(connection)) =
                (new_root, &mut session.link)
            {
                connection.browse_mut().set_root(root.clone());
                let _ = connection.browse_mut().list(root);
            }
        }
        if let Some((path, outcome)) = removed {
            if let Some(path) = crate::open_workspace::remote_key(&path) {
                self.finish_worktree_delete(HostId::Ssh(id), &path, &outcome);
            }
        }
        if let Some((name, outcome)) = added {
            self.finish_worktree_create(HostId::Ssh(id), &name, &outcome);
        }
        if let Some((key, attach, path, result)) = resumed {
            self.finish_remote_resume(id, key, attach, path, result);
        }
        if let Some((key, outcome)) = session_deleted {
            self.finish_session_delete(HostId::Ssh(id), &key, outcome);
        }
        if let Some((kind, path)) = launch {
            let target = crate::remote_workspace::remote_launch_target(kind, id);
            if let Err(error) = self.begin_remote_workspace_in(target, path) {
                if let Some(screen) = self.screen.as_mut() {
                    screen.launch_error = Some(error);
                }
            }
        }
    }

    /// Keep the sessions side on the selected host: what that host can list,
    /// the read that is due, and the answer of a local one.
    fn sync_sessions(&mut self) {
        let Some(screen) = self.screen.as_ref() else {
            return;
        };
        let host = screen.model.selected_host();
        let availability = self.session_availability(screen, host);
        let Some(screen) = self.screen.as_mut() else {
            return;
        };
        screen.sessions.follow(host, availability);
        if !screen.sessions.is_reading() {
            // The read this answers was for another host.
            screen.session_read = None;
        }
        if let Some(receiver) = screen.session_read.as_ref() {
            let answer = match receiver.try_recv() {
                Ok(list) => Some(Some(list)),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some(None),
            };
            if let Some(list) = answer {
                screen.session_read = None;
                screen
                    .sessions
                    .apply(list, crate::recent_sessions::now_ms());
            }
        }
        let Some(programs) = screen.sessions.take_read() else {
            return;
        };
        let started = match host {
            HostId::Local if self.held_sessions.is_some() => {
                screen
                    .sessions
                    .apply(self.held_sessions.clone(), crate::recent_sessions::now_ms());
                true
            }
            HostId::Local => {
                screen.session_read = crate::recent_sessions::spawn_local_read(
                    programs,
                    self.modes.clone(),
                    self.wake.clone(),
                );
                screen.session_read.is_some()
            }
            HostId::Ssh(_) => match screen.remote.as_mut().map(|session| &mut session.link) {
                Some(RemoteLink::Browsing(connection)) => {
                    let chats = self.modes.on(authority_of(host)).begun();
                    connection
                        .browse_mut()
                        .read_sessions_with_chats(programs, chats.into_iter().collect())
                        .is_ok()
                }
                _ => false,
            },
        };
        if !started {
            screen
                .sessions
                .apply(None, crate::recent_sessions::now_ms());
        }
    }

    /// Keep the active sessions of the selected host: those of its tabs at
    /// once, and what its programs report, asked again and again while the
    /// window can be seen.
    fn sync_active(&mut self, ctx: &egui::Context) {
        let Some(host) = self
            .screen
            .as_ref()
            .map(|screen| screen.model.selected_host())
        else {
            return;
        };
        let tabs = self.tab_sessions(host);
        let shown = ctx.input(|input| input.viewport().visible().unwrap_or(true));
        let Some(screen) = self.screen.as_mut() else {
            return;
        };
        let programs = match screen.sessions.availability(host) {
            Some(Availability::Ready(programs)) => programs.clone(),
            // A terminal may go on on a host that has no agent.
            Some(Availability::NoAgents) => Vec::new(),
            _ => {
                screen.local_active = None;
                screen.server_active = Default::default();
                screen.server_active_due = None;
                return;
            }
        };
        screen.sessions.set_tabs(tabs);
        screen
            .sessions
            .hold_question(self.session_delete.confirming.is_some());
        let asked = screen.sessions.take_active_request();
        let now = crate::recent_sessions::now_ms();
        match host {
            HostId::Local if programs.is_empty() => {
                screen.local_active = None;
                screen.server_active = Default::default();
                screen.server_active_due = None;
            }
            HostId::Local => {
                screen.server_active = Default::default();
                screen.server_active_due = None;
                if let Some(held) = &self.held_active {
                    if asked {
                        screen.sessions.apply_active(held.clone(), now);
                        screen.sessions.end_active_round();
                    }
                    return;
                }
                if self.held_sessions.is_some() {
                    return;
                }
                match &screen.local_active {
                    Some(active) if active.programs == programs => {
                        if asked {
                            active.ask_now();
                        }
                        active.show(shown);
                        if let Some((list, whole)) = active.take() {
                            screen.sessions.apply_active(list, now);
                            if whole {
                                screen.sessions.end_active_round();
                            }
                        }
                    }
                    _ => {
                        screen.local_active = crate::recent_sessions::LocalActive::start(
                            self.integrations,
                            programs,
                            crate::recent_sessions::ACTIVE_INTERVAL,
                            self.wake.clone(),
                        );
                    }
                }
            }
            HostId::Ssh(_) => {
                screen.local_active = None;
                let Some(RemoteLink::Browsing(connection)) =
                    screen.remote.as_mut().map(|session| &mut session.link)
                else {
                    return;
                };
                if connection.browse_mut().is_reading_active() {
                    return;
                }
                if screen.server_active_due.is_some() && !asked {
                    screen.sessions.end_active_round();
                }
                if !shown {
                    return;
                }
                let at = Instant::now();
                match screen.server_active_due {
                    Some(due) if due > at && !asked => self.wake.wake_after(due - at),
                    _ => {
                        let _ = connection.browse_mut().read_active(&programs);
                    }
                }
            }
        }
    }

    /// The sessions the tabs of `host` have open.
    fn tab_sessions(&self, host: HostId) -> Vec<TabSession> {
        let mut found: Vec<TabSession> = Vec::new();
        for (tab, workbench) in &self.workspaces {
            if workbench.remote_authority() != authority_of(host) {
                continue;
            }
            let directory = || {
                workbench
                    .remote_cwd_label()
                    .unwrap_or_else(|| workbench.shell_cwd().display().to_string())
            };
            let hidden = self.background.iter().any(|(id, _)| id == tab);
            // The list is the only way back to a tab in the background.
            let nameless = workbench
                .agent_program()
                .filter(|program| hidden && workbench.open_session(*program).is_none());
            if let Some(program) = nameless {
                let (activity, title) = crate::ui::tab_session_state(workbench, program);
                found.push(TabSession {
                    key: SessionKey::of_tab(Some(program), *tab),
                    status: activity.map(ActiveStatus::from),
                    attached: false,
                    hidden,
                    title: title.or_else(|| Some("New session".to_owned())),
                    directory: directory(),
                });
            }
            if hidden && workbench.is_plain_shell() {
                let runs = workbench.runs_command();
                found.push(TabSession {
                    key: SessionKey::of_tab(None, *tab),
                    status: Some([ActiveStatus::Idle, ActiveStatus::Running][usize::from(runs)]),
                    attached: false,
                    hidden,
                    title: Some(crate::ui::workspace_tab_label(workbench)),
                    directory: directory(),
                });
            }
            for program in self
                .integrations
                .iter()
                .filter_map(|tui| tui.session_program())
            {
                let Some(id) = workbench.open_session(program) else {
                    continue;
                };
                let (activity, title) = crate::ui::tab_session_state(workbench, program);
                let attached = workbench.attached_to(&id);
                let key = SessionKey::of(program, id);
                if found.iter().any(|tab| tab.key == key) {
                    continue;
                }
                found.push(TabSession {
                    key,
                    status: activity.map(ActiveStatus::from),
                    attached,
                    hidden,
                    title,
                    directory: directory(),
                });
            }
        }
        found
    }

    fn session_availability(&self, screen: &Screen, host: HostId) -> Availability {
        let ready = |found: Vec<SessionProgram>| {
            if found.is_empty() && !screen.sessions.has_kept() {
                Availability::NoAgents
            } else {
                Availability::Ready(found)
            }
        };
        let id = match host {
            HostId::Local if self.compatible_tui_receiver.is_some() => {
                return Availability::Detecting
            }
            HostId::Local => {
                return ready(
                    self.compatible_tuis
                        .iter()
                        .filter_map(|tui| tui.session_program())
                        .collect(),
                )
            }
            HostId::Ssh(id) => id,
        };
        let Some(session) = screen.remote.as_ref() else {
            return Availability::NotConnected;
        };
        match &session.link {
            RemoteLink::Probing | RemoteLink::Staging { .. } => Availability::Connecting,
            RemoteLink::Consent { .. } => Availability::NeedsHelper,
            RemoteLink::Stopped(_) => match session.helper {
                Some(HelperProblem::Missing) => Availability::NeedsHelper,
                Some(HelperProblem::Outdated) => Availability::UpdateHelper,
                None => Availability::NotConnected,
            },
            RemoteLink::Browsing(connection)
                if connection.browse().phase() != crate::remote_workspace::BrowsePhase::Open =>
            {
                Availability::Connecting
            }
            RemoteLink::Browsing(_) => {
                let Ok(registry) = self.ssh.as_ref() else {
                    return Availability::NotConnected;
                };
                // A new test of the connected host forgets its programs until
                // it completes; what was found before still holds.
                let state = registry.probe_state(id);
                if !matches!(state, crate::ssh_servers::ProbeState::Complete(_)) {
                    return match screen.sessions.availability(host) {
                        Some(known @ (Availability::Ready(_) | Availability::NoAgents)) => {
                            known.clone()
                        }
                        _ if matches!(state, crate::ssh_servers::ProbeState::Running(_)) => {
                            Availability::Detecting
                        }
                        _ => Availability::NotConnected,
                    };
                }
                ready(
                    self.integrations
                        .iter()
                        .filter(|tui| {
                            registry.can_launch_target(
                                crate::remote_workspace::remote_launch_target(
                                    LaunchKind::Tui(**tui),
                                    id,
                                ),
                            )
                        })
                        .filter_map(|tui| tui.session_program())
                        .collect(),
                )
            }
        }
    }

    /// Show `list` as what this computer's programs report as active instead of
    /// asking them. Test-only seam, as [`Self::hold_local_sessions`].
    pub fn hold_active_sessions(&mut self, list: ActiveList) {
        self.held_active = Some(list);
        if let Some(screen) = self.screen.as_mut() {
            screen.sessions.refresh();
        }
    }

    /// Show `list` as this computer's sessions instead of reading its stores.
    ///
    /// Test-only seam: the product list comes from [`Self::sync_sessions`].
    pub fn hold_local_sessions(&mut self, list: SessionList) {
        self.held_sessions = Some(list);
        if let Some(screen) = self.screen.as_mut() {
            screen.sessions.refresh();
        }
    }

    /// The row whose session waits for the server's check, if one does.
    pub(crate) fn screen_session_opening(&self) -> Option<usize> {
        let screen = self.screen.as_ref()?;
        screen.sessions.index_of(&screen.resuming.as_ref()?.0)
    }

    /// The sessions side while the screen is shown.
    pub fn screen_sessions(&self) -> Option<&RecentSessions> {
        self.screen.as_ref().map(|screen| &screen.sessions)
    }

    /// The sessions side, to filter, select in or refresh it.
    pub fn screen_sessions_mut(&mut self) -> Option<&mut RecentSessions> {
        self.screen.as_mut().map(|screen| &mut screen.sessions)
    }

    /// Whether the selected host has a sessions side.
    pub fn screen_sessions_offered(&self) -> bool {
        self.screen
            .as_ref()
            .is_some_and(|screen| screen.sessions.is_offered())
    }

    /// How deleting a session stands, for the list that shows it.
    pub(crate) fn session_delete(&mut self) -> &mut SessionDelete {
        &mut self.session_delete
    }

    /// Ask for confirmation, in its row, to delete the session in row `index`.
    pub fn screen_ask_delete_session(&mut self, index: usize) -> bool {
        let Some(screen) = self.screen.as_mut() else {
            return false;
        };
        let Some(row) = screen.sessions.row(index).filter(|row| row.can_delete()) else {
            return false;
        };
        let (key, stops) = (row.key.clone(), row.active.is_some());
        if self.session_delete.is_busy() || screen.is_resuming(&key) {
            return false;
        }
        screen.launch_error = None;
        // Where the keyboard goes back to.
        screen.sessions.select(index);
        // One question at a time, so that Escape answers the one shown.
        screen.worktree_delete.confirming = None;
        self.session_delete.confirming = Some((screen.model.selected_host(), key));
        self.session_delete.stops = stops;
        self.session_delete.focus_pending = true;
        true
    }

    /// Whether a session row asks for confirmation.
    pub fn screen_session_confirming(&self) -> bool {
        self.session_delete.confirming.is_some()
    }

    /// Answer the confirmation in a session row.
    pub fn screen_answer_delete_session(&mut self, confirm: bool) {
        let Some(screen) = self.screen.as_mut() else {
            return;
        };
        let Some((host, key)) = self.session_delete.confirming.take() else {
            return;
        };
        self.session_delete.restore_focus = true;
        if !confirm || self.session_delete.is_busy() || screen.model.selected_host() != host {
            return;
        }
        let active = screen
            .sessions
            .index_of(&key)
            .and_then(|index| screen.sessions.row(index))
            .and_then(|row| row.active.clone());
        let stops = self.session_delete.stops;
        if let Err(error) = self.stop_and_delete(host, key, active, stops) {
            if let Some(screen) = self.screen.as_mut() {
                screen.launch_error = Some(error.to_owned());
            }
        }
    }

    /// Delete session `key` as the user confirmed, stopping it first by the
    /// means of what runs it. `stops` says whether the question told so.
    fn stop_and_delete(
        &mut self,
        host: HostId,
        key: SessionKey,
        active: Option<crate::recent_sessions::ActiveState>,
        stops: bool,
    ) -> Result<(), &'static str> {
        let Some(program) = key.program else {
            return self.end_terminal(host, key, active);
        };
        let background = active.as_ref().is_some_and(|active| active.background);
        let tab = self.session_tab(host, program, &key.id);
        if (active.is_some() || tab.is_some()) && !stops {
            return Err("Session not deleted: it is running.");
        }
        let Some(tab) = tab else {
            return match active {
                Some(_) if !background => Err("Session not deleted: it is running outside Made."),
                Some(_) => self.start_session_delete(host, key, DeletionStart::Background),
                None if host == HostId::Local && chat_ends(&self.modes, &key) => {
                    self.session_delete.chat_ends = true;
                    self.session_delete.running = Some((host, key));
                    Ok(())
                }
                None => self.start_session_delete(host, key, DeletionStart::Inactive),
            };
        };
        let Some(workbench) = self.workspace(tab) else {
            return Ok(());
        };
        if workbench.has_unsaved_edits() {
            return Err("Session not deleted: its tab has unsaved edits.");
        }
        if crate::ui::other_active_sessions(workbench, program, &key.id) > 0 {
            return Err("Session not deleted: another session is active in its tab.");
        }
        if background {
            self.start_session_delete(host, key, DeletionStart::Background)?;
            self.session_delete.tab = Some(tab);
            return Ok(());
        }
        let connected = match host {
            HostId::Local => true,
            HostId::Ssh(_) => self.screen.as_ref().is_some_and(|screen| {
                matches!(
                    screen.remote.as_ref().map(|session| &session.link),
                    Some(RemoteLink::Browsing(_))
                )
            }),
        };
        if !connected || !workbench.can_confirm_end() {
            return Err("Session not deleted: its server is not connected.");
        }
        match self.close_behind_screen(tab) {
            Some(ending) => {
                self.session_delete.ending = Some(ending);
                self.session_delete.running = Some((host, key));
                Ok(())
            }
            None if host == HostId::Local && chat_ends(&self.modes, &key) => {
                self.session_delete.chat_ends = true;
                self.session_delete.running = Some((host, key));
                Ok(())
            }
            None => self.start_session_delete(host, key, DeletionStart::TabClosed),
        }
    }

    /// End the terminal of row `key`, which goes on in the background.
    fn end_terminal(
        &mut self,
        host: HostId,
        key: SessionKey,
        active: Option<crate::recent_sessions::ActiveState>,
    ) -> Result<(), &'static str> {
        const OFFLINE: &str = "The server is not connected. The terminal goes on.";
        if let Some(tab) = key.tab() {
            let workbench = self.workspace(tab);
            if workbench.is_some_and(Workbench::has_unsaved_edits) {
                return Err("Terminal not ended: its tab has unsaved edits.");
            }
            if workbench.is_some_and(|it| !it.is_plain_shell()) {
                return Err("Terminal not ended: an agent runs in it now.");
            }
            let watch = self.close_behind_screen(tab);
            self.remote_closes.extend(watch);
            if let Some(screen) = self.screen.as_mut() {
                screen.sessions.remove(&key);
            }
            return Ok(());
        }
        // It ended, or another Made has it, while the row asked.
        let Some(kept) = active.and_then(|active| active.kept) else {
            return Err("Nothing was ended: the terminal had ended, or another Made has it now.");
        };
        let remote = self
            .screen
            .as_mut()
            .and_then(|screen| screen.remote.as_mut())
            .filter(|session| HostId::Ssh(session.id) == host);
        let Some(RemoteLink::Browsing(connection)) = remote.map(|session| &mut session.link) else {
            return Err(OFFLINE);
        };
        connection
            .browse_mut()
            .end_kept(&kept, key.clone())
            .map_err(|_| OFFLINE)?;
        self.session_delete.running = Some((host, key));
        Ok(())
    }

    fn start_session_delete(
        &mut self,
        host: HostId,
        key: SessionKey,
        start: DeletionStart,
    ) -> Result<(), &'static str> {
        const FAILED: &str = "The session could not be deleted. Nothing was changed.";
        const OFFLINE: &str = "The server is not connected. Nothing was deleted.";
        let program = key.program.ok_or(FAILED)?;
        let tui = self.session_integration(program).ok_or(FAILED)?;
        let Some(screen) = self.screen.as_mut() else {
            return Ok(());
        };
        match host {
            HostId::Local => {
                self.session_delete.receiver = Some(if let Some(held) = &mut self.held_sessions {
                    // Held sessions stand for the stores, which stay untouched.
                    held.records
                        .retain(|record| !key.is(record.program, &record.id));
                    let (sender, receiver) = std::sync::mpsc::channel();
                    let _ = sender.send(SessionDeletion::Deleted);
                    receiver
                } else {
                    crate::recent_sessions::spawn_local_delete(
                        tui,
                        key.clone(),
                        start,
                        self.wake.clone(),
                    )
                    .ok_or(FAILED)?
                });
            }
            HostId::Ssh(_) => {
                // Another server may have been selected since the user confirmed.
                let Some(RemoteSession {
                    link: RemoteLink::Browsing(connection),
                    ..
                }) = screen
                    .remote
                    .as_mut()
                    .filter(|session| HostId::Ssh(session.id) == host)
                else {
                    return Err(OFFLINE);
                };
                connection
                    .browse_mut()
                    .delete_session(program, key.id.clone(), start)
                    .map_err(|_| OFFLINE)?;
            }
        }
        self.session_delete.running = Some((host, key));
        Ok(())
    }

    /// Apply the answer of a local deletion, and drop what no longer applies:
    /// a confirmation whose row is gone, and a deletion whose server is gone.
    fn poll_session_delete(&mut self) {
        let Some(screen) = self.screen.as_mut() else {
            return;
        };
        let state = &mut self.session_delete;
        if state.confirming.as_ref().is_some_and(|(host, key)| {
            *host != screen.model.selected_host() || screen.sessions.index_of(key).is_none()
        }) {
            state.confirming = None;
        }
        if state.chat_ends {
            let running = state.running.clone();
            if running
                .as_ref()
                .is_some_and(|(_, key)| chat_ends(&self.modes, key))
            {
                return;
            }
            state.chat_ends = false;
            state.running = None;
            if let Some((host, key)) = running {
                let start = DeletionStart::TabClosed;
                if self.start_session_delete(host, key.clone(), start).is_err() {
                    self.finish_session_delete(host, &key, SessionDeletion::StoppedOnly);
                }
            }
            return;
        }
        if let Some(ending) = &state.ending {
            let report = match ending.try_recv() {
                Err(TryRecvError::Empty) => return,
                Ok(report) => Some(report),
                Err(TryRecvError::Disconnected) => None,
            };
            state.ending = None;
            let Some((host, key)) = state.running.take() else {
                return;
            };
            if report != Some(crate::remote_session::CloseReport::Confirmed) {
                self.finish_session_delete(host, &key, SessionDeletion::NotStopped);
            } else if self
                .start_session_delete(host, key.clone(), DeletionStart::TabClosed)
                .is_err()
            {
                self.finish_session_delete(host, &key, SessionDeletion::StoppedOnly);
            }
            return;
        }
        if let Some((host @ HostId::Ssh(_), key)) = state.running.clone() {
            // The grant that would answer may have ended.
            let link = screen.remote.as_mut().map(|session| &mut session.link);
            let answers = match link {
                Some(RemoteLink::Browsing(connection)) => {
                    connection.browse_mut().is_deleting_session()
                }
                _ => false,
            };
            if !answers {
                self.finish_session_delete(host, &key, SessionDeletion::NoAnswer);
            }
            return;
        }
        let outcome = match state.receiver.as_ref().map(Receiver::try_recv) {
            None | Some(Err(TryRecvError::Empty)) => return,
            Some(Ok(outcome)) => outcome,
            Some(Err(TryRecvError::Disconnected)) => SessionDeletion::NoAnswer,
        };
        state.receiver = None;
        if let Some((host, key)) = state.running.clone() {
            self.finish_session_delete(host, &key, outcome);
        }
    }

    /// A deletion ended: a deleted session leaves the list, which is read
    /// again either way.
    fn finish_session_delete(&mut self, host: HostId, key: &SessionKey, outcome: SessionDeletion) {
        let Some(program) = key.program else {
            self.finish_terminal_end(host, key, outcome == SessionDeletion::Deleted);
            return;
        };
        let label = self
            .session_integration(program)
            .map_or("The program", |tui| tui.descriptor().label);
        let Some(screen) = self.screen.as_mut() else {
            return;
        };
        let mut attached = None;
        if self.session_delete.is_running(host, key) {
            self.session_delete.running = None;
            attached = self.session_delete.tab.take();
        }
        if let Some(problem) = crate::recent_sessions::deletion_problem(label, outcome) {
            screen.launch_error = Some(problem);
        }
        // A tab that shows a session its program stopped has nothing left.
        if matches!(
            outcome,
            SessionDeletion::Deleted | SessionDeletion::Incomplete | SessionDeletion::StoppedOnly
        ) {
            let tab = attached.or_else(|| self.session_tab(host, program, &key.id));
            let tab = tab.filter(|tab| {
                self.workspace(*tab).is_some_and(|workbench| {
                    !workbench.has_unsaved_edits()
                        && crate::ui::other_active_sessions(workbench, program, &key.id) == 0
                })
            });
            if let Some(watch) = tab.and_then(|tab| self.close_behind_screen(tab)) {
                self.remote_closes.push(watch);
            }
        }
        let Some(screen) = self.screen.as_mut() else {
            return;
        };
        if screen.model.selected_host() != host {
            return;
        }
        if matches!(
            outcome,
            SessionDeletion::Deleted | SessionDeletion::Incomplete
        ) {
            screen.sessions.remove(key);
        }
        screen.sessions.read_again();
    }

    /// The server ended the terminal of row `key`, or could not.
    fn finish_terminal_end(&mut self, host: HostId, key: &SessionKey, ended: bool) {
        if self.session_delete.is_running(host, key) {
            self.session_delete.running = None;
        }
        let Some(screen) = self.screen.as_mut() else {
            return;
        };
        if !ended {
            screen.launch_error =
                Some("The server did not confirm that the terminal ended.".to_owned());
        }
        if screen.model.selected_host() == host {
            if ended {
                screen.sessions.remove(key);
            }
            screen.sessions.read_again();
        }
    }

    /// Whether the compact layout shows the sessions side.
    pub fn screen_sessions_shown(&self) -> bool {
        self.screen
            .as_ref()
            .is_some_and(|screen| screen.sessions_shown)
    }

    /// Choose the side the compact layout shows.
    pub fn screen_show_sessions(&mut self, shown: bool) {
        if let Some(screen) = self.screen.as_mut() {
            screen.sessions_shown = shown;
        }
    }

    /// Open the session in row `index`: select the tab known to have it, else
    /// start its program on it in its own folder. A refusal starts nothing and
    /// keeps the screen open with the reason.
    pub fn screen_open_session(&mut self, index: usize) {
        // The first click of a double click may already have closed the screen.
        if !self.is_picker() {
            return;
        }
        let Some(screen) = self.screen.as_mut() else {
            return;
        };
        let host = screen.model.selected_host();
        let Some(row) = screen.sessions.row(index).filter(|row| row.can_open()) else {
            return;
        };
        let (key, directory) = (row.key.clone(), row.directory.clone());
        let attach = row.active.as_ref().and_then(|active| active.attach.clone());
        let running = row.active.is_some();
        let kept = row.active.as_ref().and_then(|active| {
            let kept = active.kept.as_deref().filter(|_| !active.in_tab);
            kept.cloned()
        });
        if screen.is_resuming(&key)
            || self.session_delete.is_running(host, &key)
            || self.session_delete.is_confirming(&key)
        {
            return;
        }
        screen.launch_error = None;
        if let Some(tab) = key.tab() {
            self.switch_workspace(tab);
            return;
        }
        if let (Some(kept), HostId::Ssh(id)) = (kept, host) {
            let started = self.take_over_session(id, kept);
            if let (Err(error), Some(screen)) = (started, self.screen.as_mut()) {
                screen.launch_error = Some(error);
            }
            return;
        }
        let Some(program) = key.program else {
            return;
        };
        let session = ResumeSession {
            program,
            id: key.id.clone(),
            attach,
        };
        if self.select_session_tab(host, &session) || (running && session.attach.is_none()) {
            return;
        }
        let attach = session.attach.clone();
        let error = match host {
            HostId::Local => self.begin_session_in(session, Path::new(&directory)).err(),
            HostId::Ssh(_) => {
                let Some(screen) = self.screen.as_mut() else {
                    return;
                };
                let path = RemotePath::new(directory.into_bytes()).ok();
                match (
                    screen.remote.as_mut().map(|session| &mut session.link),
                    path,
                ) {
                    (Some(RemoteLink::Browsing(connection)), Some(path)) => {
                        let asked =
                            connection
                                .browse_mut()
                                .check_resume(program, key.id.clone(), path);
                        match asked {
                            Ok(_) => {
                                screen.resuming = Some((key, attach));
                                None
                            }
                            Err(_) => Some(
                                "The server could not check that session. Nothing was started."
                                    .to_owned(),
                            ),
                        }
                    }
                    _ => Some("The server is not connected. Nothing was started.".to_owned()),
                }
            }
        };
        if let (Some(error), Some(screen)) = (error, self.screen.as_mut()) {
            screen.launch_error = Some(error);
        }
    }

    /// Open the session the server just checked, or say why it cannot. One
    /// whose folder is gone opens too: the server starts it in the home folder.
    fn finish_remote_resume(
        &mut self,
        id: AuthorityId,
        key: SessionKey,
        attach: Option<String>,
        path: RemotePath,
        result: Option<made_remote::protocol::ResumeCheck>,
    ) {
        use made_remote::protocol::ResumeCheck;
        let Some(program) = key.program else {
            return;
        };
        let error = match result {
            Some(found @ (ResumeCheck::Ready | ResumeCheck::FolderMissing)) => {
                let session = ResumeSession {
                    program,
                    id: key.id,
                    attach,
                };
                let missing = found == ResumeCheck::FolderMissing;
                let home = self
                    .screen
                    .as_ref()
                    .and_then(|screen| screen.server_home.clone());
                let started = self.begin_remote_session_in(id, session, path);
                if started.is_ok() && missing {
                    if let Some(question) = self.mode_question.as_mut() {
                        if let LaunchPlace::OnServer { missing, .. } = &mut question.place {
                            *missing = Some(home);
                        }
                    } else if let Some(workbench) = self.workbench_mut() {
                        workbench.mark_remote_folder_missing(home);
                    }
                }
                started.err()
            }
            Some(ResumeCheck::FolderUnreadable) => {
                Some("The folder of that session is not readable. Nothing was started.".to_owned())
            }
            Some(ResumeCheck::ProgramMissing) => {
                let label = self
                    .session_integration(program)
                    .map_or("The program", |tui| tui.descriptor().label);
                Some(format!(
                    "{label} was not found on that server. Nothing was started."
                ))
            }
            None => {
                Some("The server could not check that session. Nothing was started.".to_owned())
            }
        };
        if let (Some(error), Some(screen)) = (error, self.screen.as_mut()) {
            screen.launch_error = Some(error);
        }
    }

    /// The interactive SSH prompt the screen shows: the connection test's, or
    /// the screen's own staging or browse attempt's.
    pub fn screen_prompt(&self) -> Option<&made_platform::ssh_askpass::PromptRequest> {
        self.ssh_card.as_ref().map(PromptCard::prompt).or_else(|| {
            self.screen
                .as_ref()
                .and_then(|screen| screen.prompt.as_ref().map(|(prompt, _)| prompt))
        })
    }

    /// Answer the shown prompt. Cancelling stops only that attempt.
    pub fn screen_answer_prompt(&mut self, accept: bool) {
        if let Some(card) = self.ssh_card.as_ref() {
            let changed = matches!(
                crate::remote_session::classify_prompt(&card.prompt().text),
                crate::remote_session::SshPromptClass::ChangedHostKey { .. }
            );
            // Accepting, or declining another attempt's card, goes to that
            // card's owner only.
            if accept && !changed || !card.is_probe() {
                self.submit_ssh_prompt(accept);
                return;
            }
            // Refusing or cancelling stops only this connection attempt.
            let ticket = self.probe.as_ref().map(ProbeAttempt::ticket);
            if changed {
                self.submit_ssh_prompt(false);
            } else {
                self.cancel_ssh_probe();
            }
            if let (Some(ticket), Ok(registry)) = (ticket, self.ssh.as_mut()) {
                registry.cancel_probe(ticket);
            }
            let state = if changed {
                HostConnection::Failed(
                    crate::remote_session::SshFailureClass::ChangedHostKey
                        .detail()
                        .to_owned(),
                )
            } else {
                HostConnection::AuthenticationCancelled
            };
            if let Some(session) = self
                .screen
                .as_mut()
                .and_then(|screen| screen.remote.as_mut())
            {
                if matches!(session.link, RemoteLink::Probing) {
                    session.link = RemoteLink::Stopped(state);
                }
            }
            return;
        }
        let Some(screen) = self.screen.as_mut() else {
            return;
        };
        let Some((prompt, owner)) = screen.prompt.take() else {
            return;
        };
        let class = crate::remote_session::classify_prompt(&prompt.text);
        let text = std::mem::take(&mut self.prompt_draft);
        // An expired prompt is never answered: OpenSSH stopped waiting.
        if crate::credential_cache::expired(&prompt) {
            crate::credential_cache::wipe(text);
            return;
        }
        let answer = match class {
            crate::remote_session::SshPromptClass::ChangedHostKey { .. } => None,
            crate::remote_session::SshPromptClass::UnknownHost { .. } if accept => {
                made_platform::ssh_askpass::PromptAnswer::new(b"yes".to_vec()).ok()
            }
            crate::remote_session::SshPromptClass::Secret { .. } if accept => {
                made_platform::ssh_askpass::PromptAnswer::new(text.as_bytes().to_vec()).ok()
            }
            _ => None,
        };
        let Some(session) = screen.remote.as_mut() else {
            crate::credential_cache::wipe(text);
            return;
        };
        let cancel = answer.is_none();
        let taken = match (owner, &mut session.link) {
            (PromptOwner::Stage, RemoteLink::Staging { attempt, .. }) => {
                let taken = attempt.answer(prompt.id, answer);
                if cancel {
                    attempt.cancel();
                }
                taken
            }
            (PromptOwner::Browse, RemoteLink::Browsing(connection)) => {
                connection.answer_prompt(prompt.id, answer).is_ok()
            }
            _ => false,
        };
        // Held only once the attempt took the answer, and cached only once it
        // authenticates.
        if taken && !cancel {
            session.secret.typed(&prompt, &text);
        }
        crate::credential_cache::wipe(text);
    }

    /// Visible rows of the folder tree of the selected host, sanitized once
    /// per tree change.
    pub fn screen_rows(&mut self) -> Arc<Vec<ScreenRow>> {
        let Some(screen) = self.screen.as_mut() else {
            return Arc::new(Vec::new());
        };
        let host = screen.model.selected_host();
        let key = match host {
            HostId::Local => self.launch.picker().map(|picker| {
                (
                    host,
                    picker.instance_id(),
                    picker.revision(),
                    picker.current_dir().to_path_buf(),
                )
            }),
            HostId::Ssh(_) => Some((host, 0, screen.remote_tree.revision, PathBuf::new())),
        };
        if screen.rows.0 == key && key.is_some() {
            return screen.rows.1.clone();
        }
        let rows: Vec<ScreenRow> = match host {
            HostId::Local => self
                .launch
                .picker()
                .map(|picker| {
                    picker
                        .rows()
                        .iter()
                        .map(|row| ScreenRow {
                            name: crate::sanitize::sanitize_display(row.name(), 200),
                            path: row.path().display().to_string(),
                            depth: row.depth(),
                            expanded: row.expanded(),
                        })
                        .collect()
                })
                .unwrap_or_default(),
            HostId::Ssh(_) => screen
                .remote_tree
                .rows
                .iter()
                .map(|row| ScreenRow {
                    name: row.name.clone(),
                    path: crate::sanitize::sanitize_display(
                        &String::from_utf8_lossy(row.path.as_bytes()),
                        900,
                    ),
                    depth: row.depth,
                    expanded: row.expanded,
                })
                .collect(),
        };
        screen.rows = (key, Arc::new(rows));
        screen.rows.1.clone()
    }

    /// Selected tree row of the selected host.
    pub fn screen_selection(&self) -> Option<usize> {
        let screen = self.screen.as_ref()?;
        match screen.model.selected_host() {
            HostId::Local => self.launch.picker()?.selection(),
            HostId::Ssh(_) => screen.remote_tree.selection,
        }
    }

    /// Entries left out of the root listing by the 1000-entry cap (Local) or
    /// whether a server listing was capped (SSH).
    pub fn screen_truncated(&self) -> usize {
        let Some(screen) = self.screen.as_ref() else {
            return 0;
        };
        match screen.model.selected_host() {
            HostId::Local => self
                .launch
                .picker()
                .map_or(0, WorkspacePicker::truncated_entries),
            HostId::Ssh(_) => usize::from(screen.remote_tree.truncated),
        }
    }

    /// A non-blocking tree error of the selected host.
    pub fn screen_tree_error(&self) -> Option<String> {
        let screen = self.screen.as_ref()?;
        match screen.model.selected_host() {
            HostId::Local => self
                .launch
                .picker()
                .and_then(|picker| picker.error().map(ToString::to_string)),
            HostId::Ssh(_) => screen.remote_tree.error.clone(),
        }
    }

    /// Click or Enter on a row: select it and toggle its expansion.
    pub fn screen_toggle(&mut self, index: usize) {
        if self.screen_host() == Some(HostId::Local) {
            let _ = self.picker_toggle(index);
            return;
        }
        let Some(screen) = self.screen.as_mut() else {
            return;
        };
        if index >= screen.remote_tree.rows.len() {
            return;
        }
        screen.remote_tree.selection = Some(index);
        remote_toggle(screen, index);
        sync_remote_selection(screen);
    }

    /// Up/Down over the visible rows.
    pub fn screen_move(&mut self, delta: isize) {
        if self.screen_host() == Some(HostId::Local) {
            self.picker_move(delta);
            return;
        }
        let Some(screen) = self.screen.as_mut() else {
            return;
        };
        let count = screen.remote_tree.rows.len();
        if count == 0 {
            return;
        }
        let next = match screen.remote_tree.selection {
            None if delta >= 0 => 0,
            None => count - 1,
            Some(current) => (current as isize + delta).clamp(0, count as isize - 1) as usize,
        };
        screen.remote_tree.selection = Some(next);
        sync_remote_selection(screen);
    }

    /// Right: expand the selected folder or select its first child.
    pub fn screen_expand(&mut self) {
        if self.screen_host() == Some(HostId::Local) {
            let _ = self.picker_expand_selected();
            return;
        }
        let Some(screen) = self.screen.as_mut() else {
            return;
        };
        let Some(index) = screen.remote_tree.selection else {
            return;
        };
        if screen.remote_tree.rows[index].expanded {
            if screen
                .remote_tree
                .rows
                .get(index + 1)
                .is_some_and(|row| row.depth > screen.remote_tree.rows[index].depth)
            {
                screen.remote_tree.selection = Some(index + 1);
            }
        } else if !screen.remote_tree.rows[index].expanding {
            remote_toggle(screen, index);
        }
        sync_remote_selection(screen);
    }

    /// Left: collapse the selected folder or select its parent row.
    pub fn screen_collapse(&mut self) {
        if self.screen_host() == Some(HostId::Local) {
            let _ = self.picker_collapse_selected();
            return;
        }
        let Some(screen) = self.screen.as_mut() else {
            return;
        };
        let Some(index) = screen.remote_tree.selection else {
            return;
        };
        if screen.remote_tree.rows[index].expanded {
            screen.remote_tree.collapse(index);
        } else if screen.remote_tree.rows[index].expanding {
            // Collapsed before its children arrived.
            screen.remote_tree.rows[index].expanding = false;
        } else {
            let depth = screen.remote_tree.rows[index].depth;
            if let Some(parent) = screen.remote_tree.rows[..index]
                .iter()
                .rposition(|row| row.depth < depth)
            {
                screen.remote_tree.selection = Some(parent);
            }
        }
        sync_remote_selection(screen);
    }

    /// Enter: toggle the selected folder without launching.
    pub fn screen_toggle_selected(&mut self) {
        if let Some(index) = self.screen_selection() {
            self.screen_toggle(index);
        }
    }

    /// Backspace or Up: re-root at the parent folder.
    pub fn screen_up(&mut self) {
        if self.screen_host() == Some(HostId::Local) {
            let _ = self.picker_up();
            return;
        }
        let Some(screen) = self.screen.as_mut() else {
            return;
        };
        let Some(parent) = screen
            .model
            .remote_root()
            .and_then(remote_path)
            .and_then(|root| remote_parent(&root))
        else {
            return;
        };
        if let Some(RemoteSession {
            link: RemoteLink::Browsing(connection),
            ..
        }) = screen.remote.as_mut()
        {
            if let Some(key) = crate::open_workspace::remote_key(&parent) {
                screen.model.set_remote_root(key);
                screen.remote_tree.reset();
                screen.address_check = None;
                connection.browse_mut().set_root(parent.clone());
                let _ = connection.browse_mut().list(parent);
            }
        }
    }

    /// Re-read the root and every expanded folder.
    pub fn screen_refresh(&mut self) {
        if self.screen_host() == Some(HostId::Local) {
            let _ = self.picker_refresh();
            if let Some(screen) = self.screen.as_mut() {
                // A refresh re-reads git too.
                screen.picker_key = None;
                screen.model.invalidate_git();
            }
            return;
        }
        let Some(screen) = self.screen.as_mut() else {
            return;
        };
        let Some(root) = screen.model.remote_root().and_then(remote_path) else {
            return;
        };
        if let Some(RemoteSession {
            link: RemoteLink::Browsing(connection),
            ..
        }) = screen.remote.as_mut()
        {
            let expanded: Vec<RemotePath> = screen
                .remote_tree
                .rows
                .iter()
                .filter(|row| row.expanded)
                .map(|row| row.path.clone())
                .collect();
            let _ = connection.browse_mut().list(root);
            for path in expanded {
                let _ = connection.browse_mut().list(path);
            }
        }
        screen.model.invalidate_git();
    }

    /// Navigate to an address-bar path. Local paths are checked at once; an
    /// SSH path is checked on the server and applied when it answers.
    pub fn screen_navigate(&mut self, text: &str) -> Result<(), AddressError> {
        let host = self.screen_host();
        let Some(screen) = self.screen.as_mut() else {
            return Ok(());
        };
        screen.address_error = None;
        let mut offline = false;
        let result = match host {
            Some(HostId::Local) => match self.launch.picker_mut() {
                Some(picker) => picker.navigate_to(text),
                None => Ok(()),
            },
            Some(HostId::Ssh(_)) => match crate::remote_workspace::parse_remote_address(text) {
                Ok(path) => match screen.remote.as_mut() {
                    Some(RemoteSession {
                        link: RemoteLink::Browsing(connection),
                        ..
                    }) => match connection.browse_mut().check_address(path.clone()) {
                        Ok(_) => {
                            screen.address_check = Some(path);
                            Ok(())
                        }
                        Err(_) => Err(AddressError::NotReadable),
                    },
                    _ => {
                        offline = true;
                        Err(AddressError::NotReadable)
                    }
                },
                Err(error) => Err(error),
            },
            None => Ok(()),
        };
        screen.address_offline = offline;
        if let Err(error) = result {
            screen.address_error = Some(error);
        }
        self.mirror_local_picker();
        result
    }

    /// The inline address-bar reason, if the last navigation failed.
    pub fn screen_address_message(&self) -> Option<&'static str> {
        let screen = self.screen.as_ref()?;
        let error = screen.address_error?;
        Some(if screen.address_offline {
            "This server is not connected. Select the host again to reconnect"
        } else {
            error.message()
        })
    }

    /// The inline address-bar error, if the last navigation failed.
    pub fn screen_address_error(&self) -> Option<AddressError> {
        self.screen.as_ref()?.address_error
    }

    /// Drop the address-bar error (Escape restores the launch target).
    pub fn screen_clear_address_error(&mut self) {
        if let Some(screen) = self.screen.as_mut() {
            screen.address_error = None;
        }
    }

    /// Select a Worktrees item.
    pub fn screen_select_worktree(&mut self, index: usize) -> bool {
        self.screen
            .as_mut()
            .is_some_and(|screen| screen.model.select_worktree(index))
    }

    /// How deleting a worktree stands, for the list that shows it.
    pub(crate) fn worktree_delete(&mut self) -> Option<&mut WorktreeDelete> {
        self.screen
            .as_mut()
            .map(|screen| &mut screen.worktree_delete)
    }

    /// Ask for confirmation, in its row, to delete the Worktrees item at
    /// `index`. The main worktree is never deleted.
    pub fn screen_ask_delete_worktree(&mut self, index: usize) -> bool {
        let Some(screen) = self.screen.as_mut() else {
            return false;
        };
        if screen.worktree_delete.is_busy()
            || screen.worktree_create.is_busy()
            || !screen.model.worktree_deletable(index)
        {
            return false;
        }
        let path = screen.model.worktrees()[index].path.clone();
        screen.launch_error = None;
        self.session_delete.confirming = None;
        screen.worktree_delete.confirming = Some(path);
        screen.worktree_delete.focus_pending = true;
        true
    }

    /// The worktree whose row asks for confirmation.
    pub fn screen_worktree_confirming(&self) -> Option<&Path> {
        self.screen.as_ref()?.worktree_delete.confirming.as_deref()
    }

    /// Whether a worktree is being deleted.
    pub fn screen_worktree_deleting(&self) -> bool {
        self.screen
            .as_ref()
            .is_some_and(|screen| screen.worktree_delete.is_busy())
    }

    /// Answer the confirmation in a Worktrees row.
    pub fn screen_answer_delete_worktree(&mut self, confirm: bool) {
        let Some(screen) = self.screen.as_mut() else {
            return;
        };
        let Some(path) = screen.worktree_delete.confirming.take() else {
            return;
        };
        screen.worktree_delete.restore_focus = true;
        if !confirm || screen.worktree_delete.is_busy() || screen.worktree_create.is_busy() {
            return;
        }
        let host = screen.model.selected_host();
        let Some(keeper) = screen.model.worktree_keeper(&path).map(Path::to_path_buf) else {
            return;
        };
        let error = if self.worktree_in_use(host, &path) {
            Some(WORKTREE_IN_USE)
        } else {
            self.start_worktree_delete(host, &keeper, &path).err()
        };
        if let (Some(error), Some(screen)) = (error, self.screen.as_mut()) {
            screen.launch_error = Some(error.to_owned());
        }
    }

    /// Whether an open tab of `host` works in the worktree at `path`.
    fn worktree_in_use(&self, host: HostId, path: &Path) -> bool {
        let inside = |at: &Path| {
            at.starts_with(path) || std::fs::canonicalize(at).is_ok_and(|at| at.starts_with(path))
        };
        self.workspaces.iter().any(
            |(_, workbench)| match (host, workbench.remote_authority()) {
                (HostId::Local, None) => {
                    workbench.session_root().is_some_and(inside)
                        || workbench.explorer_root().is_some_and(inside)
                }
                (HostId::Ssh(id), Some(authority)) if id == authority => {
                    // Server paths are compared as text, never resolved here.
                    // Protect both the session worktree and any currently peeked worktree.
                    workbench.remote_workspace().is_some_and(|remote| {
                        [
                            Some(remote.root()),
                            Some(remote.session_root()),
                            remote.peek_root(),
                            remote.shell_cwd(),
                        ]
                        .into_iter()
                        .flatten()
                        .filter_map(crate::open_workspace::remote_key)
                        .any(|at| at.starts_with(path))
                    })
                }
                _ => false,
            },
        )
    }

    fn start_worktree_delete(
        &mut self,
        host: HostId,
        keeper: &Path,
        path: &Path,
    ) -> Result<(), &'static str> {
        let Some(screen) = self.screen.as_mut() else {
            return Ok(());
        };
        match host {
            HostId::Local => {
                let (sender, receiver) = std::sync::mpsc::channel();
                let runner = crate::worktree::GitRunner::from_env();
                let (keeper, worktree) = (keeper.to_path_buf(), path.to_path_buf());
                let wake = self.wake.clone();
                thread::Builder::new()
                    .name("made-worktree-delete".to_owned())
                    .spawn(move || {
                        let _ = sender.send(runner.remove_linked_worktree(&keeper, &worktree));
                        wake.wake();
                    })
                    .map_err(|_| "The worktree could not be deleted. Nothing was changed.")?;
                screen.worktree_delete.receiver = Some(receiver);
            }
            HostId::Ssh(_) => {
                const OFFLINE: &str = "The server is not connected. Nothing was deleted.";
                let Some(RemoteSession {
                    link: RemoteLink::Browsing(connection),
                    ..
                }) = screen.remote.as_mut()
                else {
                    return Err(OFFLINE);
                };
                let (Some(keeper), Some(worktree)) = (remote_path(keeper), remote_path(path))
                else {
                    return Err(OFFLINE);
                };
                connection
                    .browse_mut()
                    .remove_linked_worktree(keeper, worktree)
                    .map_err(|_| OFFLINE)?;
            }
        }
        screen.worktree_delete.running = Some((host, path.to_path_buf()));
        Ok(())
    }

    /// Apply the answer of a local removal, and drop what no longer applies: a
    /// confirmation whose row is gone, and a removal whose server is gone.
    fn poll_worktree_delete(&mut self) {
        let Some(screen) = self.screen.as_mut() else {
            return;
        };
        let state = &mut screen.worktree_delete;
        if let Some(path) = &state.confirming {
            let listed = screen
                .model
                .worktrees()
                .iter()
                .skip(1)
                .any(|item| &item.path == path);
            if !listed {
                state.confirming = None;
            }
        }
        if let Some((HostId::Ssh(id), _)) = state.running {
            let connected = screen.remote.as_ref().is_some_and(|session| {
                session.id == id && matches!(session.link, RemoteLink::Browsing(_))
            });
            if !connected {
                state.running = None;
            }
        }
        let outcome = match state.receiver.as_ref().map(|receiver| receiver.try_recv()) {
            None | Some(Err(std::sync::mpsc::TryRecvError::Empty)) => return,
            Some(Ok(outcome)) => outcome,
            Some(Err(std::sync::mpsc::TryRecvError::Disconnected)) => {
                crate::worktree::WorktreeRemoval::Unavailable {
                    reason: "Git did not say whether it deleted the worktree.".to_owned(),
                }
            }
        };
        state.receiver = None;
        if let Some((host, path)) = state.running.clone() {
            self.finish_worktree_delete(host, &path, &outcome);
        }
    }

    /// A removal ended: the list is read again, and a screen that was in the
    /// deleted worktree goes to the repository it belonged to.
    fn finish_worktree_delete(
        &mut self,
        host: HostId,
        path: &Path,
        outcome: &crate::worktree::WorktreeRemoval,
    ) {
        let Some(screen) = self.screen.as_mut() else {
            return;
        };
        if screen.worktree_delete.is_running(host, path) {
            screen.worktree_delete.running = None;
        }
        // Another host's folders say nothing about this one.
        if screen.model.selected_host() != host {
            return;
        }
        if let Some(message) = outcome.message() {
            screen.launch_error = Some(format!("Worktree not deleted: {message}"));
        }
        let leaves = *outcome == crate::worktree::WorktreeRemoval::Removed
            && screen
                .model
                .launch_target()
                .is_some_and(|target| target.starts_with(path));
        let keeper = screen.model.worktree_keeper(path).map(Path::to_path_buf);
        match keeper.as_deref().and_then(Path::to_str) {
            Some(keeper) if leaves => {
                let _ = self.screen_navigate(keeper);
            }
            _ => self.screen_refresh(),
        }
    }

    /// How creating a worktree stands, for the form that shows it.
    pub(crate) fn worktree_create(&mut self) -> Option<&mut WorktreeCreate> {
        self.screen
            .as_mut()
            .map(|screen| &mut screen.worktree_create)
    }

    /// Whether the New worktree form is open.
    pub fn screen_new_worktree_open(&self) -> bool {
        self.screen
            .as_ref()
            .is_some_and(|screen| screen.worktree_create.is_open())
    }

    /// Whether a worktree is being created.
    pub fn screen_worktree_creating(&self) -> bool {
        self.screen
            .as_ref()
            .is_some_and(|screen| screen.worktree_create.is_busy())
    }

    /// Open the New worktree form for the shown repository and read its
    /// branches, or close it when it is open and nothing runs.
    pub fn screen_toggle_new_worktree(&mut self) {
        let Some(screen) = self.screen.as_mut() else {
            return;
        };
        if screen.worktree_create.is_busy() {
            return;
        }
        if screen.worktree_create.is_open() {
            screen.worktree_create.close();
            return;
        }
        if !screen.model.new_worktree_available() {
            return;
        }
        let host = screen.model.selected_host();
        let Some(directory) = screen.model.launch_target() else {
            return;
        };
        let create = &mut screen.worktree_create;
        create.close();
        create.form = Some((host, directory.clone()));
        create.focus_pending = true;
        match host {
            HostId::Local => {
                let (sender, receiver) = std::sync::mpsc::channel();
                let runner = crate::worktree::GitRunner::from_env();
                let wake = self.wake.clone();
                let spawned = thread::Builder::new()
                    .name("made-worktree-branches".to_owned())
                    .spawn(move || {
                        let _ = sender.send(runner.read_branches(&directory));
                        wake.wake();
                    });
                if spawned.is_ok() {
                    create.branch_receiver = Some(receiver);
                } else {
                    create.branches = WorktreeBranches::Failed;
                    screen.launch_error = Some("The branches could not be read.".to_owned());
                }
            }
            HostId::Ssh(_) => {
                let sent = match (screen.remote.as_mut(), remote_path(&directory)) {
                    (
                        Some(RemoteSession {
                            link: RemoteLink::Browsing(connection),
                            ..
                        }),
                        Some(directory),
                    ) => connection.browse_mut().read_branches(directory).is_ok(),
                    _ => false,
                };
                if !sent {
                    create.branches = WorktreeBranches::Failed;
                    screen.launch_error = Some(
                        "The server is not connected; the branches could not be read.".to_owned(),
                    );
                }
            }
        }
    }

    /// Close the New worktree form, unless a creation runs.
    pub fn screen_close_new_worktree(&mut self) {
        if let Some(screen) = self.screen.as_mut() {
            if !screen.worktree_create.is_busy() {
                screen.worktree_create.close();
            }
        }
    }

    /// Set the new branch name of the form.
    pub fn screen_set_new_worktree_name(&mut self, name: &str) {
        if let Some(screen) = self.screen.as_mut() {
            if screen.worktree_create.is_open() && !screen.worktree_create.is_busy() {
                screen.worktree_create.name = name.to_owned();
            }
        }
    }

    /// Choose the base of the new branch among the branches read.
    pub fn screen_set_new_worktree_base(&mut self, base: crate::worktree::WorktreeBase) {
        if let Some(screen) = self.screen.as_mut() {
            if screen.worktree_create.is_open() && !screen.worktree_create.is_busy() {
                screen.worktree_create.base = Some(base);
            }
        }
    }

    /// The base the form has chosen, once the branches are read.
    pub fn screen_new_worktree_base(&self) -> Option<&crate::worktree::WorktreeBase> {
        let create = &self.screen.as_ref()?.worktree_create;
        matches!(create.branches, WorktreeBranches::Ready(_))
            .then_some(create.base.as_ref())
            .flatten()
    }

    /// Where the form's worktree would go, when the name makes a folder.
    pub fn screen_new_worktree_path(&self) -> Option<PathBuf> {
        let screen = self.screen.as_ref()?;
        let create = &screen.worktree_create;
        crate::worktree::check_worktree_name(&create.name).ok()?;
        crate::worktree::new_worktree_path(screen.model.main_worktree()?, &create.name)
    }

    /// Create the worktree the form describes.
    pub fn screen_create_worktree(&mut self) {
        let Some(screen) = self.screen.as_mut() else {
            return;
        };
        let create = &mut screen.worktree_create;
        if !create.can_create() || screen.worktree_delete.is_busy() {
            return;
        }
        let (Some((host, directory)), Some(base)) = (create.form.clone(), create.base.clone())
        else {
            return;
        };
        let name = create.name.clone();
        screen.launch_error = None;
        let started: Result<(), &'static str> = match host {
            HostId::Local => {
                let (sender, receiver) = std::sync::mpsc::channel();
                let runner = crate::worktree::GitRunner::from_env();
                let (at, branch, from) = (directory.clone(), name.clone(), base);
                let wake = self.wake.clone();
                thread::Builder::new()
                    .name("made-worktree-create".to_owned())
                    .spawn(move || {
                        let control = crate::worktree::WriteControl::default();
                        let _ = sender.send(runner.add_worktree(&at, &branch, &from, &control));
                        wake.wake();
                    })
                    .map(|_| create.receiver = Some(receiver))
                    .map_err(|_| "The worktree could not be created. Nothing was changed.")
            }
            HostId::Ssh(_) => {
                const OFFLINE: &str = "The server is not connected. Nothing was created.";
                match (screen.remote.as_mut(), remote_path(&directory)) {
                    (
                        Some(RemoteSession {
                            link: RemoteLink::Browsing(connection),
                            ..
                        }),
                        Some(at),
                    ) => connection
                        .browse_mut()
                        .add_worktree(at, name.clone(), base)
                        .map(|_| ())
                        .map_err(|_| OFFLINE),
                    _ => Err(OFFLINE),
                }
            }
        };
        match started {
            Ok(()) => screen.worktree_create.running = Some((host, directory, name)),
            Err(error) => screen.launch_error = Some(error.to_owned()),
        }
    }

    /// Apply local answers of the form, and close a form whose repository is
    /// no longer the one shown.
    fn poll_worktree_create(&mut self) {
        let Some(screen) = self.screen.as_mut() else {
            return;
        };
        let shown = (screen.model.selected_host(), screen.model.launch_target());
        let create = &mut screen.worktree_create;
        if let Some((host, at)) = &create.form {
            let gone = screen.model.git_state().is_some() && !screen.model.worktrees_shown();
            if (*host, Some(at.clone())) != shown || gone {
                create.close();
            }
        }
        if let Some((HostId::Ssh(id), ..)) = create.running {
            let connected = screen.remote.as_ref().is_some_and(|session| {
                session.id == id && matches!(session.link, RemoteLink::Browsing(_))
            });
            if !connected {
                create.running = None;
                create.receiver = None;
            }
        }
        if let Some(read) = create
            .branch_receiver
            .as_ref()
            .and_then(|receiver| receiver.try_recv().ok())
        {
            create.branch_receiver = None;
            apply_worktree_branches(screen, read);
        }
        let screen = self.screen.as_mut().expect("screen is shown");
        let create = &mut screen.worktree_create;
        let outcome = match create.receiver.as_ref().map(|receiver| receiver.try_recv()) {
            None | Some(Err(std::sync::mpsc::TryRecvError::Empty)) => return,
            Some(Ok(outcome)) => outcome,
            Some(Err(std::sync::mpsc::TryRecvError::Disconnected)) => {
                crate::worktree::WorktreeAddition::Unavailable {
                    reason: "Git did not say whether it created the worktree.".to_owned(),
                }
            }
        };
        create.receiver = None;
        if let Some((host, _, name)) = create.running.clone() {
            self.finish_worktree_create(host, &name, &outcome);
        }
    }

    /// A creation ended: on success the form closes and the list is read
    /// again with the new worktree selected, for the repository it was made
    /// in; a failure keeps the form and says why.
    fn finish_worktree_create(
        &mut self,
        host: HostId,
        name: &str,
        outcome: &crate::worktree::WorktreeAddition,
    ) {
        let Some(screen) = self.screen.as_mut() else {
            return;
        };
        let Some((at_host, directory, running)) = screen.worktree_create.running.clone() else {
            return;
        };
        if at_host != host || running != name {
            return;
        }
        screen.worktree_create.running = None;
        let here = screen.model.selected_host() == host
            && screen.model.launch_target().as_ref() == Some(&directory);
        if !here {
            return;
        }
        match outcome {
            crate::worktree::WorktreeAddition::Added { path } => {
                screen.worktree_create.close();
                let path = path.clone();
                self.screen_refresh();
                if let Some(screen) = self.screen.as_mut() {
                    screen.model.refresh_selecting(path);
                }
            }
            crate::worktree::WorktreeAddition::Unavailable { reason } => {
                screen.launch_error = Some(format!("Worktree not created: {reason}"));
                self.screen_refresh();
            }
            other => {
                if let Some(message) = other.message() {
                    screen.launch_error = Some(format!("Worktree not created: {message}"));
                }
            }
        }
    }

    /// Activate a launch button. Local launches start at once; an SSH launch
    /// first revalidates the path on the server and never runs locally. A
    /// failure keeps the screen open with a contextual error.
    pub fn screen_launch(&mut self, kind: LaunchKind) {
        let Some(request) = self
            .screen
            .as_ref()
            .and_then(|screen| screen.model.launch_request(kind))
        else {
            return;
        };
        if let Some(screen) = self.screen.as_mut() {
            screen.launch_error = None;
        }
        let error = match request.local_target() {
            Some(TerminalTarget::Tui(tui)) => self
                .begin_tui_workspace_in(tui, &request.path)
                .err()
                .map(|error| error.message()),
            Some(_) => self
                .begin_terminal_workspace_in(&request.path)
                .err()
                .map(|error| error.message()),
            None => {
                let screen = self.screen.as_mut().expect("screen is shown");
                match (screen.remote.as_mut(), remote_path(&request.path)) {
                    (
                        Some(RemoteSession {
                            link: RemoteLink::Browsing(connection),
                            ..
                        }),
                        Some(path),
                    ) => connection
                        .browse_mut()
                        .check_launch(kind, path)
                        .err()
                        .map(|_| {
                            "The server could not check that folder. Nothing was started."
                                .to_owned()
                        }),
                    _ => Some("The server is not connected. Nothing was started.".to_owned()),
                }
            }
        };
        if let (Some(error), Some(screen)) = (error, self.screen.as_mut()) {
            screen.launch_error = Some(error);
        }
    }

    /// The contextual launch or folder-area notice, if any.
    pub fn screen_launch_error(&self) -> Option<&str> {
        self.screen.as_ref()?.launch_error.as_deref()
    }

    /// The folder-area notice of the selected SSH host (consent refusal,
    /// missing home, ended connection).
    pub fn screen_notice(&self) -> Option<&str> {
        self.screen.as_ref()?.notice.as_deref()
    }

    fn screen_host(&self) -> Option<HostId> {
        Some(self.screen.as_ref()?.model.selected_host())
    }

    /// Open the inline add-host form.
    pub fn screen_add_host(&mut self) {
        if let Some(screen) = self.screen.as_mut() {
            screen.form = Some(ScreenForm {
                editing: None,
                form: crate::ssh_servers::HostForm::default(),
                errors: Vec::new(),
            });
        }
    }

    /// Open the form prefilled with a saved record.
    pub fn screen_edit_host(&mut self, id: AuthorityId) {
        let Some(form) = self
            .ssh
            .as_ref()
            .ok()
            .and_then(|registry| registry.edit_form(id))
        else {
            return;
        };
        if let Some(screen) = self.screen.as_mut() {
            screen.form = Some(ScreenForm {
                editing: Some(id),
                form,
                errors: Vec::new(),
            });
        }
    }

    /// The open host form.
    pub fn screen_form(&self) -> Option<&ScreenForm> {
        self.screen.as_ref()?.form.as_ref()
    }

    /// The open host form's draft.
    pub fn screen_form_mut(&mut self) -> Option<&mut crate::ssh_servers::HostForm> {
        Some(&mut self.screen.as_mut()?.form.as_mut()?.form)
    }

    /// Cancel discards the draft.
    pub fn screen_cancel_form(&mut self) {
        if let Some(screen) = self.screen.as_mut() {
            screen.form = None;
        }
    }

    /// Validate and save the form. Add appends the record and selects it;
    /// Edit keeps live tabs on their original record.
    pub fn screen_save_form(&mut self) -> bool {
        let Some(draft) = self.screen.as_ref().and_then(|screen| screen.form.clone()) else {
            return false;
        };
        if let Err(errors) = draft.form.validate() {
            if let Some(form) = self.screen.as_mut().and_then(|screen| screen.form.as_mut()) {
                form.errors = errors;
            }
            return false;
        }
        let Ok(registry) = self.ssh.as_mut() else {
            return false;
        };
        let saved = match draft.editing {
            Some(id) => registry.edit_host(id, &draft.form).map(|_| {
                crate::credential_cache::forget_server(id);
                id
            }),
            None => registry.add_host(&draft.form),
        };
        let Ok(id) = saved else {
            if let Some(form) = self.screen.as_mut().and_then(|screen| screen.form.as_mut()) {
                form.errors = vec![(
                    crate::ssh_servers::HostField::Name,
                    "The host could not be saved. Check the details and the saved host limit.",
                )];
            }
            return false;
        };
        let hosts = registry.screen_hosts();
        // An edited record is another server for the screen: its staging no
        // longer counts and its live grant ends.
        if draft.editing.is_some() {
            self.screen_staged.retain(|staged| *staged != id);
        }
        let reconnect = draft.editing.is_some() && self.screen_host() == Some(HostId::Ssh(id));
        if let Some(screen) = self.screen.as_mut() {
            screen.form = None;
            screen.model.set_hosts(hosts);
            if reconnect {
                end_remote(screen);
                screen.remote_tree.reset();
                screen.address_error = None;
                screen.notice = None;
                screen.launch_error = None;
                screen.model.select_host(HostId::Ssh(id));
            }
        }
        if reconnect {
            self.start_remote(HostId::Ssh(id));
        }
        if draft.editing.is_none() {
            self.screen_select_host(HostId::Ssh(id));
        }
        true
    }

    /// Ask to remove a saved host; nothing is removed until confirmed.
    pub fn screen_request_remove(&mut self, id: AuthorityId) {
        let prompt = self
            .ssh
            .as_ref()
            .ok()
            .and_then(|registry| registry.removal_prompt(id));
        if let Some(screen) = self.screen.as_mut() {
            screen.removal = prompt;
        }
    }

    /// The pending removal confirmation text.
    pub fn screen_removal(&self) -> Option<&str> {
        Some(self.screen.as_ref()?.removal.as_ref()?.message())
    }

    /// Confirm or cancel the pending removal. Open tabs on that server stay
    /// open with their own record snapshot.
    pub fn screen_answer_removal(&mut self, confirm: bool) {
        let Some(prompt) = self
            .screen
            .as_mut()
            .and_then(|screen| screen.removal.take())
        else {
            return;
        };
        if !confirm {
            return;
        }
        let id = prompt.id();
        let Ok(registry) = self.ssh.as_mut() else {
            return;
        };
        if registry.remove_confirmed(prompt).is_err() {
            return;
        }
        crate::credential_cache::forget_server(id);
        let hosts = registry.screen_hosts();
        if self.ssh_selected == Some(id) {
            self.ssh_selected = None;
        }
        self.screen_staged.retain(|staged| *staged != id);
        if let Some(screen) = self.screen.as_mut() {
            if screen
                .remote
                .as_ref()
                .is_some_and(|session| session.id == id)
            {
                end_remote(screen);
                screen.remote_tree.reset();
            }
            screen.model.set_hosts(hosts);
        }
        self.mirror_after_host_change();
    }

    fn mirror_after_host_change(&mut self) {
        if let Some(screen) = self.screen.as_mut() {
            if screen.model.selected_host() == HostId::Local {
                if let (Some(local), Some(picker)) =
                    (screen.model.local_picker(), self.launch.picker_mut())
                {
                    if picker.instance_id() != local.instance_id() {
                        *picker = local.clone();
                    }
                }
            }
        }
    }

    /// Run the explicit connection test and remote detection for a host. The
    /// result is reported on that host button.
    pub fn screen_test_host(&mut self, id: AuthorityId) {
        if let Some(screen) = self.screen.as_mut() {
            screen.tested = Some(id);
        }
        self.ssh_selected = Some(id);
        if let Err(error) = self.test_selected_ssh_server() {
            self.ssh_notice = Some(error);
        }
    }

    /// The latest SSH report (connection test, consent, install) and the host
    /// it belongs to, while that host is selected or was just tested.
    pub fn screen_test_report(&self) -> Option<(AuthorityId, &str)> {
        let screen = self.screen.as_ref()?;
        let host = self.ssh_selected?;
        (screen.tested == Some(host) || screen.model.selected_host() == HostId::Ssh(host))
            .then_some(())?;
        let report = self.ssh_notice.as_deref()?;
        // Successes add no text; the selected host's failure is written once,
        // as its error line.
        (self.ssh_info.as_deref() != Some(report) && self.selected_failure() != Some(report))
            .then_some((host, report))
    }

    fn selected_failure(&self) -> Option<&str> {
        match &self.screen.as_ref()?.remote.as_ref()?.link {
            RemoteLink::Stopped(HostConnection::Failed(text)) => Some(text),
            _ => None,
        }
    }

    /// The selected SSH host's connection, consent, staging or browse
    /// failure, unless dismissed.
    pub fn screen_connection_failure(&self) -> Option<&str> {
        let text = self.selected_failure()?;
        (!self.screen.as_ref()?.failure_dismissed && !text.trim().is_empty()).then_some(text)
    }

    /// The tree area's text when it has no rows: the empty-folder text only
    /// for a listing Made actually has; `Connecting…` while an SSH host is
    /// connecting; nothing while it failed or waits for the user.
    pub fn screen_empty_text(&self) -> Option<&'static str> {
        const EMPTY: &str = "No child folders here.";
        let screen = self.screen.as_ref()?;
        if screen.model.selected_host() == HostId::Local {
            return Some(EMPTY);
        }
        match &screen.remote.as_ref()?.link {
            RemoteLink::Probing | RemoteLink::Staging { .. } => Some("Connecting…"),
            RemoteLink::Browsing(connection) => {
                let open =
                    connection.browse().phase() == crate::remote_workspace::BrowsePhase::Open;
                match (open, screen.model.remote_root()) {
                    (true, Some(_)) => Some(EMPTY),
                    (true, None) => None,
                    (false, _) => Some("Connecting…"),
                }
            }
            RemoteLink::Consent { .. } | RemoteLink::Stopped(_) => None,
        }
    }

    /// The raw text of one contextual notice kind, dismissed or not.
    pub fn screen_notice_text(&self, kind: ScreenNotice) -> Option<String> {
        match kind {
            ScreenNotice::Address => self.screen_address_message().map(str::to_owned),
            ScreenNotice::Notice => self.screen_notice().map(str::to_owned),
            ScreenNotice::Tree => self.screen_tree_error(),
            ScreenNotice::Launch => self.screen_launch_error().map(str::to_owned),
        }
    }

    /// The contextual notices to show, in order, without dismissed ones.
    pub fn screen_visible_notices(&self) -> Vec<(ScreenNotice, String)> {
        let Some(screen) = self.screen.as_ref() else {
            return Vec::new();
        };
        ScreenNotice::ALL
            .into_iter()
            .filter_map(|kind| {
                let text = self.screen_notice_text(kind)?;
                (screen.dismissed[kind as usize].as_deref() != Some(text.as_str()))
                    .then_some((kind, text))
            })
            .collect()
    }

    /// Dismiss one contextual notice until its text changes or clears.
    pub fn screen_dismiss_notice(&mut self, kind: ScreenNotice) {
        let text = self.screen_notice_text(kind);
        if let Some(screen) = self.screen.as_mut() {
            screen.dismissed[kind as usize] = text;
        }
    }

    /// Dismiss the selected host's connection failure; its red status stays.
    pub fn screen_dismiss_connection_failure(&mut self) {
        if let Some(screen) = self.screen.as_mut() {
            screen.failure_dismissed = true;
        }
    }

    /// Dismiss the shown SSH report; the screen stays open.
    pub fn screen_dismiss_test_report(&mut self) {
        if self.screen_test_report().is_some() {
            self.ssh_notice = None;
        }
    }
}

impl AppModel {
    /// A draft belongs to the prompt it was typed for; another prompt, or
    /// none, starts from an empty one.
    fn sync_draft(&mut self) {
        let shown = self.prompt_identity();
        if shown != self.draft_for {
            crate::credential_cache::wipe_in_place(&mut self.prompt_draft);
            self.draft_for = shown;
        }
    }

    /// Owner and id of the prompt shown now, the card's before the screen's.
    fn prompt_identity(&self) -> Option<PromptIdentity> {
        if let Some(card) = self.ssh_card.as_ref() {
            return Some(match card {
                PromptCard::Probe(ticket, prompt) => {
                    (0, ticket.authority, ticket.attempt, prompt.id)
                }
            });
        }
        let screen = self.screen.as_ref()?;
        let (prompt, owner) = screen.prompt.as_ref()?;
        let session = screen.remote.as_ref()?;
        Some((
            match owner {
                PromptOwner::Stage => 2,
                PromptOwner::Browse => 3,
            },
            session.id,
            0,
            prompt.id,
        ))
    }

    /// Drop the shown card when `owned` says its attempt ended, was replaced
    /// or cancelled, and wipe its draft in the same place, so a card is never
    /// answered after its owner is gone.
    fn drop_card(&mut self, owned: impl Fn(&PromptCard) -> bool) {
        if self.ssh_card.as_ref().is_some_and(owned) {
            self.ssh_card = None;
            crate::credential_cache::wipe_in_place(&mut self.prompt_draft);
        }
    }

    /// Deliver a card answer to the connection test that emitted it. A card
    /// of an earlier test reaches nothing.
    fn answer_probe_card(
        &mut self,
        ticket: crate::ssh_servers::ProbeTicket,
        prompt: &made_platform::ssh_askpass::PromptRequest,
        answer: Option<made_platform::ssh_askpass::PromptAnswer>,
        typed: bool,
        stop: bool,
        text: &str,
    ) {
        let Some(probe) = self.probe.as_ref().filter(|probe| probe.ticket() == ticket) else {
            return;
        };
        // An expired prompt is never answered: OpenSSH stopped waiting.
        if crate::credential_cache::expired(prompt) {
            return;
        }
        // Held only once the test took the answer; cached on success.
        if probe.answer(prompt.id, answer) && typed {
            self.probe_secret.typed(prompt, text);
        }
        if stop {
            probe.cancel();
            self.probe = None;
        }
    }

    fn note_card_reply(&mut self, class: crate::remote_session::SshPromptClass, accept: bool) {
        match class {
            crate::remote_session::SshPromptClass::ChangedHostKey { .. } => {
                self.ssh_host_key_changed = true;
                self.ssh_notice = Some(
                    crate::remote_session::SshFailureClass::ChangedHostKey
                        .detail()
                        .to_owned(),
                );
            }
            crate::remote_session::SshPromptClass::UnknownHost { .. } if !accept => {
                self.ssh_notice = Some(
                    crate::remote_session::SshFailureClass::Cancelled
                        .detail()
                        .to_owned(),
                );
            }
            _ => {}
        }
    }

    fn spawn_probe(&mut self, request: crate::ssh_servers::ProbeRequest) -> ProbeAttempt {
        #[cfg(test)]
        {
            let (attempt, script) = crate::ssh_servers::scripted_probe(request.ticket);
            self.seams.probes.push(script);
            attempt
        }
        #[cfg(not(test))]
        crate::ssh_servers::spawn_probe(request, self.wake.clone())
    }

    fn spawn_stage(
        &mut self,
        metadata: ServerMetadata,
        target: String,
    ) -> crate::ssh_servers::StageAttempt {
        #[cfg(test)]
        {
            let _ = (metadata, target);
            let (attempt, script) = crate::ssh_servers::scripted_stage();
            self.seams.stages.push(script);
            attempt
        }
        #[cfg(not(test))]
        crate::ssh_servers::spawn_consented_stage(
            metadata,
            APP_VERSION.to_owned(),
            target,
            self.wake.clone(),
        )
    }

    fn connect_browse(
        &mut self,
        metadata: &ServerMetadata,
        target: &str,
        browse: crate::remote_workspace::RemoteBrowse,
    ) -> Result<
        crate::remote_workspace::BrowseConnection<crate::ssh_servers::BrowseStream>,
        crate::ssh_servers::AttemptError,
    > {
        #[cfg(test)]
        {
            let _ = (metadata, target);
            let server = crate::ssh_servers::ScriptedServer::default();
            let stream = server.stream();
            self.seams.servers.push(server);
            Ok(crate::remote_workspace::BrowseConnection::new(
                stream, browse,
            ))
        }
        #[cfg(not(test))]
        crate::ssh_servers::connect_browse(metadata, APP_VERSION, target, browse, &self.wake)
    }
}

/// The SSH card shown for a connection test, always with the attempt that
/// emitted it: no card exists without its owner.
enum PromptCard {
    /// Emitted by the connection test with this ticket.
    Probe(
        crate::ssh_servers::ProbeTicket,
        made_platform::ssh_askpass::PromptRequest,
    ),
}

impl PromptCard {
    fn prompt(&self) -> &made_platform::ssh_askpass::PromptRequest {
        match self {
            Self::Probe(_, prompt) => prompt,
        }
    }

    fn is_probe(&self) -> bool {
        matches!(self, Self::Probe(..))
    }
}

/// Owner kind, server, attempt and prompt id of a shown prompt.
type PromptIdentity = (u8, AuthorityId, u64, u64);

/// How one answer to a card is delivered.
struct CardReply {
    class: crate::remote_session::SshPromptClass,
    answer: Option<made_platform::ssh_askpass::PromptAnswer>,
    /// A typed password the owner may cache once it authenticates.
    typed: bool,
    /// The owner's attempt stops: a changed key always, other cards on decline.
    stop: bool,
}

impl CardReply {
    fn new(prompt: &made_platform::ssh_askpass::PromptRequest, accept: bool, text: &str) -> Self {
        use crate::remote_session::SshPromptClass;
        let class = crate::remote_session::classify_prompt(&prompt.text);
        let answer = match (&class, accept) {
            (SshPromptClass::UnknownHost { .. }, true) => b"yes".to_vec(),
            (SshPromptClass::Secret { .. }, true) => text.as_bytes().to_vec(),
            _ => Vec::new(),
        };
        let given = accept && !matches!(class, SshPromptClass::ChangedHostKey { .. });
        let secret = matches!(class, SshPromptClass::Secret { .. });
        let live = !crate::credential_cache::expired(prompt);
        Self {
            answer: given
                .then(|| made_platform::ssh_askpass::PromptAnswer::new(answer).ok())
                .flatten(),
            typed: secret && accept,
            stop: live
                && (matches!(class, SshPromptClass::ChangedHostKey { .. }) || (!accept && !secret)),
            class,
        }
    }
}

/// The scripted far ends of the SSH attempts unit tests start: no OpenSSH
/// runs under test.
#[cfg(test)]
#[derive(Default)]
struct Seams {
    probes: Vec<crate::ssh_servers::ScriptedAttempt<crate::ssh_servers::ProbeReport>>,
    stages: Vec<crate::ssh_servers::ScriptedAttempt<()>>,
    servers: Vec<crate::ssh_servers::ScriptedServer>,
}

/// Close the screen's browse grant, if any. No tab is affected.
fn end_remote(screen: &mut Screen) {
    if let Some(mut session) = screen.remote.take() {
        match &mut session.link {
            RemoteLink::Browsing(connection) => {
                connection.close(Instant::now());
            }
            RemoteLink::Staging { attempt, .. } => attempt.cancel(),
            _ => {}
        }
    }
    screen.prompt = None;
    screen.address_check = None;
    screen.resuming = None;
}

/// What a launch revalidation reply starts.
#[derive(Debug, PartialEq, Eq)]
enum LaunchCheck {
    /// The host, button or effective launch path changed since the check was
    /// sent: nothing starts and nothing is shown.
    Stale,
    /// Start in this path: the effective launch path the user chose, which the
    /// server just confirmed. A different canonical path it reports (a
    /// symlink resolved there) is never substituted.
    Launch(RemotePath),
    /// The folder vanished or became unreadable; nothing starts.
    Failed(String),
}

fn revalidated_launch(
    model: &OpenWorkspace,
    kind: LaunchKind,
    requested: RemotePath,
    result: Result<RemotePath, AddressError>,
) -> LaunchCheck {
    let current = model
        .launch_request(kind)
        .and_then(|request| remote_path(&request.path));
    if current.as_ref() != Some(&requested) {
        return LaunchCheck::Stale;
    }
    match result {
        Ok(_) => LaunchCheck::Launch(requested),
        Err(error) => LaunchCheck::Failed(format!(
            "{}: {}. Nothing was started.",
            crate::sanitize::sanitize_display(&String::from_utf8_lossy(requested.as_bytes()), 900),
            error.message()
        )),
    }
}

fn apply_listing(
    screen: &mut Screen,
    path: RemotePath,
    folders: Vec<crate::remote_workspace::RemoteFolder>,
    truncated: bool,
) {
    let tree = &mut screen.remote_tree;
    let root = screen.model.remote_root().and_then(remote_path);
    let selected = tree
        .selection
        .and_then(|index| tree.rows.get(index))
        .map(|row| row.path.clone());
    if root.as_ref() == Some(&path) {
        // A folder still listed keeps its expanded subtree; a folder no longer
        // listed leaves with its whole subtree.
        let mut previous = std::mem::take(&mut tree.rows);
        for folder in folders {
            match previous
                .iter()
                .position(|row| row.depth == 0 && row.path == folder.path)
            {
                Some(start) => {
                    let end = previous[start + 1..]
                        .iter()
                        .position(|row| row.depth == 0)
                        .map_or(previous.len(), |offset| start + 1 + offset);
                    tree.rows.extend(previous.drain(start..end));
                }
                None => tree.rows.push(RemoteRow::new(folder, 0)),
            }
        }
        tree.truncated = truncated;
        tree.error = None;
    } else {
        let Some(index) = tree.rows.iter().position(|row| row.path == path) else {
            return;
        };
        let row = &mut tree.rows[index];
        if !row.expanded && !row.expanding {
            // Collapsed since it was asked for: a late listing changes nothing.
            return;
        }
        row.expanded = true;
        row.expanding = false;
        let depth = row.depth;
        let end = tree.subtree_end(index);
        // As at the root: a child still listed keeps its expanded subtree.
        let mut previous: Vec<RemoteRow> = tree.rows.drain(index + 1..end).collect();
        let mut children = Vec::with_capacity(folders.len());
        for folder in folders {
            match previous
                .iter()
                .position(|row| row.depth == depth + 1 && row.path == folder.path)
            {
                Some(start) => {
                    let end = previous[start + 1..]
                        .iter()
                        .position(|row| row.depth <= depth + 1)
                        .map_or(previous.len(), |offset| start + 1 + offset);
                    children.extend(previous.drain(start..end));
                }
                None => children.push(RemoteRow::new(folder, depth + 1)),
            }
        }
        tree.rows.splice(index + 1..index + 1, children);
    }
    tree.revision = tree.revision.wrapping_add(1);
    tree.selection = selected.and_then(|path| tree.rows.iter().position(|row| row.path == path));
    sync_remote_selection(screen);
}

fn remote_toggle(screen: &mut Screen, index: usize) {
    let row = &mut screen.remote_tree.rows[index];
    if row.expanded {
        screen.remote_tree.collapse(index);
        return;
    }
    if row.expanding {
        // A second toggle before the listing arrives cancels the expansion.
        row.expanding = false;
        return;
    }
    let path = row.path.clone();
    if let Some(RemoteSession {
        link: RemoteLink::Browsing(connection),
        ..
    }) = screen.remote.as_mut()
    {
        if connection.browse_mut().list(path).is_ok() {
            screen.remote_tree.rows[index].expanding = true;
        }
    }
}

fn sync_remote_selection(screen: &mut Screen) {
    let path = screen
        .remote_tree
        .selection
        .and_then(|index| screen.remote_tree.rows.get(index))
        .and_then(|row| crate::open_workspace::remote_key(&row.path));
    screen.model.set_remote_selection(path);
}

fn retire_preparation(receiver: Receiver<Workbench>) {
    let spawn = thread::Builder::new()
        .name("made-workspace-prepare-reaper".to_owned())
        .spawn(move || {
            if let Ok(mut workbench) = receiver.recv() {
                workbench.shutdown();
            }
        });
    if let Err(error) = spawn {
        eprintln!("made: could not start workspace preparation reaper: {error}");
    }
}

fn retire_workbench(mut workbench: Workbench) {
    let spawn = thread::Builder::new()
        .name("made-workspace-reaper".to_owned())
        .spawn(move || workbench.shutdown());
    if let Err(error) = spawn {
        // The closure (and its owner) was dropped when spawning failed; the
        // Workbench Drop implementation still shuts it down on this thread.
        eprintln!("made: could not start workspace reaper: {error}");
    }
}

impl Drop for AppModel {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use made_platform::native_backdrop::NativeBackdropKind;

    const FAMILIES: [PlatformFamily; 3] = [
        PlatformFamily::MacOs,
        PlatformFamily::Windows,
        PlatformFamily::Linux,
    ];

    #[test]
    fn native_options_macos_keeps_the_frame_and_extends_content_under_a_transparent_title_bar() {
        let viewport = native_options_for(PlatformFamily::MacOs).viewport;
        assert_ne!(viewport.decorations, Some(false), "the traffic lights stay");
        assert_eq!(viewport.fullsize_content_view, Some(true));
        assert_eq!(
            viewport.titlebar_shown,
            Some(false),
            "a transparent title bar"
        );
        assert_eq!(
            viewport.title_shown,
            Some(false),
            "the title text is hidden"
        );
        assert_ne!(viewport.titlebar_buttons_shown, Some(false));
    }

    #[test]
    fn native_options_windows_and_linux_have_no_decorations() {
        for family in [PlatformFamily::Windows, PlatformFamily::Linux] {
            let viewport = native_options_for(family).viewport;
            assert_eq!(viewport.decorations, Some(false), "{family:?}");
            assert_eq!(viewport.fullsize_content_view, None, "{family:?}");
            assert_eq!(viewport.titlebar_shown, None, "{family:?}");
            assert_eq!(viewport.title_shown, None, "{family:?}");
        }
    }

    #[test]
    fn native_options_every_family_keeps_the_title_size_and_transparency() {
        for family in FAMILIES {
            let options = native_options_for(family);
            let viewport = &options.viewport;
            assert_eq!(viewport.title.as_deref(), Some("Made"), "{family:?}");
            assert_eq!(viewport.min_inner_size, Some(egui::vec2(720.0, 480.0)));
            assert_eq!(viewport.inner_size, Some(egui::vec2(1280.0, 800.0)));
            assert_eq!(viewport.transparent, Some(theme::TRANSLUCENT_WINDOW));
            assert!(viewport.icon.is_some());
            assert!(!options.clipboard_shortcuts);
        }
        // The shipped options are the current family's.
        let current = native_options();
        let expected = native_options_for(PlatformFamily::current());
        assert_eq!(current.viewport.decorations, expected.viewport.decorations);
        assert_eq!(
            current.viewport.fullsize_content_view,
            expected.viewport.fullsize_content_view
        );
    }

    #[test]
    fn native_backdrop_status_is_stored_and_exposed() {
        if crate::isolated_home::isolated(
            "app::tests::native_backdrop_status_is_stored_and_exposed",
        ) {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let mut model = AppModel::new(
            LaunchArgs {
                workspace: crate::workspace::WorkspaceSelection::Explicit(
                    temp.path().to_path_buf(),
                ),
                smoke_test: None,
            },
            AppOptions::new(),
        );

        assert_eq!(
            model.native_backdrop().kind(),
            NativeBackdropKind::InAppGlass
        );
        assert!(!model.native_backdrop().is_applied());
        assert!(model
            .native_backdrop()
            .reason()
            .contains("not been checked"));

        model.set_native_backdrop(NativeBackdropStatus {
            kind: NativeBackdropKind::WindowsAcrylic,
            applied: true,
            reason: "test status".to_owned(),
        });
        assert_eq!(
            model.native_backdrop().kind(),
            NativeBackdropKind::WindowsAcrylic
        );
        assert!(model.native_backdrop().is_applied());
        assert_eq!(model.native_backdrop().reason(), "test status");

        model.shutdown();
    }

    #[test]
    fn the_remote_cleanup_notice_floats_in_the_corner_not_in_the_strip() {
        if crate::isolated_home::isolated(
            "app::tests::the_remote_cleanup_notice_floats_in_the_corner_not_in_the_strip",
        ) {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let picker = crate::WorkspacePicker::new(temp.path()).unwrap();
        let mut model = AppModel::from_launch(
            crate::workspace::WorkspaceLaunch::Picker {
                picker,
                error: None,
            },
            AppOptions::new(),
        );
        let (sender, watch) = mpsc::channel();
        model.remote_closes.push(watch);
        sender
            .send(crate::remote_session::CloseReport::Unconfirmed)
            .unwrap();
        model.poll_remote_closes();
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 800.0),
            )),
            ..Default::default()
        };
        // The first pass only sizes the floating area.
        let mut output = ctx.run_ui(raw.clone(), |ui| {
            let chrome = model.chrome_layout(ui.ctx());
            crate::ui::workspace_strip(&mut model, ui, &chrome);
        });
        output.textures_delta.clear();
        let mut output = ctx.run_ui(raw, |ui| {
            let chrome = model.chrome_layout(ui.ctx());
            crate::ui::workspace_strip(&mut model, ui, &chrome);
        });
        output.textures_delta.clear();
        fn find(shape: &egui::Shape) -> Option<egui::Rect> {
            match shape {
                egui::Shape::Text(text) if text.galley.job.text == "remote cleanup unconfirmed" => {
                    Some(egui::Rect::from_min_size(text.pos, text.galley.size()))
                }
                egui::Shape::Vec(shapes) => shapes.iter().find_map(find),
                _ => None,
            }
        }
        let rect = output
            .shapes
            .iter()
            .find_map(|clipped| find(&clipped.shape))
            .expect("the notice is painted");
        assert!(
            rect.top() > 700.0 && rect.left() < 100.0,
            "the notice sits in the bottom-left corner, not under the tab strip: {rect:?}"
        );
    }

    #[test]
    fn confirmed_remote_close_shows_no_notice_and_unconfirmed_does() {
        if crate::isolated_home::isolated(
            "app::tests::confirmed_remote_close_shows_no_notice_and_unconfirmed_does",
        ) {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let picker = crate::WorkspacePicker::new(temp.path()).unwrap();
        let mut model = AppModel::from_launch(
            crate::workspace::WorkspaceLaunch::Picker {
                picker,
                error: None,
            },
            AppOptions::new(),
        );

        let (sender, watch) = mpsc::channel();
        model.remote_closes.push(watch);
        sender
            .send(crate::remote_session::CloseReport::Confirmed)
            .unwrap();
        model.poll_remote_closes();
        assert_eq!(model.remote_close_notice(), None);
        assert_eq!(model.ssh_notice(), None);

        let (sender, watch) = mpsc::channel();
        model.remote_closes.push(watch);
        sender
            .send(crate::remote_session::CloseReport::Unconfirmed)
            .unwrap();
        model.poll_remote_closes();
        assert_eq!(
            model.remote_close_notice(),
            Some("remote cleanup unconfirmed")
        );
        assert_eq!(model.ssh_notice(), Some("remote cleanup unconfirmed"));

        model.poll_remote_closes();
        assert_eq!(
            model.remote_close_notice(),
            Some("remote cleanup unconfirmed")
        );

        // The notice is a transient toast, not a permanent label: once its
        // time passes it leaves and stops asking the window to paint.
        model.remote_close_notice_until = Some(Instant::now());
        model.poll_remote_closes();
        assert_eq!(model.remote_close_notice(), None);
        assert_eq!(model.ssh_notice(), None);

        let (sender, watch) = mpsc::channel();
        model.remote_closes.push(watch);
        sender
            .send(crate::remote_session::CloseReport::Unconfirmed)
            .unwrap();
        model.poll_remote_closes();
        assert_eq!(
            model.remote_close_notice(),
            Some("remote cleanup unconfirmed")
        );

        let (sender, watch) = mpsc::channel();
        model.remote_closes.push(watch);
        sender
            .send(crate::remote_session::CloseReport::Confirmed)
            .unwrap();
        model.poll_remote_closes();
        assert_eq!(model.remote_close_notice(), None);

        model.shutdown();
    }

    // ── Open workspace SSH glue ─────────────────────────────────────────────

    use crate::remote_session::SshFailureClass;
    use crate::ssh_servers::{AttemptError, ProbeReport, ScriptedServer};
    use made_platform::ssh::SshEvent;
    use made_platform::ssh_askpass::PromptRequest;
    use made_remote::protocol::{
        BrowseEnvelope, BrowseOperation, Capabilities, DirectoryCheck, DirectoryEntry, EntryKind,
        RemoteTarget,
    };

    const PASSWORD: &str = "me@lab.invalid's password: ";

    fn path(text: &str) -> RemotePath {
        RemotePath::new(text.as_bytes().to_vec()).unwrap()
    }

    fn capabilities() -> Capabilities {
        Capabilities::new(RemoteTarget::LinuxX64, "probe")
    }

    fn prompt(id: u64, text: &str) -> PromptRequest {
        PromptRequest {
            id,
            text: text.to_owned(),
            expires_at: Instant::now() + Duration::from_secs(300),
        }
    }

    fn failure(class: SshFailureClass) -> AttemptError {
        AttemptError {
            class,
            detail: class.detail().to_owned(),
            fingerprint: None,
        }
    }

    /// The Open workspace screen over a temp folder with one saved SSH host
    /// in a private temp registry. Every SSH attempt is scripted.
    struct Fixture {
        model: AppModel,
        id: AuthorityId,
        ctx: egui::Context,
        server: Option<ScriptedServer>,
        pending: Vec<BrowseEnvelope>,
        _temp: tempfile::TempDir,
    }

    impl Fixture {
        /// The host is saved and shown; `detected` finishes its detection.
        fn new(initial: Option<&str>, detected: bool) -> Self {
            let temp = tempfile::tempdir().unwrap();
            let start = temp.path().join("start");
            std::fs::create_dir(&start).unwrap();
            let picker = crate::WorkspacePicker::new(&start).unwrap();
            let mut model = AppModel::from_launch(
                crate::workspace::WorkspaceLaunch::Picker {
                    picker,
                    error: None,
                },
                AppOptions::new(),
            );
            model.ssh = Ok(ServerRegistry::load(PrivateMetadataStorage::new(
                temp.path().join("registry"),
            ))
            .unwrap());
            let id = model
                .add_ssh_metadata(ServerMetadata {
                    display_name: "lab".into(),
                    host: "lab.invalid".into(),
                    user: None,
                    port: None,
                    key_file: None,
                    initial_directory: initial.map(path),
                })
                .unwrap();
            if detected {
                model.hold_ssh_probe_result(id, Ok(capabilities())).unwrap();
            }
            let ctx = egui::Context::default();
            model.sync_screen(&ctx);
            Self {
                model,
                id,
                ctx,
                server: None,
                pending: Vec::new(),
                _temp: temp,
            }
        }

        /// A detected host, selected: it waits for the staging consent.
        fn consent(initial: Option<&str>) -> Self {
            let mut fixture = Self::new(initial, true);
            fixture.model.screen_select_host(HostId::Ssh(fixture.id));
            assert!(fixture.model.screen_consent_pending());
            fixture
        }

        /// Approve the consent: staging runs (scripted).
        fn staging(initial: Option<&str>) -> Self {
            let mut fixture = Self::consent(initial);
            fixture.model.screen_answer_consent(true);
            fixture.sync();
            assert!(fixture.link_is(|link| matches!(link, RemoteLink::Staging { .. })));
            fixture
        }

        /// Staging succeeded: the browse grant is opening on a scripted server.
        fn browsing(initial: Option<&str>) -> Self {
            let mut fixture = Self::staging(initial);
            fixture.stage().done.send(Ok(())).unwrap();
            fixture.sync();
            fixture.server = Some(fixture.model.seams.servers.last().unwrap().clone());
            fixture
        }

        /// The server answered the open with `home`.
        fn opened(initial: Option<&str>, home: Option<&str>) -> Self {
            let mut fixture = Self::browsing(initial);
            let open = fixture
                .request(|operation| *operation == BrowseOperation::BrowseOpen)
                .expect("the open request");
            fixture.server().reply(
                &open,
                BrowseOperation::BrowseOpened {
                    home: home.map(path),
                },
            );
            fixture.sync();
            assert_eq!(fixture.connection(), HostConnection::Connected);
            fixture
        }

        fn sync(&mut self) {
            self.model.sync_screen(&self.ctx);
        }

        /// The cache key of the saved record as it is now.
        fn key(&self) -> crate::credential_cache::CacheKey {
            let registry = self.model.ssh.as_ref().unwrap();
            let snapshot = registry.snapshot(self.id).unwrap();
            crate::credential_cache::CacheKey::new(self.id, snapshot.server().metadata())
        }

        fn probe_ticket(&self) -> crate::ssh_servers::ProbeTicket {
            self.model.probe.as_ref().expect("a probe").ticket()
        }

        fn probe(&self) -> &crate::ssh_servers::ScriptedAttempt<ProbeReport> {
            self.model.seams.probes.last().expect("a probe attempt")
        }

        fn stage(&self) -> &crate::ssh_servers::ScriptedAttempt<()> {
            self.model.seams.stages.last().expect("a stage attempt")
        }

        fn server(&self) -> ScriptedServer {
            self.server.clone().expect("a browse grant")
        }

        fn screen(&self) -> &Screen {
            self.model.screen.as_ref().expect("the screen")
        }

        fn link_is(&self, check: impl Fn(&RemoteLink) -> bool) -> bool {
            self.screen()
                .remote
                .as_ref()
                .is_some_and(|session| check(&session.link))
        }

        fn connection(&mut self) -> HostConnection {
            self.model.refresh_host_states();
            self.model.open_workspace().unwrap().connection(self.id)
        }

        /// The first unanswered request matching `wanted`, after a pump.
        fn request(&mut self, wanted: impl Fn(&BrowseOperation) -> bool) -> Option<BrowseEnvelope> {
            self.sync();
            self.pending.extend(self.server().requests());
            let index = self
                .pending
                .iter()
                .position(|request| wanted(&request.operation))?;
            Some(self.pending.remove(index))
        }

        /// Answer the listing of `dir` with `folders`.
        fn list(&mut self, dir: &str, folders: &[&str]) {
            let request = self
                .request(|operation| {
                    matches!(operation, BrowseOperation::BrowseList { path: at } if *at == path(dir))
                })
                .unwrap_or_else(|| panic!("a listing request for {dir}"));
            self.server().reply(
                &request,
                BrowseOperation::BrowseListed {
                    path: path(dir),
                    entries: folders
                        .iter()
                        .map(|folder| DirectoryEntry {
                            path: path(folder),
                            kind: EntryKind::Directory,
                        })
                        .collect(),
                    truncated: false,
                    done: true,
                },
            );
            self.sync();
        }

        /// Answer the check of `requested` as the directory `canonical`.
        fn check(&mut self, requested: &str, canonical: &str) {
            let request = self
                .request(|operation| {
                    matches!(operation, BrowseOperation::BrowseCheck { path: at } if *at == path(requested))
                })
                .unwrap_or_else(|| panic!("a check request for {requested}"));
            self.server().reply(
                &request,
                BrowseOperation::BrowseChecked {
                    requested: path(requested),
                    result: DirectoryCheck::Directory {
                        path: path(canonical),
                    },
                },
            );
            self.sync();
        }

        fn rows(&mut self) -> Vec<(String, usize, bool)> {
            self.model
                .screen_rows()
                .iter()
                .map(|row| (row.name.clone(), row.depth, row.expanded))
                .collect()
        }

        fn root(&self) -> Option<PathBuf> {
            self.model
                .open_workspace()
                .unwrap()
                .remote_root()
                .map(Path::to_path_buf)
        }

        fn answer(&mut self, text: &str, accept: bool) {
            *self.model.prompt_draft() = text.to_owned();
            self.model.screen_answer_prompt(accept);
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            crate::credential_cache::forget_server(self.id);
        }
    }

    /// One stored Claude Code session in `/srv/app`, as the server lists it.
    fn server_sessions(title: &str) -> made_remote::sessions::SessionList {
        use made_remote::sessions::{DirectoryState, SessionRecord};
        SessionList {
            now_ms: 1_000_000,
            home: Some("/srv".into()),
            records: vec![SessionRecord {
                program: SessionProgram::Claude,
                id: "session-1".into(),
                title: Some(title.into()),
                directory: "/srv/app".into(),
                directory_state: DirectoryState::Ready,
                branch: None,
                created_ms: None,
                updated_ms: 1_000_000,
            }],
            truncated: false,
            failures: Vec::new(),
        }
    }

    /// Answer the session read that is waiting.
    fn answer_sessions(fixture: &mut Fixture, list: &SessionList) {
        let request = fixture
            .request(|operation| matches!(operation, BrowseOperation::BrowseSessions { .. }))
            .expect("a session read");
        assert_eq!(
            request.operation,
            BrowseOperation::BrowseSessions {
                programs: vec![SessionProgram::Claude],
                chats: Vec::new(),
            }
        );
        fixture.server().reply(
            &request,
            BrowseOperation::BrowseSessionsResult {
                offset: 0,
                data: made_remote::protocol::Chunk::new(serde_json::to_vec(list).unwrap()).unwrap(),
                done: true,
            },
        );
        fixture.sync();
    }

    /// The scripted server with claude detected.
    fn claude_server() -> Fixture {
        let mut fixture = Fixture::opened(None, Some("/srv"));
        let id = fixture.id;
        fixture.model.hold_ssh_claude_detection(id, true).unwrap();
        fixture.sync();
        fixture
    }

    #[test]
    fn an_ssh_hosts_sessions_come_from_that_server_alone() {
        if crate::isolated_home::isolated(
            "app::tests::an_ssh_hosts_sessions_come_from_that_server_alone",
        ) {
            return;
        }
        use crate::recent_sessions::ListState;
        let mut fixture = Fixture::consent(None);
        let state = |fixture: &Fixture| fixture.model.screen_sessions().unwrap().state();
        fixture.sync();
        assert_eq!(state(&fixture), ListState::NeedsHelper);
        let mut fixture = Fixture::staging(None);
        assert_eq!(state(&fixture), ListState::Connecting);
        fixture
            .stage()
            .done
            .send(Err(failure(SshFailureClass::UpdateRequired)))
            .unwrap();
        fixture.sync();
        fixture.sync();
        assert_eq!(state(&fixture), ListState::UpdateHelper);

        let mut fixture = Fixture::opened(None, Some("/srv"));
        fixture.sync();
        assert_eq!(state(&fixture), ListState::NoAgents);

        let mut fixture = claude_server();
        assert_eq!(state(&fixture), ListState::Loading);
        answer_sessions(&mut fixture, &server_sessions("On the server"));
        let row = fixture.model.screen_sessions().unwrap().row(0).unwrap();
        assert_eq!(
            (row.title.as_str(), row.folder.as_str()),
            ("On the server", "~/app")
        );

        fixture.model.screen_select_host(HostId::Local);
        fixture.sync();
        assert!(fixture.model.screen_sessions().unwrap().is_empty());
    }

    #[test]
    fn a_failed_session_read_is_told_only_by_the_sessions_side() {
        if crate::isolated_home::isolated(
            "app::tests::a_failed_session_read_is_told_only_by_the_sessions_side",
        ) {
            return;
        }
        use crate::recent_sessions::ListState;
        let mut fixture = claude_server();
        let request = fixture
            .request(|operation| matches!(operation, BrowseOperation::BrowseSessions { .. }))
            .unwrap();
        fixture.server().reply(
            &request,
            BrowseOperation::Error {
                code: made_remote::protocol::ErrorCode::Io,
            },
        );
        fixture.sync();
        let sessions = fixture.model.screen_sessions().unwrap();
        assert_eq!(sessions.state(), ListState::Failed);
        assert_eq!(fixture.connection(), HostConnection::Connected);
        assert!(fixture.model.screen_visible_notices().is_empty());
    }

    #[test]
    fn a_new_test_of_the_connected_host_keeps_its_sessions() {
        if crate::isolated_home::isolated(
            "app::tests::a_new_test_of_the_connected_host_keeps_its_sessions",
        ) {
            return;
        }
        let mut fixture = claude_server();
        answer_sessions(&mut fixture, &server_sessions("On the server"));
        let id = fixture.id;
        let registry = fixture.model.ssh.as_mut().unwrap();
        let ticket = registry.begin_probe(id).unwrap().0.ticket;
        fixture.sync();
        assert_eq!(fixture.model.screen_sessions().unwrap().len(), 1);
        let registry = fixture.model.ssh.as_mut().unwrap();
        registry
            .finish_probe(ticket, Err(made_remote::protocol::ErrorCode::Io))
            .unwrap();
        fixture.sync();
        assert_eq!(fixture.model.screen_sessions().unwrap().len(), 1);
    }

    #[test]
    fn a_check_ends_with_its_connection() {
        if crate::isolated_home::isolated("app::tests::a_check_ends_with_its_connection") {
            return;
        }
        let mut fixture = claude_server();
        answer_sessions(&mut fixture, &server_sessions("On the server"));
        fixture.model.screen_open_session(0);
        assert_eq!(fixture.model.screen_session_opening(), Some(0));
        end_remote(fixture.model.screen.as_mut().unwrap());
        assert_eq!(fixture.model.screen_session_opening(), None);
    }

    #[test]
    fn a_server_session_opens_once_after_the_server_checked_it() {
        if crate::isolated_home::isolated(
            "app::tests::a_server_session_opens_once_after_the_server_checked_it",
        ) {
            return;
        }
        use made_remote::protocol::ResumeCheck;
        for (result, opens) in [
            (ResumeCheck::Ready, true),
            (ResumeCheck::FolderMissing, true),
            (ResumeCheck::FolderUnreadable, false),
            (ResumeCheck::ProgramMissing, false),
        ] {
            let mut fixture = claude_server();
            answer_sessions(&mut fixture, &server_sessions("On the server"));
            let home = Some(path("/home/me"));
            fixture.model.screen.as_mut().unwrap().server_home = home.clone();
            fixture.model.screen_open_session(0);
            fixture.model.screen_open_session(0);
            let wanted = |operation: &BrowseOperation| {
                matches!(operation, BrowseOperation::BrowseResumeCheck { .. })
            };
            let request = fixture.request(wanted).expect("the check");
            assert!(fixture.request(wanted).is_none(), "one check per session");
            assert_eq!(
                fixture.model.workspace_count(),
                0,
                "nothing starts unchecked"
            );
            fixture.server().reply(
                &request,
                BrowseOperation::BrowseResumeChecked {
                    program: SessionProgram::Claude,
                    path: path("/srv/app"),
                    result,
                },
            );
            fixture.sync();
            assert_eq!(fixture.model.workspace_count(), usize::from(opens));
            assert_eq!(fixture.model.screen_launch_error().is_none(), opens);
            assert_eq!(fixture.model.is_picker(), !opens);
            if opens {
                let tab = fixture.model.workbench().unwrap();
                let missing = result == ResumeCheck::FolderMissing;
                assert_eq!(
                    tab.remote_missing_launch(),
                    missing.then_some(home.as_ref()),
                    "the tab knows that its folder is gone and where it starts"
                );
            }
        }
    }

    #[test]
    fn a_server_session_is_deleted_by_that_server_after_the_confirmation() {
        if crate::isolated_home::isolated(
            "app::tests::a_server_session_is_deleted_by_that_server_after_the_confirmation",
        ) {
            return;
        }
        let wanted = |operation: &BrowseOperation| {
            matches!(operation, BrowseOperation::BrowseSessionDelete { .. })
        };
        for (outcome, problem) in [
            (SessionDeletion::Deleted, None),
            (SessionDeletion::Incomplete, Some("only partly deleted")),
            (
                SessionDeletion::Failed,
                Some("Session not deleted: Claude Code"),
            ),
            (SessionDeletion::ProgramMissing, Some("was not found")),
            (SessionDeletion::NoAnswer, Some("It is not known whether")),
        ] {
            let mut fixture = claude_server();
            let list = server_sessions("On the server");
            answer_sessions(&mut fixture, &list);
            assert!(fixture.model.screen_ask_delete_session(0));
            fixture.model.screen_answer_delete_session(false);
            fixture.sync();
            assert!(fixture.request(wanted).is_none(), "the x deletes nothing");

            assert!(fixture.model.screen_ask_delete_session(0));
            fixture.model.screen_answer_delete_session(true);
            let request = fixture.request(wanted).expect("the deletion");
            assert_eq!(
                request.operation,
                BrowseOperation::BrowseSessionDelete {
                    program: SessionProgram::Claude,
                    id: "session-1".into(),
                    start: DeletionStart::Inactive,
                }
            );
            // Nothing else is asked or opened of it meanwhile.
            assert!(!fixture.model.screen_ask_delete_session(0));
            fixture.model.screen_open_session(0);
            assert_eq!(fixture.model.screen_session_opening(), None);
            // A read that starts before the end may still see the session.
            fixture.model.screen_sessions_mut().unwrap().refresh();
            fixture.sync();
            fixture.server().reply(
                &request,
                BrowseOperation::BrowseSessionDeleted {
                    program: SessionProgram::Claude,
                    id: "session-1".into(),
                    outcome,
                },
            );
            fixture.sync();
            let gone = matches!(
                outcome,
                SessionDeletion::Deleted | SessionDeletion::Incomplete
            );
            let rows = |fixture: &Fixture| fixture.model.screen_sessions().unwrap().len();
            assert_eq!(rows(&fixture), usize::from(!gone), "{outcome:?}");
            answer_sessions(&mut fixture, &list);
            assert_eq!(rows(&fixture), usize::from(!gone), "{outcome:?}: old read");
            match (fixture.model.screen_launch_error(), problem) {
                (None, None) => {}
                (Some(shown), Some(problem)) => assert!(shown.contains(problem), "{shown}"),
                other => panic!("{outcome:?}: {other:?}"),
            }
            // It is read again, and that answer counts.
            fixture.sync();
            answer_sessions(&mut fixture, &list);
            assert_eq!(rows(&fixture), 1);
        }
    }

    /// Answer the question about active sessions with the listed one, running
    /// in Claude Code's background.
    fn answer_active(fixture: &mut Fixture) {
        let list = ActiveList {
            now_ms: 1_000_000,
            sessions: vec![made_remote::sessions::ActiveSession {
                program: SessionProgram::Claude,
                id: "session-1".into(),
                attach: Some("1a2b3c4d".into()),
                background: true,
                title: None,
                directory: None,
                directory_state: None,
                status: ActiveStatus::Running,
                since_ms: None,
            }],
            failures: Vec::new(),
        };
        answer_active_with(fixture, &list);
    }

    fn answer_active_with(fixture: &mut Fixture, list: &ActiveList) {
        let request = fixture
            .request(|operation| matches!(operation, BrowseOperation::BrowseActiveSessions { .. }))
            .expect("a question about active sessions");
        assert_eq!(
            request.operation,
            BrowseOperation::BrowseActiveSessions {
                program: SessionProgram::Claude
            }
        );
        fixture.server().reply(
            &request,
            BrowseOperation::BrowseSessionsResult {
                offset: 0,
                data: made_remote::protocol::Chunk::new(serde_json::to_vec(list).unwrap()).unwrap(),
                done: true,
            },
        );
        fixture.sync();
    }

    fn answer_kept(fixture: &mut Fixture, sessions: Vec<KeptSession>) {
        let request = fixture
            .request(|operation| *operation == BrowseOperation::BrowseKeptSessions)
            .expect("a question about kept sessions");
        let list = made_remote::kept::KeptList {
            now_ms: 1_000_000,
            sessions,
        };
        let data = serde_json::to_vec(&list).unwrap();
        fixture.server().reply(
            &request,
            BrowseOperation::BrowseSessionsResult {
                offset: 0,
                data: made_remote::protocol::Chunk::new(data).unwrap(),
                done: true,
            },
        );
        fixture.sync();
    }

    #[test]
    fn a_servers_active_sessions_are_attached_to_and_stopped_there() {
        if crate::isolated_home::isolated(
            "app::tests::a_servers_active_sessions_are_attached_to_and_stopped_there",
        ) {
            return;
        }
        let mut fixture = claude_server();
        answer_sessions(&mut fixture, &server_sessions("On the server"));
        answer_active(&mut fixture);
        let sessions = fixture.model.screen_sessions().unwrap();
        assert_eq!((sessions.len(), sessions.active_len()), (1, 1));
        let again = |operation: &BrowseOperation| {
            matches!(operation, BrowseOperation::BrowseActiveSessions { .. })
        };
        assert!(fixture.request(again).is_none(), "not before the interval");
        let screen = fixture.model.screen.as_mut().unwrap();
        screen.server_active_due = Some(Instant::now());
        fixture.sync();
        assert!(fixture.request(again).is_some());
        assert!(fixture.request(again).is_none(), "one at a time");

        assert!(fixture.model.screen_ask_delete_session(0));
        fixture.model.screen_answer_delete_session(true);
        let request = fixture
            .request(|operation| matches!(operation, BrowseOperation::BrowseSessionDelete { .. }))
            .expect("the deletion");
        assert_eq!(
            request.operation,
            BrowseOperation::BrowseSessionDelete {
                program: SessionProgram::Claude,
                id: "session-1".into(),
                start: DeletionStart::Background,
            }
        );

        let mut fixture = claude_server();
        answer_sessions(&mut fixture, &server_sessions("On the server"));
        answer_active(&mut fixture);
        fixture.model.screen_open_session(0);
        let waiting = fixture.screen().resuming.clone().expect("the check");
        assert_eq!(waiting.1.as_deref(), Some("1a2b3c4d"));
    }

    fn kept(chat: Option<u32>, conversation: Option<&str>) -> KeptSession {
        use made_remote::protocol::LaunchTarget;
        let shell = chat.is_none() && conversation.is_none();
        KeptSession {
            tab: TabCapability::random().unwrap(),
            epoch: 3,
            version: "0".into(),
            target: if shell {
                LaunchTarget::Shell
            } else {
                LaunchTarget::Claude
            },
            program: (!shell).then_some(SessionProgram::Claude),
            conversation: conversation.map(str::to_owned),
            chat,
            folder: path("/srv/app"),
            standing: made_remote::kept::Standing::Works,
            since_ms: 900_000,
        }
    }

    /// SSH-20, `Find a session again` and `Take a session over`.
    #[test]
    fn a_session_that_went_on_on_its_server_is_listed_and_opens_where_it_is() {
        if crate::isolated_home::isolated(
            "app::tests::a_session_that_went_on_on_its_server_is_listed_and_opens_where_it_is",
        ) {
            return;
        }
        let version = made_remote::chat_link::VERSION;
        for (kept, title, mode) in [
            (
                kept(Some(version), Some("session-1")),
                "On the server",
                TabMode::Chat,
            ),
            (
                kept(None, Some("session-1")),
                "On the server",
                TabMode::Terminal,
            ),
            (kept(None, None), "app", TabMode::Terminal),
        ] {
            let mut fixture = claude_server();
            answer_sessions(&mut fixture, &server_sessions("On the server"));
            answer_kept(&mut fixture, vec![kept.clone()]);
            let sessions = fixture.model.screen_sessions().unwrap();
            assert_eq!(sessions.active_len(), 1);
            let row = sessions.row(0).unwrap();
            assert_eq!(row.title, title);
            assert_eq!(
                row.status_text().as_deref(),
                Some("In background · Running")
            );
            assert!(row.can_open());
            assert_eq!(row.can_delete(), kept.program.is_none());
            fixture.model.screen_open_session(0);
            assert_eq!(fixture.model.workspace_count(), 1);
            let tab = fixture.model.workbench().unwrap();
            assert_eq!(tab.mode(), mode);
            assert_eq!(tab.remote_session(), Some(&kept.tab));
            assert!(tab.tab_card().is_none(), "nothing is asked");
            let own = tab.has_session(SessionProgram::Claude, "session-1");
            assert_eq!(own, kept.program.is_some());
        }
    }

    /// SSH-20, `Another version`: its terminal opens, and its chat does not.
    #[test]
    fn a_chat_of_another_version_is_listed_and_does_not_open() {
        if crate::isolated_home::isolated(
            "app::tests::a_chat_of_another_version_is_listed_and_does_not_open",
        ) {
            return;
        }
        let mut fixture = claude_server();
        answer_sessions(&mut fixture, &server_sessions("On the server"));
        let other = made_remote::chat_link::VERSION + 1;
        answer_kept(&mut fixture, vec![kept(Some(other), Some("session-1"))]);
        let row = fixture.model.screen_sessions().unwrap().row(0).unwrap();
        assert!(!row.can_open() && !row.can_delete());
        assert!(row.outside_made().unwrap().contains("another version"));
        fixture.model.screen_open_session(0);
        assert_eq!(fixture.model.workspace_count(), 0);
    }

    /// SSH-20: a terminal needs no agent on its server, and one that a tab of
    /// this window has is not listed as another.
    #[test]
    fn a_terminal_that_went_on_is_listed_where_there_is_no_agent() {
        if crate::isolated_home::isolated(
            "app::tests::a_terminal_that_went_on_is_listed_where_there_is_no_agent",
        ) {
            return;
        }
        let mut fixture = Fixture::opened(None, Some("/srv"));
        fixture.sync();
        assert!(!fixture.model.screen_sessions().unwrap().is_offered());
        answer_kept(&mut fixture, vec![kept(None, None)]);
        fixture.sync();
        let sessions = fixture.model.screen_sessions().unwrap();
        assert!(sessions.is_offered());
        assert_eq!((sessions.len(), sessions.active_len()), (1, 1));
        fixture.model.screen.as_mut().unwrap().server_active_due = Some(Instant::now());
        fixture.sync();
        answer_kept(&mut fixture, Vec::new());
        fixture.sync();
        assert!(!fixture.model.screen_sessions().unwrap().is_offered());
    }

    /// SSH-20, `Stop a terminal`: the trash ends it on its server, and one that
    /// did not end stays.
    #[test]
    fn a_terminal_that_went_on_is_ended_on_its_server() {
        if crate::isolated_home::isolated(
            "app::tests::a_terminal_that_went_on_is_ended_on_its_server",
        ) {
            return;
        }
        for ended in [true, false] {
            let mut fixture = claude_server();
            let session = kept(None, None);
            answer_kept(&mut fixture, vec![session.clone()]);
            assert!(fixture.model.screen_ask_delete_session(0));
            fixture.model.screen_answer_delete_session(true);
            let (tab, epoch) = (session.tab.clone(), session.epoch);
            let end = BrowseOperation::BrowseKeptEnd { tab, epoch };
            let request = fixture
                .request(|operation| *operation == end)
                .expect("the end");
            assert!(fixture.model.session_delete.is_busy());
            fixture.sync();
            assert!(fixture.model.session_delete.is_busy(), "before the answer");
            let tab = session.tab.clone();
            fixture
                .server()
                .reply(&request, BrowseOperation::BrowseKeptEnded { tab, ended });
            fixture.sync();
            assert!(!fixture.model.session_delete.is_busy());
            // An answer from before the end does not bring it back.
            let sessions = &mut fixture.model.screen.as_mut().unwrap().sessions;
            let list = made_remote::kept::KeptList {
                now_ms: 1,
                sessions: vec![session],
            };
            sessions.apply_kept(list, 1);
            assert_eq!(sessions.len(), usize::from(!ended));
            assert_eq!(fixture.screen().launch_error.is_some(), !ended);
        }

        // Another Made took it while the row asked.
        let mut fixture = claude_server();
        answer_kept(&mut fixture, vec![kept(None, None)]);
        assert!(fixture.model.screen_ask_delete_session(0));
        fixture.sync();
        let sessions = &mut fixture.model.screen.as_mut().unwrap().sessions;
        let list = made_remote::kept::KeptList {
            now_ms: 1,
            sessions: Vec::new(),
        };
        sessions.apply_kept(list, 1);
        fixture.model.screen_answer_delete_session(true);
        assert!(!fixture.model.session_delete.is_busy());
        let told = fixture.screen().launch_error.clone().unwrap();
        assert!(told.contains("another Made"), "{told}");
    }

    /// The client that was attached has ended by the time the answer comes, and
    /// the tab, back at a shell, no longer says which session it had.
    #[test]
    fn the_tab_attached_to_a_stopped_session_closes_whatever_it_shows_by_then() {
        if crate::isolated_home::isolated(
            "app::tests::the_tab_attached_to_a_stopped_session_closes_whatever_it_shows_by_then",
        ) {
            return;
        }
        for (outcome, tabs) in [(SessionDeletion::Deleted, 0), (SessionDeletion::Failed, 1)] {
            let mut fixture = claude_server();
            answer_sessions(&mut fixture, &server_sessions("On the server"));
            let home = PathBuf::from(std::env::var_os("HOME").unwrap());
            let shell = crate::tui::TerminalTarget::Shell;
            let workbench = Workbench::start(None, None, home, shell, Instant::now());
            let screen = fixture.model.screen.take();
            fixture
                .model
                .insert_workbench(workbench, WorkspaceSource::Picker);
            fixture.model.screen = screen;
            let tab = fixture.model.workspaces[0].0;
            let key = SessionKey {
                program: Some(SessionProgram::Claude),
                id: "session-1".into(),
            };
            let host = HostId::Ssh(fixture.id);
            fixture.model.session_delete.running = Some((host, key.clone()));
            fixture.model.session_delete.tab = Some(tab);
            fixture.model.finish_session_delete(host, &key, outcome);
            assert_eq!(fixture.model.workspaces.len(), tabs, "{outcome:?}");
            assert_eq!(fixture.model.session_delete.tab, None);
        }
    }

    #[test]
    fn a_tab_with_another_active_session_is_not_closed_for_a_deletion() {
        if crate::isolated_home::isolated(
            "app::tests::a_tab_with_another_active_session_is_not_closed_for_a_deletion",
        ) {
            return;
        }
        let mut fixture = claude_server();
        let home = PathBuf::from(std::env::var_os("HOME").unwrap());
        let shell = crate::tui::TerminalTarget::Shell;
        let mut workbench = Workbench::start(None, None, home, shell, Instant::now());
        workbench.hold_grok_sessions(&["first", "last"]);
        let screen = fixture.model.screen.take();
        fixture
            .model
            .insert_workbench(workbench, WorkspaceSource::Picker);
        fixture.model.screen = screen;
        let key = SessionKey {
            program: Some(SessionProgram::Grok),
            id: "last".into(),
        };
        let error = fixture
            .model
            .stop_and_delete(HostId::Local, key, None, true)
            .unwrap_err();
        assert!(error.contains("another session is active"), "{error}");
        assert_eq!(fixture.model.workspaces.len(), 1);
        assert!(!fixture.model.session_delete.is_busy());
        let terminal = fixture.model.workspaces[0].1.terminal().unwrap();
        assert!(terminal.is_running());
    }

    #[test]
    fn a_server_is_not_asked_what_is_active_while_the_window_is_hidden() {
        if crate::isolated_home::isolated(
            "app::tests::a_server_is_not_asked_what_is_active_while_the_window_is_hidden",
        ) {
            return;
        }
        let mut fixture = claude_server();
        answer_sessions(&mut fixture, &server_sessions("On the server"));
        answer_active(&mut fixture);
        let asks = |operation: &BrowseOperation| {
            matches!(operation, BrowseOperation::BrowseActiveSessions { .. })
        };
        for hidden in [true, false] {
            let mut input = egui::RawInput::default();
            let viewport = input.viewports.entry(egui::ViewportId::ROOT).or_default();
            viewport.minimized = Some(hidden);
            let mut output = fixture.ctx.run_ui(input, |_| {});
            output.textures_delta.clear();
            fixture.model.screen.as_mut().unwrap().server_active_due = Some(Instant::now());
            fixture.sync();
            assert_eq!(fixture.request(asks).is_none(), hidden);
        }
    }

    #[test]
    fn a_silent_program_of_a_server_holds_up_no_other() {
        if crate::isolated_home::isolated(
            "app::tests::a_silent_program_of_a_server_holds_up_no_other",
        ) {
            return;
        }
        let mut fixture = Fixture::opened(None, Some("/srv"));
        let id = fixture.id;
        fixture.model.hold_ssh_claude_detection(id, true).unwrap();
        let registry = fixture.model.ssh.as_mut().unwrap();
        registry.record_antigravity_detection(id, true);
        fixture.sync();
        let silent = fixture.request(|operation| {
            let program = SessionProgram::Antigravity;
            *operation == BrowseOperation::BrowseActiveSessions { program }
        });
        assert!(silent.is_some());
        // Before the titles are there, no session of Claude Code shows.
        let sessions = fixture.model.screen_sessions_mut().unwrap();
        sessions.apply(Some(server_sessions("On the server")), 1_000_000);
        let active = ActiveList {
            now_ms: 1_000_000,
            sessions: vec![made_remote::sessions::ActiveSession {
                program: SessionProgram::Claude,
                id: "session-1".into(),
                attach: None,
                background: false,
                title: None,
                directory: Some("/srv/app".into()),
                directory_state: Some(made_remote::sessions::DirectoryState::Ready),
                status: ActiveStatus::Running,
                since_ms: None,
            }],
            failures: Vec::new(),
        };
        answer_active_with(&mut fixture, &active);
        assert_eq!(fixture.model.screen_sessions().unwrap().active_len(), 1);
        let asks = |operation: &BrowseOperation| {
            matches!(operation, BrowseOperation::BrowseActiveSessions { .. })
        };
        fixture.model.screen.as_mut().unwrap().server_active_due = Some(Instant::now());
        assert!(fixture.request(asks).is_none(), "the round has not ended");
    }

    #[test]
    fn a_servers_unchanged_answer_ends_what_a_refresh_allowed() {
        if crate::isolated_home::isolated(
            "app::tests::a_servers_unchanged_answer_ends_what_a_refresh_allowed",
        ) {
            return;
        }
        let mut fixture = claude_server();
        let mut list = server_sessions("On the server");
        let mut newer = list.records[0].clone();
        newer.id = "session-2".into();
        newer.updated_ms += 1;
        list.records.push(newer);
        answer_sessions(&mut fixture, &list);
        let none = ActiveList {
            now_ms: 1_000_000,
            sessions: Vec::new(),
            failures: Vec::new(),
        };
        answer_active_with(&mut fixture, &none);
        fixture.model.screen_sessions_mut().unwrap().refresh();
        fixture.sync();
        answer_sessions(&mut fixture, &list);
        answer_active_with(&mut fixture, &none);

        fixture.model.screen_sessions_mut().unwrap().hold(true);
        fixture.model.screen.as_mut().unwrap().server_active_due = Some(Instant::now());
        fixture.sync();
        answer_active(&mut fixture);
        let sessions = fixture.model.screen_sessions().unwrap();
        let ids: Vec<_> = (0..2)
            .map(|index| sessions.row(index).unwrap().key.id.as_str())
            .collect();
        assert_eq!(ids, ["session-2", "session-1"], "no row moved");
        assert!(sessions.row(1).unwrap().active.is_some());
    }

    #[test]
    fn a_session_of_an_ssh_tab_is_deleted_only_once_its_server_ended_it() {
        if crate::isolated_home::isolated(
            "app::tests::a_session_of_an_ssh_tab_is_deleted_only_once_its_server_ended_it",
        ) {
            return;
        }
        use crate::remote_session::CloseReport;
        let deletion = |operation: &BrowseOperation| {
            matches!(operation, BrowseOperation::BrowseSessionDelete { .. })
        };
        for (report, other_server, problem) in [
            (Some(CloseReport::Confirmed), false, None),
            (
                Some(CloseReport::Unconfirmed),
                false,
                Some("did not confirm"),
            ),
            (None, false, Some("did not confirm")),
            (
                Some(CloseReport::Confirmed),
                true,
                Some("could not delete it"),
            ),
        ] {
            let mut fixture = claude_server();
            answer_sessions(&mut fixture, &server_sessions("On the server"));
            let host = if other_server {
                HostId::Ssh(AuthorityId([9; 16]))
            } else {
                HostId::Ssh(fixture.id)
            };
            let key = SessionKey {
                program: Some(SessionProgram::Claude),
                id: "session-1".into(),
            };
            let (sender, ending) = std::sync::mpsc::channel();
            fixture.model.session_delete.ending = Some(ending);
            fixture.model.session_delete.running = Some((host, key));
            assert!(fixture.request(deletion).is_none(), "it waits for the end");
            assert!(fixture.model.session_delete.is_busy());
            if let Some(report) = report {
                sender.send(report).unwrap();
            }
            drop(sender);
            fixture.sync();
            let asked = fixture.request(deletion);
            assert_eq!(asked.is_some(), problem.is_none(), "{problem:?}");
            if let Some(asked) = asked {
                let BrowseOperation::BrowseSessionDelete { start, .. } = asked.operation else {
                    panic!("a deletion");
                };
                assert_eq!(start, DeletionStart::TabClosed);
            }
            let shown = fixture.model.screen_launch_error();
            match problem {
                None => assert_eq!(shown, None),
                Some(problem) => {
                    assert!(
                        shown.is_some_and(|shown| shown.contains(problem)),
                        "{shown:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_deletion_without_an_answer_is_told_wherever_the_user_is() {
        if crate::isolated_home::isolated(
            "app::tests::a_deletion_without_an_answer_is_told_wherever_the_user_is",
        ) {
            return;
        }
        let unknown = |fixture: &Fixture| {
            fixture
                .model
                .screen_launch_error()
                .is_some_and(|error| error.contains("It is not known whether Claude Code"))
        };
        let deleting = || {
            let mut fixture = claude_server();
            answer_sessions(&mut fixture, &server_sessions("On the server"));
            assert!(fixture.model.screen_ask_delete_session(0));
            fixture.model.screen_answer_delete_session(true);
            fixture.sync();
            assert!(fixture.model.session_delete.is_busy() && !unknown(&fixture));
            fixture
        };
        // The connection ends.
        let mut fixture = deleting();
        end_remote(fixture.model.screen.as_mut().unwrap());
        fixture.sync();
        assert!(unknown(&fixture) && !fixture.model.session_delete.is_busy());
        // Another host is selected, whose own list stays as it is.
        let mut fixture = deleting();
        let local = SessionList {
            records: server_sessions("Here").records,
            ..server_sessions("Here")
        };
        fixture.model.hold_local_sessions(local);
        fixture.model.screen_select_host(HostId::Local);
        fixture.sync();
        assert!(unknown(&fixture) && !fixture.model.session_delete.is_busy());
        let held = fixture.model.held_sessions.as_ref().unwrap();
        assert_eq!(
            held.records.len(),
            1,
            "the same identifier on this computer"
        );
        // The screen is built again while a local deletion runs.
        let (sender, receiver) = std::sync::mpsc::channel();
        let key = SessionKey {
            program: Some(SessionProgram::Claude),
            id: "session-1".into(),
        };
        fixture.model.session_delete.running = Some((HostId::Local, key.clone()));
        fixture.model.session_delete.receiver = Some(receiver);
        fixture.model.screen = None;
        fixture.sync();
        assert!(fixture.model.session_delete.is_running(HostId::Local, &key));
        sender.send(SessionDeletion::Failed).unwrap();
        fixture.sync();
        assert!(fixture
            .model
            .screen_launch_error()
            .is_some_and(|error| error.contains("Session not deleted")));
    }

    #[test]
    fn the_sessions_side_follows_the_agents_of_the_selected_host() {
        if crate::isolated_home::isolated(
            "app::tests::the_sessions_side_follows_the_agents_of_the_selected_host",
        ) {
            return;
        }
        let mut fixture = claude_server();
        fixture.model.screen_show_sessions(true);
        assert!(fixture.model.screen_sessions_offered());
        fixture.model.screen_select_host(HostId::Local);
        fixture.sync();
        assert!(!fixture.model.screen_sessions_offered(), "no agent here");
        assert!(fixture.model.screen_sessions_shown(), "the choice is kept");
        fixture.model.screen_select_host(HostId::Ssh(fixture.id));
        fixture.sync();
        assert!(fixture.model.screen_sessions_offered());
    }

    #[test]
    fn a_session_open_in_a_tab_is_not_deleted() {
        if crate::isolated_home::isolated("app::tests::a_session_open_in_a_tab_is_not_deleted") {
            return;
        }
        let mut fixture = claude_server();
        answer_sessions(&mut fixture, &server_sessions("On the server"));
        fixture.model.screen_open_session(0);
        let request = fixture
            .request(|operation| matches!(operation, BrowseOperation::BrowseResumeCheck { .. }))
            .unwrap();
        assert!(
            !fixture.model.screen_ask_delete_session(0),
            "it is being opened"
        );
        fixture.server().reply(
            &request,
            BrowseOperation::BrowseResumeChecked {
                program: SessionProgram::Claude,
                path: path("/srv/app"),
                result: made_remote::protocol::ResumeCheck::Ready,
            },
        );
        fixture.sync();
        assert_eq!(fixture.model.workspace_count(), 1);
        let host = HostId::Ssh(fixture.id);
        assert!(fixture
            .model
            .session_tab(host, SessionProgram::Claude, "session-1")
            .is_some());
        assert!(fixture
            .model
            .session_tab(HostId::Local, SessionProgram::Claude, "session-1")
            .is_none());
    }

    #[test]
    fn a_local_deletion_uses_the_stores_of_this_user() {
        if crate::isolated_home::isolated(
            "app::tests::a_local_deletion_uses_the_stores_of_this_user",
        ) {
            return;
        }
        // No installed program may run.
        std::env::set_var("PATH", "");
        let environment = made_platform::host_platform().environment(&[], &[]);
        let home = ["HOME", "USERPROFILE"]
            .iter()
            .find_map(|name| environment.get(name))
            .unwrap();
        let project = Path::new(home).join(".claude/projects/project");
        std::fs::create_dir_all(&project).unwrap();
        let [one, two] = [1, 2].map(|n| format!("00000000-0000-4000-8000-00000000000{n}"));
        for id in [&one, &two] {
            std::fs::write(project.join(format!("{id}.jsonl")), "{}\n").unwrap();
        }
        let tui = crate::integrations::PRODUCT
            .iter()
            .copied()
            .find(|tui| tui.session_program() == Some(SessionProgram::Claude))
            .unwrap();
        let key = SessionKey {
            program: Some(SessionProgram::Claude),
            id: one.clone(),
        };
        let answer = crate::recent_sessions::spawn_local_delete(
            tui,
            key,
            DeletionStart::Inactive,
            Default::default(),
        )
        .unwrap()
        .recv_timeout(Duration::from_secs(20));
        assert_eq!(answer, Ok(SessionDeletion::Deleted));
        let kept = |id: &str| project.join(format!("{id}.jsonl")).exists();
        assert!(!kept(&one) && kept(&two));
    }

    /// Render one full UI frame of the screen with `events`.
    fn frame(fixture: &mut Fixture, events: Vec<egui::Event>) {
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 800.0),
            )),
            events,
            ..Default::default()
        };
        let ctx = fixture.ctx.clone();
        let mut output = ctx.run_ui(raw, |ui| fixture.model.ui(ui));
        output.textures_delta.clear();
    }

    /// Render one frame and return the painted text.
    fn frame_text(fixture: &mut Fixture, events: Vec<egui::Event>) -> String {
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
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 800.0),
            )),
            events,
            ..Default::default()
        };
        let ctx = fixture.ctx.clone();
        let mut output = ctx.run_ui(raw, |ui| fixture.model.ui(ui));
        output.textures_delta.clear();
        let mut text = String::new();
        for clipped in &output.shapes {
            visit(&clipped.shape, &mut text);
        }
        text
    }

    fn finish_test(fixture: &mut Fixture, result: Result<ProbeReport, AttemptError>) {
        fixture.probe().done.send(result).unwrap();
        fixture.model.poll_ssh_probe();
        fixture.sync();
    }

    fn opencode_report() -> ProbeReport {
        ProbeReport {
            capabilities: Capabilities {
                opencode: true,
                ..capabilities()
            },
            claude: false,
            antigravity: false,
        }
    }

    /// Painted texts (text, color, rect) and filled rects (rect, fill).
    type Painted = (
        Vec<(String, egui::Color32, egui::Rect)>,
        Vec<(egui::Rect, egui::Color32)>,
    );

    /// Painted text (with its color) and filled rects of one frame.
    fn frame_paint(fixture: &mut Fixture, events: Vec<egui::Event>) -> Painted {
        fn visit(
            shape: &egui::Shape,
            texts: &mut Vec<(String, egui::Color32, egui::Rect)>,
            rects: &mut Vec<(egui::Rect, egui::Color32)>,
        ) {
            match shape {
                egui::Shape::Text(text) => {
                    let color = text
                        .galley
                        .job
                        .sections
                        .first()
                        .map_or(text.fallback_color, |section| section.format.color);
                    texts.push((
                        text.galley.job.text.clone(),
                        color,
                        egui::Rect::from_min_size(text.pos, text.galley.size()),
                    ));
                }
                egui::Shape::Rect(rect) => rects.push((rect.rect, rect.fill)),
                egui::Shape::Vec(shapes) => {
                    shapes.iter().for_each(|shape| visit(shape, texts, rects));
                }
                _ => {}
            }
        }
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 800.0),
            )),
            events,
            ..Default::default()
        };
        let ctx = fixture.ctx.clone();
        let mut output = ctx.run_ui(raw, |ui| fixture.model.ui(ui));
        output.textures_delta.clear();
        let (mut texts, mut rects) = (Vec::new(), Vec::new());
        for clipped in &output.shapes {
            visit(&clipped.shape, &mut texts, &mut rects);
        }
        (texts, rects)
    }

    const MISSING: &str = "A packaged companion file is missing. Made did not start a local shell.";

    fn fail_stage(fixture: &mut Fixture) {
        fixture
            .stage()
            .done
            .send(Err(AttemptError {
                class: SshFailureClass::Other,
                detail: MISSING.to_owned(),
                fingerprint: None,
            }))
            .unwrap();
        fixture.sync();
        for _ in 0..2 {
            frame(fixture, Vec::new());
        }
    }

    fn click(fixture: &mut Fixture, id: egui::Id) {
        let at = fixture
            .ctx
            .read_response(id)
            .expect("rendered")
            .rect
            .center();
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(fixture, vec![egui::Event::PointerMoved(at)]);
        frame(fixture, vec![button(true)]);
        frame(fixture, vec![button(false)]);
        frame(
            fixture,
            vec![egui::Event::PointerMoved(egui::pos2(2.0, 2.0))],
        );
    }

    fn press(fixture: &mut Fixture, key: egui::Key) {
        for pressed in [true, false] {
            frame(
                fixture,
                vec![egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
        }
    }

    #[test]
    fn a_staging_failure_is_an_error_line_with_text_and_never_a_blank_panel() {
        if crate::isolated_home::isolated(
            "app::tests::a_staging_failure_is_an_error_line_with_text_and_never_a_blank_panel",
        ) {
            return;
        }
        let mut fixture = Fixture::staging(None);
        fail_stage(&mut fixture);
        assert_eq!(fixture.model.screen_connection_failure(), Some(MISSING));
        let (texts, rects) = frame_paint(&mut fixture, Vec::new());
        let line = texts
            .iter()
            .find(|(text, ..)| text.contains("A packaged companion file is missing"))
            .unwrap_or_else(|| panic!("the failure is written on screen: {texts:?}"));
        assert_eq!(line.1, crate::theme::ERROR, "ERROR color");
        assert!(
            texts.iter().any(|(text, color, rect)| text == "!"
                && *color == crate::theme::ERROR
                && rect.right() <= line.2.left()),
            "an error glyph leads the line"
        );
        // No panel row is painted without content.
        let toolbar = fixture
            .ctx
            .read_response(crate::ui::picker_control_id("up"))
            .unwrap()
            .rect;
        for (rect, fill) in &rects {
            if *fill == crate::theme::BG_HEADER && rect.top() < toolbar.top() {
                assert!(
                    texts
                        .iter()
                        .any(|(text, _, at)| !text.trim().is_empty() && rect.contains_rect(*at)),
                    "an empty panel row at {rect:?}"
                );
            }
        }
        let dismiss = crate::ui::picker_control_id("dismiss-failure");
        let control = fixture.ctx.read_response(dismiss).expect("dismiss").rect;
        assert!(control.width() >= 24.0 && control.height() >= 24.0);
        assert!(
            line.2.right() <= control.left(),
            "text and control never overlap"
        );
        // Pointer dismissal keeps the red status and the screen.
        click(&mut fixture, dismiss);
        assert_eq!(fixture.model.screen_connection_failure(), None);
        assert_eq!(
            fixture.connection(),
            HostConnection::Failed(MISSING.to_owned())
        );
        assert!(fixture.model.is_picker());
        let (texts, _) = frame_paint(&mut fixture, Vec::new());
        assert!(!texts
            .iter()
            .any(|(text, ..)| text.contains("companion file")));
    }

    #[test]
    fn the_empty_folder_text_shows_only_for_a_known_listing() {
        if crate::isolated_home::isolated(
            "app::tests::the_empty_folder_text_shows_only_for_a_known_listing",
        ) {
            return;
        }
        const EMPTY: &str = "No child folders here.";
        let painted = |fixture: &mut Fixture| {
            frame(fixture, Vec::new());
            let (texts, _) = frame_paint(fixture, Vec::new());
            texts.into_iter().map(|(text, ..)| text).collect::<Vec<_>>()
        };
        // Waiting for consent: no root yet, nothing in the tree area.
        let mut fixture = Fixture::consent(None);
        assert_eq!(fixture.model.screen_empty_text(), None);
        // Staging is connecting.
        fixture.model.screen_answer_consent(true);
        fixture.sync();
        assert_eq!(fixture.model.screen_empty_text(), Some("Connecting…"));
        // A failure, dismissed or not, leaves the tree area blank.
        fail_stage(&mut fixture);
        assert_eq!(fixture.model.screen_empty_text(), None);
        assert!(!painted(&mut fixture).iter().any(|text| text == EMPTY));
        fixture.model.screen_dismiss_connection_failure();
        assert_eq!(fixture.model.screen_empty_text(), None);
        assert!(!painted(&mut fixture).iter().any(|text| text == EMPTY));
        // Local keeps the empty text.
        fixture.model.screen_select_host(HostId::Local);
        fixture.sync();
        assert_eq!(fixture.model.screen_empty_text(), Some(EMPTY));
        assert!(painted(&mut fixture).iter().any(|text| text == EMPTY));
        // A connected remote's empty folder keeps it too.
        let mut fixture = Fixture::opened(None, Some("/home/me"));
        fixture.list("/home/me", &[]);
        assert_eq!(fixture.model.screen_empty_text(), Some(EMPTY));
        assert!(painted(&mut fixture).iter().any(|text| text == EMPTY));
    }

    /// Open workspace over a server already running a remote tab, folder
    /// browsed: the close control and Escape both return to that tab.
    #[test]
    fn open_workspace_over_a_used_ssh_server_closes_with_the_control_and_escape() {
        if crate::isolated_home::isolated(
            "app::tests::open_workspace_over_a_used_ssh_server_closes_with_the_control_and_escape",
        ) {
            return;
        }
        use crate::remote_workspace::RemoteWorkspace;
        use made_remote::protocol::{Identity, TabCapability};

        let mut fixture = Fixture::opened(None, Some("/home/me"));
        fixture.list("/home/me", &["/home/me/app"]);
        let workspace = RemoteWorkspace::new(
            Identity {
                authority: fixture.id,
                tab: TabCapability::random().unwrap(),
                epoch: 1,
                generation: 1,
            },
            path("/home/me/app"),
        )
        .unwrap();
        fixture
            .model
            .attach_remote_model(fixture.id, workspace, false)
            .unwrap();
        let remote = fixture.model.active_workspace_id().unwrap();
        assert!(!fixture.model.is_picker());

        for escape in [false, true] {
            fixture.model.begin_new_workspace();
            fixture.sync();
            assert!(fixture.model.is_picker());
            fixture.model.screen_select_host(HostId::Ssh(fixture.id));
            fixture.sync();
            frame(&mut fixture, Vec::new());
            if escape {
                press(&mut fixture, egui::Key::Escape);
            } else {
                assert!(fixture.model.close_picker());
                frame(&mut fixture, Vec::new());
            }
            assert!(
                !fixture.model.is_picker(),
                "the card closes (escape: {escape})"
            );
            assert_eq!(fixture.model.active_workspace_id(), Some(remote));
        }
    }

    #[test]
    fn a_connection_failure_dismisses_with_escape_and_clears_on_host_change_or_success() {
        if crate::isolated_home::isolated("app::tests::a_connection_failure_dismisses_with_escape_and_clears_on_host_change_or_success") {
            return;
        }
        let mut fixture = Fixture::staging(None);
        fail_stage(&mut fixture);
        let dismiss = crate::ui::picker_control_id("dismiss-failure");
        fixture
            .ctx
            .memory_mut(|memory| memory.request_focus(dismiss));
        frame(&mut fixture, Vec::new());
        frame(&mut fixture, Vec::new());
        press(&mut fixture, egui::Key::Escape);
        assert_eq!(fixture.model.screen_connection_failure(), None);
        assert!(fixture.model.is_picker(), "Escape closes only the notice");
        // A host change clears it; reselecting stages again and a new
        // failure shows again.
        fixture.model.screen_select_host(HostId::Local);
        fixture.sync();
        assert_eq!(fixture.model.screen_connection_failure(), None);
        fixture.model.screen_select_host(HostId::Ssh(fixture.id));
        fixture.sync();
        assert!(fixture.link_is(|link| matches!(link, RemoteLink::Staging { .. })));
        fail_stage(&mut fixture);
        assert_eq!(fixture.model.screen_connection_failure(), Some(MISSING));
        // A later success clears it.
        fixture.model.screen_select_host(HostId::Local);
        fixture.model.screen_select_host(HostId::Ssh(fixture.id));
        fixture.sync();
        fixture.stage().done.send(Ok(())).unwrap();
        fixture.sync();
        assert_eq!(fixture.model.screen_connection_failure(), None);
    }

    #[test]
    fn a_probe_failure_of_the_selected_host_is_written_once() {
        if crate::isolated_home::isolated(
            "app::tests::a_probe_failure_of_the_selected_host_is_written_once",
        ) {
            return;
        }
        let mut fixture = Fixture::new(None, false);
        fixture.model.screen_select_host(HostId::Ssh(fixture.id));
        finish_test(&mut fixture, Err(failure(SshFailureClass::AuthFailed)));
        fixture.sync();
        let detail = SshFailureClass::AuthFailed.detail();
        assert!(matches!(fixture.connection(), HostConnection::Failed(_)));
        frame(&mut fixture, Vec::new());
        let (texts, _) = frame_paint(&mut fixture, Vec::new());
        let lines: Vec<_> = texts
            .iter()
            .filter(|(text, ..)| text.contains(detail))
            .collect();
        assert_eq!(lines.len(), 1, "the failure is written once: {texts:?}");
        assert_eq!(lines[0].1, crate::theme::ERROR, "as the error line");
        assert_eq!(fixture.model.screen_connection_failure(), Some(detail));
    }

    #[test]
    fn a_remote_launch_of_an_undetected_program_names_its_catalog_label() {
        if crate::isolated_home::isolated(
            "app::tests::a_remote_launch_of_an_undetected_program_names_its_catalog_label",
        ) {
            return;
        }
        let mut fixture = Fixture::new(None, true);
        for (tui, label) in [
            (crate::integrations::OPENCODE, "OpenCode"),
            (crate::integrations::GROK, "Grok Build"),
            (crate::integrations::CLAUDE_CODE, "Claude Code"),
        ] {
            let target =
                crate::remote_workspace::remote_launch_target(LaunchKind::Tui(tui), fixture.id);
            assert_eq!(
                fixture.model.begin_remote_workspace_in(target, path("/")),
                Err(format!(
                    "{label} was not detected on that server. Nothing was started locally."
                ))
            );
        }
    }

    #[test]
    fn a_successful_test_shows_no_report_only_the_connected_host_and_its_marks() {
        if crate::isolated_home::isolated(
            "app::tests::a_successful_test_shows_no_report_only_the_connected_host_and_its_marks",
        ) {
            return;
        }
        let mut fixture = Fixture::new(None, false);
        fixture.model.screen_test_host(fixture.id);
        // While it runs: only the Connecting state, no text.
        assert_eq!(fixture.model.screen_test_report(), None);
        assert_eq!(fixture.connection(), HostConnection::Connecting);
        finish_test(&mut fixture, Ok(opencode_report()));
        assert_eq!(fixture.model.screen_test_report(), None);
        assert_eq!(fixture.model.ssh_notice(), None);
        assert_eq!(fixture.connection(), HostConnection::Connected);
        let host = fixture
            .model
            .screen_hosts()
            .into_iter()
            .find(|host| host.id == HostId::Ssh(fixture.id))
            .unwrap();
        assert_eq!(host.connection, Some(HostConnection::Connected));
        assert!(
            host.detected
                .as_ref()
                .is_some_and(|found| found.iter().any(|tui| tui.descriptor().label == "OpenCode")),
            "the detected TUI marks: {host:?}"
        );
        let label = crate::ui::host_accessible_label(&host);
        assert!(
            label.contains("Connected") && label.contains("detected: OpenCode"),
            "{label}"
        );
        let mut text = String::new();
        for _ in 0..2 {
            text = frame_text(&mut fixture, Vec::new());
        }
        for wording in ["Connection succeeded", "was detected", "was not started"] {
            assert!(!text.contains(wording), "no success notice: {text}");
        }
        assert!(fixture
            .ctx
            .read_response(crate::ui::picker_control_id("dismiss-report"))
            .is_none());
    }

    #[test]
    fn success_and_neutral_ssh_notices_add_no_text_on_the_screen() {
        if crate::isolated_home::isolated(
            "app::tests::success_and_neutral_ssh_notices_add_no_text_on_the_screen",
        ) {
            return;
        }
        let mut fixture = Fixture::new(None, false);
        fixture.model.screen_test_host(fixture.id);
        fixture.model.cancel_ssh_probe();
        assert_eq!(fixture.model.screen_test_report(), None);
        let text = frame_text(&mut fixture, Vec::new());
        for wording in ["cancelled", "approved", "forgotten"] {
            assert!(!text.contains(wording), "{wording}: {text}");
        }
        // A failure afterwards is still shown.
        fixture.model.screen_test_host(fixture.id);
        finish_test(&mut fixture, Err(failure(SshFailureClass::AuthFailed)));
        assert!(fixture.model.screen_test_report().is_some());
    }

    #[test]
    fn every_notice_kind_is_dismissible_and_returns_when_it_changes() {
        if crate::isolated_home::isolated(
            "app::tests::every_notice_kind_is_dismissible_and_returns_when_it_changes",
        ) {
            return;
        }
        use crate::app::ScreenNotice;
        let mut fixture = Fixture::consent(None);
        // Consent refusal: a screen notice, dismissed with Escape on its control.
        fixture.model.screen_answer_consent(false);
        fixture.sync();
        let kinds = |fixture: &Fixture| -> Vec<ScreenNotice> {
            fixture
                .model
                .screen_visible_notices()
                .into_iter()
                .map(|(kind, _)| kind)
                .collect()
        };
        assert_eq!(kinds(&fixture), [ScreenNotice::Notice]);
        let dismiss = crate::ui::picker_control_id("dismiss-notice");
        for _ in 0..2 {
            frame(&mut fixture, Vec::new());
        }
        let (texts, _) = frame_paint(&mut fixture, Vec::new());
        let notice = fixture.model.screen_notice().unwrap().to_owned();
        assert!(texts
            .iter()
            .any(|(text, color, _)| text.contains(&notice) && *color == crate::theme::ERROR));
        assert!(fixture.ctx.read_response(dismiss).is_some());
        fixture
            .ctx
            .memory_mut(|memory| memory.request_focus(dismiss));
        frame(&mut fixture, Vec::new());
        frame(&mut fixture, Vec::new());
        press(&mut fixture, egui::Key::Escape);
        assert!(kinds(&fixture).is_empty());
        assert!(fixture.model.is_picker(), "Escape closes only the notice");
        // Tree and launch errors: dismissed by pointer; a new text returns.
        for (kind, id) in [
            (ScreenNotice::Tree, "dismiss-tree"),
            (ScreenNotice::Launch, "dismiss-launch"),
        ] {
            let set = |fixture: &mut Fixture, text: &str| {
                let screen = fixture.model.screen.as_mut().unwrap();
                match kind {
                    ScreenNotice::Tree => screen.remote_tree.error = Some(text.to_owned()),
                    _ => screen.launch_error = Some(text.to_owned()),
                }
            };
            set(&mut fixture, "first failure");
            fixture.sync();
            for _ in 0..2 {
                frame(&mut fixture, Vec::new());
            }
            assert!(kinds(&fixture).contains(&kind));
            click(&mut fixture, crate::ui::picker_control_id(id));
            assert!(!kinds(&fixture).contains(&kind), "{kind:?} dismissed");
            set(&mut fixture, "another failure");
            assert!(kinds(&fixture).contains(&kind), "{kind:?} changed");
            fixture.model.screen_dismiss_notice(kind);
            assert!(!kinds(&fixture).contains(&kind));
        }
        // A cleared error resets the dismissal: the same text shows again.
        fixture.model.screen.as_mut().unwrap().launch_error = None;
        fixture.sync();
        fixture.model.screen.as_mut().unwrap().launch_error = Some("another failure".to_owned());
        assert!(kinds(&fixture).contains(&ScreenNotice::Launch));
    }

    #[test]
    fn an_address_error_is_dismissible() {
        if crate::isolated_home::isolated("app::tests::an_address_error_is_dismissible") {
            return;
        }
        use crate::app::ScreenNotice;
        let mut fixture = Fixture::new(None, false);
        let missing = fixture._temp.path().join("missing-folder");
        assert!(fixture
            .model
            .screen_navigate(&missing.display().to_string())
            .is_err());
        fixture.sync();
        assert!(fixture
            .model
            .screen_visible_notices()
            .iter()
            .any(|(kind, _)| *kind == ScreenNotice::Address));
        for _ in 0..2 {
            frame(&mut fixture, Vec::new());
        }
        click(
            &mut fixture,
            crate::ui::picker_control_id("dismiss-address"),
        );
        assert!(!fixture
            .model
            .screen_visible_notices()
            .iter()
            .any(|(kind, _)| *kind == ScreenNotice::Address));
        assert!(
            fixture.model.screen_address_error().is_some(),
            "the error stays"
        );
    }

    #[test]
    fn a_failed_test_report_clears_on_a_later_success_or_a_host_change() {
        if crate::isolated_home::isolated(
            "app::tests::a_failed_test_report_clears_on_a_later_success_or_a_host_change",
        ) {
            return;
        }
        let mut fixture = Fixture::new(None, false);
        let detail = SshFailureClass::AuthFailed.detail().to_owned();
        fixture.model.screen_test_host(fixture.id);
        finish_test(&mut fixture, Err(failure(SshFailureClass::AuthFailed)));
        assert_eq!(
            fixture.model.screen_test_report(),
            Some((fixture.id, detail.as_str()))
        );
        assert_ne!(fixture.connection(), HostConnection::Connected);
        // A later successful test clears it.
        fixture.model.screen_test_host(fixture.id);
        finish_test(&mut fixture, Ok(opencode_report()));
        assert_eq!(fixture.model.screen_test_report(), None);
        assert_eq!(fixture.connection(), HostConnection::Connected);
        // A failure again, then a host change clears it.
        fixture.model.screen_test_host(fixture.id);
        finish_test(&mut fixture, Err(failure(SshFailureClass::AuthFailed)));
        assert!(fixture.model.screen_test_report().is_some());
        assert_ne!(fixture.connection(), HostConnection::Connected);
        fixture.model.screen_select_host(HostId::Ssh(fixture.id));
        fixture.model.screen_select_host(HostId::Local);
        assert_eq!(fixture.model.ssh_notice(), None);
        assert_eq!(fixture.model.screen_test_report(), None);
    }

    #[test]
    fn a_failed_test_report_is_dismissed_by_pointer_and_keyboard_without_closing() {
        if crate::isolated_home::isolated(
            "app::tests::a_failed_test_report_is_dismissed_by_pointer_and_keyboard_without_closing",
        ) {
            return;
        }
        let dismiss = crate::ui::picker_control_id("dismiss-report");
        let fail = |fixture: &mut Fixture| {
            fixture.model.screen_test_host(fixture.id);
            finish_test(fixture, Err(failure(SshFailureClass::AuthFailed)));
            for _ in 0..2 {
                frame(fixture, Vec::new());
            }
        };
        let mut fixture = Fixture::new(None, false);
        fail(&mut fixture);
        let detail = SshFailureClass::AuthFailed.detail();
        // On the notice line, in ERROR with the error glyph.
        let (texts, _) = frame_paint(&mut fixture, Vec::new());
        let line = texts
            .iter()
            .find(|(text, ..)| text.contains(detail))
            .unwrap_or_else(|| panic!("the failure is shown: {texts:?}"));
        assert_eq!(line.1, crate::theme::ERROR);
        assert!(texts.iter().any(|(text, color, rect)| text == "!"
            && *color == crate::theme::ERROR
            && rect.right() <= line.2.left()));
        let rect = fixture.ctx.read_response(dismiss).expect("dismiss").rect;
        assert!(rect.width() >= 24.0 && rect.height() >= 24.0, "{rect:?}");
        // Pointer.
        let at = rect.center();
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(&mut fixture, vec![egui::Event::PointerMoved(at)]);
        frame(&mut fixture, vec![button(true)]);
        frame(&mut fixture, vec![button(false)]);
        assert_eq!(fixture.model.screen_test_report(), None);
        assert!(fixture.model.is_picker(), "the screen stays open");
        frame(
            &mut fixture,
            vec![egui::Event::PointerMoved(egui::pos2(2.0, 2.0))],
        );
        // Keyboard: Escape while the dismiss control is focused.
        fail(&mut fixture);
        fixture
            .ctx
            .memory_mut(|memory| memory.request_focus(dismiss));
        frame(&mut fixture, Vec::new());
        frame(&mut fixture, Vec::new());
        let key = |pressed| egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        frame(&mut fixture, vec![key(true)]);
        frame(&mut fixture, vec![key(false)]);
        assert_eq!(fixture.model.screen_test_report(), None);
        assert!(fixture.model.is_picker(), "Escape closes only the report");
        // Keyboard: Enter on the focused dismiss control.
        fail(&mut fixture);
        fixture
            .ctx
            .memory_mut(|memory| memory.request_focus(dismiss));
        frame(&mut fixture, Vec::new());
        frame(&mut fixture, Vec::new());
        let enter = |pressed| egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        frame(&mut fixture, vec![enter(true)]);
        frame(&mut fixture, vec![enter(false)]);
        assert_eq!(fixture.model.screen_test_report(), None);
        assert!(fixture.model.is_picker());
    }

    #[test]
    fn enter_in_the_password_field_submits_like_continue() {
        if crate::isolated_home::isolated(
            "app::tests::enter_in_the_password_field_submits_like_continue",
        ) {
            return;
        }
        let mut fixture = Fixture::staging(None);
        fixture.stage().prompts.send(prompt(1, PASSWORD)).unwrap();
        for _ in 0..2 {
            frame(&mut fixture, Vec::new());
        }
        assert!(fixture.model.screen_prompt().is_some());
        *fixture.model.prompt_draft() = "secret".to_owned();
        let field = crate::ui::ssh_field_id("screen-prompt");
        fixture.ctx.memory_mut(|memory| memory.request_focus(field));
        frame(&mut fixture, Vec::new());
        assert_eq!(
            fixture.stage().answer(),
            None,
            "nothing is sent before Enter"
        );
        press(&mut fixture, egui::Key::Enter);
        assert_eq!(fixture.stage().answer(), Some((1, true)));
        assert!(fixture.model.screen_prompt().is_none());
    }

    #[test]
    fn a_repainted_prompt_keeps_another_live_field_focused() {
        if crate::isolated_home::isolated(
            "app::tests::a_repainted_prompt_keeps_another_live_field_focused",
        ) {
            return;
        }
        let mut fixture = Fixture::staging(None);
        fixture.stage().prompts.send(prompt(1, PASSWORD)).unwrap();
        for _ in 0..2 {
            frame(&mut fixture, Vec::new());
        }
        let prompt_field = crate::ui::ssh_field_id("screen-prompt");
        let focused = |fixture: &Fixture| fixture.ctx.memory(|memory| memory.focused());
        fixture
            .ctx
            .memory_mut(|memory| memory.request_focus(prompt_field));
        frame(&mut fixture, Vec::new());
        assert_eq!(focused(&fixture), Some(prompt_field));
        fixture.model.screen_add_host();
        frame(&mut fixture, Vec::new());
        for field in [
            crate::ui::host_form_field_id(crate::ssh_servers::HostField::Name),
            crate::ui::picker_path_id(),
        ] {
            fixture.ctx.memory_mut(|memory| memory.request_focus(field));
            for _ in 0..3 {
                frame(&mut fixture, Vec::new());
                assert_eq!(
                    focused(&fixture),
                    Some(field),
                    "a repainted prompt must not steal focus from another live field"
                );
            }
            assert!(
                fixture.ctx.read_response(prompt_field).is_some(),
                "the live prompt keeps repainting"
            );
        }
    }

    #[test]
    fn remote_git_is_read_on_first_connect_with_an_initial_directory() {
        if crate::isolated_home::isolated(
            "app::tests::remote_git_is_read_on_first_connect_with_an_initial_directory",
        ) {
            return;
        }
        let mut fixture = Fixture::opened(Some("/srv/app"), Some("/home/me"));
        assert_eq!(fixture.root(), Some(PathBuf::from("/srv/app")));
        assert!(
            fixture
                .request(|operation| matches!(
                    operation,
                    BrowseOperation::BrowseGitRead { path: at, .. } if *at == path("/srv/app")
                ))
                .is_some(),
            "the git read dropped before the grant opened is sent once it is open"
        );
    }

    #[test]
    fn a_remote_worktree_is_deleted_by_the_server_after_the_confirmation() {
        if crate::isolated_home::isolated(
            "app::tests::a_remote_worktree_is_deleted_by_the_server_after_the_confirmation",
        ) {
            return;
        }
        let mut fixture = Fixture::opened(Some("/srv/app"), Some("/home/me"));
        let screen = fixture.model.screen.as_mut().unwrap();
        screen.model.invalidate_git();
        let generation = screen.model.sync().expect("a git request").generation;
        let item = |at: &str| crate::open_workspace::WorktreeItem {
            path: at.into(),
            label: None,
            missing: false,
            counts: crate::open_workspace::CountsState::Pending,
        };
        screen.model.apply_git(
            generation,
            crate::open_workspace::GitState::Repository {
                toplevel: "/srv/app".into(),
                worktrees: vec![item("/srv/app"), item("/srv/app-wt")],
                counts: crate::open_workspace::CountsState::Pending,
                bare_main: false,
            },
        );
        assert!(
            !fixture.model.screen_ask_delete_worktree(0),
            "never the main one"
        );
        assert!(fixture.model.screen_ask_delete_worktree(1));
        let wanted = BrowseOperation::BrowseWorktreeRemove {
            path: path("/srv/app"),
            worktree: path("/srv/app-wt"),
        };
        assert!(
            fixture.request(|operation| *operation == wanted).is_none(),
            "nothing is sent before the confirmation"
        );
        fixture.model.screen_answer_delete_worktree(true);
        // The git read in flight is answered first: one git process at a time.
        while let Some(read) =
            fixture.request(|operation| matches!(operation, BrowseOperation::BrowseGitRead { .. }))
        {
            fixture.server().reply(
                &read,
                BrowseOperation::Error {
                    code: made_remote::protocol::ErrorCode::Unavailable,
                },
            );
            fixture.sync();
        }
        let request = fixture
            .request(|operation| *operation == wanted)
            .expect("the removal request");
        assert!(fixture.model.screen_worktree_deleting());
        fixture.server().reply(
            &request,
            BrowseOperation::BrowseWorktreeRemoved {
                worktree: path("/srv/app-wt"),
                outcome: crate::worktree::WorktreeRemoval::Refused {
                    message: "locked".into(),
                },
            },
        );
        fixture.sync();
        assert!(!fixture.model.screen_worktree_deleting());
        assert_eq!(
            fixture.model.screen_launch_error(),
            Some("Worktree not deleted: locked")
        );
    }

    #[test]
    fn a_remote_worktree_is_created_by_the_server_from_the_form() {
        if crate::isolated_home::isolated(
            "app::tests::a_remote_worktree_is_created_by_the_server_from_the_form",
        ) {
            return;
        }
        use crate::worktree::{
            BranchList, BranchListRead, LocalBranch, RemoteBranch, WorktreeAddition, WorktreeBase,
        };
        let mut fixture = Fixture::opened(Some("/srv/app"), Some("/home/me"));
        let screen = fixture.model.screen.as_mut().unwrap();
        screen.model.invalidate_git();
        let generation = screen.model.sync().expect("a git request").generation;
        screen.model.apply_git(
            generation,
            crate::open_workspace::GitState::Repository {
                toplevel: "/srv/app".into(),
                worktrees: vec![crate::open_workspace::WorktreeItem {
                    path: "/srv/app".into(),
                    label: Some("main".into()),
                    missing: false,
                    counts: crate::open_workspace::CountsState::Pending,
                }],
                counts: crate::open_workspace::CountsState::Pending,
                bare_main: false,
            },
        );
        assert!(screen.model.new_worktree_available());
        fixture.model.screen_toggle_new_worktree();
        assert!(fixture.model.screen_new_worktree_open());
        while let Some(read) =
            fixture.request(|operation| matches!(operation, BrowseOperation::BrowseGitRead { .. }))
        {
            fixture.server().reply(
                &read,
                BrowseOperation::Error {
                    code: made_remote::protocol::ErrorCode::Unavailable,
                },
            );
            fixture.sync();
        }
        let list = fixture
            .request(|operation| {
                *operation
                    == BrowseOperation::BrowseBranchList {
                        path: path("/srv/app"),
                    }
            })
            .expect("the branch-list request");
        let bytes = made_remote::protocol::encode_structured(
            &BranchListRead::Ready(BranchList {
                current: Some("main".into()),
                locals: vec![LocalBranch {
                    name: "main".into(),
                    upstream: None,
                }],
                remotes: vec![RemoteBranch {
                    remote: "origin".into(),
                    name: "dev".into(),
                }],
            }),
            made_remote::protocol::MAX_BRANCH_WIRE_BYTES,
        )
        .unwrap();
        fixture.server().reply(
            &list,
            BrowseOperation::BrowseBranchListResult {
                path: path("/srv/app"),
                offset: 0,
                data: made_remote::protocol::Chunk::new(bytes).unwrap(),
                done: true,
            },
        );
        fixture.sync();
        assert_eq!(
            fixture.model.screen_new_worktree_base(),
            Some(&WorktreeBase::Local {
                name: "main".into()
            })
        );
        fixture.model.screen_set_new_worktree_name("feat/x");
        assert_eq!(
            fixture.model.screen_new_worktree_path(),
            Some(PathBuf::from("/srv/worktrees/app/feat-x"))
        );
        let dev = WorktreeBase::Remote {
            remote: "origin".into(),
            name: "dev".into(),
        };
        fixture.model.screen_set_new_worktree_base(dev.clone());
        fixture.model.screen_create_worktree();
        assert!(fixture.model.screen_worktree_creating());
        assert!(
            !fixture.model.screen_ask_delete_worktree(0),
            "no deletion while creating"
        );
        let wanted = BrowseOperation::BrowseWorktreeAdd {
            path: path("/srv/app"),
            name: "feat/x".into(),
            base: dev,
        };
        let request = fixture
            .request(|operation| *operation == wanted)
            .expect("the creation request");
        fixture.server().reply(
            &request,
            BrowseOperation::BrowseWorktreeAdded {
                name: "feat/x".into(),
                outcome: WorktreeAddition::Added {
                    path: "/srv/worktrees/app/feat-x".into(),
                },
            },
        );
        fixture.sync();
        assert!(!fixture.model.screen_worktree_creating());
        assert!(!fixture.model.screen_new_worktree_open());
        assert_eq!(fixture.model.screen_launch_error(), None);
        assert!(
            fixture
                .request(|operation| matches!(operation, BrowseOperation::BrowseGitRead { .. }))
                .is_some(),
            "the list is read again"
        );
    }

    #[test]
    fn a_remote_creation_has_the_long_timeout_and_says_the_outcome_is_unknown() {
        use crate::remote_workspace::{RemoteBrowse, BROWSE_TIMEOUT, WORKTREE_REMOVE_TIMEOUT};
        let mut browse = RemoteBrowse::open(AuthorityId([3; 16]), 1).unwrap();
        let open = browse.next_frame().unwrap();
        browse
            .accept(BrowseEnvelope::new(
                open.identity.clone(),
                open.request_id,
                BrowseOperation::BrowseOpened { home: None },
            ))
            .unwrap();
        browse
            .add_worktree(
                path("/srv/app"),
                "x".into(),
                crate::worktree::WorktreeBase::Local {
                    name: "main".into(),
                },
            )
            .unwrap();
        let now = Instant::now();
        assert!(browse.expire(now + BROWSE_TIMEOUT * 3).is_empty());
        let events = browse.expire(now + WORKTREE_REMOVE_TIMEOUT * 2);
        assert!(matches!(
            events.as_slice(),
            [crate::remote_workspace::BrowseEvent::WorktreeAdded { outcome, .. }]
                if outcome.message() == Some("The server did not say whether it created the worktree.")
        ));
    }

    /// A removal outlives the timeout of the other requests, which do not age
    /// behind it.
    #[test]
    fn a_remote_removal_has_its_own_timeout_and_holds_the_others() {
        use crate::remote_workspace::{RemoteBrowse, BROWSE_TIMEOUT, WORKTREE_REMOVE_TIMEOUT};
        let mut browse = RemoteBrowse::open(AuthorityId([3; 16]), 1).unwrap();
        let open = browse.next_frame().unwrap();
        browse
            .accept(BrowseEnvelope::new(
                open.identity.clone(),
                open.request_id,
                BrowseOperation::BrowseOpened { home: None },
            ))
            .unwrap();
        browse
            .remove_linked_worktree(path("/srv/app"), path("/srv/app-wt"))
            .unwrap();
        browse.check_address(path("/srv")).unwrap();
        let now = Instant::now();
        assert!(browse.expire(now + BROWSE_TIMEOUT * 3).is_empty());
        let events = browse.expire(now + WORKTREE_REMOVE_TIMEOUT * 2);
        assert!(matches!(
            events.as_slice(),
            [crate::remote_workspace::BrowseEvent::WorktreeRemoved { outcome, .. }]
                if outcome.message().is_some()
        ));
    }

    #[test]
    fn tree_expands_collapses_and_moves_with_the_keyboard() {
        if crate::isolated_home::isolated(
            "app::tests::tree_expands_collapses_and_moves_with_the_keyboard",
        ) {
            return;
        }
        let mut fixture = Fixture::opened(Some("/srv"), None);
        fixture.list("/srv", &["/srv/a", "/srv/b"]);
        assert_eq!(
            fixture.rows(),
            vec![("a".into(), 0, false), ("b".into(), 0, false)]
        );
        fixture.model.screen_move(1);
        assert_eq!(fixture.model.screen_selection(), Some(0));
        // Right asks for the children; the listing expands the row.
        fixture.model.screen_expand();
        fixture.list("/srv/a", &["/srv/a/x"]);
        assert_eq!(
            fixture.rows(),
            vec![
                ("a".into(), 0, true),
                ("x".into(), 1, false),
                ("b".into(), 0, false)
            ]
        );
        // Right on an expanded row selects its first child; Left goes back up.
        fixture.model.screen_expand();
        assert_eq!(fixture.model.screen_selection(), Some(1));
        assert_eq!(
            fixture.model.open_workspace().unwrap().launch_target(),
            Some(PathBuf::from("/srv/a/x"))
        );
        fixture.model.screen_collapse();
        assert_eq!(fixture.model.screen_selection(), Some(0));
        fixture.model.screen_collapse();
        assert_eq!(
            fixture.rows(),
            vec![("a".into(), 0, false), ("b".into(), 0, false)]
        );
        // Up re-roots at the parent and lists it.
        fixture.model.screen_up();
        assert_eq!(fixture.root(), Some(PathBuf::from("/")));
        fixture.list("/", &["/srv"]);
        assert_eq!(fixture.rows(), vec![("srv".into(), 0, false)]);
    }

    #[test]
    fn refresh_relists_the_root_and_every_expanded_folder() {
        if crate::isolated_home::isolated(
            "app::tests::refresh_relists_the_root_and_every_expanded_folder",
        ) {
            return;
        }
        let mut fixture = Fixture::opened(Some("/srv"), None);
        fixture.list("/srv", &["/srv/a", "/srv/b"]);
        fixture.model.screen_toggle(0);
        fixture.list("/srv/a", &["/srv/a/x"]);
        fixture.model.screen_refresh();
        fixture.list("/srv", &["/srv/a", "/srv/b", "/srv/c"]);
        fixture.list("/srv/a", &["/srv/a/x", "/srv/a/y"]);
        assert_eq!(
            fixture.rows(),
            vec![
                ("a".into(), 0, true),
                ("x".into(), 1, false),
                ("y".into(), 1, false),
                ("b".into(), 0, false),
                ("c".into(), 0, false)
            ]
        );
    }

    #[test]
    fn refresh_keeps_nested_expansion_and_a_deep_selection() {
        if crate::isolated_home::isolated(
            "app::tests::refresh_keeps_nested_expansion_and_a_deep_selection",
        ) {
            return;
        }
        let mut fixture = Fixture::opened(Some("/srv"), None);
        fixture.list("/srv", &["/srv/a", "/srv/z"]);
        fixture.model.screen_toggle(0);
        fixture.list("/srv/a", &["/srv/a/b", "/srv/a/gone"]);
        fixture.model.screen_toggle(1);
        fixture.list("/srv/a/b", &["/srv/a/b/c"]);
        fixture.model.screen_toggle(2);
        fixture.list("/srv/a/b/c", &["/srv/a/b/c/d"]);
        // Select the great-grandchild d.
        fixture.model.screen_move(1);
        assert_eq!(fixture.model.screen_selection(), Some(3));
        fixture.model.screen_refresh();
        fixture.list("/srv", &["/srv/a", "/srv/z"]);
        fixture.list("/srv/a", &["/srv/a/b", "/srv/a/new"]);
        fixture.list("/srv/a/b", &["/srv/a/b/c"]);
        fixture.list("/srv/a/b/c", &["/srv/a/b/c/d"]);
        assert_eq!(
            fixture.rows(),
            vec![
                ("a".into(), 0, true),
                ("b".into(), 1, true),
                ("c".into(), 2, true),
                ("d".into(), 3, false),
                ("new".into(), 1, false),
                ("z".into(), 0, false)
            ]
        );
        assert_eq!(fixture.model.screen_selection(), Some(3));
        assert_eq!(
            fixture.model.open_workspace().unwrap().launch_target(),
            Some(PathBuf::from("/srv/a/b/c/d"))
        );
    }

    #[test]
    fn a_root_listing_prunes_the_subtree_of_a_removed_folder() {
        if crate::isolated_home::isolated(
            "app::tests::a_root_listing_prunes_the_subtree_of_a_removed_folder",
        ) {
            return;
        }
        let mut fixture = Fixture::opened(Some("/srv"), None);
        fixture.list("/srv", &["/srv/a", "/srv/b"]);
        fixture.model.screen_toggle(0);
        fixture.list("/srv/a", &["/srv/a/x"]);
        fixture.model.screen_move(1);
        assert_eq!(fixture.model.screen_selection(), Some(1));
        fixture.model.screen_refresh();
        fixture.list("/srv", &["/srv/b"]);
        assert_eq!(fixture.rows(), vec![("b".into(), 0, false)]);
        assert_eq!(
            fixture.model.screen_selection(),
            None,
            "the selection on a pruned row is dropped"
        );
        assert_eq!(
            fixture.model.open_workspace().unwrap().launch_target(),
            Some(PathBuf::from("/srv"))
        );
    }

    #[test]
    fn a_late_listing_never_reexpands_a_collapsed_folder() {
        if crate::isolated_home::isolated(
            "app::tests::a_late_listing_never_reexpands_a_collapsed_folder",
        ) {
            return;
        }
        let mut fixture = Fixture::opened(Some("/srv"), None);
        fixture.list("/srv", &["/srv/a", "/srv/b"]);
        // Expand, then collapse again before the children arrive.
        fixture.model.screen_toggle(0);
        fixture.model.screen_toggle(0);
        fixture.list("/srv/a", &["/srv/a/x"]);
        assert_eq!(
            fixture.rows(),
            vec![("a".into(), 0, false), ("b".into(), 0, false)]
        );
        // The same from the keyboard: Right twice still expands once, Left
        // cancels.
        fixture.model.screen_expand();
        fixture.model.screen_expand();
        fixture.model.screen_collapse();
        assert_eq!(fixture.model.screen_selection(), Some(0));
        fixture.list("/srv/a", &["/srv/a/x"]);
        assert_eq!(fixture.rows()[0], ("a".into(), 0, false));
        assert!(
            fixture
                .request(|operation| matches!(operation, BrowseOperation::BrowseList { .. }))
                .is_none(),
            "Right asked for the children once"
        );
        // An expanded folder collapsed while its refresh listing is in flight.
        while fixture
            .request(|operation| matches!(operation, BrowseOperation::BrowseList { .. }))
            .is_some()
        {}
        fixture.model.screen_toggle(0);
        fixture.list("/srv/a", &["/srv/a/x"]);
        assert_eq!(fixture.rows()[0], ("a".into(), 0, true));
        fixture.model.screen_refresh();
        fixture.model.screen_toggle(0);
        fixture.list("/srv/a", &["/srv/a/x", "/srv/a/y"]);
        assert_eq!(
            fixture.rows(),
            vec![("a".into(), 0, false), ("b".into(), 0, false)]
        );
    }

    #[test]
    fn a_rejected_stage_password_is_never_cached_or_resubmitted() {
        if crate::isolated_home::isolated(
            "app::tests::a_rejected_stage_password_is_never_cached_or_resubmitted",
        ) {
            return;
        }
        let mut fixture = Fixture::staging(None);
        fixture.stage().prompts.send(prompt(1, PASSWORD)).unwrap();
        fixture.sync();
        assert!(fixture.model.screen_prompt().is_some());
        fixture.answer("wrong", true);
        assert_eq!(fixture.stage().answer(), Some((1, true)));
        assert!(
            !crate::credential_cache::cached(fixture.id),
            "a password joins the cache only after authentication"
        );
        // OpenSSH asks again: the rejected value is not sent again.
        fixture.stage().prompts.send(prompt(2, PASSWORD)).unwrap();
        fixture.sync();
        assert!(fixture.model.screen_prompt().is_some());
        assert_eq!(fixture.stage().answer(), None);
        fixture.answer("still wrong", true);
        fixture
            .stage()
            .done
            .send(Err(failure(SshFailureClass::AuthFailed)))
            .unwrap();
        fixture.sync();
        assert!(!crate::credential_cache::cached(fixture.id));
        assert!(matches!(fixture.connection(), HostConnection::Failed(_)));
    }

    #[test]
    fn a_cached_password_the_stage_rejects_is_forgotten_and_not_resent() {
        if crate::isolated_home::isolated(
            "app::tests::a_cached_password_the_stage_rejects_is_forgotten_and_not_resent",
        ) {
            return;
        }
        let mut fixture = Fixture::staging(None);
        crate::credential_cache::remember(&fixture.key(), "stale");
        fixture.stage().prompts.send(prompt(1, PASSWORD)).unwrap();
        fixture.sync();
        assert!(fixture.model.screen_prompt().is_none());
        assert_eq!(
            fixture.stage().answer(),
            Some((1, true)),
            "cache answers once"
        );
        fixture.stage().prompts.send(prompt(2, PASSWORD)).unwrap();
        fixture.sync();
        assert_eq!(fixture.stage().answer(), None, "never twice in one attempt");
        assert!(fixture.model.screen_prompt().is_some());
        assert!(!crate::credential_cache::cached(fixture.id));
    }

    #[test]
    fn a_stage_password_joins_the_cache_after_staging_succeeds() {
        if crate::isolated_home::isolated(
            "app::tests::a_stage_password_joins_the_cache_after_staging_succeeds",
        ) {
            return;
        }
        let mut fixture = Fixture::staging(None);
        fixture.stage().prompts.send(prompt(1, PASSWORD)).unwrap();
        fixture.sync();
        fixture.answer("right", true);
        assert!(!crate::credential_cache::cached(fixture.id));
        fixture.stage().done.send(Ok(())).unwrap();
        fixture.sync();
        assert!(crate::credential_cache::cached(fixture.id));
    }

    #[test]
    fn a_cancelled_stage_forgets_the_cached_password_it_sent() {
        if crate::isolated_home::isolated(
            "app::tests::a_cancelled_stage_forgets_the_cached_password_it_sent",
        ) {
            return;
        }
        let mut fixture = Fixture::staging(None);
        crate::credential_cache::remember(&fixture.key(), "stale");
        fixture.stage().prompts.send(prompt(1, PASSWORD)).unwrap();
        fixture.sync();
        assert_eq!(fixture.stage().answer(), Some((1, true)));
        fixture
            .stage()
            .done
            .send(Err(failure(SshFailureClass::Cancelled)))
            .unwrap();
        fixture.sync();
        assert!(!crate::credential_cache::cached(fixture.id));
        assert_eq!(
            fixture.connection(),
            HostConnection::AuthenticationCancelled
        );
    }

    #[test]
    fn a_cached_password_the_browse_rejects_is_forgotten_and_not_resent() {
        if crate::isolated_home::isolated(
            "app::tests::a_cached_password_the_browse_rejects_is_forgotten_and_not_resent",
        ) {
            return;
        }
        let mut fixture = Fixture::browsing(None);
        crate::credential_cache::remember(&fixture.key(), "stale");
        fixture.server().prompt(1, PASSWORD);
        fixture.sync();
        assert_eq!(fixture.server().answers(), vec![(1, true)]);
        assert!(fixture.model.screen_prompt().is_none());
        fixture.server().prompt(2, PASSWORD);
        fixture.sync();
        assert!(fixture.server().answers().is_empty());
        assert!(fixture.model.screen_prompt().is_some());
        assert!(!crate::credential_cache::cached(fixture.id));
    }

    #[test]
    fn a_browse_password_joins_the_cache_once_the_grant_opens() {
        if crate::isolated_home::isolated(
            "app::tests::a_browse_password_joins_the_cache_once_the_grant_opens",
        ) {
            return;
        }
        let mut fixture = Fixture::browsing(None);
        fixture.server().prompt(1, PASSWORD);
        fixture.sync();
        fixture.answer("right", true);
        assert_eq!(fixture.server().answers(), vec![(1, true)]);
        assert!(!crate::credential_cache::cached(fixture.id));
        let open = fixture
            .request(|operation| *operation == BrowseOperation::BrowseOpen)
            .unwrap();
        fixture.server().reply(
            &open,
            BrowseOperation::BrowseOpened {
                home: Some(path("/home/me")),
            },
        );
        fixture.sync();
        assert!(crate::credential_cache::cached(fixture.id));
    }

    #[test]
    fn a_browse_that_fails_authentication_forgets_the_cached_password_it_sent() {
        if crate::isolated_home::isolated(
            "app::tests::a_browse_that_fails_authentication_forgets_the_cached_password_it_sent",
        ) {
            return;
        }
        let mut fixture = Fixture::browsing(None);
        crate::credential_cache::remember(&fixture.key(), "stale");
        fixture.server().prompt(1, PASSWORD);
        fixture.sync();
        assert_eq!(fixture.server().answers(), vec![(1, true)]);
        fixture
            .server()
            .event(SshEvent::Failed(made_platform::ssh::classify_ssh_stderr(
                b"Permission denied (publickey,password).",
            )));
        fixture.sync();
        assert!(!crate::credential_cache::cached(fixture.id));
        assert!(fixture.link_is(|link| matches!(link, RemoteLink::Stopped(_))));
    }

    #[test]
    fn the_open_timeout_waits_while_a_browse_prompt_awaits_the_user() {
        if crate::isolated_home::isolated(
            "app::tests::the_open_timeout_waits_while_a_browse_prompt_awaits_the_user",
        ) {
            return;
        }
        let mut fixture = Fixture::browsing(None);
        fixture.server().prompt(1, PASSWORD);
        fixture.sync();
        assert!(fixture.model.screen_prompt().is_some());
        let session = fixture
            .model
            .screen
            .as_mut()
            .unwrap()
            .remote
            .as_mut()
            .unwrap();
        let RemoteLink::Browsing(connection) = &mut session.link else {
            panic!("browsing");
        };
        let later = Instant::now() + crate::remote_workspace::BROWSE_TIMEOUT * 3;
        assert!(connection.browse_mut().expire(later).is_empty());
        assert_eq!(
            connection.browse().phase(),
            crate::remote_workspace::BrowsePhase::Opening
        );
        fixture.answer("pw", true);
        assert_eq!(fixture.server().answers(), vec![(1, true)]);
    }

    #[test]
    fn a_changed_host_key_ending_the_browse_offers_to_forget_the_key() {
        if crate::isolated_home::isolated(
            "app::tests::a_changed_host_key_ending_the_browse_offers_to_forget_the_key",
        ) {
            return;
        }
        let mut fixture = Fixture::browsing(None);
        fixture
            .server()
            .event(SshEvent::Failed(made_platform::ssh::classify_ssh_stderr(
                b"@ WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED! @",
            )));
        fixture.sync();
        let detail = SshFailureClass::ChangedHostKey.detail();
        assert_eq!(
            fixture.connection(),
            HostConnection::Failed(detail.to_owned())
        );
        assert!(fixture.model.ssh_host_key_changed());
        assert_eq!(fixture.model.ssh_selected(), Some(fixture.id));
        assert_eq!(fixture.model.ssh_notice(), Some(detail));
    }

    #[test]
    fn a_stale_address_check_never_reroots() {
        if crate::isolated_home::isolated("app::tests::a_stale_address_check_never_reroots") {
            return;
        }
        let mut fixture = Fixture::opened(Some("/srv"), None);
        fixture.model.screen_navigate("/opt").unwrap();
        fixture.model.screen_up();
        assert_eq!(fixture.root(), Some(PathBuf::from("/")));
        fixture.check("/opt", "/opt");
        assert_eq!(fixture.root(), Some(PathBuf::from("/")), "navigated away");
        // Only the latest address applies.
        fixture.model.screen_navigate("/a").unwrap();
        fixture.model.screen_navigate("/b").unwrap();
        fixture.check("/a", "/a");
        assert_eq!(fixture.root(), Some(PathBuf::from("/")));
        fixture.check("/b", "/b");
        assert_eq!(fixture.root(), Some(PathBuf::from("/b")));
    }

    #[test]
    fn an_address_typed_while_the_host_is_not_connected_says_so() {
        if crate::isolated_home::isolated(
            "app::tests::an_address_typed_while_the_host_is_not_connected_says_so",
        ) {
            return;
        }
        let mut fixture = Fixture::consent(None);
        assert!(fixture.model.screen_navigate("/srv").is_err());
        let message = fixture.model.screen_address_message().expect("a message");
        assert!(message.contains("not connected"), "{message}");
        // A connected host keeps the folder reasons.
        let mut fixture = Fixture::opened(Some("/srv"), None);
        assert_eq!(
            fixture.model.screen_navigate("relative"),
            Err(AddressError::NotAbsolute)
        );
        assert_eq!(
            fixture.model.screen_address_message(),
            Some(AddressError::NotAbsolute.message())
        );
    }

    #[test]
    fn a_launch_check_applies_only_to_the_current_launch_path() {
        if crate::isolated_home::isolated(
            "app::tests::a_launch_check_applies_only_to_the_current_launch_path",
        ) {
            return;
        }
        let mut fixture = Fixture::opened(Some("/srv"), None);
        fixture.list("/srv", &["/srv/a"]);
        let open = fixture.model.open_workspace().unwrap();
        let terminal = LaunchKind::Terminal;
        // The server resolved a symlink: the chosen path still launches.
        assert_eq!(
            revalidated_launch(open, terminal, path("/srv"), Ok(path("/data/srv"))),
            LaunchCheck::Launch(path("/srv"))
        );
        assert_eq!(
            revalidated_launch(open, terminal, path("/srv/a"), Ok(path("/srv/a"))),
            LaunchCheck::Stale
        );
        assert!(matches!(
            revalidated_launch(open, terminal, path("/srv"), Err(AddressError::NotFound)),
            LaunchCheck::Failed(text) if text.contains("Folder not found") && text.contains("Nothing was started")
        ));
        // A kind that is not offered on this host is stale too.
        assert_eq!(
            revalidated_launch(
                open,
                LaunchKind::Tui(crate::integrations::OPENCODE),
                path("/srv"),
                Ok(path("/srv"))
            ),
            LaunchCheck::Stale
        );
    }

    #[test]
    fn a_launch_check_for_a_moved_target_starts_nothing() {
        if crate::isolated_home::isolated(
            "app::tests::a_launch_check_for_a_moved_target_starts_nothing",
        ) {
            return;
        }
        let mut fixture = Fixture::opened(Some("/srv"), None);
        fixture.list("/srv", &["/srv/a"]);
        fixture.model.screen_launch(LaunchKind::Terminal);
        assert_eq!(fixture.model.screen_launch_error(), None);
        // The user moves on before the server answers.
        fixture.model.screen_toggle(0);
        // Any launch attempt would now fail visibly.
        fixture
            .model
            .ssh
            .as_mut()
            .unwrap()
            .remove(fixture.id)
            .unwrap();
        fixture.check("/srv", "/srv");
        assert_eq!(fixture.model.screen_launch_error(), None);
        assert_eq!(fixture.model.workspace_count(), 0);
        assert!(fixture.model.is_picker());
    }

    #[test]
    fn editing_the_selected_host_ends_the_grant_and_reconnects() {
        if crate::isolated_home::isolated(
            "app::tests::editing_the_selected_host_ends_the_grant_and_reconnects",
        ) {
            return;
        }
        let mut fixture = Fixture::opened(Some("/srv"), None);
        assert!(fixture.model.screen_staged.contains(&fixture.id));
        let server = fixture.server();
        fixture.model.screen_edit_host(fixture.id);
        fixture.model.screen_form_mut().unwrap().host = "lab2.invalid".into();
        assert!(fixture.model.screen_save_form());
        assert!(
            server
                .requests()
                .iter()
                .any(|request| request.operation == BrowseOperation::BrowseClose),
            "the old grant ended"
        );
        assert!(!fixture.model.screen_staged.contains(&fixture.id));
        assert!(
            fixture.link_is(|link| matches!(link, RemoteLink::Probing)),
            "the edited record is detected again"
        );
        assert_eq!(fixture.model.seams.probes.len(), 1);
        assert_eq!(fixture.connection(), HostConnection::Connecting);
    }

    /// Its version may have been removed there, which only storing it repairs.
    #[test]
    fn a_browse_that_ends_makes_the_next_one_store_the_version_again() {
        if crate::isolated_home::isolated(
            "app::tests::a_browse_that_ends_makes_the_next_one_store_the_version_again",
        ) {
            return;
        }
        let mut fixture = Fixture::opened(Some("/srv"), None);
        assert!(fixture.model.screen_staged.contains(&fixture.id));
        fixture
            .server()
            .event(SshEvent::Failed(made_platform::ssh::classify_ssh_stderr(
                b"sh: made-remote: No such file or directory",
            )));
        fixture.sync();
        assert!(fixture.link_is(|link| matches!(link, RemoteLink::Stopped(_))));
        assert!(!fixture.model.screen_staged.contains(&fixture.id));
    }

    #[test]
    fn removing_the_selected_host_ends_the_grant_and_forgets_its_staging() {
        if crate::isolated_home::isolated(
            "app::tests::removing_the_selected_host_ends_the_grant_and_forgets_its_staging",
        ) {
            return;
        }
        let mut fixture = Fixture::opened(Some("/srv"), None);
        let server = fixture.server();
        fixture.model.screen_request_remove(fixture.id);
        fixture.model.screen_answer_removal(true);
        assert!(server
            .requests()
            .iter()
            .any(|request| request.operation == BrowseOperation::BrowseClose));
        assert!(!fixture.model.screen_staged.contains(&fixture.id));
        assert!(fixture.screen().remote.is_none());
    }

    #[test]
    fn consent_refusal_writes_nothing_and_stops() {
        if crate::isolated_home::isolated("app::tests::consent_refusal_writes_nothing_and_stops") {
            return;
        }
        let mut fixture = Fixture::consent(None);
        fixture.model.screen_answer_consent(false);
        assert!(!fixture.model.screen_consent_pending());
        assert!(fixture.model.seams.stages.is_empty());
        assert!(!fixture
            .model
            .remote_provision_consent_granted(fixture.id)
            .unwrap());
        assert!(fixture.model.screen_notice().is_some());
        assert_eq!(fixture.connection(), HostConnection::NotConnected);
    }

    #[test]
    fn consent_approval_is_saved_and_stages() {
        if crate::isolated_home::isolated("app::tests::consent_approval_is_saved_and_stages") {
            return;
        }
        let fixture = Fixture::staging(None);
        assert!(fixture
            .model
            .remote_provision_consent_granted(fixture.id)
            .unwrap());
        assert_eq!(fixture.model.seams.stages.len(), 1);
    }

    #[test]
    fn an_undetected_host_probes_then_asks_for_consent() {
        if crate::isolated_home::isolated(
            "app::tests::an_undetected_host_probes_then_asks_for_consent",
        ) {
            return;
        }
        let mut fixture = Fixture::new(None, false);
        fixture.model.screen_select_host(HostId::Ssh(fixture.id));
        assert!(fixture.link_is(|link| matches!(link, RemoteLink::Probing)));
        assert_eq!(fixture.connection(), HostConnection::Connecting);
        fixture.model.seams.probes[0]
            .done
            .send(Ok(ProbeReport {
                capabilities: capabilities(),
                claude: false,
                antigravity: false,
            }))
            .unwrap();
        fixture.model.poll_ssh_probe();
        fixture.sync();
        assert!(fixture.model.screen_consent_pending());
    }

    #[test]
    fn an_unknown_host_key_needs_approval_and_cancel_stops_the_attempt() {
        if crate::isolated_home::isolated(
            "app::tests::an_unknown_host_key_needs_approval_and_cancel_stops_the_attempt",
        ) {
            return;
        }
        let mut fixture = Fixture::new(None, false);
        fixture.model.screen_select_host(HostId::Ssh(fixture.id));
        fixture.model.seams.probes[0]
            .prompts
            .send(prompt(
                1,
                "The authenticity of host 'lab.invalid' can't be established.\nED25519 key fingerprint is SHA256:abc.\nAre you sure you want to continue connecting (yes/no/[fingerprint])?",
            ))
            .unwrap();
        fixture.model.poll_ssh_probe();
        fixture.sync();
        assert_eq!(fixture.connection(), HostConnection::HostKeyApprovalNeeded);
        fixture.model.screen_answer_prompt(false);
        fixture.sync();
        assert_eq!(
            fixture.connection(),
            HostConnection::AuthenticationCancelled
        );
        assert!(fixture.model.seams.probes[0]
            .cancelled
            .load(Ordering::Acquire));
    }

    #[test]
    fn a_changed_host_key_prompt_is_refused_with_the_forget_key_feedback() {
        if crate::isolated_home::isolated(
            "app::tests::a_changed_host_key_prompt_is_refused_with_the_forget_key_feedback",
        ) {
            return;
        }
        let mut fixture = Fixture::new(None, false);
        fixture.model.screen_select_host(HostId::Ssh(fixture.id));
        fixture.model.seams.probes[0]
            .prompts
            .send(prompt(
                1,
                "@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@\n@    WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!     @",
            ))
            .unwrap();
        fixture.model.poll_ssh_probe();
        fixture.sync();
        fixture.model.screen_answer_prompt(true);
        fixture.sync();
        assert_eq!(
            fixture.connection(),
            HostConnection::Failed(SshFailureClass::ChangedHostKey.detail().to_owned())
        );
        assert!(fixture.model.ssh_host_key_changed());
    }

    #[test]
    fn a_stale_card_of_a_replaced_probe_is_never_answered_or_cached() {
        if crate::isolated_home::isolated(
            "app::tests::a_stale_card_of_a_replaced_probe_is_never_answered_or_cached",
        ) {
            return;
        }
        let mut fixture = Fixture::new(None, false);
        fixture.model.screen_select_host(HostId::Ssh(fixture.id));
        fixture
            .probe()
            .prompts
            .send(prompt(1, "me@a.invalid's password: "))
            .unwrap();
        fixture.model.poll_ssh_probe();
        assert!(fixture.model.screen_prompt().is_some());
        *fixture.model.prompt_draft() = "half typed".to_owned();
        // A new connection test replaces the first one.
        fixture.model.test_selected_ssh_server().unwrap();
        assert_eq!(fixture.model.seams.probes.len(), 2);
        assert!(
            fixture.model.screen_prompt().is_none(),
            "the replaced attempt's card is gone"
        );
        assert!(fixture.model.prompt_draft().is_empty());
        // Even a late submit of that card reaches nothing and caches nothing.
        *fixture.model.prompt_draft() = "password of a".to_owned();
        fixture.model.submit_ssh_prompt(true);
        assert_eq!(fixture.probe().answer(), None);
        fixture
            .probe()
            .done
            .send(Ok(ProbeReport {
                capabilities: capabilities(),
                claude: false,
                antigravity: false,
            }))
            .unwrap();
        fixture.model.poll_ssh_probe();
        assert!(!crate::credential_cache::cached(fixture.id));
        // Cancelling clears the card the same way.
        fixture.model.test_selected_ssh_server().unwrap();
        fixture.probe().prompts.send(prompt(2, PASSWORD)).unwrap();
        fixture.model.poll_ssh_probe();
        assert!(fixture.model.screen_prompt().is_some());
        fixture.model.cancel_ssh_probe();
        assert!(fixture.model.screen_prompt().is_none());
        assert!(fixture.model.ssh_card.is_none());
    }

    /// Register a scripted background install for the fixture's server.
    fn scripted_install(
        fixture: &mut Fixture,
    ) -> crate::ssh_servers::ScriptedAttempt<crate::ssh_servers::GrokInstallReport> {
        let (attempt, script) = crate::ssh_servers::scripted_grok_install();
        let secret = crate::credential_cache::AttemptSecret::new(fixture.key());
        fixture
            .model
            .remote_grok_install_attempts
            .push((fixture.id, attempt, secret));
        fixture
            .model
            .upsert_remote_grok_install(fixture.id, RemoteGrokInstallState::Running);
        script
    }

    #[test]
    fn a_background_install_never_shows_a_card_and_fails_on_an_unanswerable_prompt() {
        if crate::isolated_home::isolated("app::tests::a_background_install_never_shows_a_card_and_fails_on_an_unanswerable_prompt") {
            return;
        }
        for text in [
            "Enter passphrase for key '/home/me/.ssh/id_ed25519': ",
            "The authenticity of host 'lab.invalid' can't be established.",
            "Verification code: ",
        ] {
            let mut fixture = Fixture::new(None, false);
            let script = scripted_install(&mut fixture);
            script.prompts.send(prompt(1, text)).unwrap();
            fixture.model.poll_remote_grok_install();
            assert!(
                fixture.model.ssh_card.is_none(),
                "{text}: the install never takes the card slot"
            );
            assert!(
                fixture.model.screen_prompt().is_none(),
                "{text}: no prompt reaches the user"
            );
            assert!(
                script.cancelled.load(Ordering::Acquire),
                "{text}: the attempt is cancelled"
            );
            assert!(!fixture.model.remote_grok_install_running(fixture.id));
            assert_eq!(
                fixture.model.remote_grok_install_state(fixture.id),
                Some(RemoteGrokInstallState::Failed {
                    reason: Some("needs-interactive-auth")
                }),
                "{text}"
            );
            assert_eq!(script.answer(), None, "{text}: nothing is answered");
        }
    }

    #[test]
    fn a_background_install_answers_its_login_from_the_password_cache_without_a_card() {
        if crate::isolated_home::isolated("app::tests::a_background_install_answers_its_login_from_the_password_cache_without_a_card") {
            return;
        }
        let mut fixture = Fixture::new(None, false);
        crate::credential_cache::remember(&fixture.key(), "cached");
        let script = scripted_install(&mut fixture);
        script.prompts.send(prompt(1, PASSWORD)).unwrap();
        fixture.model.poll_remote_grok_install();
        assert!(fixture.model.ssh_card.is_none());
        assert_eq!(script.answer(), Some((1, true)), "the cached password");
        assert!(fixture.model.remote_grok_install_running(fixture.id));
        // A second password prompt means the cached value was rejected: the
        // install fails instead of asking.
        script.prompts.send(prompt(2, PASSWORD)).unwrap();
        fixture.model.poll_remote_grok_install();
        assert!(fixture.model.ssh_card.is_none());
        assert_eq!(
            fixture.model.remote_grok_install_state(fixture.id),
            Some(RemoteGrokInstallState::Failed {
                reason: Some("needs-interactive-auth")
            })
        );
        crate::credential_cache::forget_server(fixture.id);
    }

    #[test]
    fn a_failed_install_attempt_records_a_bounded_reason_never_the_detail() {
        if crate::isolated_home::isolated(
            "app::tests::a_failed_install_attempt_records_a_bounded_reason_never_the_detail",
        ) {
            return;
        }
        for (class, reason) in [
            (SshFailureClass::Timeout, "timeout"),
            (SshFailureClass::Cancelled, "cancelled"),
            (SshFailureClass::AuthFailed, "auth-failed"),
            (SshFailureClass::UnknownHost, "host-key-unverified"),
            (SshFailureClass::ChangedHostKey, "host-key-unverified"),
            (SshFailureClass::Other, "ssh-failed"),
        ] {
            let mut fixture = Fixture::new(None, false);
            let script = scripted_install(&mut fixture);
            script
                .done
                .send(Err(AttemptError {
                    class,
                    detail: "raw detail at /home/me with secret".to_owned(),
                    fingerprint: None,
                }))
                .unwrap();
            fixture.model.poll_remote_grok_install();
            assert_eq!(
                fixture.model.remote_grok_install_state(fixture.id),
                Some(RemoteGrokInstallState::Failed {
                    reason: Some(reason)
                }),
                "{class:?}"
            );
        }
    }

    #[test]
    fn a_failed_reverification_keeps_a_recorded_success() {
        if crate::isolated_home::isolated(
            "app::tests::a_failed_reverification_keeps_a_recorded_success",
        ) {
            return;
        }
        let mut fixture = Fixture::new(None, false);
        let id = fixture.id;
        fixture
            .model
            .hold_remote_grok_install(id, crate::app::RemoteGrokInstallHold::Succeeded);
        // The re-run fails with an SSH error, a companion failure report and
        // an unanswerable prompt: none of them changes the recorded success.
        let script = scripted_install(&mut fixture);
        fixture
            .model
            .upsert_remote_grok_install(id, RemoteGrokInstallState::Succeeded);
        script
            .done
            .send(Err(AttemptError {
                class: SshFailureClass::Timeout,
                detail: String::new(),
                fingerprint: None,
            }))
            .unwrap();
        fixture.model.poll_remote_grok_install();
        assert_eq!(
            fixture.model.remote_grok_install_state(id),
            Some(RemoteGrokInstallState::Succeeded)
        );
        let script = scripted_install(&mut fixture);
        fixture
            .model
            .upsert_remote_grok_install(id, RemoteGrokInstallState::Succeeded);
        script
            .prompts
            .send(prompt(1, "Enter passphrase for key 'k': "))
            .unwrap();
        fixture.model.poll_remote_grok_install();
        assert_eq!(
            fixture.model.remote_grok_install_state(id),
            Some(RemoteGrokInstallState::Succeeded)
        );
        // A failure after a failure still records the latest reason.
        fixture
            .model
            .upsert_remote_grok_install(id, RemoteGrokInstallState::Failed { reason: None });
        let script = scripted_install(&mut fixture);
        fixture
            .model
            .upsert_remote_grok_install(id, RemoteGrokInstallState::Failed { reason: None });
        script
            .done
            .send(Err(AttemptError {
                class: SshFailureClass::Timeout,
                detail: String::new(),
                fingerprint: None,
            }))
            .unwrap();
        fixture.model.poll_remote_grok_install();
        assert_eq!(
            fixture.model.remote_grok_install_state(id),
            Some(RemoteGrokInstallState::Failed {
                reason: Some("timeout")
            })
        );
    }

    #[test]
    fn a_rerun_never_demotes_an_installed_outcome_but_retries_a_failed_one() {
        if crate::isolated_home::isolated(
            "app::tests::a_rerun_never_demotes_an_installed_outcome_but_retries_a_failed_one",
        ) {
            return;
        }
        let mut fixture = Fixture::new(None, false);
        let id = fixture.id;
        fixture
            .model
            .hold_remote_grok_install(id, crate::app::RemoteGrokInstallHold::Succeeded);
        fixture
            .model
            .start_remote_grok_install(id, "x86_64-unknown-linux-gnu");
        assert!(fixture.model.remote_grok_install_running(id));
        assert_eq!(
            fixture.model.remote_grok_install_state(id),
            Some(RemoteGrokInstallState::Succeeded),
            "a re-verification is not an install in progress"
        );
        // A failed outcome does become Running again on the next run.
        fixture.model.remote_grok_install_attempts.clear();
        fixture.model.hold_remote_grok_install(
            id,
            crate::app::RemoteGrokInstallHold::Failed { reason: None },
        );
        fixture
            .model
            .start_remote_grok_install(id, "x86_64-unknown-linux-gnu");
        assert_eq!(
            fixture.model.remote_grok_install_state(id),
            Some(RemoteGrokInstallState::Running)
        );
    }

    #[test]
    fn a_probe_card_answers_only_the_test_that_emitted_it() {
        if crate::isolated_home::isolated(
            "app::tests::a_probe_card_answers_only_the_test_that_emitted_it",
        ) {
            return;
        }
        let mut fixture = Fixture::new(None, false);
        fixture.model.screen_select_host(HostId::Ssh(fixture.id));
        let stale = crate::ssh_servers::ProbeTicket {
            authority: fixture.id,
            attempt: u64::MAX,
        };
        fixture.model.ssh_card = Some(PromptCard::Probe(stale, prompt(4, PASSWORD)));
        *fixture.model.prompt_draft() = "for an older test".to_owned();
        fixture.model.submit_ssh_prompt(true);
        assert_eq!(fixture.probe().answer(), None);
        fixture
            .probe()
            .done
            .send(Ok(ProbeReport {
                capabilities: capabilities(),
                claude: false,
                antigravity: false,
            }))
            .unwrap();
        fixture.model.poll_ssh_probe();
        assert!(!crate::credential_cache::cached(fixture.id));
    }

    fn expired(id: u64) -> PromptRequest {
        PromptRequest {
            id,
            text: PASSWORD.to_owned(),
            expires_at: Instant::now() - Duration::from_secs(1),
        }
    }

    #[test]
    fn an_expired_card_is_neither_answered_nor_held() {
        if crate::isolated_home::isolated(
            "app::tests::an_expired_card_is_neither_answered_nor_held",
        ) {
            return;
        }
        // Connection test card.
        let mut fixture = Fixture::new(None, false);
        fixture.model.screen_select_host(HostId::Ssh(fixture.id));
        let ticket = fixture.probe_ticket();
        fixture.model.ssh_card = Some(PromptCard::Probe(ticket, expired(1)));
        *fixture.model.prompt_draft() = "too late".to_owned();
        fixture.model.screen_answer_prompt(true);
        assert_eq!(fixture.probe().answer(), None);
        fixture
            .probe()
            .done
            .send(Ok(ProbeReport {
                capabilities: capabilities(),
                claude: false,
                antigravity: false,
            }))
            .unwrap();
        fixture.model.poll_ssh_probe();
        assert!(!crate::credential_cache::cached(fixture.id));
        assert!(fixture.model.prompt_draft().is_empty());
        // Screen staging slot.
        let mut fixture = Fixture::staging(None);
        fixture.model.screen.as_mut().unwrap().prompt = Some((expired(2), PromptOwner::Stage));
        *fixture.model.prompt_draft() = "too late".to_owned();
        fixture.model.screen_answer_prompt(true);
        assert_eq!(fixture.stage().answer(), None);
        fixture.stage().done.send(Ok(())).unwrap();
        fixture.sync();
        assert!(!crate::credential_cache::cached(fixture.id));
        // A cached password is never spent on an expired prompt.
        let mut fixture = Fixture::staging(None);
        crate::credential_cache::remember(&fixture.key(), "cached");
        fixture.stage().prompts.send(expired(3)).unwrap();
        fixture.sync();
        assert_eq!(fixture.stage().answer(), None);
    }

    #[test]
    fn a_draft_never_moves_to_another_prompt() {
        if crate::isolated_home::isolated("app::tests::a_draft_never_moves_to_another_prompt") {
            return;
        }
        let mut fixture = Fixture::staging(None);
        fixture.stage().prompts.send(prompt(1, PASSWORD)).unwrap();
        fixture.sync();
        *fixture.model.prompt_draft() = "for one".to_owned();
        fixture.sync();
        assert_eq!(
            fixture.model.prompt_draft(),
            "for one",
            "same prompt keeps it"
        );
        // Another prompt takes the slot.
        fixture.model.screen.as_mut().unwrap().prompt =
            Some((prompt(2, PASSWORD), PromptOwner::Stage));
        fixture.sync();
        assert!(fixture.model.prompt_draft().is_empty());
        // A card of another owner replaces it.
        *fixture.model.prompt_draft() = "for two".to_owned();
        fixture.sync();
        fixture.model.screen.as_mut().unwrap().prompt = None;
        fixture.model.ssh_card = Some(PromptCard::Probe(
            crate::ssh_servers::ProbeTicket {
                authority: AuthorityId([0x61; 16]),
                attempt: 1,
            },
            prompt(2, PASSWORD),
        ));
        fixture.sync();
        assert!(fixture.model.prompt_draft().is_empty());
    }

    #[test]
    fn a_rejected_probe_password_is_never_resubmitted() {
        if crate::isolated_home::isolated(
            "app::tests::a_rejected_probe_password_is_never_resubmitted",
        ) {
            return;
        }
        let mut fixture = Fixture::new(None, false);
        fixture.model.screen_select_host(HostId::Ssh(fixture.id));
        fixture.probe().prompts.send(prompt(1, PASSWORD)).unwrap();
        fixture.model.poll_ssh_probe();
        fixture.answer("wrong", true);
        assert_eq!(fixture.probe().answer(), Some((1, true)));
        assert!(!crate::credential_cache::cached(fixture.id));
        fixture.probe().prompts.send(prompt(2, PASSWORD)).unwrap();
        fixture.model.poll_ssh_probe();
        assert!(fixture.model.screen_prompt().is_some(), "asked again");
        assert_eq!(fixture.probe().answer(), None);
        fixture.answer("right", true);
        fixture
            .probe()
            .done
            .send(Ok(ProbeReport {
                capabilities: capabilities(),
                claude: false,
                antigravity: false,
            }))
            .unwrap();
        fixture.model.poll_ssh_probe();
        assert!(
            crate::credential_cache::cached(fixture.id),
            "the accepted password is cached"
        );
    }

    #[test]
    fn a_cached_password_the_probe_rejects_is_forgotten_and_not_resent() {
        if crate::isolated_home::isolated(
            "app::tests::a_cached_password_the_probe_rejects_is_forgotten_and_not_resent",
        ) {
            return;
        }
        let mut fixture = Fixture::new(None, false);
        crate::credential_cache::remember(&fixture.key(), "stale");
        fixture.model.screen_select_host(HostId::Ssh(fixture.id));
        fixture.probe().prompts.send(prompt(1, PASSWORD)).unwrap();
        fixture.model.poll_ssh_probe();
        assert_eq!(fixture.probe().answer(), Some((1, true)));
        assert!(fixture.model.screen_prompt().is_none());
        fixture.probe().prompts.send(prompt(2, PASSWORD)).unwrap();
        fixture.model.poll_ssh_probe();
        assert_eq!(fixture.probe().answer(), None);
        assert!(fixture.model.screen_prompt().is_some());
        assert!(!crate::credential_cache::cached(fixture.id));
        fixture
            .probe()
            .done
            .send(Err(failure(SshFailureClass::AuthFailed)))
            .unwrap();
        fixture.model.poll_ssh_probe();
        assert!(!crate::credential_cache::cached(fixture.id));
    }

    // ── Quitting with SSH tabs: the close reaches the server ────────────────

    mod quitting_remote_tabs {
        use super::*;
        use crate::remote_session::CLOSE_TIMEOUT;
        use crate::workbench::{client_of, remote_workbench_over, start_attach};
        use made_platform::ssh::SshEvent;
        use made_remote::protocol::{
            encode, FrameDecoder, Operation, RemotePath, WireEnvelope, MAX_IN_FLIGHT,
        };
        use std::collections::VecDeque;
        use std::sync::{Arc, Mutex};

        #[derive(Default)]
        struct Wire {
            written: Vec<u8>,
            events: VecDeque<SshEvent>,
            detached: bool,
        }

        /// A connection that takes bytes from `open` on, or never, records them
        /// and answers a close unless it is `silent`.
        #[derive(Clone)]
        struct Recording {
            wire: Arc<Mutex<Wire>>,
            open: Option<Instant>,
            silent: bool,
        }

        impl Recording {
            fn new(open: Option<Instant>) -> Self {
                Self {
                    wire: Arc::default(),
                    open,
                    silent: false,
                }
            }

            fn sent(&self) -> Vec<WireEnvelope> {
                let wire = self.wire.lock().unwrap();
                let mut decoder = FrameDecoder::new();
                let mut frames = Vec::new();
                let mut at = 0;
                while at < wire.written.len() {
                    let (taken, frame) = decoder.push(&wire.written[at..]).unwrap();
                    at += taken;
                    frames.extend(frame);
                }
                frames
            }

            fn closes(&self) -> usize {
                self.sent()
                    .iter()
                    .filter(|frame| matches!(frame.operation, Operation::Close))
                    .count()
            }
        }

        impl made_remote::client::ClientStream for Recording {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<()> {
                if self.open.is_none_or(|open| Instant::now() < open) {
                    return Err(std::io::ErrorKind::WouldBlock.into());
                }
                self.wire.lock().unwrap().written.extend_from_slice(bytes);
                if let Some(close) = self
                    .sent()
                    .into_iter()
                    .find(|frame| matches!(frame.operation, Operation::Close))
                    .filter(|_| !self.silent)
                {
                    let closed = WireEnvelope::new(
                        close.identity,
                        close.request_id,
                        Operation::Closed {
                            confirmed: true,
                            write_continues: false,
                        },
                    );
                    let bytes = encode(&closed).unwrap();
                    self.wire
                        .lock()
                        .unwrap()
                        .events
                        .push_back(SshEvent::Data(bytes));
                }
                Ok(())
            }
            fn poll(&mut self) -> Option<SshEvent> {
                self.wire.lock().unwrap().events.pop_front()
            }
            fn detach(&mut self) {
                self.wire.lock().unwrap().detached = true;
            }
        }

        fn model(temp: &Path) -> AppModel {
            AppModel::from_launch(
                WorkspaceLaunch::Picker {
                    picker: crate::WorkspacePicker::new(temp).unwrap(),
                    error: None,
                },
                AppOptions::new(),
            )
        }

        fn open_tab(model: &mut AppModel, stream: &Recording) -> WorkspaceId {
            let root = RemotePath::new("/home/vscode").unwrap();
            let (workbench, _) = remote_workbench_over(stream.clone(), root);
            model.insert_workbench(workbench, WorkspaceSource::Picker);
            model.workspaces.last().unwrap().0
        }

        fn soon() -> Option<Instant> {
            Some(Instant::now() + Duration::from_millis(700))
        }

        /// Scenario `Closing a tab or quitting during a remote discard`: the
        /// server learns that the application quits, on every tab, before the
        /// process can end.
        #[test]
        fn the_close_of_every_tab_is_sent_before_shutdown_returns() {
            if crate::isolated_home::isolated("app::tests::quitting_remote_tabs::the_close_of_every_tab_is_sent_before_shutdown_returns") {
                return;
            }
            let temp = tempfile::tempdir().unwrap();
            let mut model = model(temp.path());
            let streams = [Recording::new(soon()), Recording::new(soon())];
            for stream in &streams {
                open_tab(&mut model, stream);
            }
            model.shutdown();
            for stream in &streams {
                assert_eq!(stream.closes(), 1, "the server was not told");
            }
            assert_eq!(model.remote_close_notice(), None, "both were confirmed");
        }

        /// A tab that was closed just before is not forgotten, and closing it
        /// waited for nothing.
        #[test]
        fn a_tab_closed_just_before_quitting_is_waited_for_too() {
            if crate::isolated_home::isolated("app::tests::quitting_remote_tabs::a_tab_closed_just_before_quitting_is_waited_for_too") {
                return;
            }
            let temp = tempfile::tempdir().unwrap();
            let mut model = model(temp.path());
            let stream = Recording::new(soon());
            let id = open_tab(&mut model, &stream);
            assert!(model.close_workspace(id));
            assert!(stream.sent().is_empty(), "closing a tab waited");
            model.shutdown();
            assert_eq!(stream.closes(), 1);
        }

        /// SSH-20: only the server knows whether a shell runs a command, so its
        /// tab says that it leaves. Ending the tab for a deletion closes it.
        #[test]
        fn closing_a_shell_leaves_it_to_its_server_whether_it_goes_on() {
            if crate::isolated_home::isolated("app::tests::quitting_remote_tabs::closing_a_shell_leaves_it_to_its_server_whether_it_goes_on") {
                return;
            }
            let temp = tempfile::tempdir().unwrap();
            for (deletes, end) in [(false, Operation::Leave), (true, Operation::Close)] {
                let mut model = model(temp.path());
                let stream = Recording::new(Some(Instant::now()));
                let id = open_tab(&mut model, &stream);
                model.workspace_mut(id).unwrap().hold_leaving();
                if deletes {
                    let watch = model.close_behind_screen(id);
                    model.remote_closes.extend(watch);
                } else {
                    assert!(model.close_workspace(id));
                }
                model.await_remote_closes(Instant::now() + CLOSE_TIMEOUT);
                let sent = stream.sent();
                let ends: Vec<_> = sent
                    .iter()
                    .map(|frame| &frame.operation)
                    .filter(|it| matches!(it, Operation::Leave | Operation::Close))
                    .collect();
                assert_eq!(ends, [&end]);
                model.shutdown();
            }
        }

        /// A connection that takes nothing, or never answers, holds quitting up
        /// for the time one tab may take, however many there are.
        #[test]
        fn dead_connections_hold_quitting_up_once_for_all_tabs() {
            if crate::isolated_home::isolated("app::tests::quitting_remote_tabs::dead_connections_hold_quitting_up_once_for_all_tabs") {
                return;
            }
            let temp = tempfile::tempdir().unwrap();
            let mut model = model(temp.path());
            let mut silent = Recording::new(Some(Instant::now()));
            silent.silent = true;
            let dead = Recording::new(None);
            for stream in [&dead, &silent, &dead.clone(), &silent.clone()] {
                open_tab(&mut model, stream);
            }
            // Nor does a close that never reports at all.
            let (_reports, watch) = mpsc::channel();
            model.remote_closes.push(watch);
            let began = Instant::now();
            model.shutdown();
            let took = began.elapsed();
            assert!(took >= CLOSE_TIMEOUT, "gave up early: {took:?}");
            assert!(took < CLOSE_TIMEOUT * 2, "waited tab by tab: {took:?}");
            assert_eq!(
                model.remote_close_notice(),
                Some("remote cleanup unconfirmed")
            );
        }

        /// Requests that wait for a busy server leave no room for another: the
        /// close is sent all the same, and nothing queued goes before it.
        #[test]
        fn a_close_finds_room_when_every_request_slot_is_taken() {
            if crate::isolated_home::isolated("app::tests::quitting_remote_tabs::a_close_finds_room_when_every_request_slot_is_taken") {
                return;
            }
            let temp = tempfile::tempdir().unwrap();
            for quits in [true, false] {
                let mut model = model(temp.path());
                let stream = Recording::new(soon());
                let id = open_tab(&mut model, &stream);
                let client = client_of(model.workbench().unwrap());
                for _ in 0..MAX_IN_FLIGHT {
                    client.request(Operation::WriteQuery, None).unwrap();
                }
                assert!(
                    client.request(Operation::WriteQuery, None).is_err(),
                    "control"
                );
                drop(client);
                if quits {
                    model.shutdown();
                } else {
                    assert!(model.close_workspace(id));
                    model.await_remote_closes(Instant::now() + CLOSE_TIMEOUT);
                }
                assert_eq!(stream.closes(), 1, "quits: {quits}");
                let before = stream
                    .sent()
                    .iter()
                    .take_while(|frame| !matches!(frame.operation, Operation::Close))
                    .count();
                assert!(before <= 1, "{before} requests went before the close");
                model.shutdown();
            }
        }

        /// Closes that never report end in the time of one, not each in its own.
        #[test]
        fn closes_that_never_report_hold_quitting_up_for_the_time_of_one() {
            if crate::isolated_home::isolated("app::tests::quitting_remote_tabs::closes_that_never_report_hold_quitting_up_for_the_time_of_one") {
                return;
            }
            let temp = tempfile::tempdir().unwrap();
            let mut model = model(temp.path());
            let mut never = Vec::new();
            for _ in 0..2 {
                let (reports, watch) = mpsc::channel();
                never.push(reports);
                model.remote_closes.push(watch);
            }
            let began = Instant::now();
            model.shutdown();
            let took = began.elapsed();
            assert!(took >= CLOSE_TIMEOUT, "gave up early: {took:?}");
            assert!(took < CLOSE_TIMEOUT * 2, "waited one by one: {took:?}");
        }

        /// What the user confirmed and a slow link has not taken yet goes out
        /// before the close, once and in order, as far as the link takes it in
        /// time; what was only asked to be read does not.
        #[test]
        fn confirmed_writes_that_wait_go_out_before_the_close() {
            if crate::isolated_home::isolated("app::tests::quitting_remote_tabs::confirmed_writes_that_wait_go_out_before_the_close") {
                return;
            }
            let folder = RemotePath::new("/home/vscode").unwrap();
            let create = |name: String| Operation::FileCreate {
                folder: folder.clone(),
                name,
                directory: false,
            };
            let temp = tempfile::tempdir().unwrap();
            for (quits, writes) in [(true, 2), (false, 2), (true, 15), (false, 15)] {
                let mut model = model(temp.path());
                let stream = Recording::new(soon());
                let id = open_tab(&mut model, &stream);
                let client = client_of(model.workbench().unwrap());
                // What is being sent; the rest waits behind it.
                client.request(Operation::WriteQuery, None).unwrap();
                thread::sleep(Duration::from_millis(50));
                for at in 0..writes {
                    if writes < 3 {
                        client.request(Operation::BranchRead, None).unwrap();
                    }
                    client.request(create(at.to_string()), None).unwrap();
                }
                // One more, after a read, that the client was not handed yet.
                let workbench = model.workbench_mut().unwrap();
                let workspace = workbench.remote_workspace_mut().unwrap();
                workspace.load_directory(folder.clone()).unwrap();
                workspace.set_features(crate::remote_workspace::RemoteFeatures {
                    file_ops: true,
                    ..Default::default()
                });
                workspace.create_entry(&folder, "last", false).unwrap();
                drop(client);
                if quits {
                    model.shutdown();
                } else {
                    assert!(model.close_workspace(id));
                    model.await_remote_closes(Instant::now() + CLOSE_TIMEOUT);
                }
                let sent: Vec<_> = stream.sent().into_iter().map(|f| f.operation).collect();
                let mut wanted = vec![Operation::WriteQuery];
                wanted.extend((0..writes).map(|at| create(at.to_string())));
                wanted.push(create("last".to_owned()));
                wanted.push(Operation::Close);
                assert_eq!(sent, wanted, "quits: {quits}, {writes} writes");
                assert_eq!(model.remote_close_notice(), None);
                model.shutdown();
            }
        }

        /// A link that takes nothing keeps no one waiting for what is queued.
        #[test]
        fn confirmed_writes_do_not_hold_up_the_close_of_a_dead_connection() {
            if crate::isolated_home::isolated("app::tests::quitting_remote_tabs::confirmed_writes_do_not_hold_up_the_close_of_a_dead_connection") {
                return;
            }
            let temp = tempfile::tempdir().unwrap();
            let mut model = model(temp.path());
            let stream = Recording::new(None);
            open_tab(&mut model, &stream);
            let client = client_of(model.workbench().unwrap());
            let folder = RemotePath::new("/home/vscode").unwrap();
            while client
                .request(
                    Operation::FileCreate {
                        folder: folder.clone(),
                        name: "x".to_owned(),
                        directory: false,
                    },
                    None,
                )
                .is_ok()
            {}
            drop(client);
            let began = Instant::now();
            model.shutdown();
            let took = began.elapsed();
            assert!(
                took < CLOSE_TIMEOUT + Duration::from_millis(500),
                "{took:?}"
            );
            assert!(stream.sent().is_empty());
            assert_eq!(
                model.remote_close_notice(),
                Some("remote cleanup unconfirmed")
            );
        }

        /// What is being attached goes out before the close, which would mean
        /// nothing without it.
        #[test]
        fn a_tab_that_is_attaching_sends_its_attachment_first() {
            if crate::isolated_home::isolated("app::tests::quitting_remote_tabs::a_tab_that_is_attaching_sends_its_attachment_first") {
                return;
            }
            let temp = tempfile::tempdir().unwrap();
            let mut model = model(temp.path());
            let stream = Recording::new(soon());
            open_tab(&mut model, &stream);
            // It waits behind a frame that the connection has not taken yet.
            let client = client_of(model.workbench().unwrap());
            client.request(Operation::WriteQuery, None).unwrap();
            drop(client);
            thread::sleep(Duration::from_millis(50));
            start_attach(model.workbench_mut().unwrap());
            model.shutdown();
            let sent = stream.sent();
            let at = |wanted: fn(&Operation) -> bool| {
                sent.iter().position(|frame| wanted(&frame.operation))
            };
            let attach = at(|operation| matches!(operation, Operation::Attach { .. }));
            let close = at(|operation| matches!(operation, Operation::Close));
            assert!(attach.is_some(), "the attachment was dropped");
            assert!(attach < close, "{attach:?} {close:?}");
        }

        /// Every way to quit tells the server first: the window's close request
        /// (its button, the caption's Close and the platform's quit key), the
        /// answer of the quit prompt, the end of the event loop and the drop of
        /// the model.
        #[test]
        fn every_way_to_quit_sends_the_close_first() {
            if crate::isolated_home::isolated(
                "app::tests::quitting_remote_tabs::every_way_to_quit_sends_the_close_first",
            ) {
                return;
            }
            let temp = tempfile::tempdir().unwrap();
            type Quit = fn(AppModel);
            let ways: [(&str, Quit); 3] = [
                ("the window is asked to close", |mut model| {
                    let ctx = egui::Context::default();
                    let mut raw = egui::RawInput::default();
                    let viewport = raw.viewports.entry(egui::ViewportId::ROOT).or_default();
                    viewport.events.push(egui::ViewportEvent::Close);
                    let mut output = ctx.run_ui(raw, |ui| model.poll_quit(ui.ctx()));
                    output.textures_delta.clear();
                    assert!(model.shutdown_done);
                    std::mem::forget(model);
                }),
                ("the quit prompt is answered", |mut model| {
                    model.quit = Some(QuitPrompt::Asking);
                    model.answer_quit(&egui::Context::default(), QuitChoice::DontSave);
                    assert!(model.shutdown_done);
                    std::mem::forget(model);
                }),
                ("the model goes", drop),
            ];
            for (way, quit) in ways {
                let mut model = model(temp.path());
                let stream = Recording::new(soon());
                open_tab(&mut model, &stream);
                quit(model);
                assert_eq!(stream.closes(), 1, "{way}");
            }
        }

        /// The updater that a restart hands over to finds the close sent.
        #[test]
        fn a_restart_to_update_sends_the_close_before_it_hands_over() {
            if crate::isolated_home::isolated("app::tests::quitting_remote_tabs::a_restart_to_update_sends_the_close_before_it_hands_over") {
                return;
            }
            use crate::updates::{Restarter, UpdateCapability, UpdateFailure};

            struct Ready {
                stream: Recording,
                closes: Arc<Mutex<Option<usize>>>,
            }
            impl UpdateCapability for Ready {
                fn kept(&mut self) -> Option<String> {
                    Some("99.0.0".to_owned())
                }
                fn check(&mut self) -> Result<Option<String>, UpdateFailure> {
                    Ok(None)
                }
                fn download(&mut self, version: &str) -> Result<String, UpdateFailure> {
                    Ok(version.to_owned())
                }
                fn restarter(&self) -> Restarter {
                    let (stream, closes) = (self.stream.clone(), Arc::clone(&self.closes));
                    Box::new(move |_| {
                        *closes.lock().unwrap() = Some(stream.closes());
                        Ok(())
                    })
                }
            }

            let temp = tempfile::tempdir().unwrap();
            let mut model = model(temp.path());
            let closes = Arc::default();
            let mut stream = Recording::new(None);
            let ready = Ready {
                stream: stream.clone(),
                closes: Arc::clone(&closes),
            };
            let mut scheduler = UpdateScheduler::start(Box::new(ready), false, Instant::now());
            scheduler.run_until_idle(Instant::now);
            assert!(scheduler.ready_version().is_some(), "control");
            model.set_updates(scheduler, None);
            stream.open = soon();
            open_tab(&mut model, &stream);
            model.restart_to_update(&egui::Context::default());
            assert_eq!(*closes.lock().unwrap(), Some(1));
        }
    }
}
