//! The chat of a tab on a server. The agent runs there, in the tab's own
//! session, and [`ChatPanel`] is this end of its connection; [`super::chat`]
//! asks here what it cannot see from this computer. An answer comes later, so
//! what needs one waits for it with the next frames, never the window.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use made_chat::{ChatError, ConversationId, OptionKind, Reason, ValueId};
use made_remote::chat_link::{self, Answer, ChildChange, Place, Question, Spec};
use made_remote::chat_panel::ChatPanel;
use made_remote::protocol::{Capabilities, Operation, RemotePath, TabCapability};
use made_remote::supervisor::LEAVE_PROGRAM_MODES;

use super::chat::{Ask, Link, Then};
use super::{RemotePhase, RemoteTab, Workbench};
use crate::folder_trust::Coverage;
use crate::integrations::ChatDecl;
use crate::remote_session::{SessionOpen, SshFailureClass};
use crate::sanitize::sanitize_display;
use crate::tab_mode::{Claim, Ended, TabMode};
use crate::terminal_view::TerminalPane;

/// What a tab on a server has for its chat.
#[derive(Default)]
pub(super) struct RemoteChat {
    /// There from the moment on that the server is known to have a chat.
    panel: Option<ChatPanel>,
    /// Whether it has one; `None` until it said so on this connection.
    able: Option<bool>,
    /// The panel has the channel of this connection.
    linked: bool,
    /// Since when the channel is open.
    connected: Option<Instant>,
    /// The session on the server ended, and the agent with it.
    gone: bool,
    place: Option<PlaceAsked>,
    /// What trusting a folder covers, for those the agent works in.
    coverages: HashMap<PathBuf, Option<Coverage>>,
    /// The folder that is asked about for that.
    learning: Option<(PathBuf, Receiver<Answer>)>,
    /// The user wants the chat, which waits for what the server knows of the
    /// conversation; true when it is a choice for later tabs too.
    wants_switch: Option<bool>,
    /// The program that starts in the terminal.
    starting: Option<Receiver<Answer>>,
    /// The size of the terminal while there is none.
    size: Option<(u16, u16)>,
}

struct PlaceAsked {
    folder: RemotePath,
    conversation: Option<String>,
    answer: Result<Place, Receiver<Answer>>,
}

/// A path of the server as the conversation and the interface have it.
pub(super) fn shown_path(path: &RemotePath) -> PathBuf {
    PathBuf::from(String::from_utf8_lossy(path.as_bytes()).into_owned())
}

/// And back.
pub(super) fn server_path(path: &Path) -> Option<RemotePath> {
    RemotePath::new(path.to_str()?).ok()
}

impl RemoteChat {
    fn is_connected(&self) -> bool {
        self.panel.as_ref().is_some_and(ChatPanel::is_connected)
    }

    /// The transport of the tab is gone, and what the server said of it.
    pub(super) fn transport_lost(&mut self) {
        self.able = None;
        self.linked = false;
        self.connected = None;
        self.wants_switch = None;
    }

    /// What the server knows of `folder` and a conversation in it. `None`
    /// while it is asked.
    fn place(&mut self, folder: &RemotePath, conversation: Option<&str>) -> Option<&Place> {
        let same = |asked: &PlaceAsked| {
            asked.folder == *folder && asked.conversation.as_deref() == conversation
        };
        if !self.place.as_ref().is_some_and(same) {
            let panel = self.panel.as_ref().filter(|panel| panel.is_connected())?;
            self.place = Some(PlaceAsked {
                folder: folder.clone(),
                conversation: conversation.map(str::to_owned),
                answer: Err(panel.ask(Question::Place {
                    folder: folder.clone(),
                    conversation: conversation.map(ConversationId::from),
                })),
            });
        }
        let asked = self.place.as_mut()?;
        if let Err(waits) = &asked.answer {
            match waits.try_recv() {
                Ok(Answer::Place(place)) => {
                    let folder = shown_path(place.gone.as_ref().unwrap_or(folder));
                    self.coverages.insert(folder, place.coverage.clone());
                    asked.answer = Ok(place);
                }
                Err(TryRecvError::Empty) => return None,
                _ => {
                    self.place = None;
                    return None;
                }
            }
        }
        self.place.as_ref()?.answer.as_ref().ok()
    }

    /// What it said already.
    fn known_place(&self, conversation: Option<&str>) -> Option<&Place> {
        let asked = self.place.as_ref()?;
        let same = asked.conversation.as_deref() == conversation;
        asked.answer.as_ref().ok().filter(|_| same)
    }

    /// What trusting `folder` covers, or why it cannot be read. `None` while
    /// the server is asked.
    fn coverage(&mut self, folder: &Path) -> Option<Option<Coverage>> {
        if let Some((asked, answer)) = &self.learning {
            match answer.try_recv() {
                Err(TryRecvError::Empty) => {}
                answer => {
                    if let Ok(Answer::Place(place)) = answer {
                        self.coverages.insert(asked.clone(), place.coverage);
                    }
                    self.learning = None;
                }
            }
        }
        if let Some(known) = self.coverages.get(folder) {
            return Some(known.clone());
        }
        if self.learning.is_none() {
            let Some(path) = server_path(folder) else {
                return Some(None);
            };
            let panel = self.panel.as_ref().filter(|panel| panel.is_connected())?;
            let question = Question::Place {
                folder: path,
                conversation: None,
            };
            self.learning = Some((folder.to_path_buf(), panel.ask(question)));
        }
        None
    }
}

impl RemoteTab {
    /// Whether the terminal of the next session stays empty for the chat.
    pub(super) fn opens_for_chat(&self, mode: TabMode) -> bool {
        // Only the companion of this build is known to have one.
        mode == TabMode::Chat && self.companion_provisioned && self.session_open == SessionOpen::New
    }
}

impl Workbench {
    fn server_chat(&mut self) -> Option<&mut RemoteChat> {
        Some(&mut self.remote.as_mut()?.chat)
    }

    /// Whether what the user does in the chat reaches the agent: always, on
    /// this computer.
    pub(super) fn chat_reaches_agent(&self) -> bool {
        let remote = self.remote.as_ref();
        remote.is_none_or(|remote| remote.chat.is_connected())
    }

    /// Why the user can only read the conversation now.
    pub(super) fn chat_away(&self) -> Option<String> {
        let remote = self.remote.as_ref()?;
        let begun = remote.attached_once && !remote.chat.gone;
        if !begun || remote.chat.is_connected() || remote.chat.able == Some(false) {
            return None;
        }
        let server = self.server_name();
        Some(if matches!(remote.phase, RemotePhase::Failed) {
            format!("Not connected to {server}. The agent goes on there.")
        } else {
            format!("Connecting to {server} again. The agent goes on there.")
        })
    }

    pub(super) fn server_name(&self) -> String {
        sanitize_display(&self.remote_label().unwrap_or_default(), 80)
    }

    /// The session on the server is gone, and a chat that belonged to it.
    pub(super) fn chat_session_is_gone(&self) -> bool {
        self.remote.as_ref().is_some_and(|remote| remote.chat.gone)
    }

    /// Why a tab on a server cannot change its mode now.
    pub(super) fn no_switch_on_server(&self) -> Option<String> {
        let remote = self.remote.as_ref()?;
        if remote.chat.able == Some(false) {
            return Some(format!(
                "Made's helper on {} is from another version and has no chat.",
                self.server_name()
            ));
        }
        (!remote.chat.is_connected())
            .then(|| format!("Made is not connected to {}.", self.server_name()))
    }

    /// The server said what it can do. Whether the tab opened for a chat that
    /// it does not have.
    pub(super) fn note_server_abilities(
        remote: &mut RemoteTab,
        capabilities: &Capabilities,
        client: &made_remote::client::RemoteClient,
        wake: &crate::wake::AppWake,
    ) {
        let chat = &mut remote.chat;
        let able = capabilities.chat == chat_link::VERSION;
        chat.able = Some(able);
        if !able || chat.linked {
            return;
        }
        if let Some(link) = client.chat_link() {
            let wake = wake.callback();
            chat.panel
                .get_or_insert_with(|| ChatPanel::new(move || wake()))
                .attach(link);
            chat.linked = true;
        }
    }

    /// The folder in which the agent of the tab begins.
    pub(super) fn server_folder(&self) -> Option<PathBuf> {
        let remote = self.remote.as_ref()?;
        Some(shown_path(remote.workspace.launch_directory()))
    }

    /// What trusting `folder` has to be asked, as [`TabModes::untrusted`] says
    /// it. `None` while the server is asked.
    ///
    /// [`TabModes::untrusted`]: crate::tab_mode::TabModes::untrusted
    pub(super) fn untrusted_folder(
        &mut self,
        folder: &Path,
    ) -> Option<Result<Option<Coverage>, String>> {
        let Some(remote) = self.remote.as_mut() else {
            return Some(self.modes.shared.untrusted(folder));
        };
        let coverage = remote.chat.coverage(folder)?;
        Some(match coverage {
            Some(coverage) => Ok(self.modes.shared.uncovered(coverage)),
            None => Err("The folder of this conversation cannot be read.".to_owned()),
        })
    }

    /// Whether everything is known that a switch to the chat needs. Else the
    /// switch comes with the answer; `chosen` as in [`Self::switch`].
    pub(super) fn knows_place(&mut self, chosen: bool) -> bool {
        if self.remote.is_none() {
            return true;
        }
        let Ok(conversation) = self.switched_conversation() else {
            return true;
        };
        let Some(remote) = self.remote.as_mut() else {
            return true;
        };
        let folder = remote.workspace.launch_directory().clone();
        let known = remote.chat.place(&folder, conversation.as_deref());
        let known = known.is_some();
        remote.chat.wants_switch = (!known).then_some(chosen);
        known
    }

    /// Whether the server has the file of conversation `id`.
    pub(super) fn server_stores(&self, id: &str) -> bool {
        let remote = self.remote.as_ref();
        let place = remote.and_then(|remote| remote.chat.known_place(Some(id)));
        place.is_some_and(|place| place.stored)
    }

    /// Whether the agent stored nothing of conversation `id`, for sure.
    pub(super) fn server_has_nothing_of(&self, id: &str) -> bool {
        let remote = self.remote.as_ref();
        let place = remote.and_then(|remote| remote.chat.known_place(Some(id)));
        place.is_some_and(|place| place.nothing)
    }

    /// Open the conversation of the chat on the server, once the user trusts
    /// its folder there. Until that is known it waits.
    pub(super) fn connect_server_chat(&mut self, decl: ChatDecl) {
        let behind = self.modes.is_behind();
        let (Some((_, program, _)), Some(remote), Some(chat)) = (
            self.chat_entry(),
            self.remote.as_mut(),
            self.modes.chat.as_mut(),
        ) else {
            return;
        };
        chat.link = Link::Waiting;
        let wanted = chat.wanted.clone();
        if let Some(id) = &wanted {
            if !made_remote::sessions::valid_session_id(id) {
                return self.fail_chat(Reason::NotFound.into());
            }
        }
        let folder = remote.workspace.launch_directory().clone();
        let Some(place) = remote.chat.place(&folder, wanted.as_deref()).cloned() else {
            return;
        };
        let Some(coverage) = place.coverage else {
            remote.chat.place = None;
            let detail = "The folder of this conversation cannot be read.";
            return self.fail_chat(ChatError::with_detail(Reason::NotStarted, detail));
        };
        if let Some(coverage) = self.modes.shared.uncovered(coverage) {
            chat.link = Link::None;
            self.modes.ask = Some(Ask::Trust {
                coverage,
                then: Then::Open,
            });
            return;
        }
        let mut branch = None;
        if let Some(id) = &wanted {
            let key = (program, id.clone());
            match self.modes.shared.claim(&self.pane_id, &key) {
                Claim::Free => {}
                Claim::Elsewhere => return self.fail_chat(Reason::InUse.into()),
                Claim::Ending => return,
            }
            branch = self.modes.shared.branch_of(&key);
        }
        // The agent has stored nothing of it before its first message.
        chat.unmade = branch.is_some() && !place.stored;
        let folder = place.gone.unwrap_or(folder);
        chat.folder = shown_path(&folder);
        let spec = Spec {
            folder,
            conversation: wanted.as_deref().map(ConversationId::from),
            branch,
            options: chat.keep.clone(),
            watch: behind && decl.watch.is_some(),
        };
        // It is asked again before anything else opens.
        remote.chat.place = None;
        let (sender, events) = mpsc::channel();
        let waker = super::chat::waker(&self.wake, &self.terminal_shown);
        let Some(panel) = &remote.chat.panel else {
            return;
        };
        chat.link = Link::Open {
            connection: panel.open(spec, sender, waker),
            events,
        };
        self.diag.log_mut().record(
            crate::diagnostics::LogLevel::Info,
            format!("chat {} opened", self.terminal_target.log_label()),
        );
    }

    /// End the program in the terminal on the server. The tab keeps its last
    /// screen, and `permission` gets the mode in which it ended.
    pub(super) fn end_server_terminal(
        &mut self,
        session: Option<String>,
        permission: Arc<Mutex<Option<ValueId>>>,
    ) -> Option<Ended> {
        let (_, program, _) = self.chat_entry()?;
        let remote = self.remote.as_mut()?;
        let answer = remote
            .chat
            .panel
            .as_ref()?
            .ask(Question::Change(ChildChange::End {
                folder: remote.workspace.launch_directory().clone(),
                conversation: session.as_deref().map(ConversationId::from),
            }));
        let mut pane = self.terminal.take();
        if let Some(pane) = pane.as_mut() {
            let _ = pane.take_child();
            let size = pane.size();
            let small = |cells: usize| u16::try_from(cells).unwrap_or(u16::MAX);
            remote.chat.size = Some((small(size.rows), small(size.cols)));
        }
        self.modes.still = pane;
        self.terminal_error = None;
        let states = self.renew_tab_states();
        Some(self.modes.shared.end(
            session.map(|id| (program, id)),
            self.wake.clone(),
            move || {
                // The states of a server's terminal have nothing here to end.
                drop(states);
                if let Ok(Answer::Changed(Ok(mode))) = answer.recv() {
                    *permission.lock().unwrap_or_else(PoisonError::into_inner) = mode;
                }
            },
        ))
    }

    /// Start the agent's interface in the terminal on the server.
    pub(super) fn start_server_terminal(&mut self, decl: ChatDecl) {
        let options: Vec<(OptionKind, ValueId)> = self
            .modes
            .carried()
            .filter(|(kind, _)| decl.options.iter().any(|(known, _)| known == kind))
            .cloned()
            .collect();
        let conversation = self
            .resume
            .as_ref()
            .map(|session| session.id.as_str().into());
        let prompt = self.modes.unfinished().map(Into::into);
        let target = self.terminal_target;
        let Some(remote) = self.remote.as_mut() else {
            return;
        };
        let (rows, cols) = remote
            .chat
            .size
            .unwrap_or((super::DEFAULT_ROWS as u16, super::DEFAULT_COLS as u16));
        let mut pane = TerminalPane::open_remote(target, rows, cols);
        if let Some(client) = remote.client.as_ref() {
            // What the last program left is not the new one's.
            client.child_replaced();
            pane.attach_remote_transport(Box::new(client.terminal_transport()));
            if !remote.holding_input {
                pane.resume_input();
            }
        }
        self.terminal = Some(pane);
        let folder = remote.workspace.launch_directory().clone();
        let panel = remote.chat.panel.as_ref();
        remote.chat.starting = panel.map(|panel| {
            panel.ask(Question::Change(ChildChange::Start {
                folder,
                conversation,
                options,
                prompt,
            }))
        });
        if remote.chat.starting.is_none() {
            self.terminal_error = Some(format!("Made is not connected to {}.", self.server_name()));
        }
    }

    /// Whether the program that starts on the server has shown nothing yet
    /// beyond the empty screen.
    pub(super) fn server_program_is_silent(&self) -> bool {
        // After the modes the screen is reset, with two bytes.
        let empty = LEAVE_PROGRAM_MODES.len() as u64 + 2;
        self.remote.is_some()
            && self
                .terminal
                .as_ref()
                .is_some_and(|terminal| terminal.is_running() && terminal.output_bytes() <= empty)
    }

    pub(super) fn server_program_starts(&self) -> bool {
        let remote = self.remote.as_ref();
        remote.is_some_and(|remote| remote.chat.starting.is_some())
    }

    /// Whether what the interface behind the chat reports can be trusted to
    /// be all: not while the connection is lost, and not right after it came
    /// back.
    pub(super) fn hears_from_behind(&self, now: Instant, reports: std::time::Duration) -> bool {
        let Some(remote) = self.remote.as_ref() else {
            return true;
        };
        remote.chat.connected.is_some_and(|since| {
            now.saturating_duration_since(since) >= reports || self.activity_behind().is_some()
        })
    }

    /// Go on with what waited for the server.
    pub(super) fn step_server_chat(&mut self, now: Instant) {
        let Some(chat) = self.server_chat() else {
            return;
        };
        let connected = chat.is_connected();
        chat.connected = connected.then(|| chat.connected.unwrap_or(now));
        let behind = chat.panel.as_ref().is_some_and(ChatPanel::take_behind);
        let started = chat.starting.as_ref().map(Receiver::try_recv);
        if behind {
            // More happened while Made was away than the server keeps.
            self.reopen_chat();
        }
        match started {
            None | Some(Err(TryRecvError::Empty)) => {}
            Some(outcome) => {
                if let Some(chat) = self.server_chat() {
                    chat.starting = None;
                }
                if matches!(outcome, Ok(Answer::Changed(Ok(_)))) {
                    self.modes.note_launch();
                } else {
                    self.terminal = None;
                    let label = self.agent_name();
                    let server = self.server_name();
                    self.modes
                        .fail_terminal(format!("{label} did not start on {server}."));
                }
            }
        }
        self.learn_coverage();
        self.switch_when_known();
        self.leave_missing_chat();
    }

    /// The tab opened for a chat that the server turned out not to have: open
    /// it again for the terminal.
    fn leave_missing_chat(&mut self) {
        let mode = self.modes.mode();
        let Some(remote) = self.remote.as_mut() else {
            return;
        };
        if mode != TabMode::Chat || remote.chat.able != Some(false) {
            return;
        }
        if let Some(client) = remote.client.take() {
            let _ = client.request(Operation::Close, None);
            client.disconnect();
        }
        self.modes.open_in_terminal();
        self.release_lost_transport();
        self.begin_new_session();
    }

    /// Know what a folder is before a message goes to an agent in it.
    fn learn_coverage(&mut self) {
        if self.modes.mode() != TabMode::Chat || !self.chat_reaches_agent() {
            return;
        }
        if let Some(folder) = self.chat_directory().map(Path::to_path_buf) {
            if let Some(chat) = self.server_chat() {
                let _ = chat.coverage(&folder);
            }
        }
    }

    fn switch_when_known(&mut self) {
        let Some(chosen) = self.server_chat().and_then(|chat| chat.wants_switch) else {
            return;
        };
        let possible = self.mode_switch().is_some_and(|switch| switch.enabled);
        if possible && !self.knows_place(chosen) {
            return;
        }
        if possible {
            if chosen {
                self.request_switch();
            } else {
                self.switch(false);
            }
        }
        if let Some(chat) = self.server_chat() {
            chat.wants_switch = None;
            chat.place = None;
        }
    }

    /// An attempt to reach the tab's session failed because there is none any
    /// more.
    pub(super) fn note_session_end(&mut self, class: SshFailureClass) {
        let outside = self.is_outside_terminal();
        let Some(remote) = self.remote.as_mut() else {
            return;
        };
        if class != SshFailureClass::SessionUnavailable || !remote.attached_once {
            return;
        }
        let Some(panel) = &remote.chat.panel else {
            return;
        };
        panel.lose();
        remote.chat.transport_lost();
        remote.chat.place = None;
        remote.chat.learning = None;
        if !outside {
            return;
        }
        remote.chat.gone = true;
        let detail = format!(
            "The session on {} is gone, and the agent with it.",
            self.server_name()
        );
        self.fail_chat(ChatError::with_detail(Reason::Ended, detail));
    }

    /// Begin another session on the server, for a chat whose own is gone.
    pub(super) fn begin_new_session(&mut self) {
        let Ok(tab) = TabCapability::random() else {
            return;
        };
        let Some(remote) = self.remote.as_mut() else {
            return;
        };
        remote.chat.gone = false;
        remote.workspace.renew_session(tab);
        if self.start_reconnect() {
            if let Some(remote) = self.remote.as_mut() {
                remote.session_open = SessionOpen::New;
            }
        }
    }

    /// The tab closes, or its agent left it to a shell. Nothing here waits for
    /// the server any more.
    pub(super) fn forget_server_chat(&mut self) {
        if let Some(chat) = self.server_chat() {
            *chat = RemoteChat {
                able: chat.able,
                ..RemoteChat::default()
            };
        }
    }

    /// The folder that the explorer shows while the chat has the tab: that of
    /// the session. An agent that names the folder of its last command stays
    /// where it began.
    pub(super) fn server_chat_root(&self) -> Option<RemotePath> {
        let (tui, ..) = self.chat_entry()?;
        let chat = self.modes.chat.as_ref()?;
        let named = chat.conversation.directory().map(|it| it.as_path());
        match named.filter(|_| tui.session_folders().is_none()) {
            Some(named) => server_path(named),
            None => server_path(&chat.folder),
        }
    }
}

#[cfg(all(test, unix))]
mod tests;
