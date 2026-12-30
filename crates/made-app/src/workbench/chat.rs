//! The two modes of an agent tab: the agent's interface in the terminal, or
//! the chat, which Made draws from a connection to the same agent.
//!
//! Exactly one of them runs. What belongs to the terminal alone is the pane
//! with its child and the integrations' [`TabState`]s with their channels;
//! what belongs to the chat alone is [`Chat`]. Everything else of the
//! [`Workbench`] is the tab's and stays through a switch. A switch ends one
//! side on a thread of its own, waits for that in [`Step::Ending`], and starts
//! the other with new state. Meanwhile the content of the old side stays on
//! screen: the pane without its child in [`Modes::still`], or the conversation.
//!
//! A switch never asks. Work goes on through it in the first of these ways that
//! the agent allows: it runs in a service that both sides reach; its interface
//! stays behind the chat, which reads along, until it has finished
//! ([`Modes::behind`]); or the other side is told to go on
//! ([`Modes::unfinished`]).

use std::ffi::{OsStr, OsString};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use eframe::egui;
use made_chat::{
    Action, Activity, Branch, ChatError, Connection, Conversation, ConversationId, Event, Image,
    ImageSource, ItemKind, ItemState, Open, OptionKind, Prompt, PromptId, QueuedState, Reason,
    Task, TaskId, TaskKind, TaskState, ValueId, Wake, Waker,
};
use made_platform::{Clipboard, Platform};
use made_remote::claude::SessionFolder;
use made_remote::sessions::{directory_state, valid_session_id, DirectoryState, SessionProgram};

use super::files::Finder;
use super::{IntegrationState, RootSwitchOrigin, SessionFocusController, SessionMap, Workbench};
use crate::chat_view::{ChatIntent, ChatView, FarFiles};
use crate::diagnostics::{DiagnosticLog, LogLevel};
use crate::explorer_view::ExplorerPane;
use crate::folder_trust::{Coverage, Reach};
use crate::integrations::{
    contributed_environment, ChatDecl, ChatProcess, FollowKind, IntegrationList, IntegrationRef,
    LaunchCtx, PermissionScope, Presentation, SessionFolders, Slots, TabInit,
};
use crate::rendered_images::ImageService;
use crate::sanitize::sanitize_display;
use crate::session_map::SessionActivity;
use crate::tab_mode::{Claim, Ended, Key, NewBranch, TabMode, TabModes};
use crate::terminal_view::TerminalPane;
use crate::tui::{ResumeSession, TerminalTarget};
use crate::wake::AppWake;

/// Events of one frame; the rest comes in the next.
const MAX_EVENTS: usize = 2_000;
/// A program that ends with an error this soon after a switch did not open the
/// conversation.
const OPENING: Duration = Duration::from_secs(10);
/// A terminal that shows nothing for this long takes the place of the chat
/// anyway.
const SILENT_START: Duration = Duration::from_secs(3);
/// How long an interface behind the chat is at rest before it ends: between
/// two steps it can seem so.
const AT_REST: Duration = Duration::from_millis(1_200);
/// Most bytes that a program is told first.
const LONGEST_TOLD: usize = made_platform::LONGEST_ARGUMENT;
/// How long a new side may take to report the work that goes on in it.
const REPORTS: Duration = Duration::from_secs(5);
/// How long closing waits for a service to stop the answer.
const STOPPING: Duration = Duration::from_secs(3);
/// How often the agent's own key for that is pressed.
const STOP_AGAIN: Duration = Duration::from_millis(400);

/// A mode, and what a switch between both keeps.
pub(crate) struct Modes {
    pub(super) shared: TabModes,
    pub(super) mode: TabMode,
    /// The chat side. It stays, without a connection, while the terminal runs,
    /// for the text that the user has typed.
    pub(super) chat: Option<Box<Chat>>,
    /// The terminal that ended, for as long as the chat has nothing to show.
    pub(super) still: Option<TerminalPane>,
    /// The artifacts of the conversation in the terminal.
    pub(super) beside: Option<super::beside::Beside>,
    /// The interface that came back on screen ran something in the background.
    pub(super) ran_behind: bool,
    step: Option<Step>,
    pub(super) ask: Option<Ask>,
    /// Why the terminal did not open after a switch.
    failure: Option<String>,
    /// Model, effort and permission mode that the chat had, for the program in
    /// the terminal.
    carried: Vec<(OptionKind, ValueId)>,
    /// How many arguments the terminal was started with for that.
    switch_arguments: usize,
    /// When the program in the terminal started.
    launched_at: Option<Instant>,
    /// It started after a switch and may still fail to open the conversation.
    opening: bool,
    /// How the tab was called before a switch, until the new side tells.
    kept_name: Option<KeptName>,
    /// What the user did in the frame that is being drawn.
    intents: Vec<ChatIntent>,
    /// The same for the panel over the terminal.
    beside_intents: Vec<ChatIntent>,
    pub(super) artifacts: super::artifacts::OpenArtifacts,
    replies: Vec<Reply>,
    /// Counts the switches, for the motion of each.
    pub(super) serial: u64,
    close_ready: bool,
    /// The interface still works in the terminal, unseen, while the chat reads
    /// along. The chat takes the conversation over when it is at rest.
    behind: bool,
    /// Since when it is.
    rests_since: Option<Instant>,
    /// What the other side is told so that it goes on. It stays until that
    /// side has taken it, also when it does not open.
    unfinished: Option<String>,
    /// Work went through a switch, and the new side does not report it yet.
    /// The time is the last one at which the switch was under way.
    carries: Option<Instant>,
    /// The tab closes and its agent works on.
    keeps_running: bool,
    /// The tab closes as soon as the agent has stopped.
    stopping: Option<Stopping>,
    /// A branch that waits for a tab, with the folder that it works in.
    branched: Option<(ResumeSession, PathBuf)>,
}

struct Stopping {
    since: Instant,
    pressed: Option<Instant>,
}

struct KeptName {
    title: Option<String>,
    session: Option<String>,
}

enum Step {
    /// One side ends.
    Ending {
        /// The mode that comes after it.
        to: TabMode,
        /// `None` when nothing had to end.
        ended: Option<Ended>,
        log: Arc<Mutex<DiagnosticLog>>,
        session: Option<String>,
        /// The permission mode in which the terminal ended.
        permission: Arc<Mutex<Option<ValueId>>>,
        /// The chat goes on in the model, effort and permission mode it had.
        carry: bool,
    },
    /// The side in `mode` has started and shows nothing yet.
    Arriving { since: Instant },
}

/// A question about the tab.
pub(super) enum Ask {
    Trust { coverage: Coverage, then: Then },
}

/// What waits for the answer about a folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Then {
    Open,
    Send,
    Switch,
}

/// The answers of the tab's cards.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reply {
    Stay,
    Trust,
    NotNow,
    UseTerminal,
    UseChat,
    TryAgain,
    ShowTerminal,
    /// The agent asked in its own interface, which is behind the chat.
    AnswerThere,
    /// The connection to the server.
    Reconnect,
    /// The switch button.
    Toggle,
}

/// How a card stands over the content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardPlace {
    /// It takes all input until it is answered.
    Dialog,
    /// In the middle of an empty tab.
    Page,
    /// Below the content, which can be read.
    Foot,
}

/// A question, a failure or a state of the tab with the ways on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabCard {
    pub title: String,
    pub lines: Vec<String>,
    /// The first is the proposed one. The last is what Escape does in a dialog.
    pub actions: Vec<(Reply, &'static str)>,
    pub place: CardPlace,
}

/// The switch of an agent tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModeSwitch {
    pub to: TabMode,
    /// Why it cannot be used now, or what else to know.
    pub hint: Option<String>,
    pub enabled: bool,
}

/// What an agent tab shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Content {
    Terminal,
    /// The terminal that ended.
    Still,
    /// The conversation; `live` when it takes input.
    Chat {
        live: bool,
    },
}

#[derive(Default)]
pub(super) struct Chat {
    pub(super) view: ChatView,
    pub(super) conversation: Conversation,
    pub(super) link: Link,
    /// The conversation to open; `None` begins one.
    pub(super) wanted: Option<String>,
    /// The agent has the conversation, so that it can be opened again.
    begun: bool,
    /// It is a branch that its agent makes with the first message.
    pub(super) unmade: bool,
    /// Where the program runs.
    pub(super) folder: PathBuf,
    /// For the next connection.
    pub(super) keep: Vec<(OptionKind, ValueId)>,
    /// The user did not trust the folder of the messages that wait.
    declined: bool,
    followed: Option<(Option<String>, PathBuf)>,
    /// Where the session is, which the explorer follows. The conversation
    /// names the folder of the last command with some agents.
    session_folder: SessionFolder<PathBuf, Instant>,
    sent_at: Option<Instant>,
    finder: Option<Finder>,
    files: Vec<PathBuf>,
    files_for: String,
    /// Images that are being read for the message.
    pasted: Vec<Receiver<Result<Image, &'static str>>>,
    /// Images on their way from other servers, by address.
    loading: Vec<(String, Receiver<Option<Vec<u8>>>)>,
}

#[derive(Default)]
pub(super) enum Link {
    #[default]
    None,
    /// An earlier process of the conversation is still ending, or the server
    /// has to be asked first.
    Waiting,
    Open {
        connection: Box<dyn Connection>,
        events: Receiver<Event>,
    },
}

impl Chat {
    /// Only for what was made in `folder`.
    pub(super) fn of(folder: PathBuf) -> Self {
        Self {
            folder,
            ..Self::default()
        }
    }

    /// The folder that the explorer shows; see [`SessionFolder`]. `named` says
    /// that the agent just named one.
    fn settled_folder(&mut self, folders: Option<SessionFolders>, named: bool) -> Option<PathBuf> {
        let directory = self.conversation.directory()?;
        let Some(folders) = folders else {
            return Some(directory.to_path_buf());
        };
        let folder = &mut self.session_folder;
        let process = match &self.link {
            Link::Open { connection, .. } => connection.process(),
            _ => None,
        };
        let Some(process) = process else {
            let known = folder.current().map(PathBuf::as_path);
            return Some(known.unwrap_or(directory).to_path_buf());
        };
        let now = Instant::now();
        if (named || folder.current().is_none()) && folder.reported(directory.to_path_buf(), now) {
            (folders.ask)();
        }
        if let Some((asked_at, listed)) = (folders.latest)(process) {
            folder.listed(listed, asked_at);
        }
        folder.unlisted(now, true);
        if let Some(left) = folder.waits(now) {
            crate::wake::ambient().wake_after(left);
        }
        folder.current().cloned()
    }

    #[cfg(test)]
    pub(super) fn found_files(&self) -> (&str, &[PathBuf]) {
        (&self.files_for, &self.files)
    }

    #[cfg(test)]
    pub(super) fn page_failure(&self, page: &Path) -> Option<&'static str> {
        self.view.page_failure(page)
    }

    fn id(&self) -> Option<String> {
        let id = self.conversation.id().map(|id| id.as_str().to_owned());
        id.or_else(|| self.wanted.clone())
    }

    /// The options in use, for a process that takes the conversation over.
    fn options_in_use(&self) -> Vec<(OptionKind, ValueId)> {
        [
            OptionKind::Model,
            OptionKind::Effort,
            OptionKind::Mode,
            OptionKind::Permission,
        ]
        .into_iter()
        .filter_map(|kind| {
            let value = self.conversation.option(kind)?.current.clone()?;
            is_plain_value(&value).then_some((kind, value))
        })
        .collect()
    }

    /// Gives an action to the agent, or puts it back.
    fn dispatch(&mut self, action: Action) {
        if let Link::Open { connection, .. } = &self.link {
            if matches!(action, Action::Prompt { .. }) {
                self.sent_at = Some(Instant::now());
            }
            self.conversation.dispatch(connection.as_ref(), action);
        }
    }

    /// The messages that wait for the agent.
    fn waiting_messages(&self) -> Vec<PromptId> {
        let queue = self.conversation.queue().iter();
        let waiting = queue.filter(|queued| *queued.state() == QueuedState::Waiting);
        waiting.map(|queued| queued.id()).collect()
    }

    /// What is told about messages that stay in the chat when the tab leaves
    /// it.
    fn unsent_note(&self) -> Option<String> {
        let queue = self.conversation.queue();
        let sending = queue
            .iter()
            .filter(|queued| *queued.state() == QueuedState::Sending)
            .count();
        let unsent = match queue.len() - sending {
            0 => None,
            1 => Some("1 message that was not sent waits in the chat.".to_owned()),
            count => Some(format!(
                "{count} messages that were not sent wait in the chat."
            )),
        };
        let unsure =
            (sending > 0).then(|| "The last message may not have reached the agent.".to_owned());
        let notes: Vec<String> = unsent.into_iter().chain(unsure).collect();
        (!notes.is_empty()).then(|| notes.join(" "))
    }

    fn has_failed(&self) -> bool {
        matches!(self.conversation.activity(), Activity::Ended(_))
    }

    fn fail(&mut self, error: ChatError) {
        self.link = Link::None;
        self.conversation
            .apply(Event::Activity(Activity::Ended(error)));
    }
}

/// The agent of a tab with `target` and its chat, when it can have one.
pub(super) fn chat_of(
    integrations: IntegrationList,
    target: TerminalTarget,
) -> Option<(IntegrationRef, SessionProgram, ChatDecl)> {
    let tui = match target {
        TerminalTarget::Tui(tui) => tui,
        // Named by its program: the server has it, not this computer.
        _ => {
            let agent = target.agent()?;
            let mut all = integrations.iter();
            *all.find(|entry| entry.session_program() == Some(agent))?
        }
    };
    Some((tui, tui.session_program()?, tui.chat()?))
}

/// Whether the user means what the agent does at this moment, and not what it
/// is to do next.
fn needs_agent_now(intent: &ChatIntent) -> bool {
    matches!(
        intent,
        ChatIntent::Stop
            | ChatIntent::SendQueued(_)
            | ChatIntent::Answer { .. }
            | ChatIntent::SetOption { .. }
            | ChatIntent::StopTask(_)
            | ChatIntent::SwitchServer { .. }
            | ChatIntent::ReconnectServer(_)
            | ChatIntent::TakeBack { .. }
            | ChatIntent::TakeBackLast
            | ChatIntent::Restore
            | ChatIntent::Branch { .. }
    )
}

/// What a connection wakes: the window, at the pace of text on screen for what
/// is only that.
pub(super) fn waker(wake: &AppWake, shown: &Arc<AtomicBool>) -> Waker {
    let (wake, shown) = (wake.clone(), Arc::clone(shown));
    Arc::new(move |why| match why {
        Wake::Status => wake.wake(),
        Wake::Content if shown.load(Ordering::Relaxed) => {
            wake.wake_paced(crate::chat_view::TEXT_INTERVAL)
        }
        // A hidden tab takes it with its next frame.
        Wake::Content => {}
    })
}

/// Whether a value can stand after an option on a command line.
fn is_plain_value(value: &ValueId) -> bool {
    let value = value.as_str();
    !value.is_empty() && !value.starts_with('-') && !value.contains(char::is_control)
}

impl Modes {
    pub(super) fn new(shared: TabModes, mode: TabMode) -> Self {
        Self {
            shared,
            mode,
            chat: None,
            still: None,
            beside: None,
            ran_behind: false,
            step: None,
            ask: None,
            failure: None,
            carried: Vec::new(),
            switch_arguments: 0,
            launched_at: None,
            opening: false,
            kept_name: None,
            intents: Vec::new(),
            beside_intents: Vec::new(),
            artifacts: super::artifacts::OpenArtifacts::default(),
            replies: Vec::new(),
            serial: 0,
            close_ready: false,
            behind: false,
            rests_since: None,
            unfinished: None,
            carries: None,
            keeps_running: false,
            stopping: None,
            branched: None,
        }
    }

    pub(super) fn mode(&self) -> TabMode {
        self.mode
    }

    /// Model, effort and permission mode for the program in the terminal.
    pub(super) fn carried(&self) -> impl Iterator<Item = &(OptionKind, ValueId)> {
        self.carried.iter()
    }

    /// What the program in the terminal is told to go on with.
    pub(super) fn unfinished(&self) -> Option<&str> {
        self.unfinished.as_deref()
    }

    /// The terminal did not open after a switch.
    pub(super) fn fail_terminal(&mut self, reason: String) {
        self.opening = false;
        self.carries = None;
        self.step = None;
        self.failure = Some(reason);
    }

    /// The tab cannot have the chat that it was to open with. What the user
    /// chose for other tabs stays.
    pub(super) fn open_in_terminal(&mut self) {
        self.mode = TabMode::Terminal;
        self.chat = None;
        self.ask = None;
        self.step = None;
    }

    /// The interface works behind the chat, and what it reports counts.
    pub(super) fn is_behind(&self) -> bool {
        self.behind
    }

    /// The tab shows the side that it switched to.
    pub(super) fn asks_nothing(&self) -> bool {
        self.ask.is_none()
    }

    pub(super) fn note_beside(&mut self, intents: Vec<ChatIntent>) {
        self.beside_intents.extend(intents);
    }

    pub(super) fn is_settled(&self) -> bool {
        self.still.is_none()
            && !matches!(self.step, Some(Step::Ending { .. } | Step::Arriving { .. }))
    }

    /// The program in the terminal has started, and nothing was sent to it.
    pub(crate) fn note_launch(&mut self) {
        self.launched_at = Some(Instant::now());
    }

    pub(super) fn note_switch_arguments(&mut self, count: usize) {
        self.switch_arguments = count;
    }

    /// The program starts again as the user configured it.
    pub(crate) fn take_switch_arguments(&mut self) -> usize {
        self.carried.clear();
        std::mem::take(&mut self.switch_arguments)
    }

    /// The agent left the tab to a shell.
    pub(super) fn leave_agent(&mut self) {
        let shared = self.shared.clone();
        *self = Self {
            serial: self.serial,
            ..Self::new(shared, TabMode::Terminal)
        };
    }
}

impl Workbench {
    /// Whether this tab shows its agent in the terminal or in the chat. A
    /// shell is always in terminal mode.
    pub fn mode(&self) -> TabMode {
        self.modes.mode
    }

    /// The conversation of the chat, while the tab has one.
    pub fn conversation(&self) -> Option<&Conversation> {
        self.modes.chat.as_ref().map(|chat| &chat.conversation)
    }

    /// The agent of this tab and its chat, when it can have one.
    pub(super) fn chat_entry(&self) -> Option<(IntegrationRef, SessionProgram, ChatDecl)> {
        chat_of(self.integrations, self.terminal_target)
    }

    fn agent_label(&self) -> &'static str {
        let agent = self.chat_entry();
        agent.map_or(self.terminal_target.program_label(), |(tui, ..)| {
            tui.descriptor().label
        })
    }

    /// The terminal does not run, so that nothing it or its channels said
    /// describes the tab.
    pub(crate) fn is_outside_terminal(&self) -> bool {
        self.modes.mode == TabMode::Chat || matches!(self.modes.step, Some(Step::Ending { .. }))
    }

    /// Whether the sessions of `entry` in this tab come from the session
    /// channel.
    pub(crate) fn lists_channel_sessions(&self, entry: IntegrationRef) -> bool {
        entry.follow() == FollowKind::SessionChannel && !self.is_outside_terminal()
    }

    /// The conversation of the tab while no terminal tells it.
    pub(super) fn held_session(&self, program: SessionProgram) -> Option<String> {
        let (_, own, _) = self.chat_entry()?;
        if own != program {
            return None;
        }
        match &self.modes.step {
            Some(Step::Ending { session, .. }) => session.clone(),
            _ => self.modes.chat.as_ref()?.id(),
        }
    }

    /// The declared options with which the program in the terminal keeps what
    /// the chat had, and what it is told to go on with.
    pub(super) fn kept_options(&self) -> Vec<OsString> {
        let Some((_, _, decl)) = self.chat_entry() else {
            return Vec::new();
        };
        let carried = self.modes.carried.iter();
        carried
            .filter_map(|(kind, value)| {
                let (_, option) = decl.options.iter().find(|(known, _)| known == kind)?;
                Some([OsString::from(option), value.as_str().into()])
            })
            .flatten()
            .chain(self.modes.unfinished.iter().flat_map(|text| {
                let before = decl.prompt.iter().map(OsString::from);
                before.chain([OsString::from(text)])
            }))
            .collect()
    }

    /// Take part in what the tabs of the window share.
    pub(crate) fn share_modes(&mut self, modes: &TabModes) {
        self.modes.shared = modes.on(self.remote_authority());
        let allowed: Vec<_> = self
            .modes
            .shared
            .allowed_remote_outside()
            .into_iter()
            .filter_map(|path| made_remote::protocol::RemotePath::new(path).ok())
            .collect();
        if let Some(remote) = self.remote.as_mut() {
            remote.workspace.add_read_roots(allowed);
            let answers = self.modes.shared.clone();
            remote.workspace.set_outside_answers(answers);
        }
    }

    // ── Start ───────────────────────────────────────────────────────────────

    /// Open the chat of a new tab.
    pub(super) fn start_chat(&mut self) {
        let session = self.resume.as_ref();
        let key = session.map(|session| (session.program, session.id.clone()));
        let branch = key
            .as_ref()
            .and_then(|key| self.modes.shared.take_arriving(key));
        let branch = branch.unwrap_or_default();
        self.begin_chat(key.map(|key| key.1), branch.options);
        if let (Some(message), Some(chat)) = (branch.message, self.modes.chat.as_mut()) {
            chat.view.bring_back(message);
        }
    }

    /// Show conversation `id` in the chat, or a new one.
    fn begin_chat(&mut self, id: Option<String>, keep: Vec<(OptionKind, ValueId)>) {
        let chat = self.modes.chat.get_or_insert_default();
        let same = match &id {
            Some(_) => chat.id() == id,
            None => !chat.begun,
        };
        if same {
            chat.conversation.reopen();
        } else {
            chat.conversation = Conversation::new();
        }
        chat.begun = id.is_some();
        chat.wanted = id;
        chat.keep = keep;
        chat.followed = None;
        chat.session_folder = SessionFolder::default();
        self.connect_chat();
    }

    /// The same, and the messages that the user wrote while the chat read along
    /// are sent when it is open.
    fn begin_chat_with_waiting(&mut self, id: Option<String>, keep: Vec<(OptionKind, ValueId)>) {
        let chat = self.modes.chat.as_ref();
        let waiting = chat.map_or_else(Vec::new, |chat| chat.waiting_messages());
        self.begin_chat(id, keep);
        if let Some(chat) = self.modes.chat.as_mut() {
            for id in waiting {
                chat.conversation.release(id);
            }
        }
    }

    /// Open the conversation again after its connection ended.
    pub(super) fn reopen_chat(&mut self) {
        self.close_connection();
        if self.chat_session_is_gone() {
            self.begin_new_session();
        }
        let Some((_, _, decl)) = self.chat_entry() else {
            return;
        };
        let Some(chat) = self.modes.chat.as_mut() else {
            return;
        };
        let stored = chat.begun && decl.permission == PermissionScope::Conversation;
        let in_use = chat.options_in_use();
        if !stored && !in_use.is_empty() {
            chat.keep = in_use;
        }
        chat.wanted = if chat.begun { chat.id() } else { None };
        chat.conversation.reopen();
        self.connect_chat();
    }

    /// Where the agent runs: the folder of the tab, or of its session.
    pub(super) fn chat_folder(&self) -> PathBuf {
        if let Some(folder) = self.server_folder() {
            return folder;
        }
        let folder = self
            .plan
            .as_ref()
            .map_or(&self.terminal_cwd, |plan| &plan.explorer_root);
        if self.resume.is_some() && directory_state(folder) == DirectoryState::Missing {
            if let Ok(home) = self.platform.home_dir() {
                return home;
            }
        }
        if self.resume.is_some() {
            folder.clone()
        } else {
            self.terminal_cwd.clone()
        }
    }

    /// Start the connection of the chat, once the user trusts the folder and
    /// no other process has the conversation.
    fn connect_chat(&mut self) {
        let Some((tui, program, decl)) = self.chat_entry() else {
            return;
        };
        if self.is_remote() {
            return self.connect_server_chat(decl);
        }
        let folder = match self.resume_folder() {
            Some(Ok(folder)) => {
                self.terminal_cwd.clone_from(&folder);
                folder
            }
            Some(Err(detail)) => {
                return self.fail_chat(ChatError::with_detail(Reason::NotStarted, detail))
            }
            None => self.terminal_cwd.clone(),
        };
        match self.modes.shared.untrusted(&folder) {
            Ok(None) => {}
            Ok(Some(coverage)) => {
                self.modes.ask = Some(Ask::Trust {
                    coverage,
                    then: Then::Open,
                });
                return;
            }
            Err(detail) => {
                return self.fail_chat(ChatError::with_detail(Reason::NotStarted, detail))
            }
        }
        let wanted = self
            .modes
            .chat
            .as_ref()
            .and_then(|chat| chat.wanted.clone());
        let mut branch = None;
        if let Some(id) = &wanted {
            if !valid_session_id(id) {
                return self.fail_chat(Reason::NotFound.into());
            }
            let key = (program, id.clone());
            match self.modes.shared.claim(&self.pane_id, &key) {
                Claim::Free => {}
                Claim::Elsewhere => return self.fail_chat(Reason::InUse.into()),
                Claim::Ending => {
                    if let Some(chat) = self.modes.chat.as_mut() {
                        chat.link = Link::Waiting;
                    }
                    return;
                }
            }
            branch = self.modes.shared.branch_of(&key);
        }
        // The agent has stored nothing of it before its first message.
        let unmade = branch.is_some()
            && decl.recorded.is_some_and(|recorded| {
                let id = wanted.as_deref().unwrap_or_default();
                (recorded.length)(&folder, id).is_none()
            });
        let path = std::env::var_os("PATH").unwrap_or_default();
        let found =
            made_platform::find_executable_on_path(OsStr::new(tui.descriptor().program), &path);
        let Some(executable) = found else {
            let detail = format!("{} is not available on PATH", tui.descriptor().label);
            return self.fail_chat(ChatError::with_detail(Reason::NotStarted, detail));
        };
        let environment = self.chat_environment(tui, decl);
        let waker = waker(&self.wake, &self.terminal_shown);
        let Some(chat) = self.modes.chat.as_mut() else {
            return;
        };
        chat.unmade = unmade;
        chat.folder.clone_from(&folder);
        let (sender, events) = mpsc::channel();
        let watch = decl.watch.filter(|_| self.modes.behind);
        let opened = watch.unwrap_or(decl.open)(
            Open {
                program: executable,
                arguments: Vec::new(),
                folder,
                environment,
                conversation: wanted.as_deref().map(ConversationId::from),
                branch,
                options: chat.keep.clone(),
            },
            sender,
            waker,
        );
        match opened {
            Ok(connection) => {
                chat.link = Link::Open { connection, events };
                self.diag.log_mut().record(
                    LogLevel::Info,
                    format!("chat {} opened", self.terminal_target.log_label()),
                );
            }
            Err(error) => self.fail_chat(error),
        }
    }

    pub(super) fn fail_chat(&mut self, error: ChatError) {
        self.note_chat_end(&error);
        if let Some(chat) = self.modes.chat.as_mut() {
            chat.fail(error);
        }
    }

    /// What every direct launch of the agent gets, with the endpoint for the
    /// links that it opens. A service that outlives the tab gets nothing.
    fn chat_environment(
        &mut self,
        tui: IntegrationRef,
        decl: ChatDecl,
    ) -> Vec<(OsString, OsString)> {
        self.browser.join(self.paths.as_ref(), &self.wake);
        for reason in self.browser.take_failures() {
            self.diag.log_mut().record(LogLevel::Warn, reason);
        }
        if decl.process == ChatProcess::Shared {
            return Vec::new();
        }
        let mut contributions = vec![self.browser_contribution()];
        for (index, entry) in self.integrations.iter().enumerate() {
            let state = self.tab_states.get_mut(index);
            contributions.push(match state {
                Some(state) if *entry == tui => state.prepare_chat(&mut LaunchCtx {
                    paths: self.paths.as_ref(),
                    pane_id: &self.pane_id,
                    log: self.diag.log_mut(),
                    wake: &self.wake,
                }),
                _ => entry.env_policy().uncovered_contribution(),
            });
        }
        contributed_environment(&contributions)
    }

    // ── What the agent reports ──────────────────────────────────────────────

    /// Take what the agent said, go on with a switch, and tell the other tabs
    /// what this one has open. Whether the tab showed something new.
    pub(super) fn tick_modes(&mut self, ctx: &egui::Context, now: Instant) -> bool {
        let active = self.take_chat_events(now);
        self.take_chat_changes();
        self.take_chat_files();
        self.step_server_chat(now);
        self.step_modes(ctx, now);
        self.for_beside(Self::take_chat_files);
        self.step_beside();
        self.send_waiting_messages();
        self.forget_kept_name();
        self.publish_conversations();
        active
    }

    fn take_chat_events(&mut self, now: Instant) -> bool {
        let Some(chat) = self.modes.chat.as_mut() else {
            return false;
        };
        let Link::Open { events, .. } = &chat.link else {
            return false;
        };
        let mut taken = Vec::new();
        while taken.len() < MAX_EVENTS {
            match events.try_recv() {
                Ok(event) => taken.push(event),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    // A connection says itself why it ended, just before.
                    let told = |event: &Event| matches!(event, Event::Activity(Activity::Ended(_)));
                    if !chat.has_failed() && !taken.iter().any(told) {
                        taken.push(Event::Activity(Activity::Ended(Reason::Ended.into())));
                    }
                    break;
                }
            }
        }
        if taken.is_empty() {
            // A listing comes, or is given up, while the agent says nothing.
            if chat.session_folder.settles(now) {
                self.follow_chat(false);
            }
            return false;
        }
        if taken.len() == MAX_EVENTS {
            self.wake.wake();
        }
        let before = chat.id();
        let mut placed = false;
        chat.conversation.tell_time(SystemTime::now());
        let count = taken.len();
        for event in taken {
            placed |= matches!(event, Event::Directory(_));
            if matches!(event, Event::PromptAccepted(..)) {
                chat.begun = true;
                chat.unmade = false;
            }
            chat.conversation.apply(event);
        }
        if let Link::Open { connection, .. } = &chat.link {
            connection.took(count);
        }
        let named = chat.id() != before;
        self.last_activity = now;
        let ended = match chat.conversation.activity() {
            Activity::Ended(error) => Some(error.clone()),
            _ => None,
        };
        if let (Some((tui, ..)), Some(version)) = (
            self.chat_entry(),
            self.conversation().and_then(Conversation::version),
        ) {
            let version = sanitize_display(version, 40);
            self.modes
                .shared
                .note_chat(tui.descriptor().key, Ok(version));
        }
        if let Some(error) = ended {
            self.note_chat_end(&error);
            self.close_connection();
        }
        self.keep_session();
        self.follow_chat(placed);
        if named {
            // The agent's first command may come before the next frame.
            self.sync_browser();
        }
        self.visible && self.terminal_on_screen()
    }

    /// Take what became of taking messages back and of a branch.
    fn take_chat_changes(&mut self) {
        let Some(chat) = self.modes.chat.as_mut() else {
            return;
        };
        if let Some(rewound) = chat.conversation.take_rewound() {
            chat.view.rewound(rewound, &chat.conversation);
        }
        match chat.conversation.take_branched() {
            Some(Ok(branch)) => self.keep_branch(branch),
            Some(Err(error)) => chat.view.branch_failed(&error),
            None => {}
        }
    }

    /// Prepare a tab for `branch`, with the options of this chat.
    fn keep_branch(&mut self, branch: Branch) {
        let (Some((_, program, _)), Some(chat)) = (self.chat_entry(), self.modes.chat.as_mut())
        else {
            return;
        };
        let id = branch.conversation.as_str().to_owned();
        if !valid_session_id(&id) {
            return chat.view.branch_failed(&Reason::Protocol.into());
        }
        let key = (program, id.clone());
        let folder = match chat.conversation.directory() {
            Some(folder) => folder.to_path_buf(),
            None => chat.folder.clone(),
        };
        let new = NewBranch {
            options: chat.options_in_use(),
            message: branch.message,
        };
        let shared = &self.modes.shared;
        let kept = [
            shared.note_begun(key.clone()),
            branch.of.map_or(Ok(()), |of| shared.note_branch(&key, of)),
        ];
        for note in kept.into_iter().filter_map(Result::err) {
            self.diag.log_mut().record(LogLevel::Warn, note);
        }
        shared.expect_branch(key, new);
        let session = ResumeSession {
            program,
            id,
            attach: None,
        };
        self.modes.branched = Some((session, folder));
        self.wake.wake();
    }

    /// The branch that was made of this chat and has no tab yet.
    pub(crate) fn take_branch(&mut self) -> Option<(ResumeSession, PathBuf)> {
        self.modes.branched.take()
    }

    /// Remember for diagnostics what an ending says about every chat with the
    /// agent, in fixed words.
    fn note_chat_end(&mut self, error: &ChatError) {
        let Some((tui, ..)) = self.chat_entry() else {
            return;
        };
        self.diag.log_mut().record(
            LogLevel::Warn,
            format!("chat {} ended: {error}", self.terminal_target.log_label()),
        );
        let reason = match error.reason() {
            Reason::TooOld { needed, installed } => format!(
                "{error} (needs {needed}, installed {})",
                sanitize_display(installed, 40)
            ),
            Reason::SignedOut | Reason::NotStarted | Reason::Protocol => error.to_string(),
            _ => return,
        };
        self.modes
            .shared
            .note_chat(tui.descriptor().key, Err(reason));
    }

    /// The tab is from now on the one of the conversation that began in it.
    fn keep_session(&mut self) {
        let Some((_, program, _)) = self.chat_entry() else {
            return;
        };
        let Some(chat) = self.modes.chat.as_ref().filter(|chat| chat.begun) else {
            return;
        };
        let Some(id) = chat.id().filter(|id| valid_session_id(id)) else {
            return;
        };
        if self.resume.as_ref().is_none_or(|known| known.id != id) {
            // One that was opened here began elsewhere.
            if chat.wanted.as_ref() != Some(&id) {
                if let Err(note) = self.modes.shared.note_begun((program, id.clone())) {
                    self.diag.log_mut().record(LogLevel::Warn, note);
                }
            }
            self.resume = Some(ResumeSession {
                program,
                id,
                attach: None,
            });
        }
    }

    fn follow_chat(&mut self, named: bool) {
        let Some((tui, ..)) = self.chat_entry() else {
            return;
        };
        let Some(chat) = self.modes.chat.as_mut() else {
            return;
        };
        let Some(folder) = chat.settled_folder(tui.session_folders(), named) else {
            return;
        };
        let now = (chat.id(), folder);
        if chat.followed.as_ref() == Some(&now)
            || (now.0.is_none() && tui.follow() == FollowKind::SessionChannel)
        {
            return;
        }
        let outcome = self.follow.as_mut().map(|follow| {
            follow.follow_conversation(tui, now.0.as_deref().unwrap_or_default(), &now.1)
        });
        chat.followed = Some(now);
        if let Some(outcome) = outcome {
            if outcome.root_switched || self.explorer_generation_mismatch(outcome.generation) {
                self.switch_root(outcome.root, outcome.generation, RootSwitchOrigin::Session);
            }
        }
    }

    /// End the connection of the chat away from the interface.
    fn close_connection(&mut self) -> Option<Ended> {
        let (_, program, _) = self.chat_entry()?;
        let chat = self.modes.chat.as_mut()?;
        let Link::Open { connection, .. } = std::mem::take(&mut chat.link) else {
            return None;
        };
        let key = chat.id().map(|id| (program, id));
        Some(self.modes.shared.close(key, self.wake.clone(), connection))
    }

    fn publish_conversations(&self) {
        let programs = self
            .integrations
            .iter()
            .filter_map(|entry| entry.session_program());
        let open: Vec<Key> = programs
            .filter_map(|program| Some((program, self.open_session(program)?)))
            .collect();
        self.modes.shared.publish(&self.pane_id, open);
    }

    // ── Status and name ─────────────────────────────────────────────────────

    /// How the chat brands its tab: one status, and the title that the agent
    /// gave the conversation.
    pub(super) fn chat_presentation(&self, index: usize) -> Option<Presentation> {
        let (tui, ..) = self.chat_entry()?;
        if self.integrations.get(index) != Some(&tui) {
            return None;
        }
        let chat = self.modes.chat.as_ref();
        let chat = chat.filter(|_| self.modes.mode == TabMode::Chat);
        let activity = match chat.map(|chat| &chat.conversation) {
            Some(_) if self.modes.behind => self.activity_behind().unwrap_or_default(),
            Some(it) if it.needs_attention() => SessionActivity::Attention,
            Some(it) if it.is_working() => SessionActivity::Busy,
            _ => SessionActivity::Idle,
        };
        let title = chat.and_then(|chat| chat.conversation.title());
        // As the agents' own lists name a conversation without a title.
        let prompt = || {
            let text = chat?.conversation.first_prompt()?.trim();
            Some(text.chars().take(200).collect())
        };
        Some(Presentation {
            dots: vec![activity],
            title: title
                .map(|title| title.as_str().to_owned())
                .or_else(|| self.kept_title())
                .or_else(prompt),
        })
    }

    /// The name from before a switch, for a side that has not told its own.
    pub(crate) fn kept_title(&self) -> Option<String> {
        self.modes.kept_name.as_ref()?.title.clone()
    }

    /// The tab keeps its brand while the terminal says nothing after a switch.
    pub(super) fn kept_presentation(&self, index: usize) -> Option<Presentation> {
        let (tui, ..) = self.chat_entry()?;
        let kept = self.modes.kept_name.as_ref()?;
        (self.integrations.get(index) == Some(&tui)).then(|| Presentation {
            dots: Vec::new(),
            title: kept.title.clone(),
        })
    }

    fn keep_name(&mut self) {
        let Some((tui, program, _)) = self.chat_entry() else {
            return;
        };
        let title = crate::ui::tab_session_state(self, program).1.or_else(|| {
            let index = self.integrations.iter().position(|entry| *entry == tui)?;
            self.presentation_of(index)?.title
        });
        // Without a name of its own a session is told by that of its agent.
        let title = title.filter(|title| title != tui.descriptor().label);
        self.modes.kept_name = Some(KeptName {
            title,
            session: self.open_session(program),
        });
    }

    /// Whether the new side names the tab itself, or shows something else.
    fn forget_kept_name(&mut self) {
        let Some((tui, program, _)) = self.chat_entry() else {
            self.modes.kept_name = None;
            return;
        };
        let Some(kept) = self.modes.kept_name.as_ref() else {
            return;
        };
        if self.modes.step.is_some() {
            return;
        }
        let named = match self.modes.mode {
            TabMode::Chat => self
                .conversation()
                .is_some_and(|conversation| conversation.title().is_some()),
            TabMode::Terminal => {
                let map = &self.session_map;
                map.active_session_id().is_some() || self.reports_title(tui)
            }
        };
        let open = self.open_session(program);
        let another = kept.session.is_some() && open.is_some() && open != kept.session;
        if named || another {
            self.modes.kept_name = None;
        }
    }

    fn reports_title(&self, tui: IntegrationRef) -> bool {
        let index = self.integrations.iter().position(|entry| *entry == tui);
        index
            .and_then(|index| self.reported_presentation(index))
            .is_some_and(|presentation| presentation.title.is_some())
    }

    // ── Switch ──────────────────────────────────────────────────────────────

    /// The switch, for a tab that has one.
    pub fn mode_switch(&self) -> Option<ModeSwitch> {
        self.chat_entry()?;
        let to = self.modes.mode.other();
        let state = |enabled, hint: Option<String>| Some(ModeSwitch { to, hint, enabled });
        match &self.modes.step {
            Some(Step::Ending { .. } | Step::Arriving { .. }) => {
                return state(false, Some("The switch is under way.".to_owned()))
            }
            None => {}
        }
        if self.modes.behind {
            return state(true, None);
        }
        if let Some(reason) = self.no_switch_on_server() {
            return state(false, Some(reason));
        }
        match self.switched_conversation() {
            Err(reason) => state(false, Some(reason)),
            Ok(_) if to == TabMode::Chat => {
                state(true, Some("Text not yet sent is lost.".to_owned()))
            }
            Ok(_) => state(true, None),
        }
    }

    /// The conversation that a switch would open, `None` for a new one, or why
    /// there can be no switch.
    pub(super) fn switched_conversation(&self) -> Result<Option<String>, String> {
        let label = self.agent_label();
        let (_, program, _) = self.chat_entry().ok_or_else(String::new)?;
        let id = match self.modes.mode {
            TabMode::Chat => {
                let chat = self.modes.chat.as_ref();
                let Some(chat) = chat.filter(|chat| chat.begun) else {
                    return Ok(None);
                };
                if chat.unmade {
                    return Err(format!(
                        "{label} makes this branch with its first message. Send one, then switch."
                    ));
                }
                chat.id()
                    .filter(|id| valid_session_id(id))
                    .ok_or_else(|| format!("{label} has not named this conversation yet."))?
            }
            TabMode::Terminal => match self.terminal_conversation(program)? {
                Some(id) => id,
                None => return Ok(None),
            },
        };
        let key = (program, id);
        if self.modes.shared.check(&self.pane_id, &key) == Claim::Elsewhere {
            return Err("Another tab has this conversation open.".to_owned());
        }
        Ok(Some(key.1))
    }

    /// Whether a line was sent to the program in the terminal since it started.
    fn has_submitted(&self) -> bool {
        let sent = self
            .terminal
            .as_ref()
            .and_then(TerminalPane::input_submitted_at);
        sent.is_some_and(|sent| self.modes.launched_at.is_none_or(|start| sent >= start))
    }

    /// Whether the program in the terminal took any key since it started.
    fn has_input(&self) -> bool {
        let taken = self.terminal.as_ref().and_then(TerminalPane::input_at);
        taken.is_some_and(|taken| self.modes.launched_at.is_none_or(|start| taken >= start))
    }

    /// [`Self::switched_conversation`], but a new one for what the program in
    /// the terminal named and stored nothing of. Reads files.
    fn conversation_to_open(&self) -> Result<Option<String>, String> {
        let session = self.switched_conversation()?;
        let recorded = self.chat_entry().and_then(|(_, _, decl)| decl.recorded);
        let (TabMode::Terminal, Some(recorded)) = (self.modes.mode, recorded) else {
            return Ok(session);
        };
        // The one that the tab was opened with is never given up.
        let own = self.resume.as_ref().map(|session| session.id.as_str());
        let nothing = |id: &str| {
            if self.is_remote() {
                self.server_has_nothing_of(id)
            } else {
                (recorded.nothing)(id)
            }
        };
        Ok(session.filter(|id| own == Some(id.as_str()) || !nothing(id)))
    }

    pub(super) fn terminal_conversation(
        &self,
        program: SessionProgram,
    ) -> Result<Option<String>, String> {
        let label = self.agent_label();
        if self
            .resume
            .as_ref()
            .is_some_and(ResumeSession::needs_interface)
        {
            return Err("This conversation runs in a process outside the tab.".to_owned());
        }
        let Some(index) = self
            .integrations
            .iter()
            .position(|entry| entry.session_program() == Some(program))
        else {
            return Ok(None);
        };
        let reported = self.reported_session(program);
        let channel = self.integrations[index].follow() == FollowKind::SessionChannel;
        let displayed = self
            .tab_states
            .get(index)
            .filter(|_| !channel)
            .and_then(|state| state.displayed_conversation());
        if displayed.is_some() && displayed != reported {
            return Err(format!(
                "{label} shows a conversation that runs outside the tab."
            ));
        }
        let id = match (&self.resume, self.has_submitted()) {
            (Some(session), false) if !channel => Some(session.id.clone()),
            (session, false) if channel => {
                reported.or_else(|| session.as_ref().map(|session| session.id.clone()))
            }
            (_, false) => None,
            (_, true) => Some(reported.ok_or_else(|| {
                format!("Made does not know yet which conversation {label} shows.")
            })?),
        };
        match id {
            Some(id) if !valid_session_id(&id) => Err(format!(
                "Made does not know yet which conversation {label} shows."
            )),
            id => Ok(id),
        }
    }

    /// The agent produces an answer or waits for the user inside one.
    pub fn agent_works(&self) -> bool {
        match self.modes.mode {
            TabMode::Chat if self.modes.behind => self.works_behind(),
            TabMode::Chat => self
                .conversation()
                .is_some_and(|conversation| conversation.is_working()),
            TabMode::Terminal => {
                self.terminal.as_ref().is_some_and(TerminalPane::is_running)
                    && !self.stopped_by_error()
                    && self.chat_entry().is_some_and(|(_, program, _)| {
                        matches!(
                            crate::ui::tab_session_state(self, program).0,
                            Some(SessionActivity::Busy | SessionActivity::Attention)
                        )
                    })
            }
        }
    }

    /// The interface shows an error with the mark of a question.
    fn stopped_by_error(&self) -> bool {
        let tui = self.chat_entry().map(|(tui, ..)| tui);
        let mut entries = self.integrations.iter();
        let index = tui.and_then(|tui| entries.position(|entry| *entry == tui));
        let state = index.and_then(|index| self.tab_states.get(index));
        state.is_some_and(|state| state.stopped_by_error())
    }

    /// The interface behind the chat produces an answer or waits for the user
    /// inside one.
    fn works_behind(&self) -> bool {
        matches!(
            self.activity_behind(),
            Some(SessionActivity::Busy | SessionActivity::Attention)
        ) && !self.stopped_by_error()
    }

    /// A switch is taking work to the other side, or messages that wait for it.
    fn hands_over(&self) -> bool {
        let chat = self.modes.chat.as_ref();
        let chat = chat.filter(|_| self.modes.mode == TabMode::Chat);
        if self.modes.failure.is_some() || chat.is_some_and(|chat| chat.has_failed()) {
            return false;
        }
        let waits = chat.is_some_and(|chat| {
            let connects = matches!(
                chat.conversation.activity(),
                Activity::Connecting | Activity::Loading
            );
            (connects || self.modes.behind) && !chat.waiting_messages().is_empty()
        });
        // A terminal that failed and stays on screen does nothing.
        let ended = self.modes.mode == TabMode::Terminal
            && self.modes.step.is_none()
            && self.terminal.as_ref().is_none_or(|it| !it.is_running());
        // A program that runs was told, or the user went on without that.
        let told = self.modes.mode == TabMode::Terminal
            && self.modes.step.is_none()
            && !self.modes.opening;
        let unfinished = self.modes.unfinished.is_some() && !ended && !told;
        self.modes.carries.is_some() || unfinished || waits
    }

    /// Notice when the new side reports the work, or has none.
    fn watch_carried(&mut self, ctx: &egui::Context, now: Instant) {
        let Some(since) = self.modes.carries else {
            return;
        };
        if self.modes.step.is_some() {
            self.modes.carries = Some(now);
            return;
        }
        let waited = now.saturating_duration_since(since);
        if self.agent_works() || waited >= REPORTS {
            self.modes.carries = None;
        } else {
            ctx.request_repaint_after(REPORTS - waited);
        }
    }

    /// What the interface behind the chat does.
    pub(super) fn activity_behind(&self) -> Option<SessionActivity> {
        let (tui, ..) = self.chat_entry()?;
        if !self.terminal.as_ref()?.is_running() {
            return None;
        }
        let index = self.integrations.iter().position(|entry| *entry == tui)?;
        let dots = self.reported_presentation(index)?.dots;
        let shown = self.tab_states.get(index)?.reported_dot(dots.len());
        dots.get(shown.unwrap_or(0)).copied()
    }

    /// Whether the chat's agent works where the end of the chat does not stop
    /// it.
    fn outlives_chat(&self) -> bool {
        let shared = |decl: ChatDecl| decl.process == ChatProcess::Shared;
        self.chat_entry().is_some_and(|(_, _, decl)| shared(decl))
            || self.modes.chat.as_ref().is_some_and(|chat| {
                matches!(&chat.link, Link::Open { connection, .. } if connection.outlives_tab())
            })
    }

    /// What the agent of the chat runs in the background.
    fn background_tasks(&self) -> impl Iterator<Item = &Task> {
        let chat = self.modes.chat.as_ref();
        let chat = chat.filter(|_| self.modes.mode == TabMode::Chat);
        let tasks = chat.map_or(&[][..], |chat| chat.conversation.tasks());
        let running = |task: &&Task| task.state == TaskState::Running;
        tasks.iter().filter(running)
    }

    /// That of it that the end of the chat would end.
    fn running_tasks(&self) -> Vec<String> {
        let ends = !self.outlives_chat();
        let running = self.background_tasks().filter(|_| ends);
        running
            .map(|task| {
                let (what, name) = match &task.kind {
                    TaskKind::Command(command) => ("command", command),
                    TaskKind::Subagent => ("subagent", &task.description),
                };
                format!("the {what} \u{201c}{}\u{201d}", sanitize_display(name, 200))
            })
            .collect()
    }

    /// What the other side has to be told to go on with, when the end of this
    /// one interrupts the agent.
    fn work_to_go_on_with(&mut self) -> Option<String> {
        let tasks = self.running_tasks();
        let interrupted = match self.modes.mode {
            TabMode::Chat => {
                !self.outlives_chat()
                    && !self.modes.behind
                    && self
                        .conversation()
                        .is_some_and(|it| *it.activity() == Activity::Working)
            }
            TabMode::Terminal => self.agent_works(),
        };
        if !interrupted && tasks.is_empty() {
            return None;
        }
        let mut text = String::new();
        if interrupted {
            text += "Continue where you left off. Changing the interface interrupted you, not \
                     the user. Check what is already done before you repeat a command.";
        }
        if !tasks.is_empty() {
            let ended = if interrupted {
                " This ended too"
            } else {
                "Changing the interface ended this"
            };
            text += &format!(
                "{ended}; start it again if it is still needed: {}.",
                tasks.join(", ")
            );
        }
        // Messages that waited for the end of the answer go with it, as far as
        // one argument of a program has room.
        let mut room = LONGEST_TOLD.saturating_sub(text.len());
        let waiting: Vec<PromptId> = self.modes.chat.as_ref().map_or_else(Vec::new, |chat| {
            let queue = chat.conversation.queue().iter();
            queue
                .filter(|queued| *queued.state() == QueuedState::Waiting)
                .filter(|queued| {
                    let prompt = queued.prompt();
                    prompt.command.is_none()
                        && prompt.images.is_empty()
                        && prompt.mentions.is_empty()
                        && !prompt.text.as_str().contains('\0')
                })
                .take_while(|queued| {
                    let left = room.checked_sub(queued.prompt().text.len() + 2);
                    room = left.unwrap_or(0);
                    left.is_some()
                })
                .map(|queued| queued.id())
                .collect()
        });
        if self.modes.mode == TabMode::Chat {
            if let Some(chat) = self.modes.chat.as_mut() {
                for id in waiting {
                    if let Some(prompt) = chat.conversation.remove_queued(id) {
                        text += "\n\n";
                        text += prompt.text.as_str();
                    }
                }
            }
        }
        Some(text)
    }

    /// What a switch cannot keep, which is told without a question.
    fn switch_note(&self) -> Option<String> {
        let (_, program, decl) = self.chat_entry()?;
        let label = self.agent_label();
        match self.modes.mode {
            TabMode::Chat => {
                let chat = self.modes.chat.as_ref()?;
                let known = decl.permission == PermissionScope::Conversation
                    || (chat
                        .options_in_use()
                        .iter()
                        .any(|(kind, _)| *kind == OptionKind::Permission)
                        && decl
                            .options
                            .iter()
                            .any(|(kind, _)| *kind == OptionKind::Permission));
                // What never opened had no permission mode to keep.
                let permission = (!known && chat.conversation.version().is_some()).then(|| {
                    format!("{label} now asks for permission as you configured it, not as before.")
                });
                let notes: Vec<String> = permission.into_iter().chain(chat.unsent_note()).collect();
                (!notes.is_empty()).then(|| notes.join(" "))
            }
            TabMode::Terminal => {
                if self.terminal.as_ref().is_none_or(|it| !it.is_running()) {
                    return None;
                }
                let session = self.conversation_to_open().ok()?;
                let others = session
                    .as_ref()
                    .map_or(0, |id| crate::ui::other_active_sessions(self, program, id));
                if decl.process == ChatProcess::OfTab && others > 0 {
                    return Some(match others {
                        1 => "Another session in this terminal ended.".to_owned(),
                        count => format!("{count} other sessions in this terminal ended."),
                    });
                }
                // The program records the mode with a stored conversation. One
                // that took no key is in the mode in which it started.
                let known = match &session {
                    Some(_) => decl.recorded.is_some(),
                    None => !self.has_input(),
                };
                (decl.permission == PermissionScope::Process && !known).then(|| {
                    format!("{label} now asks for permission as you configured it, not as before.")
                })
            }
        }
    }

    /// Switch the tab to its other mode. Only a folder that the user never
    /// trusted is asked about.
    pub fn request_switch(&mut self) {
        if !self.mode_switch().is_some_and(|switch| switch.enabled) {
            return;
        }
        if self.modes.mode == TabMode::Terminal {
            if !self.knows_place(true) {
                return;
            }
            match self.untrusted_folder(&self.chat_folder()) {
                None => return,
                Some(Ok(None)) => {}
                Some(Ok(Some(coverage))) => {
                    self.modes.ask = Some(Ask::Trust {
                        coverage,
                        then: Then::Switch,
                    });
                    return;
                }
                Some(Err(detail)) => return self.set_notice(detail),
            }
        }
        self.switch(true);
    }

    fn remember_mode(&mut self, mode: TabMode) {
        if let Err(notice) = self.modes.shared.choose(mode) {
            self.set_notice(notice);
        }
    }

    /// Leave the interface at work and show its conversation in the chat.
    /// Whether that is possible.
    fn read_along(&mut self, session: Option<&String>) -> bool {
        let Some((_, _, decl)) = self.chat_entry() else {
            return false;
        };
        let (Some(id), Some(_), Some(recorded)) = (session, decl.watch, decl.recorded) else {
            return false;
        };
        let stored = if self.is_remote() {
            self.server_stores(id)
        } else {
            (recorded.length)(&self.chat_folder(), id).is_some()
        };
        if !stored || !(self.agent_works() || self.terminal_runs_more()) {
            return false;
        }
        self.modes.ran_behind = self.terminal_runs_more();
        self.keep_name();
        self.modes.failure = None;
        self.modes.opening = false;
        self.modes.serial += 1;
        self.modes.behind = true;
        self.modes.rests_since = None;
        self.modes.mode = TabMode::Chat;
        self.modes.step = Some(Step::Arriving {
            since: Instant::now(),
        });
        self.begin_chat_with_waiting(Some(id.clone()), Vec::new());
        self.last_activity = Instant::now();
        self.wake.wake();
        true
    }

    /// Show the interface again that worked behind the chat.
    fn show_what_is_behind(&mut self) {
        // Before the chat has the conversation it does not know that.
        let activity = self.conversation().map(Conversation::activity);
        if !matches!(activity, Some(Activity::Connecting | Activity::Loading)) {
            let ran = self.background_tasks().next().is_some();
            self.modes.ran_behind = ran;
        }
        self.keep_name();
        self.close_connection();
        let mut note = None;
        if let Some(chat) = self.modes.chat.as_mut() {
            chat.view.leave();
            note = chat.unsent_note();
            // They go when the chat has the conversation.
            let waiting = chat.waiting_messages();
            chat.conversation.reopen();
            for id in waiting {
                chat.conversation.release(id);
            }
        }
        if let Some(note) = note {
            self.set_notice(note);
        }
        self.modes.behind = false;
        self.modes.serial += 1;
        self.modes.mode = TabMode::Terminal;
        self.modes.step = Some(Step::Arriving {
            since: Instant::now(),
        });
        self.last_activity = Instant::now();
        self.wake.wake();
    }

    /// The interface behind the chat is at rest: end it, and let the chat have
    /// the conversation.
    fn take_over(&mut self) {
        let chat = self.modes.chat.as_ref();
        let session = chat.and_then(|chat| chat.wanted.clone());
        // What it ran in the background ends with it.
        self.modes.unfinished = self.work_to_go_on_with();
        self.close_connection();
        let log = Arc::new(Mutex::new(DiagnosticLog::new()));
        let permission = Arc::new(Mutex::new(None));
        let ended = self.end_terminal(session.clone(), Arc::clone(&log), Arc::clone(&permission));
        // The conversation is on screen already.
        self.modes.still = None;
        self.modes.behind = false;
        self.modes.rests_since = None;
        self.modes.carried.clear();
        self.modes.step = Some(Step::Ending {
            to: TabMode::Chat,
            ended,
            log,
            session,
            permission,
            carry: false,
        });
    }

    /// End this mode and open the other. `chosen` is false when the user only
    /// left a chat that did not open: later tabs open as before.
    pub(super) fn switch(&mut self, chosen: bool) {
        let to = self.modes.mode.other();
        self.modes.ask = None;
        if self.modes.behind {
            if chosen {
                self.remember_mode(to);
            }
            return self.show_what_is_behind();
        }
        if to == TabMode::Chat && !self.knows_place(chosen) {
            return;
        }
        // It may have changed while a question was open.
        let session = match self.conversation_to_open() {
            Ok(session) => session,
            Err(reason) => return self.set_notice(reason),
        };
        if chosen {
            self.remember_mode(to);
        }
        if to == TabMode::Chat && self.read_along(session.as_ref()) {
            return;
        }
        if self.works() {
            self.modes.carries = Some(Instant::now());
        }
        // What a side that did not open was not told is still to be told.
        let unfinished = session.as_ref().and_then(|_| self.work_to_go_on_with());
        self.modes.unfinished = unfinished.or_else(|| self.modes.unfinished.take());
        if let Some(note) = self.switch_note() {
            self.set_notice(note);
        }
        self.keep_name();
        // Nothing was changed in a terminal that took no key.
        let failed = self.modes.failure.is_some();
        let carry = failed || !self.has_input();
        if self.modes.mode == TabMode::Terminal && !failed {
            // What the terminal was not started with was not in use there.
            let options = self
                .chat_entry()
                .map_or(&[][..], |(_, _, decl)| decl.options);
            self.modes.carried.retain(|(kind, _)| {
                *kind != OptionKind::Permission || options.iter().any(|(known, _)| known == kind)
            });
        }
        self.modes.failure = None;
        self.modes.opening = false;
        self.modes.serial += 1;
        let log = Arc::new(Mutex::new(DiagnosticLog::new()));
        let permission = Arc::new(Mutex::new(None));
        let ended = match to {
            TabMode::Chat => {
                self.end_terminal(session.clone(), Arc::clone(&log), Arc::clone(&permission))
            }
            TabMode::Terminal => self.end_chat(),
        };
        self.modes.step = Some(Step::Ending {
            to,
            ended,
            log,
            session,
            permission,
            carry,
        });
        self.last_activity = Instant::now();
        self.wake.wake();
    }

    /// End the program in the terminal, and with it what listened to it.
    fn end_terminal(
        &mut self,
        session: Option<String>,
        log: Arc<Mutex<DiagnosticLog>>,
        permission: Arc<Mutex<Option<ValueId>>>,
    ) -> Option<Ended> {
        let (_, program, decl) = self.chat_entry()?;
        if self.is_remote() {
            return self.end_server_terminal(session, permission);
        }
        let recorded = decl.recorded.zip(session.clone());
        let folder = self.chat_folder();
        let mut pane = self.terminal.take();
        let child = pane.as_mut().and_then(TerminalPane::take_child);
        self.modes.still = pane;
        self.terminal_error = None;
        let mut states = self.renew_tab_states();
        Some(self.modes.shared.end(
            session.map(|id| (program, id)),
            self.wake.clone(),
            move || {
                if let Some(mut child) = child {
                    let before = recorded
                        .as_ref()
                        .and_then(|(recorded, id)| (recorded.length)(&folder, id));
                    let _ = child.terminate();
                    if let Some((recorded, id)) = recorded {
                        let mode = before
                            .and_then(|length| (recorded.since)(&folder, &id, length))
                            .unwrap_or_else(|| recorded.strictest.to_owned());
                        *permission.lock().unwrap_or_else(PoisonError::into_inner) =
                            Some(mode.into());
                    }
                }
                let mut log = log.lock().unwrap_or_else(PoisonError::into_inner);
                for state in states.iter_mut() {
                    state.teardown();
                    state.shutdown(&mut log);
                    state.after_shutdown();
                }
            },
        ))
    }

    /// Replace what the integrations keep of a terminal. The old states still
    /// have their channels open.
    pub(super) fn renew_tab_states(&mut self) -> Slots<Box<dyn crate::integrations::TabState>> {
        let fresh = Slots::from_list(self.integrations, |entry| {
            entry.new_tab_state(
                self.terminal_target,
                &TabInit {
                    paths: self.paths.as_ref(),
                    remote: self.remote.is_some(),
                },
            )
        });
        let launch_root = self.plan.as_ref().map(|plan| plan.explorer_root.clone());
        self.integration = IntegrationState::new(launch_root, self.terminal_cwd.clone());
        self.session_map = SessionMap::new();
        self.focus = SessionFocusController::new();
        self.focus_unavailable = None;
        self.config_failure = None;
        self.last_osc7_cwd = None;
        std::mem::replace(&mut self.tab_states, fresh)
    }

    /// End the connection of the chat. Work in a service of the agent goes on.
    fn end_chat(&mut self) -> Option<Ended> {
        let outlives = self.outlives_chat();
        let chat = self.modes.chat.as_mut()?;
        self.modes.carried = chat.options_in_use();
        chat.keep = self.modes.carried.clone();
        chat.view.leave();
        if !outlives {
            if let Some(stop) = chat.conversation.stop() {
                chat.dispatch(stop);
            }
            let tasks: Vec<_> = chat.conversation.tasks().iter().collect();
            let stops: Vec<_> = tasks
                .into_iter()
                .filter_map(|task| chat.conversation.stop_task(&task.id))
                .collect();
            for stop in stops {
                chat.dispatch(stop);
            }
        }
        let ended = self.close_connection();
        let chat = self.modes.chat.as_mut()?;
        chat.link = Link::None;
        chat.conversation.reopen();
        ended
    }

    fn step_modes(&mut self, ctx: &egui::Context, now: Instant) {
        match &self.modes.step {
            Some(Step::Ending { ended, session, .. }) => {
                // An earlier process of the conversation may still be ending.
                let key = self
                    .chat_entry()
                    .zip(session.clone())
                    .map(|((_, program, _), id)| (program, id));
                let ends = key.is_some_and(|key| {
                    self.modes.shared.check(&self.pane_id, &key) == Claim::Ending
                });
                if !ends && ended.as_ref().is_none_or(Ended::is_over) {
                    self.start_other_side(now);
                }
            }
            Some(Step::Arriving { since }) => {
                let since = *since;
                self.watch_arrival(ctx, now, since);
            }
            None => {}
        }
        if self.modes.behind && self.modes.step.is_none() {
            self.watch_behind(ctx, now);
        }
        if self.modes.step.is_none() {
            self.go_on_in_chat();
        }
        self.watch_carried(ctx, now);
        self.step_stopping(ctx, now);
        if self.modes.opening {
            self.watch_opening(now);
        } else if self.modes.mode == TabMode::Terminal
            && self.modes.step.is_none()
            && self.modes.unfinished.is_some()
            && self.terminal.as_ref().is_some_and(TerminalPane::is_running)
            && (self.agent_works() || self.has_submitted())
        {
            // The user started it again and went on with something else.
            self.modes.unfinished = None;
        }
        let waits = self
            .modes
            .chat
            .as_ref()
            .is_some_and(|chat| matches!(chat.link, Link::Waiting));
        if waits {
            self.connect_chat();
        }
    }

    fn start_other_side(&mut self, now: Instant) {
        let Some(Step::Ending {
            to,
            log,
            session,
            permission,
            carry,
            ..
        }) = self.modes.step.take()
        else {
            return;
        };
        {
            let log = log.lock().unwrap_or_else(PoisonError::into_inner);
            for entry in log.entries() {
                self.diag.log_mut().push(entry.clone());
            }
        }
        self.modes.mode = to;
        match to {
            TabMode::Chat => {
                // After a terminal that the user worked in, only what the
                // program recorded at its end is known.
                let mut keep = std::mem::take(&mut self.modes.carried);
                if !carry {
                    keep.clear();
                }
                if !keep.iter().any(|(kind, _)| *kind == OptionKind::Permission) {
                    let ended_in = permission
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .take();
                    keep.extend(ended_in.map(|mode| (OptionKind::Permission, mode)));
                }
                self.modes.step = Some(Step::Arriving { since: now });
                self.begin_chat_with_waiting(session, keep);
            }
            TabMode::Terminal => self.open_terminal(session, now),
        }
        self.wake.wake();
    }

    /// Start the agent's interface on `session`, or on a new conversation.
    fn open_terminal(&mut self, session: Option<String>, now: Instant) {
        let Some((_, program, decl)) = self.chat_entry() else {
            return;
        };
        self.modes.still = None;
        self.modes.failure = None;
        self.resume = session.map(|id| ResumeSession {
            program,
            id,
            attach: None,
        });
        self.terminal = None;
        self.terminal_error = None;
        drop(self.renew_tab_states());
        if self.is_remote() {
            self.start_server_terminal(decl);
        } else {
            self.start_integration();
            self.start_terminal();
            self.refresh_shell_capability();
        }
        match self.terminal_error.clone() {
            Some(detail) => {
                self.modes.step = None;
                self.modes.failure = Some(detail);
            }
            None => {
                self.modes.step = Some(Step::Arriving { since: now });
                self.modes.opening = true;
            }
        }
    }

    /// Whether the new side has something to show.
    fn watch_arrival(&mut self, ctx: &egui::Context, now: Instant, since: Instant) {
        let arrived = match self.modes.mode {
            // The start itself is on its way to the server.
            TabMode::Terminal if self.server_program_starts() => false,
            TabMode::Terminal => {
                let waited = now.saturating_duration_since(since);
                let shows =
                    self.terminal.as_ref().is_none_or(|terminal| {
                        terminal.output_bytes() > 0 || !terminal.is_running()
                    }) && !self.server_program_is_silent();
                if !shows && waited < SILENT_START {
                    ctx.request_repaint_after(SILENT_START - waited);
                }
                shows || waited >= SILENT_START
            }
            TabMode::Chat => {
                let activity = self.conversation().map(Conversation::activity);
                if matches!(activity, Some(Activity::Ended(_))) {
                    // The terminal stays on screen with the reason.
                    self.modes.step = None;
                    return;
                }
                !matches!(activity, Some(Activity::Connecting | Activity::Loading))
            }
        };
        if arrived {
            self.modes.step = None;
            self.modes.still = None;
            self.request_terminal_focus(ctx);
            ctx.request_repaint();
        }
    }

    /// Tell the agent to go on with what the switch interrupted, unless it
    /// never stopped.
    fn go_on_in_chat(&mut self) {
        if self.modes.mode != TabMode::Chat || self.modes.behind {
            return;
        }
        let activity = self.conversation().map(Conversation::activity);
        if !matches!(activity, Some(Activity::Idle(_) | Activity::Working)) {
            return;
        }
        let Some(text) = self.modes.unfinished.take() else {
            return;
        };
        let shared = self
            .chat_entry()
            .is_some_and(|(_, _, decl)| decl.process == ChatProcess::Shared);
        let outlives = self.outlives_chat();
        if let Some(chat) = self.modes.chat.as_mut() {
            // A service may be another one than what worked in the terminal,
            // which was stopped then, or ended without an answer.
            let last = chat.conversation.items(None).back();
            let answered = last.is_some_and(|item| {
                matches!(item.kind, ItemKind::Answer(_)) && item.state == ItemState::Done
            });
            let stopped = matches!(
                chat.conversation.activity(),
                Activity::Idle(made_chat::Outcome::Stopped)
            );
            let ended = !shared && (!outlives || !answered || stopped);
            if ended && matches!(chat.conversation.activity(), Activity::Idle(_)) {
                chat.conversation.enqueue(Prompt {
                    text: text.into(),
                    ..Prompt::default()
                });
            }
        }
    }

    fn watch_behind(&mut self, ctx: &egui::Context, now: Instant) {
        if self.works_behind() {
            self.modes.rests_since = None;
            self.show_behind(Activity::Working);
            return;
        }
        if !self.hears_from_behind(now, REPORTS) {
            self.modes.rests_since = None;
            ctx.request_repaint_after(REPORTS);
            return;
        }
        // What still runs in the background is not known before that.
        let activity = self.conversation().map(Conversation::activity);
        if matches!(activity, Some(Activity::Connecting | Activity::Loading)) {
            self.modes.rests_since = None;
            return;
        }
        let since = *self.modes.rests_since.get_or_insert(now);
        let rested = now.saturating_duration_since(since);
        if rested < AT_REST {
            ctx.request_repaint_after(AT_REST - rested);
            return;
        }
        // Its background work lives on in it until the user has a message.
        let runs = self.terminal.as_ref().is_some_and(TerminalPane::is_running)
            && !self.running_tasks().is_empty();
        let chat = self.modes.chat.as_ref();
        if runs && chat.is_some_and(|chat| chat.waiting_messages().is_empty()) {
            self.show_behind(Activity::Idle(made_chat::Outcome::Completed));
        } else {
            self.take_over();
        }
    }

    /// Tell the chat what the interface behind it does.
    fn show_behind(&mut self, activity: Activity) {
        let Some(chat) = self.modes.chat.as_mut() else {
            return;
        };
        let shown = chat.conversation.activity();
        if *shown != activity && matches!(shown, Activity::Working | Activity::Idle(_)) {
            chat.conversation.apply(Event::Activity(activity));
        }
    }

    /// A program that ends with an error right after a switch did not open the
    /// conversation.
    fn watch_opening(&mut self, now: Instant) {
        let start = self.modes.launched_at.unwrap_or(now);
        if now.saturating_duration_since(start) > OPENING
            || self.has_submitted()
            || self.agent_works()
        {
            self.modes.opening = false;
            self.modes.unfinished = None;
            return;
        }
        let failed = self
            .terminal
            .as_ref()
            .is_some_and(|terminal| !terminal.is_running() && !terminal.exited_cleanly());
        if failed {
            self.modes.opening = false;
            self.modes.carries = None;
            self.modes.step = None;
            self.modes.failure = Some(format!(
                "{} ended right after it started.",
                self.agent_label()
            ));
        }
    }

    // ── Cards ───────────────────────────────────────────────────────────────

    /// What the tab shows below its cards.
    pub(crate) fn content(&self) -> Content {
        let arriving = matches!(self.modes.step, Some(Step::Arriving { .. }));
        // The chat that takes over stays as it is.
        let ending =
            matches!(self.modes.step, Some(Step::Ending { to, .. }) if to != self.modes.mode);
        if self.chat_entry().is_none() || self.never_reached_server() {
            return Content::Terminal;
        }
        if self.modes.still.is_some() {
            return Content::Still;
        }
        match self.modes.mode {
            TabMode::Terminal if arriving || self.modes.failure.is_some() => {
                Content::Chat { live: false }
            }
            TabMode::Terminal => Content::Terminal,
            TabMode::Chat => Content::Chat { live: !ending },
        }
    }

    /// The tab waits for an answer about the switch, before anything else.
    pub(crate) fn tab_asks(&self) -> bool {
        self.modes.ask.is_some()
    }

    /// The question or state that the tab shows over its content.
    pub fn tab_card(&self) -> Option<TabCard> {
        let label = self.agent_label();
        if let Some(ask) = &self.modes.ask {
            return Some(self.ask_card(ask, label));
        }
        if self.waits_for_reconnect() {
            let server = self.server_name();
            return Some(TabCard {
                title: format!("The connection to {server} is lost"),
                lines: vec![format!(
                    "{label} goes on there. Messages wait here until Made is connected again."
                )],
                actions: vec![(Reply::Reconnect, "Reconnect")],
                place: CardPlace::Foot,
            });
        }
        if let Some(reason) = &self.modes.failure {
            let mut actions = vec![
                (Reply::TryAgain, "Try again"),
                (Reply::UseChat, "Use the chat"),
            ];
            if self.terminal.is_some() {
                actions.push((Reply::ShowTerminal, "Show terminal"));
            }
            return Some(TabCard {
                title: format!("{label} did not open in the terminal"),
                lines: vec![sanitize_display(reason, 400)],
                actions,
                place: CardPlace::Foot,
            });
        }
        let asks = self.activity_behind() == Some(SessionActivity::Attention);
        if self.modes.behind && asks && !self.stopped_by_error() {
            return Some(TabCard {
                title: format!("{label} waits for your answer"),
                lines: vec!["It asked in its terminal, where its work goes on.".to_owned()],
                actions: vec![(Reply::AnswerThere, "Answer in the terminal")],
                place: CardPlace::Foot,
            });
        }
        let chat = self.modes.chat.as_ref()?;
        let Activity::Ended(error) = chat.conversation.activity() else {
            return None;
        };
        // With messages on screen the view tells the end.
        let empty = chat.conversation.items(None).is_empty();
        let covered = self.modes.still.is_some();
        if self.modes.mode != TabMode::Chat || !(covered || empty) {
            return None;
        }
        let (title, line, terminal) = match error.reason() {
            Reason::TooOld { needed, installed } => (
                format!("{label} is too old for the chat"),
                format!(
                    "The chat needs version {needed} or later. Installed is {}.",
                    sanitize_display(installed, 40)
                ),
                "Use the terminal",
            ),
            Reason::SignedOut => (
                format!("{label} is not signed in"),
                "Its own interface in the terminal has the sign-in.".to_owned(),
                "Continue in the terminal",
            ),
            Reason::InUse => (
                "This conversation is open elsewhere".to_owned(),
                "It can run in one place at a time.".to_owned(),
                "Use the terminal",
            ),
            Reason::NotFound => (
                format!("{label} does not have this conversation"),
                "Nothing was opened in its place.".to_owned(),
                "Use the terminal",
            ),
            _ => (
                format!("The chat with {label} did not open"),
                format!("{}.", capitalized(&error.to_string())),
                "Use the terminal",
            ),
        };
        let mut lines = vec![line];
        lines.extend(error.detail().map(|detail| sanitize_display(detail, 400)));
        let mut actions = vec![
            (Reply::UseTerminal, terminal),
            (Reply::TryAgain, "Try again"),
        ];
        if !matches!(error.reason(), Reason::TooOld { .. } | Reason::SignedOut) {
            actions.reverse();
        }
        Some(TabCard {
            title,
            lines,
            actions,
            place: if covered {
                CardPlace::Foot
            } else {
                CardPlace::Page
            },
        })
    }

    fn ask_card(&self, ask: &Ask, label: &str) -> TabCard {
        let Ask::Trust { coverage, .. } = ask;
        let folder = sanitize_display(&coverage.shown.display().to_string(), 400);
        match ask {
            Ask::Trust { coverage, then } => TabCard {
                title: match coverage.reach() {
                    Reach::Repository => "Do you trust this repository?",
                    _ => "Do you trust this folder?",
                }
                .to_owned(),
                lines: vec![
                    match self.is_remote() {
                        true => format!("{} on {}", folder, self.server_name()),
                        false => folder,
                    },
                    match coverage.reach() {
                        Reach::Repository => "Your answer covers its linked worktrees too.",
                        Reach::Folder => {
                            "Your answer covers the folders inside it too, except other \
                             repositories."
                        }
                        Reach::FolderAlone => {
                            "Your answer covers only this folder itself, until Made closes."
                        }
                    }
                    .to_owned(),
                    format!(
                        "{label} can read, change and run what is in it. Commands and servers \
                         that the project configures can start without another question."
                    ),
                ],
                actions: match then {
                    Then::Open => vec![
                        (Reply::Trust, "Trust and open"),
                        (Reply::UseTerminal, "Use the terminal"),
                    ],
                    Then::Send => {
                        vec![(Reply::Trust, "Trust and send"), (Reply::NotNow, "Not now")]
                    }
                    Then::Switch => {
                        vec![(Reply::Trust, "Trust and switch"), (Reply::Stay, "Stay")]
                    }
                },
                place: if *then == Then::Open {
                    CardPlace::Page
                } else {
                    CardPlace::Dialog
                },
            },
        }
    }

    /// Carry out an answer of [`Self::tab_card`].
    pub fn answer_card(&mut self, reply: Reply) {
        let ask = self.modes.ask.take();
        match reply {
            Reply::Toggle => self.request_switch(),
            Reply::Reconnect => self.reconnect_chat(),
            Reply::AnswerThere => {
                if self.modes.behind && self.modes.step.is_none() {
                    self.show_what_is_behind();
                }
            }
            Reply::Stay => {}
            Reply::NotNow => {
                if let Some(chat) = self.modes.chat.as_mut() {
                    chat.declined = true;
                }
            }
            Reply::Trust => {
                if let Some(Ask::Trust { coverage, then }) = ask {
                    if let Err(notice) = self.modes.shared.trust(&coverage) {
                        self.set_notice(notice);
                    }
                    match then {
                        Then::Open => self.connect_chat(),
                        Then::Send => self.send_waiting_messages(),
                        Then::Switch => self.request_switch(),
                    }
                }
            }
            Reply::UseTerminal => {
                if self.modes.mode == TabMode::Chat {
                    self.switch(false);
                }
            }
            Reply::UseChat => {
                if self.modes.mode == TabMode::Terminal {
                    self.switch(false);
                }
            }
            Reply::TryAgain => match self.modes.mode {
                TabMode::Terminal => {
                    let session = self.resume.as_ref().map(|session| session.id.clone());
                    self.open_terminal(session, Instant::now());
                }
                TabMode::Chat => {
                    if self.modes.still.is_some() {
                        self.modes.step = Some(Step::Arriving {
                            since: Instant::now(),
                        });
                    }
                    self.reopen_chat();
                }
            },
            Reply::ShowTerminal => self.modes.failure = None,
        }
        self.last_activity = Instant::now();
    }

    /// What closing the tab would end, so that the user is asked.
    pub fn works(&self) -> bool {
        self.agent_works() || self.background_tasks().next().is_some() || self.hands_over()
    }

    pub(crate) fn agent_name(&self) -> &'static str {
        self.agent_label()
    }

    /// Whether the agent works on when Made quits.
    pub(crate) fn outlives_made(&self) -> bool {
        // Codex in a terminal may run in a process of its own.
        self.outlives_chat()
    }

    /// Whether the end of this side can leave the agent at work.
    fn in_service(&self) -> bool {
        match self.modes.mode {
            TabMode::Chat if self.modes.step.is_none() => self.outlives_chat(),
            // A connection that is not open does not tell.
            _ => self
                .chat_entry()
                .is_some_and(|(_, program, _)| made_remote::sessions::joins_run(program)),
        }
    }

    /// Close the tab. With `keeps`, its agent works on without it.
    pub(crate) fn leave_tab(&mut self, keeps: bool) {
        self.modes.keeps_running = keeps;
        if keeps {
            return self.let_close();
        }
        // Nothing goes on in the other side of a switch that is under way.
        self.modes.unfinished = None;
        if let Some(chat) = self.modes.chat.as_mut() {
            for id in chat.waiting_messages() {
                chat.conversation.remove_queued(id);
            }
        }
        if !self.in_service() || !self.works() {
            return self.let_close();
        }
        // The end of the tab does not reach a service: it has to be told.
        self.modes.stopping = Some(Stopping {
            since: Instant::now(),
            pressed: None,
        });
        self.wake.wake();
    }

    fn step_stopping(&mut self, ctx: &egui::Context, now: Instant) {
        let Some(stopping) = self.modes.stopping.as_mut() else {
            return;
        };
        // The side that a switch opens has to report the work first.
        if self.modes.step.is_some() || self.modes.carries.is_some() {
            stopping.since = now;
        }
        let waited = now.saturating_duration_since(stopping.since);
        let pressed = stopping.pressed;
        if waited >= STOPPING || !self.works() {
            self.modes.stopping = None;
            return self.let_close();
        }
        let again = pressed.is_none_or(|at| now.saturating_duration_since(at) >= STOP_AGAIN);
        if again && self.modes.step.is_none() {
            let tasks: Vec<_> = self
                .background_tasks()
                .map(|task| task.id.clone())
                .collect();
            match self.modes.mode {
                TabMode::Terminal if self.agent_works() => self.press_escape(),
                TabMode::Terminal => {}
                TabMode::Chat => {
                    if let Some(chat) = self.modes.chat.as_mut() {
                        let conversation = &mut chat.conversation;
                        let mut stops: Vec<_> = conversation.stop().into_iter().collect();
                        stops.extend(tasks.iter().filter_map(|id| conversation.stop_task(id)));
                        for stop in stops {
                            chat.dispatch(stop);
                        }
                    }
                }
            }
            if let Some(stopping) = self.modes.stopping.as_mut() {
                stopping.pressed = Some(now);
            }
        }
        ctx.request_repaint_after(STOP_AGAIN);
    }

    fn press_escape(&mut self) {
        if let Some(terminal) = self.terminal.as_mut() {
            terminal.send_key(
                made_terminal::Key::Escape,
                made_terminal::Modifiers::default(),
                self.diag.log_mut(),
            );
        }
    }

    fn let_close(&mut self) {
        if self.has_unsaved_edits() {
            self.request_close_tab();
        } else {
            self.modes.close_ready = true;
            self.wake.wake();
        }
    }

    /// Whether the agent of the tab that closes now works on.
    pub(crate) fn keeps_running(&self) -> bool {
        self.modes.keeps_running
    }

    pub(crate) fn forget_leaving(&mut self) {
        self.modes.keeps_running = false;
        self.modes.stopping = None;
    }

    pub(super) fn take_chat_close(&mut self) -> bool {
        std::mem::take(&mut self.modes.close_ready)
    }

    // ── What the user does ──────────────────────────────────────────────────

    /// Keep what the user did for the end of the frame: while the interface is
    /// drawn, parts of the tab are out of place.
    pub(super) fn note_chat_input(&mut self, intents: Vec<ChatIntent>, replies: Option<Reply>) {
        self.modes.intents.extend(intents);
        self.modes.replies.extend(replies);
    }

    pub(crate) fn carry_out_chat_input(&mut self, ctx: &egui::Context) {
        let intents = std::mem::take(&mut self.modes.intents);
        let beside = std::mem::take(&mut self.modes.beside_intents);
        let replies = std::mem::take(&mut self.modes.replies);
        if self.step_artifact() {
            ctx.request_repaint();
        }
        if intents.is_empty() && beside.is_empty() && replies.is_empty() {
            return;
        }
        for intent in beside {
            self.for_beside(|tab| tab.carry_out(intent));
        }
        for intent in intents {
            self.carry_out(intent);
        }
        for reply in replies {
            self.answer_card(reply);
        }
        ctx.request_repaint();
    }

    /// Do what the user wants of the chat.
    pub fn carry_out(&mut self, intent: ChatIntent) {
        self.last_activity = Instant::now();
        self.note_artifact(&intent);
        match intent {
            ChatIntent::UseTerminal => return self.request_terminal_from_chat(),
            ChatIntent::Reopen => return self.reopen_chat(),
            ChatIntent::Paste => return self.paste_into_chat(),
            ChatIntent::OpenLink(url) => return self.offer_terminal_link(&url),
            ChatIntent::OpenFile { path, line } => return self.open_chat_file(&path, line),
            ChatIntent::OpenPage(path) => return self.open_chat_page(path),
            ChatIntent::LoadImage(address) => {
                return self
                    .load_chat_image(address, |address| ImageService::shared().load_once(address))
            }
            ChatIntent::OpenImage(image) => return self.open_chat_image(image),
            ChatIntent::AttachFiles(paths) => return self.attach_to_chat(paths),
            ChatIntent::FindFiles(query) => return self.find_chat_files(query),
            _ => {}
        }
        // It would reach the agent later than the user means it.
        if self.chat_away().is_some() && needs_agent_now(&intent) {
            return self.set_notice(self.chat_away().unwrap_or_default());
        }
        let Some(chat) = self.modes.chat.as_mut() else {
            return;
        };
        let conversation = &mut chat.conversation;
        let action = match intent {
            ChatIntent::Send(prompt) => return self.send_message(prompt),
            ChatIntent::SendTask { task, prompt } => return self.tell_task(&task, prompt),
            ChatIntent::SendQueued(id) => return self.send_queued(id),
            ChatIntent::RemoveQueued(id) => {
                conversation.remove_queued(id);
                None
            }
            ChatIntent::Stop if self.modes.behind => {
                // The messages that wait are held as by any stop; the key does
                // the rest.
                let _ = conversation.stop();
                self.press_escape();
                return;
            }
            ChatIntent::Stop => conversation.stop(),
            // Gone means that the agent took the question back meanwhile.
            ChatIntent::Answer { ticket, answer } => conversation.answer(ticket, answer).ok(),
            ChatIntent::SetOption { option, value } => conversation.set_option(option, &value),
            ChatIntent::StopTask(id) => conversation.stop_task(&id),
            ChatIntent::ListServers => conversation.list_servers(),
            ChatIntent::SwitchServer { server, on } => conversation.switch_server(&server, on),
            ChatIntent::ReconnectServer(server) => conversation.reconnect_server(&server),
            ChatIntent::FollowTask { task, open } => Some(Action::Follow { task, open }),
            ChatIntent::LookBack => conversation.look_back(),
            ChatIntent::LoadOlder { parent } => conversation.load_older(parent.as_ref()),
            ChatIntent::ListPoints => conversation.list_points(),
            ChatIntent::Preview(point) => conversation.preview(&point),
            ChatIntent::TakeBack { point, scope } => conversation.take_back(&point, scope),
            ChatIntent::TakeBackLast => conversation.take_back_last(),
            ChatIntent::Restore => conversation.restore(),
            ChatIntent::Branch { before, name } => conversation.branch(before.as_ref(), name),
            _ => None,
        };
        if let Some(action) = action {
            chat.dispatch(action);
        }
    }

    fn request_terminal_from_chat(&mut self) {
        if self.modes.mode != TabMode::Chat || self.modes.step.is_some() {
            return;
        }
        match self.switched_conversation() {
            Ok(_) => self.switch(false),
            Err(reason) => self.set_notice(reason),
        }
    }

    fn send_message(&mut self, prompt: Prompt) {
        if let Some(chat) = self.modes.chat.as_mut() {
            chat.conversation.enqueue(prompt);
            chat.declined = false;
        }
        self.send_waiting_messages();
    }

    /// Sends a message to a subagent. One that may not go now stays beside its
    /// field.
    fn tell_task(&mut self, task: &TaskId, prompt: Prompt) {
        let may = self.may_send();
        let Some(chat) = self.modes.chat.as_mut() else {
            return;
        };
        let Some(action) = chat.conversation.tell(task, prompt) else {
            return;
        };
        if may {
            return chat.dispatch(action);
        }
        if let Action::PromptTask { id, .. } = action {
            let error = Reason::Refused.into();
            let refused = Event::PromptRefused { prompt: id, error };
            chat.conversation.apply(refused);
        }
    }

    fn send_queued(&mut self, id: PromptId) {
        if let Some(chat) = self.modes.chat.as_mut() {
            chat.declined = false;
            chat.conversation.release(id);
        }
        if !self.may_send() {
            return;
        }
        if let Some(chat) = self.modes.chat.as_mut() {
            if let Some(action) = chat.conversation.prompt_now(id) {
                chat.dispatch(action);
            }
        }
    }

    fn send_waiting_messages(&mut self) {
        let waits = self.modes.chat.as_ref().is_some_and(|chat| {
            !chat.declined
                && matches!(chat.link, Link::Open { .. })
                && matches!(chat.conversation.activity(), Activity::Idle(_))
                && chat
                    .conversation
                    .queue()
                    .iter()
                    .any(|queued| *queued.state() == QueuedState::Waiting)
        });
        if !waits || !self.may_send() {
            return;
        }
        if let Some(chat) = self.modes.chat.as_mut() {
            if let Some(action) = chat.conversation.next_prompt() {
                chat.dispatch(action);
            }
        }
    }

    /// Whether a message may go now: not before a switch, and not while the
    /// agent works in a folder that the user has not trusted.
    fn may_send(&mut self) -> bool {
        if self.modes.step.is_some() || self.modes.ask.is_some() || self.modes.behind {
            return false;
        }
        let Some(chat) = self.modes.chat.as_ref() else {
            return false;
        };
        let folder = chat.conversation.directory();
        let folder = folder.map_or(chat.folder.as_path(), |folder| folder.as_path());
        let folder = folder.to_path_buf();
        match self.untrusted_folder(&folder) {
            // The message goes with the answer of the server.
            None => false,
            Some(Ok(Some(coverage))) => {
                self.modes.ask = Some(Ask::Trust {
                    coverage,
                    then: Then::Send,
                });
                false
            }
            // Nothing can start in a folder that is gone.
            Some(Ok(None) | Err(_)) => true,
        }
    }

    /// Where the names of files in the conversation start.
    pub(super) fn chat_directory(&self) -> Option<&Path> {
        let chat = self.modes.chat.as_ref()?;
        let folder = chat.conversation.directory();
        Some(folder.map_or(chat.folder.as_path(), |folder| folder.as_path()))
    }

    fn open_chat_file(&mut self, path: &Path, line: Option<u32>) {
        let Some(folder) = self.chat_directory().map(Path::to_path_buf) else {
            return;
        };
        if self.remote.is_some() {
            return self.open_server_file(&folder, path, line);
        }
        let path = folder.join(path);
        self.open_local_named_file(path, line, None);
    }

    /// Open a file that the chat or a rendered document names, asking once for a read-only allowance when
    /// it lies outside the workspace.
    pub(crate) fn open_local_named_file(
        &mut self,
        path: PathBuf,
        line: Option<u32>,
        anchor: Option<String>,
    ) {
        if self.explorer.is_none() {
            return self.set_notice("The file view is not available in this tab.");
        }
        let Ok(canonical) = std::fs::canonicalize(&path) else {
            return self.perform_local_open(path, line, anchor);
        };
        let can = |tab: &Self, ask: fn(&ExplorerPane, &Path) -> bool| {
            tab.explorer
                .as_ref()
                .is_some_and(|explorer| ask(explorer, &canonical))
        };
        if can(self, ExplorerPane::can_write_path) || canonical.is_dir() {
            return self.perform_local_open(canonical, line, anchor);
        }
        // While another worktree is viewed, the session's own files are still
        // the workspace's: they open where they can be edited.
        let of_session = self.peek_root().is_some()
            && self
                .session_root()
                .and_then(|root| std::fs::canonicalize(root).ok())
                .is_some_and(|root| canonical.starts_with(root));
        if of_session {
            self.return_to_session_worktree();
            return self.perform_local_open(canonical, line, anchor);
        }
        let Some(folder) = crate::outside::canonical_folder(&canonical) else {
            return self.perform_local_open(canonical, line, anchor);
        };
        // A refusal holds, also below a folder that was allowed later.
        if crate::outside::declined_local(&self.modes.shared, &canonical) {
            return self
                .set_notice("Opening files from this folder was declined for this session.");
        }
        if can(self, ExplorerPane::can_read_path) {
            return self.perform_local_open(canonical, line, anchor);
        }
        let known = crate::outside::under_any(&canonical, &crate::outside::local_tui_roots());
        if known || self.modes.shared.outside_local(&folder) == Some(true) {
            self.grant_local_read(&folder);
            return self.perform_local_open(canonical, line, anchor);
        }
        self.ask_outside_prompt(crate::outside::OutsidePrompt::local(
            &canonical, &folder, line, anchor,
        ));
    }

    fn grant_local_read(&mut self, folder: &Path) {
        if let Some(explorer) = self.explorer.as_mut() {
            explorer.set_outside_answers(&self.modes.shared);
            let _ = explorer.allow_read_root(folder);
        }
    }

    fn perform_local_open(&mut self, path: PathBuf, line: Option<u32>, anchor: Option<String>) {
        let Some(explorer) = self.explorer.as_mut() else {
            return;
        };
        match (line, anchor) {
            (Some(line), _) => explorer.open_preview_at(path, line as usize),
            (None, Some(anchor)) => explorer.open_preview_at_anchor(path, anchor),
            (None, None) => explorer.open_preview(path),
        }
        self.wake.wake();
    }

    /// Queue an outside-workspace question, unless the same pending open
    /// already waits.
    pub(super) fn ask_outside_prompt(&mut self, prompt: crate::outside::OutsidePrompt) {
        if !self
            .outside_prompts
            .iter()
            .any(|waiting| waiting.pending == prompt.pending)
        {
            self.outside_prompts.push_back(prompt);
        }
        self.wake.wake();
    }

    /// The outside-workspace question waiting for the user, if any.
    pub(crate) fn outside_prompt_view(&self) -> Option<&crate::outside::OutsidePrompt> {
        self.outside_prompts.front()
    }

    /// Answer the waiting outside-workspace question. The answer is remembered
    /// per folder for this Made session.
    pub(crate) fn answer_outside_prompt(&mut self, allow: bool) {
        let Some(prompt) = self.outside_prompts.pop_front() else {
            return;
        };
        use crate::outside::OutsidePending;
        match prompt.pending {
            OutsidePending::LocalOpen {
                path,
                folder,
                line,
                anchor,
            } => {
                self.modes.shared.remember_outside_local(&folder, allow);
                if allow {
                    self.grant_local_read(&folder);
                    self.perform_local_open(path, line, anchor);
                }
            }
            OutsidePending::RemoteOpen {
                path,
                folder,
                mode,
                line,
                anchor,
            } => {
                self.modes
                    .shared
                    .remember_outside_remote(folder.as_bytes(), allow);
                if allow {
                    if let Some(remote) = self.remote.as_mut() {
                        remote.workspace.add_read_root(folder);
                    }
                    self.open_remote_outside_file(path, mode, line, anchor);
                }
            }
        }
        self.wake.wake();
    }

    /// Where the view of the conversation reads its files: from the server
    /// for an SSH tab, or from this computer through its read-only gate.
    pub(super) fn chat_files(&mut self, folder: &Path) -> Option<Arc<dyn FarFiles>> {
        if self.remote.is_some() {
            return self.server_files();
        }
        // Not the agent's folder: that is where its last command ran, which
        // may be below the workspace or outside of it.
        let root = self.session_root().unwrap_or(folder);
        Some(Arc::new(crate::chat_view::LocalFiles::new(
            root.to_path_buf(),
            self.modes.shared.clone(),
        )))
    }

    /// Show an image of the conversation large, over the chat.
    fn open_chat_image(&mut self, image: Image) {
        if let ImageSource::File(path) = &image.source {
            return self.open_chat_file(path.as_path(), None);
        }
        if self.remote.is_some() {
            return self.open_server_image(image);
        }
        let Some(explorer) = self.explorer.as_mut() else {
            return self.set_notice("The file view is not available in this tab.");
        };
        explorer.open_image(image);
        self.wake.wake();
    }

    /// Open a page that the agent wrote in the tab's browser, beside the chat.
    fn open_chat_page(&mut self, path: PathBuf) {
        let Some(folder) = self.chat_directory().map(Path::to_path_buf) else {
            return;
        };
        // The browser of this conversation, also when it has just begun.
        self.sync_browser();
        if self.remote.is_some() {
            return self.look_for_server_page(&folder, path);
        }
        let opened = self.browser.open_page(&folder.join(&path), &folder);
        match opened {
            Ok(()) => self.page_opened(&path),
            Err(why) => self.page_failed(path, why),
        }
        self.wake.wake();
    }

    pub(super) fn page_failed(&mut self, path: PathBuf, why: &'static str) {
        self.step_failed(&path, why);
        // A tab that shows its terminal may still have its earlier chat.
        let live = self.live_chat().is_some();
        let beside = self.modes.beside.as_mut().map(|beside| beside.chat());
        let beside = beside.filter(|_| !live);
        if let Some(chat) = beside.or(self.modes.chat.as_deref_mut()) {
            chat.view.page_failed(path, why);
        }
    }

    /// Load the image at `address`, which the user asked for, on a thread.
    pub(super) fn load_chat_image(
        &mut self,
        address: String,
        load: impl FnOnce(&str) -> Option<Vec<u8>> + Send + 'static,
    ) {
        let wake = self.wake.clone();
        let Some(chat) = self.modes.chat.as_mut() else {
            return;
        };
        let (sender, loaded) = mpsc::channel();
        chat.loading.push((address.clone(), loaded));
        // Without a thread the channel ends, which says that it failed.
        let _ = std::thread::Builder::new()
            .name("made-chat-load".to_owned())
            .spawn(move || {
                let _ = sender.send(load(&address));
                wake.wake();
            });
    }

    /// Whether the message field is there for the comments on a page, and it is
    /// known whether it takes their image.
    pub(crate) fn chat_takes_comments(&self) -> bool {
        let chat = self.modes.chat.as_ref();
        self.modes.mode == TabMode::Chat
            && self.modes.step.is_none()
            && chat.is_some_and(|chat| {
                matches!(chat.link, Link::Open { .. }) && chat.conversation.version().is_some()
            })
    }

    /// Put the picture of a page and what the user wrote on it into the
    /// message, or neither.
    pub(crate) fn put_comments(&mut self, png: Vec<u8>, text: &str) -> Result<(), String> {
        let label = self.agent_label();
        let chat = self.modes.chat.as_mut().ok_or("There is no chat.")?;
        let limits = chat.conversation.capabilities().images.as_ref();
        let limits = limits.ok_or_else(|| format!("{label} takes no images here."))?;
        if !limits.media_types.contains(&"image/png") {
            return Err(format!("{label} does not take this kind of image."));
        }
        if png.len() > limits.bytes {
            return Err(format!("The image is too large for {label}."));
        }
        if chat.view.image_count() >= limits.per_prompt {
            let most = limits.per_prompt;
            return Err(format!("A message takes at most {most} images."));
        }
        chat.view.attach_image(Image {
            source: ImageSource::Data {
                media_type: "image/png".into(),
                bytes: png.into(),
            },
            name: None,
        });
        chat.view.insert_lines(text);
        Ok(())
    }

    fn find_chat_files(&mut self, query: String) {
        let Some(folder) = self.chat_directory().map(Path::to_path_buf) else {
            return;
        };
        if self.remote.is_some() {
            return self.find_server_files(&folder, query);
        }
        let wake = self.wake.clone();
        let Some(chat) = self.modes.chat.as_mut() else {
            return;
        };
        if chat
            .finder
            .as_ref()
            .is_none_or(|finder| finder.folder() != folder)
        {
            chat.finder = Finder::start(folder, wake);
        }
        if let Some(finder) = &chat.finder {
            finder.ask(query);
        }
    }

    /// Take what the file search has ready, and the images that arrived.
    fn take_chat_files(&mut self) {
        let found = self.found_server_files();
        let Some(chat) = self.modes.chat.as_mut() else {
            return;
        };
        if let Some(found) = chat.finder.as_ref().and_then(Finder::take) {
            chat.files = found.files;
            chat.files_for = found.query;
        }
        if let Some((query, files)) = found {
            chat.files = files;
            chat.files_for = query;
        }
        let mut notice = None;
        let view = &mut chat.view;
        chat.pasted.retain(|pasted| loop {
            match pasted.try_recv() {
                Ok(Ok(image)) => view.attach_image(image),
                Ok(Err(reason)) => notice = Some(reason),
                Err(TryRecvError::Empty) => return true,
                Err(TryRecvError::Disconnected) => return false,
            }
        });
        chat.loading.retain(|(address, loaded)| {
            let bytes = match loaded.try_recv() {
                Err(TryRecvError::Empty) => return true,
                Err(TryRecvError::Disconnected) => None,
                Ok(bytes) => bytes,
            };
            view.image_loaded(address, bytes.map(Into::into));
            false
        });
        if let Some(notice) = notice {
            self.set_notice(notice);
        }
    }

    /// Put files into the message: an image as such when the agent takes it,
    /// anything else by its name.
    fn attach_to_chat(&mut self, paths: Vec<PathBuf>) {
        let wake = self.wake.clone();
        let server = self.remote.as_ref().map(|_| self.server_name());
        let mut unread = false;
        let Some(chat) = self.modes.chat.as_mut() else {
            return;
        };
        let limits = chat.conversation.capabilities().images.clone();
        let mut images = Vec::new();
        for path in paths {
            let kind = limits.as_ref().and_then(|limits| {
                let kind = image_type(&path)?;
                limits.media_types.contains(&kind).then_some(kind)
            });
            match kind {
                Some(kind) => images.push((path, kind)),
                // Its agent has no such file.
                None if server.is_some() => unread = true,
                None => chat.view.insert_file(path),
            }
        }
        if let Some(server) = server.filter(|_| unread) {
            self.set_notice(format!(
                "The agent works on {server} and cannot read files of this computer."
            ));
        }
        let Some(chat) = self.modes.chat.as_mut() else {
            return;
        };
        let Some(limits) = limits.filter(|_| !images.is_empty()) else {
            return;
        };
        let (sender, pasted) = mpsc::channel();
        chat.pasted.push(pasted);
        let _ = std::thread::Builder::new()
            .name("made-chat-attach".to_owned())
            .spawn(move || {
                for (path, kind) in images.into_iter().take(limits.per_prompt) {
                    let mut bytes = Vec::new();
                    let read = made_platform::open_regular_nonblocking(&path)
                        .map_err(|_| ())
                        .and_then(|file| {
                            file.take(limits.bytes as u64 + 1)
                                .read_to_end(&mut bytes)
                                .map_err(|_| ())
                        });
                    let _ = sender.send(match read {
                        Err(()) => Err("An image could not be read."),
                        Ok(_) if bytes.len() > limits.bytes => {
                            Err("An image is too large for the agent.")
                        }
                        Ok(_) => Ok(Image {
                            source: ImageSource::Data {
                                media_type: kind.into(),
                                bytes: bytes.into(),
                            },
                            name: path
                                .file_name()
                                .map(|name| name.to_string_lossy().into_owned().into()),
                        }),
                    });
                }
                drop(sender);
                wake.wake();
            });
    }

    fn paste_into_chat(&mut self) {
        match self.platform.clipboard() {
            Ok(mut clipboard) => self.paste_from(clipboard.as_mut()),
            Err(_) => self.set_notice("Clipboard unavailable; nothing was pasted."),
        }
    }

    /// Put an image or else the text of `clipboard` into the message. The
    /// image stays in memory.
    pub(super) fn paste_from(&mut self, clipboard: &mut dyn Clipboard) {
        let wake = self.wake.clone();
        let label = self.agent_label();
        let Some(chat) = self.modes.chat.as_mut() else {
            return;
        };
        let Ok(Some(image)) = clipboard.get_image() else {
            return match clipboard.get_text() {
                Ok(text) if !text.is_empty() => {
                    chat.view.insert_text(&text.replace("\r\n", "\n"));
                }
                _ => self.set_notice("Clipboard has no readable text or image."),
            };
        };
        let opened = chat.conversation.version().is_some();
        let limits = chat.conversation.capabilities().images.clone();
        if opened && limits.is_none() {
            return self.set_notice(format!("{label} takes no images here."));
        }
        let (sender, pasted) = mpsc::channel();
        chat.pasted.push(pasted);
        let _ = std::thread::Builder::new()
            .name("made-chat-paste".to_owned())
            .spawn(move || {
                let _ = sender.send(match image.to_png() {
                    Err(_) => Err("The clipboard image could not be read."),
                    Ok(png) if limits.is_some_and(|limits| png.len() > limits.bytes) => {
                        Err("The clipboard image is too large for the agent.")
                    }
                    Ok(png) => Ok(Image {
                        source: ImageSource::Data {
                            media_type: "image/png".into(),
                            bytes: png.into(),
                        },
                        name: None,
                    }),
                });
                wake.wake();
            });
    }

    // ── For the drawing, and the end ────────────────────────────────────────

    pub(super) fn show_conversation(&mut self, ui: &mut egui::Ui, live: bool) {
        let agent = self.agent_label();
        let covered = self.modes.ask.is_some()
            || self.desktop_card_open()
            || !self.outside_prompts.is_empty();
        let active = live && self.visible && !covered;
        let folder = self
            .chat_directory()
            .map(Path::to_path_buf)
            .unwrap_or_default();
        let browser = self.browser.is_available();
        let mark = match &self.terminal_target {
            TerminalTarget::Tui(entry) => Some(entry.descriptor().mark),
            _ => None,
        };
        // As each agent writes it in its own interface.
        let image_form = match self.chat_entry() {
            Some((_, SessionProgram::OpenCode, _)) => "Image ",
            _ => "Image #",
        };
        let branch = self.branch_of(&folder.to_string_lossy());
        let away = self.chat_away();
        let far = self.chat_files(&folder);
        let Some(chat) = self.modes.chat.as_mut() else {
            return;
        };
        if let Some(far) = far {
            chat.view.read_from(far);
        }
        chat.view.set_away(away);
        let intents = chat.view.show(
            ui,
            &chat.conversation,
            &crate::chat_view::ChatContext {
                agent,
                active,
                files: &chat.files,
                files_for: &chat.files_for,
                folder: &folder,
                browser,
                mark,
                branch: branch.as_deref(),
                image_form,
            },
        );
        if active {
            self.modes.intents.extend(intents);
        }
    }

    /// The view of the conversation that the tab shows and that goes on.
    pub(super) fn live_chat(&self) -> Option<&ChatView> {
        let live = matches!(self.content(), super::Content::Chat { live: true });
        self.modes
            .chat
            .as_ref()
            .filter(|_| live)
            .map(|chat| &chat.view)
    }

    /// The view that has the artifacts of what the tab shows.
    pub(super) fn artifacts_view(&self) -> Option<&ChatView> {
        let beside = || {
            let shows = self.content() == super::Content::Terminal;
            self.modes.beside.as_ref().filter(|_| shows)
        };
        self.live_chat().or_else(|| Some(beside()?.view()))
    }

    /// Takes in what the agent made while something else covers the view.
    pub(super) fn follow_artifacts(&mut self, ui: &egui::Ui) {
        let live = self.live_chat().is_some();
        let folder = self.chat_directory().map(Path::to_path_buf);
        let beside = self.modes.beside.as_mut().map(|beside| beside.chat());
        let chat = self.modes.chat.as_deref_mut().filter(|_| live).or(beside);
        if let Some(chat) = chat {
            let folder = folder.filter(|_| live);
            let folder = folder.as_deref().unwrap_or(&chat.folder);
            chat.view.follow_artifacts(ui, &chat.conversation, folder);
        }
    }

    pub(super) fn show_artifacts(&mut self, ui: &egui::Ui, rect: egui::Rect, id: egui::Id) {
        let active = self.visible && self.modes.ask.is_none();
        let live = self.live_chat().is_some();
        let folder = self
            .modes
            .chat
            .as_ref()
            .filter(|_| live)
            .map(|chat| chat.folder.clone())
            .or_else(|| self.modes.beside.as_ref().map(|beside| beside.folder()));
        let far = folder.as_deref().and_then(|folder| self.chat_files(folder));
        let beside = self.modes.beside.as_mut().map(|beside| beside.chat());
        let chat = self.modes.chat.as_deref_mut().filter(|_| live).or(beside);
        if let Some(chat) = chat {
            if let Some(far) = far {
                chat.view.read_from(far);
            }
            chat.view.show_artifacts(ui, rect, id, active);
        }
    }

    /// Give the keyboard to the message field, when the chat has the tab.
    pub(crate) fn focus_chat(&mut self) -> bool {
        if self.modes.mode != TabMode::Chat {
            return false;
        }
        if let Some(chat) = self.modes.chat.as_mut() {
            chat.view.focus();
        }
        true
    }

    /// When the user last gave the agent something in the chat.
    pub(super) fn chat_sent_at(&self) -> Option<Instant> {
        self.modes.chat.as_ref()?.sent_at
    }

    /// End the chat with its tab: the connection closes on a thread of its
    /// own, and the content leaves memory now.
    pub(super) fn shut_chat(&mut self) {
        // The server ends the agent with the tab.
        self.forget_server_chat();
        self.close_connection();
        self.modes.chat = None;
        self.modes.still = None;
        self.modes.beside = None;
        self.modes.step = None;
        self.modes.ask = None;
        self.modes.shared.publish(&self.pane_id, Vec::new());
    }

    /// Whether the chat is available, for each agent of `diagnostics`.
    pub(super) fn chat_reports(&self) -> Vec<(String, String)> {
        self.integrations
            .iter()
            .filter(|entry| entry.session_program().is_some())
            .map(|entry| {
                let descriptor = entry.descriptor();
                let state = match (entry.chat(), self.modes.shared.known_chat(descriptor.key)) {
                    (None, _) => "unavailable: Made has no chat for it".to_owned(),
                    (Some(_), None) => "not opened yet".to_owned(),
                    (Some(_), Some(Ok(version))) => format!("available ({version})"),
                    (Some(_), Some(Err(reason))) => format!("unavailable: {reason}"),
                };
                (format!("{} chat", descriptor.label.to_lowercase()), state)
            })
            .collect()
    }
}

/// The kind of an image by the name of its file.
fn image_type(path: &Path) -> Option<&'static str> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    Some(match extension.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        _ => return None,
    })
}

fn capitalized(text: &str) -> String {
    let mut characters = text.chars();
    characters.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(characters).collect()
    })
}

#[cfg(test)]
impl Workbench {
    /// Make this a tab in chat mode, with a scripted agent that works in
    /// `folder`, which the user trusts, and takes `images`.
    pub(super) fn pretend_chat(
        &mut self,
        folder: &Path,
        conversation: Option<&str>,
        images: Option<made_chat::ImageLimits>,
    ) -> made_chat::fake::FakeAgent {
        if let Ok(Some(coverage)) = self.modes.shared.untrusted(folder) {
            self.modes.shared.trust(&coverage).unwrap();
        }
        let agent = made_chat::fake::FakeAgent::silent();
        let (sender, events) = mpsc::channel();
        let open = Open {
            program: "agent".into(),
            arguments: Vec::new(),
            folder: folder.to_path_buf(),
            environment: Vec::new(),
            conversation: None,
            branch: None,
            options: Vec::new(),
        };
        let connection = agent.open(open, sender, Arc::new(|_| {})).unwrap();
        agent.say(Event::Opened(made_chat::Opened {
            conversation: conversation.map(Into::into),
            version: Some("1".into()),
            capabilities: made_chat::Capabilities {
                images,
                ..Default::default()
            },
        }));
        agent.say(Event::Activity(Activity::Idle(made_chat::Outcome::None)));
        self.terminal = None;
        self.modes.mode = TabMode::Chat;
        self.modes.chat = Some(Box::new(Chat {
            folder: folder.to_path_buf(),
            link: Link::Open { connection, events },
            ..Chat::default()
        }));
        self.take_chat_events(Instant::now());
        agent
    }

    pub(super) fn chat_view(&mut self) -> &mut ChatView {
        &mut self.modes.chat.as_mut().unwrap().view
    }
}

#[cfg(test)]
mod tests {
    use made_chat::{Capabilities, ImageLimits, Opened};
    use made_platform::{ClipboardImage, PlatformError};

    /// An agent that names the folder of its last command: the explorer asks
    /// for the folder of the session instead.
    #[test]
    fn the_folder_of_a_command_does_not_move_the_explorer() {
        use made_chat::{Action, ChatError, Connection, Event};
        thread_local! {
            static ASKED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
            static LISTED: std::cell::RefCell<Option<(Instant, PathBuf)>> =
                const { std::cell::RefCell::new(None) };
        }
        struct Agent;
        impl Connection for Agent {
            fn send(&self, _: Action) -> Result<(), ChatError> {
                Ok(())
            }
            fn process(&self) -> Option<u32> {
                Some(7)
            }
            fn close(self: Box<Self>, _: Duration) {}
        }
        let folders = Some(SessionFolders {
            ask: || ASKED.set(ASKED.get() + 1),
            latest: |process| {
                assert_eq!(process, 7);
                LISTED.with_borrow(Clone::clone)
            },
        });
        let (_events, events) = mpsc::channel();
        let mut chat = Chat {
            link: Link::Open {
                connection: Box::new(Agent),
                events,
            },
            ..Chat::default()
        };
        let named = |chat: &mut Chat, folder: &str| {
            let folder = PathBuf::from(folder);
            chat.conversation.apply(Event::Directory(folder.into()));
        };
        let work = Some(PathBuf::from("/work"));
        named(&mut chat, "/work");
        assert_eq!(chat.settled_folder(folders, true), work);
        assert_eq!(ASKED.get(), 0);

        named(&mut chat, "/work/sub");
        assert_eq!(chat.settled_folder(folders, true), work);
        assert_eq!(chat.settled_folder(folders, true), work);
        assert_eq!(ASKED.get(), 1, "asked once");
        std::thread::sleep(Duration::from_millis(2));
        LISTED.set(Some((Instant::now(), PathBuf::from("/work"))));
        assert_eq!(chat.settled_folder(folders, true), work);
        assert_eq!(chat.session_folder.waits(Instant::now()), None);

        // The session itself moves.
        named(&mut chat, "/work/tree");
        assert_eq!(chat.settled_folder(folders, true), work);
        std::thread::sleep(Duration::from_millis(2));
        let tree = PathBuf::from("/work/tree");
        LISTED.set(Some((Instant::now(), tree.clone())));
        assert_eq!(chat.settled_folder(folders, true), Some(tree));
        assert_eq!(ASKED.get(), 2);

        // What the last command left behind does not count at the end.
        named(&mut chat, "/work/tree/sub");
        chat.link = Link::None;
        assert_eq!(
            chat.settled_folder(folders, true),
            Some("/work/tree".into())
        );

        // Other agents name the session's folder themselves.
        named(&mut chat, "/work/other");
        assert_eq!(chat.settled_folder(None, true), Some("/work/other".into()));
    }

    /// The agent may say nothing for long, and the explorer does not wait for
    /// it.
    #[test]
    fn a_folder_settles_while_the_agent_is_silent() {
        use made_chat::{Action, ChatError, Connection};
        struct Agent;
        impl Connection for Agent {
            fn send(&self, _: Action) -> Result<(), ChatError> {
                Ok(())
            }
            fn process(&self) -> Option<u32> {
                Some(u32::MAX)
            }
            fn close(self: Box<Self>, _: Duration) {}
        }
        let place = tempfile::tempdir().unwrap();
        let folder = place.path().canonicalize().unwrap();
        let sub = folder.join("sub");
        std::fs::create_dir(&sub).unwrap();
        let mut tab = chat_tab_of(crate::integrations::CLAUDE_CODE, &folder);
        let (_events, events) = mpsc::channel();
        let asked = Instant::now();
        let chat = tab.modes.chat.as_mut().unwrap();
        chat.link = Link::Open {
            connection: Box::new(Agent),
            events,
        };
        let directory = Event::Directory(sub.clone().into());
        chat.conversation.apply(directory);
        chat.session_folder.reported(folder, asked);
        assert!(chat.session_folder.reported(sub.clone(), asked));

        tab.take_chat_events(asked);
        let shown = |tab: &Workbench| {
            tab.modes
                .chat
                .as_ref()
                .unwrap()
                .session_folder
                .current()
                .cloned()
        };
        assert_ne!(shown(&tab), Some(sub.clone()));
        std::thread::sleep(made_remote::claude::LISTING_WAIT);
        tab.take_chat_events(Instant::now());
        assert_eq!(shown(&tab), Some(sub));
    }

    use super::*;

    struct Copied(Option<&'static str>, Option<ClipboardImage>);

    impl Clipboard for Copied {
        fn get_text(&mut self) -> Result<String, PlatformError> {
            let text = self.0.ok_or_else(|| PlatformError::message("no text"))?;
            Ok(text.to_owned())
        }

        fn set_text(&mut self, _: &str) -> Result<(), PlatformError> {
            unreachable!("the chat only reads")
        }

        fn get_image(&mut self) -> Result<Option<ClipboardImage>, PlatformError> {
            Ok(self.1.clone())
        }
    }

    fn chat_tab(folder: &Path) -> Workbench {
        chat_tab_of(crate::integrations::OPENCODE, folder)
    }

    fn chat_tab_of(agent: crate::integrations::IntegrationRef, folder: &Path) -> Workbench {
        let target = TerminalTarget::Tui(agent);
        let mut tab = crate::workbench::tests::idle_workbench(target, None);
        tab.modes.mode = TabMode::Chat;
        tab.modes.chat = Some(Box::new(Chat {
            folder: folder.to_path_buf(),
            ..Chat::default()
        }));
        tab
    }

    fn takes_images(tab: &mut Workbench, images: Option<ImageLimits>) {
        let chat = tab.modes.chat.as_mut().unwrap();
        chat.conversation.apply(Event::Opened(Opened {
            conversation: None,
            version: Some("1".into()),
            capabilities: Capabilities {
                images,
                ..Capabilities::default()
            },
        }));
    }

    fn picture() -> Option<ClipboardImage> {
        Some(ClipboardImage::new(2, 1, vec![255; 8]).unwrap())
    }

    fn pasted(tab: &mut Workbench) -> Result<Image, &'static str> {
        let chat = tab.modes.chat.as_mut().unwrap();
        let pasted = chat.pasted.pop().expect("an image on its way");
        pasted.recv_timeout(Duration::from_secs(10)).unwrap()
    }

    #[test]
    fn an_image_is_pasted_from_memory_within_the_limits_of_the_agent() {
        let mut tab = chat_tab(Path::new("/"));
        let limits = |bytes| ImageLimits {
            bytes,
            per_prompt: 1,
            media_types: &["image/png"],
        };
        takes_images(&mut tab, Some(limits(1 << 20)));
        // The picture goes before the text that came with it.
        tab.paste_from(&mut Copied(Some("text"), picture()));
        let ImageSource::Data { media_type, bytes } = pasted(&mut tab).unwrap().source else {
            panic!("a pasted image is not a file");
        };
        assert_eq!(&*media_type, "image/png");
        assert!(bytes.starts_with(b"\x89PNG"));

        takes_images(&mut tab, Some(limits(4)));
        tab.paste_from(&mut Copied(None, picture()));
        assert!(pasted(&mut tab).unwrap_err().contains("too large"));

        takes_images(&mut tab, None);
        tab.paste_from(&mut Copied(None, picture()));
        assert!(tab.modes.chat.as_ref().unwrap().pasted.is_empty());
        assert!(tab.notice().unwrap().contains("takes no images"));

        tab.paste_from(&mut Copied(None, None));
        assert!(tab.notice().unwrap().contains("no readable text or image"));
    }

    #[test]
    fn several_images_on_their_way_all_arrive() {
        let mut tab = chat_tab(Path::new("/"));
        for _ in 0..2 {
            tab.paste_from(&mut Copied(None, picture()));
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        while !tab.modes.chat.as_ref().unwrap().pasted.is_empty() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
            tab.take_chat_files();
        }
        assert_eq!(tab.chat_view().image_count(), 2);
    }

    #[test]
    fn an_outside_file_asks_once_and_opens_read_only() {
        use made_explorer::root_switch::RootGeneration;
        // Not under TMPDIR: a sibling test may point it at a directory it deletes.
        let base: PathBuf = if cfg!(unix) {
            PathBuf::from("/tmp")
        } else {
            std::env::temp_dir()
        };
        let temp = tempfile::tempdir_in(&base).unwrap();
        let root = temp.path().join("root");
        let outside = temp.path().join("outside");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let first = outside.join("first.png");
        let second = outside.join("second.png");
        std::fs::write(&first, b"not really a png").unwrap();
        std::fs::write(&second, b"not really a png").unwrap();
        let second_canonical = second.canonicalize().unwrap();
        let mut tab = chat_tab(&root);
        tab.explorer = Some(crate::explorer_view::ExplorerPane::with_wake(
            &root,
            RootGeneration::INITIAL,
            tab.wake.clone(),
        ));
        tab.open_chat_file(&first, None);
        let prompt = tab.outside_prompt_view().expect("asks about the folder");
        assert_eq!(
            prompt.folder,
            outside.canonicalize().unwrap().display().to_string()
        );
        assert!(tab.explorer.as_ref().unwrap().preview_path().is_none());
        tab.answer_outside_prompt(true);
        let shown = tab.explorer.as_ref().unwrap().preview_path().unwrap();
        assert_eq!(shown, first.canonicalize().unwrap());

        // The same folder is remembered for every tab of this Made session.
        let mut other = chat_tab(&root);
        other.modes.shared = tab.modes.shared.clone();
        other.explorer = Some(crate::explorer_view::ExplorerPane::with_wake(
            &root,
            RootGeneration::INITIAL,
            other.wake.clone(),
        ));
        other.open_chat_file(&second, None);
        assert!(other.outside_prompt_view().is_none());
        assert_eq!(
            other.explorer.as_ref().unwrap().preview_path().unwrap(),
            second_canonical
        );
        // The answer covers subfolders too.
        let sub = outside.join("nested");
        std::fs::create_dir_all(&sub).unwrap();
        let nested = sub.join("fourth.png");
        std::fs::write(&nested, b"not really a png").unwrap();
        other.open_chat_file(&nested, None);
        assert!(other.outside_prompt_view().is_none());
        assert_eq!(
            other.explorer.as_ref().unwrap().preview_path().unwrap(),
            nested.canonicalize().unwrap()
        );

        // A refusal is remembered too, for subfolders as well.
        let refused = temp.path().join("refused");
        std::fs::create_dir_all(refused.join("child")).unwrap();
        let file = refused.join("third.png");
        let child = refused.join("child").join("fifth.png");
        std::fs::write(&file, b"not really a png").unwrap();
        std::fs::write(&child, b"not really a png").unwrap();
        other.open_chat_file(&file, None);
        assert!(other.outside_prompt_view().is_some());
        other.answer_outside_prompt(false);
        assert_eq!(
            other.explorer.as_ref().unwrap().preview_path().unwrap(),
            nested.canonicalize().unwrap()
        );
        other.open_chat_file(&file, None);
        assert!(other.outside_prompt_view().is_none());
        other.open_chat_file(&child, None);
        assert!(other.outside_prompt_view().is_none());
        assert_eq!(
            other.explorer.as_ref().unwrap().preview_path().unwrap(),
            nested.canonicalize().unwrap()
        );
    }

    #[test]
    fn files_are_found_in_the_folder_of_the_conversation_without_waiting() {
        let project = tempfile::tempdir().unwrap();
        std::fs::write(project.path().join("parser.rs"), "").unwrap();
        let mut tab = chat_tab(project.path());
        tab.carry_out(ChatIntent::FindFiles("pars".to_owned()));
        let deadline = Instant::now() + Duration::from_secs(10);
        while tab.modes.chat.as_ref().unwrap().files_for != "pars" {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
            tab.take_chat_files();
        }
        let chat = tab.modes.chat.as_ref().unwrap();
        assert_eq!(chat.files, [PathBuf::from("parser.rs")]);
    }
}
