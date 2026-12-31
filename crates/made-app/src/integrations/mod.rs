//! The integrations Made ships and the one static list that names them.
//!
//! An integration is an agent terminal UI Made can launch directly, follow and
//! diagnose. Each one is a module of this directory that implements
//! [`Integration`]; this file holds the interface and [`PRODUCT`], the only
//! place the product names its integrations. Everything here is compile-time:
//! every integration is built into the binary, and nothing is loaded,
//! discovered or selected by configuration at run time. This is not a plugin
//! API.
//!
//! Precedence between integrations is the declared [`Rank`], never the position
//! in [`PRODUCT`], which is the catalog (new-tab menu) order.

use std::any::Any;
use std::borrow::Cow;
use std::ffi::OsString;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use made_bridge::security::Token;
use made_bridge::server::BridgeHandle;
use made_platform::AppPaths;
use made_remote::sessions::SessionProgram;
use made_terminal::PtyOptions;

use crate::app::WorkspaceId;
use crate::diagnostics::{DiagnosticLog, Diagnostics, DiagnosticsPill};
use crate::integration_status::IntegrationState;
use crate::session_follow::{RootSource, SessionFollowCoordinator, SessionFollowOutcome};
use crate::session_map::{SessionActivity, SessionMap};
use crate::terminal_view::TerminalPane;
use crate::tui::TerminalTarget;

#[doc(hidden)]
pub mod antigravity;
#[doc(hidden)]
pub mod claude_code;
#[doc(hidden)]
pub mod codex;
#[doc(hidden)]
pub mod grok;
#[doc(hidden)]
pub mod opencode;
pub(crate) mod shared;

/// A static reference to one integration. Two references are equal when their
/// descriptors have the same key.
pub type IntegrationRef = &'static dyn Integration;

/// A list of integrations in catalog order.
pub type IntegrationList = &'static [IntegrationRef];

/// Antigravity.
pub const ANTIGRAVITY: IntegrationRef = &antigravity::Antigravity;

/// OpenCode v2.
pub const OPENCODE: IntegrationRef = &opencode::OpenCode;

/// Grok Build.
pub const GROK: IntegrationRef = &grok::Grok;

/// Claude Code.
pub const CLAUDE_CODE: IntegrationRef = &claude_code::ClaudeCode;

/// Codex.
pub const CODEX: IntegrationRef = &codex::Codex;

/// The product's integrations, in alphabetical catalog (menu) order. The only
/// place the product names them. Precedence is the declared rank, not this order.
pub const PRODUCT: IntegrationList = &[ANTIGRAVITY, CLAUDE_CODE, CODEX, GROK, OPENCODE];

/// Precedence of an integration. A lower rank wins. Ranks leave gaps so an
/// integration can be inserted between two others without renumbering.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Rank(pub u16);

/// The mark an integration shows in the new-tab menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    /// An icon vendored with the explorer icons, by SVG file name.
    Vendored(&'static str),
    /// An image owned by the integration.
    Image {
        /// Image cache identifier.
        uri: &'static str,
        /// Image bytes.
        bytes: &'static [u8],
    },
}

/// Identity and display data of one integration.
///
/// Several identifiers exist for the same integration with different values;
/// each stays its own field so every literal is stable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Descriptor {
    /// Unique internal key.
    pub key: &'static str,
    /// Executable name resolved through `PATH`.
    pub program: &'static str,
    /// Product label for the new-tab menu and an open workspace tab.
    pub label: &'static str,
    /// Identifier of the integration's new-tab menu item.
    pub menu_item_id: &'static str,
    /// Stable identifier in the v1 scope declaration.
    pub scope_id: &'static str,
    /// Human-readable name in the v1 scope declaration.
    pub scope_name: &'static str,
    /// Identifier reported when the integration owns the explorer root.
    pub root_source_id: Option<&'static str>,
    /// Mark shown in the new-tab menu.
    pub mark: Mark,
    /// Precedence rank.
    pub rank: Rank,
}

/// How to learn the folder of a running session from its program.
#[derive(Clone, Copy)]
pub struct SessionFolders {
    /// Asks the program, away from the UI thread, and wakes the window.
    pub ask: fn(),
    /// The latest answer for a process, and when it was asked for.
    pub latest: fn(u32) -> Option<(Instant, PathBuf)>,
}

/// One integration, implemented by exactly one module of this directory.
pub trait Integration: Sync + 'static {
    /// Identity and display data.
    fn descriptor(&self) -> &'static Descriptor;

    /// Arguments of a direct launch of the integration's program.
    fn launch_args(&self) -> &'static [&'static str] {
        &[]
    }

    /// The program whose stored sessions Made lists and resumes for this
    /// integration, through [`made_remote::sessions`]: its reader and its
    /// resume arguments. `None` for an integration without them.
    fn session_program(&self) -> Option<SessionProgram> {
        None
    }

    /// The connection that shows the program's conversations in the chat mode of
    /// a tab, for an integration that also declares a session program. `None`
    /// leaves its tabs in terminal mode.
    fn chat(&self) -> Option<ChatDecl> {
        None
    }

    /// How the integration takes part in explorer-root follow.
    fn follow(&self) -> FollowKind {
        FollowKind::None
    }

    /// Where the integration's launch variables go.
    fn env_policy(&self) -> EnvPolicy {
        EnvPolicy::NONE
    }

    /// The variable in which the program names the conversation to the commands
    /// it runs. The browser helper in its plugin reads it.
    fn conversation_variable(&self) -> Option<&'static str> {
        None
    }

    /// Tells the folder of a running session, for programs that otherwise name
    /// the folder of the last command.
    fn session_folders(&self) -> Option<SessionFolders> {
        None
    }

    /// Finds the conversation that an identifier belongs to, when subagents
    /// have identifiers of their own. `None` from it means that it is not
    /// stored. It reads a file, so not for the UI thread.
    fn root_conversation(&self) -> Option<fn(&str) -> Option<String>> {
        None
    }

    /// When the latest turn of a conversation began in a terminal of Made, for
    /// programs that name a new conversation to their terminal only after the
    /// first reply. `None` from it also when another conversation began a turn
    /// within the given time. It reads a file, so not for the UI thread.
    fn turn_start(&self) -> Option<fn(&str, Duration) -> Option<SystemTime>> {
        None
    }

    /// The integration's app-wide state, or `None` when it keeps none.
    fn new_app_state(&self, _init: &AppInit<'_>) -> Option<Box<dyn AppState>> {
        None
    }

    /// The integration's state for one tab, or `None` when it keeps none.
    fn new_tab_state(
        &self,
        _target: TerminalTarget,
        _init: &TabInit<'_>,
    ) -> Option<Box<dyn TabState>> {
        None
    }

    /// Whether remote tabs poll this integration's tab state.
    fn polls_remote_tabs(&self) -> bool {
        false
    }

    /// The integration's diagnostics contribution.
    fn diagnostics(&self) -> DiagnosticsDecl {
        DiagnosticsDecl::None
    }

    /// Whether `contribution`, which this integration made to a launch, is the
    /// configuration the launch needs. A launch that no contribution
    /// configures logs that it started with the original environment.
    fn configures_launch(&self, _contribution: &EnvContribution) -> bool {
        false
    }

    /// Whether the session channel accepts a peer that reports `version`. Only
    /// the session-channel owner is asked.
    fn supports_peer_version(&self, _version: &str) -> bool {
        true
    }

    /// Whether `reason_code`, this integration's primary reason, only says
    /// that the program is absent (not installed or not on PATH).
    fn reason_is_absence(&self, _reason_code: &str) -> bool {
        false
    }

    /// Whether `sentence`, of this integration's diagnostics row, asks the
    /// user to check or do something.
    fn waits_for_user(&self, _sentence: &str) -> bool {
        false
    }
}

/// Opens a connection to the agent. What it reports goes to the sender.
pub type OpenChat = fn(
    made_chat::Open,
    std::sync::mpsc::Sender<made_chat::Event>,
    made_chat::Waker,
) -> Result<Box<dyn made_chat::Connection>, made_chat::ChatError>;

/// How an integration shows its conversations in the chat (CV-01, AIA-07).
#[derive(Clone, Copy)]
pub struct ChatDecl {
    /// Opens a conversation. It does not wait for the agent.
    pub open: OpenChat,
    /// Shows a conversation while the program's own interface works on it,
    /// where what it stores is enough for that. It starts no process.
    pub watch: Option<OpenChat>,
    /// Finds the files and images of a conversation that the program's own
    /// interface may have open. It takes its time, changes nothing and starts
    /// nothing; `None` where that conversation cannot be read.
    pub look: Option<fn(&made_chat::Open) -> Option<made_chat::Found>>,
    /// What goes before a first message on the program's command line, which
    /// is its last argument.
    pub prompt: &'static [&'static str],
    /// Whose the process is that the connection starts.
    pub process: ChatProcess,
    /// The documented options with which the program begins or resumes a
    /// conversation in a given model, effort, mode or permission mode. Each
    /// goes before its value, as an argument of its own.
    pub options: &'static [(made_chat::OptionKind, &'static str)],
    pub permission: PermissionScope,
    /// Has the program go on with a conversation in the background, after the
    /// process that had it has ended. It takes a moment, and what it starts
    /// outlives Made. `None` where its processes work in a service anyway.
    pub background: Option<Background>,
    /// How the permission mode of an interface that has ended is learned.
    pub recorded: Option<RecordedPermission>,
}

#[derive(Clone, Copy)]
pub struct Background {
    pub go_on: fn(GoOn),
    /// How the permission mode is learned in which an interface worked that
    /// Made has ended. Where this is `None`, `go_on` finds it out.
    pub recorded: Option<RecordedPermission>,
}

/// Work that goes on without Made.
pub struct GoOn {
    pub folder: PathBuf,
    pub conversation: String,
    /// What is known to have been in use.
    pub options: Vec<(made_chat::OptionKind, made_chat::ValueId)>,
    /// What the agent is told.
    pub message: String,
    /// How the interface in the terminal began, where Made started one.
    pub began: Option<Began>,
}

pub struct Began {
    pub at: std::time::SystemTime,
    /// What it was told to use.
    pub options: Vec<(made_chat::OptionKind, made_chat::ValueId)>,
}

/// Reads the permission mode that a program writes into its stored
/// conversation when its interface ends.
#[derive(Clone, Copy)]
pub struct RecordedPermission {
    /// The length of the stored conversation of a folder and identifier.
    pub length: fn(&Path, &str) -> Option<u64>,
    /// Whether nothing of a conversation was stored, for sure.
    pub nothing: fn(&str) -> bool,
    /// The mode written after that length.
    pub since: fn(&Path, &str, u64) -> Option<String>,
    /// The mode that asks before everything, for when none was written.
    pub strictest: &'static str,
}

/// The process behind a chat.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatProcess {
    /// It belongs to the tab and gets the variables of its direct launch.
    OfTab,
    /// A service that the program shares between its windows and that outlives
    /// the tab: it gets no variable of a tab.
    Shared,
}

/// Where the program keeps how much it asks before it acts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionScope {
    /// With the conversation or the configuration: both modes ask alike.
    Conversation,
    /// In each process: a new one asks as its options or the user's
    /// configuration say, whatever the earlier one did.
    Process,
}

/// The pill and the one sentence beside it on a diagnostics row.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RowReport {
    /// Pill beside the sentence.
    pub pill: DiagnosticsPill,
    /// The one sentence. Fixed product wording, or a bounded and sanitized
    /// failure detail.
    pub sentence: Cow<'static, str>,
}

impl RowReport {
    /// A report with fixed product wording.
    pub const fn new(pill: DiagnosticsPill, sentence: &'static str) -> Self {
        Self {
            pill,
            sentence: Cow::Borrowed(sentence),
        }
    }
}

/// A secondary diagnostics row: its copied-report keys and its state before
/// detection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowDecl {
    /// Key of the copied-report line that carries the pill label.
    pub status_key: &'static str,
    /// Key of the copied-report line that carries the sentence.
    pub sentence_key: &'static str,
    /// The row before detection has finished.
    pub initial: RowReport,
}

/// What an integration contributes to diagnostics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiagnosticsDecl {
    /// Nothing.
    None,
    /// The integration owns the primary integration status (the status, reason
    /// code and reason lines). At most one entry of a list does.
    Primary,
    /// The integration owns a secondary row.
    Row(RowDecl),
}

/// How an integration takes part in explorer-root follow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FollowKind {
    /// The integration does not follow a directory.
    None,
    /// The integration owns the bridge session channel (active session, view
    /// directory, connection epoch). At most one entry of a list does, and it
    /// has the lowest rank.
    SessionChannel,
    /// The integration reports the directory of its session, ranked against
    /// the other directory holders by its declared policy.
    Directory(FollowPolicy),
}

/// What a directory-follow integration does with a report. The differences
/// between integrations are declared here, never decided by identity.
///
/// An integration that retains while outranked processes a report as usual and
/// only withholds the root move. One that ignores while outranked drops the
/// report before looking at it. A report is checked against the session
/// channel first, then against higher-ranked directory holders.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FollowPolicy {
    /// What a relative, missing or unreadable directory does.
    pub on_unusable: OnUnusable,
    /// Behavior while the session channel holds the root.
    pub under_session_channel: WhileOutranked,
    /// Behavior while a higher-ranked directory holder holds the root.
    pub under_higher_directory: WhileOutranked,
}

/// How an unusable reported directory is handled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnUnusable {
    /// Reject the report with this detail. The root and the previously
    /// retained directory stay unchanged.
    Reject(&'static str),
    /// Drop the report without a rejection. The previously retained directory
    /// stays.
    Ignore,
}

/// What an integration does with a report while a higher-precedence holder
/// owns the root.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WhileOutranked {
    /// Retain or clear the reported directory so it can take the root when the
    /// holder releases it.
    Retain,
    /// Drop the report: nothing is retained or cleared.
    Ignore,
}

impl PartialEq for dyn Integration {
    fn eq(&self, other: &Self) -> bool {
        self.descriptor().key == other.descriptor().key
    }
}

impl Eq for dyn Integration {}

impl Hash for dyn Integration {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.descriptor().key.hash(state);
    }
}

impl fmt::Debug for dyn Integration {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Integration")
            .field(&self.descriptor().key)
            .finish()
    }
}

/// Why a list is not a valid integration list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListError {
    /// Two entries have this key.
    DuplicateKey(&'static str),
    /// Two entries have this rank.
    DuplicateRank(Rank),
    /// The entry with this key owns the session channel without having the
    /// lowest rank.
    SessionChannelOwnerNotLowest(&'static str),
}

/// Check that keys and ranks are unique and that every session-channel owner
/// has the lowest rank of the list.
pub fn validate(list: IntegrationList) -> Result<(), ListError> {
    for (index, entry) in list.iter().enumerate() {
        let descriptor = entry.descriptor();
        for other in &list[..index] {
            let other = other.descriptor();
            if other.key == descriptor.key {
                return Err(ListError::DuplicateKey(descriptor.key));
            }
            if other.rank == descriptor.rank {
                return Err(ListError::DuplicateRank(descriptor.rank));
            }
        }
    }
    let lowest = list.iter().map(|entry| entry.descriptor().rank).min();
    for entry in list {
        if entry.follow() == FollowKind::SessionChannel && Some(entry.descriptor().rank) != lowest {
            return Err(ListError::SessionChannelOwnerNotLowest(
                entry.descriptor().key,
            ));
        }
    }
    Ok(())
}

/// Where an integration's launch variables go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EnvPolicy {
    /// The variables apply to a shell tab.
    pub shell: bool,
    /// The variables apply to the integration's own direct target.
    pub own_direct: bool,
    /// Variables removed from every launch the policy does not cover, and from
    /// a covered launch that does not bind them.
    pub strip: &'static [&'static str],
}

impl EnvPolicy {
    /// No variables anywhere.
    pub const NONE: Self = Self {
        shell: false,
        own_direct: false,
        strip: &[],
    };

    /// Whether `target` is one the policy puts the integration's variables on:
    /// the shell, or the integration's own direct target.
    pub fn covers(&self, entry: IntegrationRef, target: TerminalTarget) -> bool {
        match target {
            TerminalTarget::Shell => self.shell,
            TerminalTarget::Tui(tui) => self.own_direct && tui == entry,
            // Remote targets never receive local variables.
            _ => false,
        }
    }

    /// What the core applies for an integration whose policy does not cover
    /// the target: nothing set, the policy's variables removed.
    pub fn uncovered_contribution(&self) -> EnvContribution {
        EnvContribution {
            set: Vec::new(),
            strip: self.strip.to_vec(),
        }
    }
}

/// What one integration adds to a launch: variables to set, then variables to
/// remove.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EnvContribution {
    /// Variables set on the PTY child.
    pub set: Vec<(OsString, OsString)>,
    /// Variables removed from the PTY child.
    pub strip: Vec<&'static str>,
}

impl EnvContribution {
    /// Apply the contribution to PTY options: sets first, then removals.
    pub fn apply(&self, mut options: PtyOptions) -> PtyOptions {
        for (key, value) in &self.set {
            options = options.with_env(key.clone(), value.clone());
        }
        for key in &self.strip {
            options = options.without_env(*key);
        }
        options
    }
}

/// Apply the contributions of a launch, one per list entry in list order, to
/// PTY options.
///
/// They apply from the last list entry to the first, so when more than one
/// integration sets the same variable the entry earliest in the list sets it
/// last and wins. The order is part of the launch contract: the variables of
/// distinct integrations do not interact, and a variable set by two is decided
/// here, never by an integration's identity.
pub fn apply_contributions(contributions: &[EnvContribution], options: PtyOptions) -> PtyOptions {
    contributions
        .iter()
        .rev()
        .fold(options, |options, contribution| contribution.apply(options))
}

/// The variables of `contributions` for a process that is not a terminal's,
/// with the precedence of [`apply_contributions`]. One to be removed is set to
/// nothing, which its readers take as absent: the interface of a chat
/// connection has no way to remove one.
pub(crate) fn contributed_environment(
    contributions: &[EnvContribution],
) -> Vec<(OsString, OsString)> {
    let mut environment = std::collections::BTreeMap::new();
    for contribution in contributions.iter().rev() {
        environment.extend(contribution.set.iter().cloned());
        for key in &contribution.strip {
            environment.remove(std::ffi::OsStr::new(key));
            if std::env::var_os(key).is_some() {
                environment.insert(key.into(), OsString::new());
            }
        }
    }
    environment.into_iter().collect()
}

/// The core `BROWSER` contribution of a local shell or TUI launch. It is not an
/// integration's: the launch applies it after every integration contribution,
/// so it wins. With `(helper, socket, token)` the child's `BROWSER` names the
/// URL helper, and a user `BROWSER` is kept as `MADE_ORIGINAL_BROWSER`.
/// Without them the user's `BROWSER` stays, URL routing variables inherited
/// from an enclosing Made are removed, and an inherited Made helper
/// `BROWSER`, which could only fail, is restored to `inherited_original` or
/// removed.
pub fn browser_contribution(
    helper: Option<(&Path, &Path, &made_platform::open_url::UrlToken)>,
    inherited_browser: Option<&std::ffi::OsStr>,
    inherited_original: Option<&std::ffi::OsStr>,
) -> EnvContribution {
    use made_platform::open_url::{
        browser_environment, restored_browser, BROWSER_ENV, URL_SOCKET_ENV, URL_TOKEN_ENV,
    };
    match helper {
        Some((helper, socket, token)) => EnvContribution {
            set: browser_environment(helper, socket, token, inherited_browser),
            strip: Vec::new(),
        },
        None => {
            let mut contribution = EnvContribution {
                set: Vec::new(),
                strip: vec![URL_SOCKET_ENV, URL_TOKEN_ENV],
            };
            match restored_browser(inherited_browser, inherited_original) {
                Some(Some(value)) => contribution.set.push((BROWSER_ENV.into(), value)),
                Some(None) => contribution.strip.push(BROWSER_ENV),
                None => {}
            }
            contribution
        }
    }
}

/// What a tab poll asks the core to do.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TabReport {
    /// A directory for the follow coordinator. `Some(None)` is a release.
    pub directory: Option<Option<PathBuf>>,
}

/// Inputs for creating an integration's app-wide state.
#[derive(Debug, Clone, Copy)]
pub struct AppInit<'a> {
    /// PATH detection was requested at startup.
    pub detecting: bool,
    /// The detection worker started.
    pub detection_started: bool,
    /// The integrations the catalog offers.
    pub catalog: &'a [IntegrationRef],
}

/// Inputs for creating an integration's state for one tab.
#[derive(Debug, Clone, Copy)]
pub struct TabInit<'a> {
    /// Resolved application paths.
    pub paths: Option<&'a AppPaths>,
    /// The tab is a remote tab.
    pub remote: bool,
}

/// What the core lends to a tab that starts what its terminal needs before the
/// terminal starts.
///
/// `session` and `failure` are for the session-channel owner only: no other
/// integration reads or writes them. `diag` is usable by any integration.
pub struct StartCtx<'a> {
    /// Resolved application paths.
    pub paths: Option<&'a AppPaths>,
    /// The tab's identifier.
    pub pane_id: &'a str,
    /// The tab's diagnostics, whose log the start records into. Usable by any
    /// integration.
    pub diag: &'a mut Diagnostics,
    /// The tab's session-channel status. Owner only (the session-channel
    /// owner).
    pub session: &'a mut IntegrationState,
    /// Why the start failed, kept for the tab's presentation. Owner only (the
    /// session-channel owner).
    pub failure: &'a mut Option<String>,
}

/// What the core lends to a launch preparation.
pub struct LaunchCtx<'a> {
    /// Resolved application paths.
    pub paths: Option<&'a AppPaths>,
    /// The tab's identifier.
    pub pane_id: &'a str,
    /// The tab's diagnostics log.
    pub log: &'a mut DiagnosticLog,
    /// The window's wake, for workers the launch starts.
    pub wake: &'a crate::wake::AppWake,
}

/// One effect of a poll that follows directories itself, in the order it
/// happened.
#[derive(Debug)]
pub enum FollowStep {
    /// The coordinator answered a directory the state followed.
    Outcome(Box<SessionFollowOutcome>),
    /// The poll saw activity worth keeping the frame loop awake for.
    Activity,
}

/// The follow coordinator as a poll sees it: directories are followed at once,
/// so the state reads the answer before its next step, and the core applies
/// the resulting effects, in order, once the poll returns.
pub struct FollowPort<'a> {
    coordinator: Option<&'a mut SessionFollowCoordinator>,
    plan_root: Option<&'a Path>,
    steps: Vec<FollowStep>,
}

impl<'a> FollowPort<'a> {
    /// A port over the tab's coordinator, with the launch plan's explorer root
    /// as the root of a tab that has none.
    pub fn new(
        coordinator: Option<&'a mut SessionFollowCoordinator>,
        plan_root: Option<&'a Path>,
    ) -> Self {
        Self {
            coordinator,
            plan_root,
            steps: Vec::new(),
        }
    }

    /// Follow `directory` for `entry`. A tab without a coordinator ignores it.
    pub fn follow_directory(&mut self, entry: IntegrationRef, directory: Option<&Path>) {
        if let Some(coordinator) = self.coordinator.as_deref_mut() {
            let outcome = coordinator.follow_directory(entry, directory);
            self.steps.push(FollowStep::Outcome(Box::new(outcome)));
        }
    }

    /// Record that the poll saw activity.
    pub fn note_activity(&mut self) {
        self.steps.push(FollowStep::Activity);
    }

    /// The explorer root now.
    pub fn explorer_root(&self) -> Option<&Path> {
        self.coordinator
            .as_deref()
            .map(SessionFollowCoordinator::current_root)
            .or(self.plan_root)
    }

    /// The directory of the root when `entry` holds it.
    pub fn root_held_by(&self, entry: IntegrationRef) -> Option<PathBuf> {
        let coordinator = self.coordinator.as_deref()?;
        (coordinator.effective_root_source() == RootSource::Agent(entry))
            .then(|| coordinator.current_root().to_path_buf())
    }

    /// The effects recorded so far, in order.
    pub fn into_steps(self) -> Vec<FollowStep> {
        self.steps
    }
}

/// What the core lends to a tab poll.
pub struct TabIo<'a> {
    /// The tab's terminal, once it exists.
    pub terminal: Option<&'a mut TerminalPane>,
    /// The tab's launch target.
    pub target: TerminalTarget,
    /// The tab is a remote tab.
    pub remote: bool,
    /// The session explicitly selected for this integration when launching the tab.
    pub launch_session_id: Option<&'a str>,
    /// The tab's follow coordinator, for a state that follows as it polls.
    pub follow: FollowPort<'a>,
}

/// What the core lends to app-wide state.
#[derive(Debug, Default)]
pub struct AppCtx {
    diagnostics_changed: bool,
    repaint_after: Option<Duration>,
}

impl AppCtx {
    /// Ask the core to push diagnostics to every workspace.
    pub fn mark_diagnostics_changed(&mut self) {
        self.diagnostics_changed = true;
    }

    /// Whether a state asked for a diagnostics push.
    pub fn diagnostics_changed(&self) -> bool {
        self.diagnostics_changed
    }

    /// Ask the core for another frame after `delay`.
    pub fn request_repaint_after(&mut self, delay: Duration) {
        self.repaint_after = Some(delay);
    }

    /// The delay a state asked for another frame after, if any.
    pub fn repaint_after(&self) -> Option<Duration> {
        self.repaint_after
    }
}

/// An integration's app-wide state, owned by the app model.
pub trait AppState: Any {
    /// PATH detection finished and did or did not find the integration.
    fn on_detection(&mut self, detected: bool, ctx: &mut AppCtx);

    /// PATH detection ended without a result.
    fn on_detection_failed(&mut self, _ctx: &mut AppCtx) {}

    /// Apply the state's background work once per frame.
    fn poll(&mut self, _ctx: &mut AppCtx) {}

    /// Hand what the app-wide state knows about one local workspace to the
    /// tab states of that workspace: the diagnostics row, the detection state.
    fn publish(&self, _workspace: &mut WorkspaceTabs<'_>) {}

    /// The integration's smoke-layout marker: its name and value. `paths` are
    /// the resolved application paths, when they resolved.
    fn smoke_marker(&self, _paths: Option<&AppPaths>) -> Option<(&'static str, String)> {
        None
    }

    /// Test holds replace PATH detection, which then also holds back every
    /// integration's detection.
    fn holds_detection(&self) -> bool {
        false
    }

    /// The workspace `id` closed.
    fn on_workspace_closed(&mut self, _id: WorkspaceId) {}

    /// Whether the open workspaces still have to be told what this state
    /// knows (see [`Self::notify_workspace`]). Asking clears it.
    fn take_pending_notice(&mut self) -> bool {
        false
    }

    /// Record in one workspace what this state knows that the workspace has
    /// to keep: a log line, a status. Called for every open workspace when
    /// [`Self::take_pending_notice`] answers yes, and for a workspace that
    /// opens afterwards.
    fn notify_workspace(&self, _workspace: &mut WorkspaceNotices<'_>) {}

    /// The app shuts down, after every workspace did: stop app-wide work this
    /// state's integration started.
    fn shutdown(&mut self) {}

    /// This state as `Any`.
    fn as_any(&self) -> &dyn Any;

    /// This state as mutable `Any`.
    fn as_any_mut(&mut self) -> &mut dyn Any;
}

/// What an app-wide state may record in one workspace.
///
/// `session` is for the session-channel owner only: no other integration reads
/// or writes it. `log` is usable by any integration.
pub struct WorkspaceNotices<'a> {
    /// The workspace's diagnostics log. Usable by any integration.
    pub log: &'a mut DiagnosticLog,
    /// The workspace's session-channel status. Owner only (the
    /// session-channel owner).
    pub session: &'a mut IntegrationState,
}

/// The tab states of one local workspace, lent to an app-wide state.
pub struct WorkspaceTabs<'a> {
    /// The workspace.
    pub id: WorkspaceId,
    /// The list the tab states were built over.
    pub list: IntegrationList,
    /// The workspace's terminal target.
    pub target: TerminalTarget,
    /// The workspace's terminal child is alive.
    pub terminal_running: bool,
    /// The per-tab states, parallel to `list`.
    pub tab_states: &'a mut Slots<Box<dyn TabState>>,
}

/// What the core lends to a presentation query: the facts of a tab that
/// decide which integration brands it.
pub struct PresentationCtx<'a> {
    /// The tab's launch target.
    pub target: TerminalTarget,
    /// The tab is a remote tab.
    pub remote: bool,
    /// The tab's terminal child is alive.
    pub terminal_running: bool,
    /// The title the terminal child reported, if any.
    pub terminal_title: Option<&'a str>,
    /// The session channel is connected.
    pub connected: bool,
    /// The sessions of the session channel.
    pub session_map: &'a SessionMap,
}

/// How an integration brands a tab: the dots it paints and the title its
/// tooltip starts with. The label and the mark come from the descriptor.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Presentation {
    /// Session status dots, in paint order.
    pub dots: Vec<SessionActivity>,
    /// Tooltip title, for an integration whose tooltip names the session.
    pub title: Option<String>,
}

/// An integration's state for one tab, owned by the tab. Tabs are prepared on
/// a worker thread, so the state is `Send`.
pub trait TabState: Any + Send {
    /// Start what the terminal needs before it starts, such as a loopback
    /// channel and its configuration. Called once, in list order, before the
    /// launch is prepared.
    fn start(&mut self, _ctx: &mut StartCtx<'_>) {}

    /// Prepare a launch of `target`: the variables to set and remove.
    /// `covered` is whether the integration's declared [`EnvPolicy`] covers
    /// the target. On an uncovered target the core discards what is returned
    /// and applies the policy's removals itself.
    fn prepare_launch(
        &mut self,
        _target: TerminalTarget,
        _covered: bool,
        _ctx: &mut LaunchCtx<'_>,
    ) -> EnvContribution {
        EnvContribution::default()
    }

    /// The variables for the process of a chat, which reports for itself what
    /// the integration's channels report for a terminal: those of a direct
    /// launch without the binding to such a channel.
    fn prepare_chat(&mut self, _ctx: &mut LaunchCtx<'_>) -> EnvContribution {
        EnvContribution::default()
    }

    /// The prepared launch started a terminal child.
    fn on_spawned(&mut self, _pid: Option<u32>) {}

    /// The prepared launch did not start a terminal child.
    fn on_launch_failed(&mut self) {}

    /// Apply the integration's channels. A directory in the report is handed
    /// to the follow coordinator by the core.
    fn poll(&mut self, _now: Instant, _io: &mut TabIo<'_>) -> TabReport {
        TabReport::default()
    }

    /// The coordinator's answer to the directory this state reported, or
    /// `None` when the tab has no coordinator.
    fn on_follow_outcome(&mut self, _outcome: Option<&SessionFollowOutcome>) {}

    /// The tab closes or its terminal is replaced: drop per-terminal state.
    /// The core may call it more than once, so it must be idempotent.
    fn teardown(&mut self) {}

    /// The tab closes for good: stop what [`Self::start`] started and record
    /// what the session left behind. Called after [`Self::teardown`].
    fn shutdown(&mut self, _log: &mut DiagnosticLog) {}

    /// The tab's diagnostics were written: forget credentials that had to
    /// stay readable until then.
    fn after_shutdown(&mut self) {}

    /// The loopback bridge of the session channel, once it started.
    fn bridge(&self) -> Option<&BridgeHandle> {
        None
    }

    /// The credential of the session channel, while the tab runs.
    fn token(&self) -> Option<&Token> {
        None
    }

    /// The integration's diagnostics row for this tab, `remote` when the tab is
    /// a remote tab. `None` when the integration declares no row.
    fn row(&self, _remote: bool) -> Option<RowReport> {
        None
    }

    /// The identifier of the session the tab's live program last reported,
    /// when the integration's own channels name one.
    fn reported_session(&self) -> Option<String> {
        None
    }

    /// The identifier of the conversation the terminal shows, as far as the
    /// program reveals it. Unlike [`Self::reported_session`], activity of a
    /// conversation in the background never changes it.
    fn displayed_conversation(&self) -> Option<String> {
        self.reported_session()
    }

    /// Which of the tab's `dots` stands for that session: the last one, since
    /// dots are in the order their sessions were opened.
    fn reported_dot(&self, dots: usize) -> Option<usize> {
        dots.checked_sub(1)
    }

    /// Whether that session calls for the user because its turn ended with an
    /// error. Its dot is the same as for a question, but nothing goes on.
    fn stopped_by_error(&self) -> bool {
        false
    }

    /// How the integration brands the tab, or `None` when it does not. The
    /// core asks in rank order and the first answer brands the tab.
    fn presentation(&self, _ctx: &PresentationCtx<'_>) -> Option<Presentation> {
        None
    }

    /// This state as `Any`.
    fn as_any(&self) -> &dyn Any;

    /// This state as mutable `Any`.
    fn as_any_mut(&mut self) -> &mut dyn Any;
}

/// Input the user submitted, until the turn it started takes it. It tells the
/// conversation on screen from one that starts a turn on its own.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct SubmittedInput {
    pending: Option<Instant>,
    seen: Option<Instant>,
}

impl SubmittedInput {
    /// How long input waits for its turn. A command such as `/model` starts
    /// none, and must not count for a later turn.
    const WAIT: Duration = Duration::from_secs(10);

    /// Record when input was last submitted in the terminal.
    pub(crate) fn note(&mut self, at: Option<Instant>) {
        if at != self.seen {
            self.seen = at;
            self.pending = at;
        }
    }

    /// Whether a turn that starts now answers the input, which it then takes.
    pub(crate) fn take(&mut self) -> bool {
        self.pending
            .take()
            .is_some_and(|at| at.elapsed() < Self::WAIT)
    }
}

/// Optional values parallel to an integration list: slot `i` belongs to entry
/// `i` of the list its owner was built with.
pub struct Slots<T> {
    items: Vec<Option<T>>,
}

impl<T> Slots<T> {
    /// One slot per entry of `list`, filled by `make`.
    pub fn from_list(
        list: IntegrationList,
        mut make: impl FnMut(IntegrationRef) -> Option<T>,
    ) -> Self {
        Self {
            items: list.iter().map(|entry| make(*entry)).collect(),
        }
    }

    /// The value in slot `index`.
    pub fn get(&self, index: usize) -> Option<&T> {
        self.items.get(index).and_then(Option::as_ref)
    }

    /// The value in slot `index`, mutably.
    pub fn get_mut(&mut self, index: usize) -> Option<&mut T> {
        self.items.get_mut(index).and_then(Option::as_mut)
    }

    /// Every filled slot, in list order.
    pub fn iter(&self) -> impl Iterator<Item = &T> {
        self.items.iter().filter_map(Option::as_ref)
    }

    /// Every filled slot, in list order, mutably.
    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut T> {
        self.items.iter_mut().filter_map(Option::as_mut)
    }
}

/// The positions of `list` in precedence order: lowest rank first.
pub fn rank_order(list: IntegrationList) -> Vec<usize> {
    let mut order: Vec<usize> = (0..list.len()).collect();
    order.sort_by_key(|index| list[*index].descriptor().rank);
    order
}

/// Whether the installed copy of a plugin package lacks the browser skill that
/// the shipped one has: then it is outdated, whatever its version.
pub(crate) fn lacks_browser_skill(shipped: &Path, installed: &Path) -> bool {
    let has = |package: &Path| package.join("skills/made-browser/SKILL.md").is_file();
    has(shipped) && !has(installed)
}

/// The position of the session-channel owner in `list`.
pub fn session_channel_position(list: IntegrationList) -> Option<usize> {
    list.iter()
        .position(|entry| entry.follow() == FollowKind::SessionChannel)
}

/// The catalog label of the session-channel owner of `list`: the program the
/// session map, the bridge and its diagnostics belong to.
pub fn session_channel_label(list: IntegrationList) -> Option<&'static str> {
    Some(list[session_channel_position(list)?].descriptor().label)
}

/// The tab state of the session-channel owner of `list`.
pub fn session_channel_state(
    list: IntegrationList,
    slots: &Slots<Box<dyn TabState>>,
) -> Option<&dyn TabState> {
    slots
        .get(session_channel_position(list)?)
        .map(|state| &**state)
}

/// The bridge of a tab built over `list`, once the session-channel owner
/// started it.
pub fn session_bridge(
    list: IntegrationList,
    slots: &Slots<Box<dyn TabState>>,
) -> Option<&BridgeHandle> {
    session_channel_state(list, slots).and_then(TabState::bridge)
}

/// The session-channel credential of a tab built over `list`, while it runs.
pub fn session_token(list: IntegrationList, slots: &Slots<Box<dyn TabState>>) -> Option<&Token> {
    session_channel_state(list, slots).and_then(TabState::token)
}

/// Whether the session channel of `list` accepts a peer that reports
/// `version`. A list without a session channel accepts any.
pub fn session_peer_supported(list: IntegrationList, version: &str) -> bool {
    list.iter()
        .find(|entry| entry.follow() == FollowKind::SessionChannel)
        .is_none_or(|entry| entry.supports_peer_version(version))
}

/// The position of `entry` in `list`.
pub fn position(list: IntegrationList, entry: IntegrationRef) -> Option<usize> {
    list.iter().position(|candidate| *candidate == entry)
}

/// The tab state of `entry` as its concrete type. `None` when the entry has no
/// state; a state of another type is a bug in the owning module and fails a
/// debug build.
pub fn tab_state<S: TabState>(
    list: IntegrationList,
    slots: &Slots<Box<dyn TabState>>,
    entry: IntegrationRef,
) -> Option<&S> {
    let state = slots.get(position(list, entry)?)?;
    let typed = state.as_any().downcast_ref::<S>();
    debug_assert!(
        typed.is_some(),
        "the state of {} is not a {}",
        entry.descriptor().key,
        std::any::type_name::<S>()
    );
    typed
}

/// The tab state of `entry` as its concrete type, mutably.
pub fn tab_state_mut<S: TabState>(
    list: IntegrationList,
    slots: &mut Slots<Box<dyn TabState>>,
    entry: IntegrationRef,
) -> Option<&mut S> {
    let state = slots.get_mut(position(list, entry)?)?;
    let typed = state.as_any_mut().downcast_mut::<S>();
    debug_assert!(
        typed.is_some(),
        "the state of {} is not a {}",
        entry.descriptor().key,
        std::any::type_name::<S>()
    );
    typed
}

/// The app state of `entry` as its concrete type.
pub fn app_state<S: AppState>(
    list: IntegrationList,
    slots: &Slots<Box<dyn AppState>>,
    entry: IntegrationRef,
) -> Option<&S> {
    let state = slots.get(position(list, entry)?)?;
    let typed = state.as_any().downcast_ref::<S>();
    debug_assert!(
        typed.is_some(),
        "the state of {} is not a {}",
        entry.descriptor().key,
        std::any::type_name::<S>()
    );
    typed
}

/// The app state of `entry` as its concrete type, mutably.
pub fn app_state_mut<S: AppState>(
    list: IntegrationList,
    slots: &mut Slots<Box<dyn AppState>>,
    entry: IntegrationRef,
) -> Option<&mut S> {
    let state = slots.get_mut(position(list, entry)?)?;
    let typed = state.as_any_mut().downcast_mut::<S>();
    debug_assert!(
        typed.is_some(),
        "the state of {} is not a {}",
        entry.descriptor().key,
        std::any::type_name::<S>()
    );
    typed
}

#[cfg(all(test, debug_assertions))]
mod tests {
    use std::collections::HashMap;

    use super::*;

    /// A state of a type no product module expects.
    struct Stranger;

    impl TabState for Stranger {
        fn as_any(&self) -> &dyn Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn Any {
            self
        }
    }

    #[test]
    #[should_panic(expected = "is not a")]
    fn a_filled_slot_of_the_wrong_type_fails_a_debug_build() {
        let slots = Slots::from_list(PRODUCT, |_| Some(Box::new(Stranger) as Box<dyn TabState>));
        let _ = tab_state::<opencode::OpenCodeTabState>(PRODUCT, &slots, OPENCODE);
    }

    /// Staging writes this table into the packages, for the browser helper.
    #[test]
    fn the_browser_skill_names_every_integration_and_its_variable() {
        let table = include_str!("../../../../plugins/made-browser/agents.json");
        let table: Vec<HashMap<String, String>> = serde_json::from_str(table).unwrap();
        let mut staged: Vec<_> = table
            .iter()
            .map(|entry| (entry["agent"].as_str(), entry["variable"].as_str()))
            .collect();
        let mut declared: Vec<_> = PRODUCT
            .iter()
            .filter_map(|entry| Some((entry.descriptor().key, entry.conversation_variable()?)))
            .collect();
        staged.sort_unstable();
        declared.sort_unstable();
        assert_eq!(staged, declared);
        assert_eq!(declared.len(), PRODUCT.len());
    }

    #[test]
    fn an_empty_slot_is_none() {
        let slots = Slots::<Box<dyn TabState>>::from_list(PRODUCT, |_| None);
        assert!(tab_state::<opencode::OpenCodeTabState>(PRODUCT, &slots, OPENCODE).is_none());
    }

    #[test]
    fn submitted_input_counts_for_one_turn_and_not_for_a_later_one() {
        let mut input = SubmittedInput::default();
        assert!(!input.take());
        let now = Instant::now();
        input.note(Some(now));
        input.note(Some(now));
        assert!(input.take());
        input.note(Some(now));
        assert!(!input.take(), "the same input is not taken twice");
        let Some(old) = now.checked_sub(SubmittedInput::WAIT) else {
            return;
        };
        input.note(Some(old));
        assert!(!input.take(), "a command started no turn");
    }
}
