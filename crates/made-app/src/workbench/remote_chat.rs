//! The chat of a tab on a server. The agent runs there, in the tab's own
//! session, and [`ChatPanel`] is this end of its connection; [`super::chat`]
//! asks here what it cannot see from this computer. An answer comes later, so
//! what needs one waits for it with the next frames, never the window.

use std::collections::HashMap;
use std::path::{Path, PathBuf, MAIN_SEPARATOR};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, UNIX_EPOCH};

use made_chat::{
    Activity, ChatError, Conversation, ConversationId, Image, OptionKind, Queued, QueuedState,
    Reason, ValueId,
};
use made_explorer::media::MEDIA_SIZE_LIMIT;
use made_remote::chat_link::{
    self, Answer, ChildChange, FileSeen, Place, Question, Spec, MAX_LOOKS,
};
use made_remote::chat_panel::{Asker, ChatPanel};
use made_remote::client::RemoteClient;
use made_remote::protocol::{Capabilities, Operation, RemotePath, TabCapability};
use made_remote::supervisor::LEAVE_PROGRAM_MODES;

use super::chat::{Ask, Link, Then};
use super::{LeftSurface, RemoteOpenAs, RemotePhase, RemoteTab, Workbench};
use crate::browser::page_kind;
use crate::chat_view::{FarFiles, FileLook};
use crate::folder_trust::Coverage;
use crate::integrations::ChatDecl;
use crate::remote_file_view::RemoteFileView;
use crate::remote_session::{SessionOpen, SshFailureClass};
use crate::rendered_view::DocMode;
use crate::sanitize::sanitize_display;
use crate::tab_mode::{Claim, Ended, TabMode, TabModes};
use crate::terminal_view::TerminalPane;
use crate::unsaved::Intent;
use crate::wake::AppWake;

/// How often the channel of the chat begins by itself, one soon after the
/// other. One that ends before the connection does got something that made no
/// sense.
const MAX_CHANNELS: u8 = 4;
/// A channel that was open for this long worked.
const WORKED: Duration = Duration::from_secs(30);

/// What a tab on a server has for its chat.
#[derive(Default)]
pub(super) struct RemoteChat {
    /// There from the moment on that the server is known to have a chat.
    panel: Option<ChatPanel>,
    /// Whether it has one; `None` until it said so on this connection.
    able: Option<bool>,
    /// How many channels the panel had on this connection since one worked.
    channels: u8,
    /// Since when the channel is open.
    connected: Option<Instant>,
    /// The session on the server ended, and the agent with it.
    gone: bool,
    /// The agent works in the chat of a session that another Made opened.
    takes_over: bool,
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
    files: Option<Arc<ServerFiles>>,
    /// The files that were asked for, and for what.
    finding: Option<(String, Receiver<Answer>)>,
    /// The page that the user wants to open, as the conversation has it.
    page: Option<(PathBuf, Receiver<Answer>)>,
}

/// What the files of the server may be read against.
struct ServerReads {
    /// The folder of the explorer.
    root: RemotePath,
    /// The server's TUI roots and the folders allowed for this session.
    read_roots: Vec<RemotePath>,
    /// Those of the server's TUIs alone.
    tui_roots: Vec<RemotePath>,
    /// That of the session, while another worktree is viewed.
    session: Option<RemotePath>,
    /// What the user answered about folders outside.
    answers: TabModes,
    /// Whether the helper can read outside the root with a grant.
    outside_read: bool,
}

/// The files of the server that the conversation shows.
struct ServerFiles {
    asker: Asker,
    state: Mutex<ServerReads>,
}

impl ServerFiles {
    fn state(&self) -> MutexGuard<'_, ServerReads> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The grant to ask the server with, or `None` when `path` may not be
    /// read. `Some(None)` means it is inside the root.
    fn grant_for(state: &ServerReads, path: &RemotePath) -> Option<Option<RemotePath>> {
        if path.is_within(&state.root) {
            return Some(None);
        }
        let own = |session: &RemotePath| path.is_within(session);
        let declined = !state.session.as_ref().is_some_and(own)
            && crate::outside::declined_remote(&state.answers, &state.tui_roots, path);
        if !state.outside_read || declined {
            return None;
        }
        state
            .read_roots
            .iter()
            .filter(|root| path != *root && path.is_within(root))
            .max_by_key(|root| root.as_bytes().len())
            .cloned()
            .map(Some)
    }
}

impl FarFiles for ServerFiles {
    fn look(&self, paths: &[PathBuf]) -> Option<Vec<FileLook>> {
        let state = self.state();
        let root = state.root.clone();
        let known: Vec<_> = paths.iter().map(|path| server_file(path)).collect();
        let mut groups: Vec<(Option<RemotePath>, Vec<usize>)> = Vec::new();
        for (index, path) in known.iter().enumerate() {
            let Some(grant) = path.as_ref().and_then(|path| Self::grant_for(&state, path)) else {
                continue;
            };
            match groups.iter_mut().find(|(known, _)| *known == grant) {
                Some((_, indices)) => indices.push(index),
                None => groups.push((grant, vec![index])),
            }
        }
        drop(state);
        let mut found: Vec<Option<FileSeen>> = vec![None; known.len()];
        for (grant, indices) in groups {
            for chunk in indices.chunks(MAX_LOOKS) {
                let asked: Vec<RemotePath> = chunk
                    .iter()
                    .filter_map(|index| known[*index].clone())
                    .collect();
                let question = Question::Looks {
                    root: root.clone(),
                    grant: grant.clone(),
                    paths: asked,
                };
                match self.asker.ask(question)? {
                    Answer::Looks(looks) if looks.len() == chunk.len() => {
                        for (index, seen) in chunk.iter().zip(looks) {
                            found[*index] = Some(seen);
                        }
                    }
                    _ => return None,
                }
            }
        }
        let looks = found.into_iter().map(|seen| match seen {
            Some(FileSeen::Here { size, modified, .. }) => {
                let written = modified.map(|at| UNIX_EPOCH + Duration::from_millis(at));
                FileLook::Here(size, written)
            }
            Some(FileSeen::Gone) => FileLook::Gone,
            Some(FileSeen::Refused) | None => FileLook::Refused,
        });
        Some(looks.collect())
    }

    fn read(&self, path: &Path) -> Option<Vec<u8>> {
        let (root, grant, path) = {
            let state = self.state();
            let path = server_file(path)?;
            let grant = Self::grant_for(&state, &path)?;
            (state.root.clone(), grant, path)
        };
        let mut whole = Vec::new();
        let mut first = None;
        loop {
            let question = Question::Piece {
                root: root.clone(),
                grant: grant.clone(),
                path: path.clone(),
                offset: whole.len() as u64,
            };
            let Answer::Piece(Some(piece)) = self.asker.ask(question)? else {
                return None;
            };
            // It was written meanwhile when it has another size.
            let size = *first.get_or_insert(piece.size);
            let ends = piece.bytes.is_empty();
            whole.extend(piece.bytes);
            let large = size > MEDIA_SIZE_LIMIT || whole.len() as u64 > size;
            if size != piece.size || large {
                return None;
            }
            if whole.len() as u64 == size {
                return Some(whole);
            }
            if ends {
                return None;
            }
        }
    }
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

/// The same for a file as the conversation names it, which may lead through
/// `..` and, once joined to its folder here, have the separators of this
/// computer.
pub(super) fn server_file(path: &Path) -> Option<RemotePath> {
    let path = path.to_str()?.replace(MAIN_SEPARATOR, "/");
    let mut parts = Vec::new();
    for part in path.strip_prefix('/')?.split('/') {
        match part {
            "" | "." => {}
            ".." => drop(parts.pop()),
            part => parts.push(part),
        }
    }
    RemotePath::new(format!("/{}", parts.join("/"))).ok()
}

impl RemoteChat {
    fn is_connected(&self) -> bool {
        self.panel.as_ref().is_some_and(ChatPanel::is_connected)
    }

    /// The chat has not asked for the running agent yet.
    pub(super) fn is_taking_over(&self) -> bool {
        self.takes_over
    }

    /// Whether the chat begins with what the agent does in the session.
    pub(super) fn take_over(&mut self, takes_over: bool) {
        self.takes_over = takes_over;
    }

    fn some_panel(&mut self, wake: &AppWake) -> &ChatPanel {
        let wake = wake.callback();
        self.panel
            .get_or_insert_with(|| ChatPanel::new(move || wake()))
    }

    fn begin_channel(&mut self, client: &RemoteClient, wake: &AppWake) {
        if let Some(link) = client.chat_link() {
            self.some_panel(wake).attach(link);
            self.channels += 1;
        }
    }

    /// The channel ended, and the connection goes on.
    fn has_lost_channel(&self) -> bool {
        let panel = self.panel.as_ref();
        self.channels > 0 && panel.is_some_and(|panel| !panel.is_attached())
    }

    /// It ended too often to begin by itself again.
    fn gave_up(&self) -> bool {
        self.channels == MAX_CHANNELS && self.has_lost_channel()
    }

    /// The transport of the tab is gone, and what the server said of it.
    pub(super) fn transport_lost(&mut self) {
        self.able = None;
        self.channels = 0;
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
        Some(if remote.chat.gave_up() {
            format!("The connection of the chat to {server} failed. The agent goes on there.")
        } else if matches!(remote.phase, RemotePhase::Failed) {
            format!("Not connected to {server}. The agent goes on there.")
        } else {
            format!("Connecting to {server} again. The agent goes on there.")
        })
    }

    /// Whether a question or failure of the connection has the tab. The chat
    /// can be read without one.
    pub(crate) fn server_card_shows(&self) -> bool {
        let reads = self.is_outside_terminal();
        self.remote_needs_consent()
            || self.remote_needs_update()
            || self.remote_needs_host_approval()
            || self.remote_auth().is_some()
            || (self.remote_can_reconnect() && !reads)
    }

    /// The connection of a tab whose chat never opened has failed.
    pub(super) fn never_reached_server(&self) -> bool {
        self.remote.as_ref().is_some_and(|remote| {
            !remote.attached_once && matches!(remote.phase, RemotePhase::Failed)
        })
    }

    /// The chat stays without its connection, which only the user can have
    /// back now.
    pub(super) fn waits_for_reconnect(&self) -> bool {
        let chat = self.remote.as_ref().map(|remote| &remote.chat);
        self.is_outside_terminal()
            && (self.remote_can_reconnect() || chat.is_some_and(RemoteChat::gave_up))
            && !self.chat_session_is_gone()
    }

    /// The user wants the connection back.
    pub(super) fn reconnect_chat(&mut self) {
        // A lost SSH transport comes first: resetting the chat channel alone
        // would not bring the session back.
        if self.remote_can_reconnect() {
            self.reconnect_remote();
            return;
        }
        match self.remote.as_mut().filter(|remote| remote.chat.gave_up()) {
            // Only its channel is missing.
            Some(remote) => {
                remote.chat.channels = MAX_CHANNELS - 1;
                self.wake.wake();
            }
            None => {
                self.reconnect_remote();
            }
        }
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
        wake: &AppWake,
    ) {
        let chat = &mut remote.chat;
        let able = capabilities.chat == chat_link::VERSION;
        chat.able = Some(able);
        if able && chat.channels == 0 {
            chat.begin_channel(client, wake);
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
        if std::mem::take(&mut remote.chat.takes_over) {
            // The user trusted its folder where the agent began.
            chat.conversation = Conversation::taking_over();
            chat.begun = true;
            chat.folder = shown_path(remote.workspace.launch_directory());
            let (sender, events) = mpsc::channel();
            let waker = super::chat::waker(&self.wake, &self.terminal_shown);
            let panel = remote.chat.some_panel(&self.wake);
            chat.link = Link::Open {
                connection: panel.take_over(sender, waker),
                events,
            };
            return;
        }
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

    /// For questions to the server, while it is known to answer them.
    pub(super) fn server_asker(&self) -> Option<Asker> {
        let chat = &self.remote.as_ref()?.chat;
        let panel = chat.panel.as_ref().filter(|panel| panel.is_connected())?;
        Some(panel.asker())
    }

    /// Where the view of the conversation reads its files.
    pub(super) fn server_files(&mut self) -> Option<Arc<dyn FarFiles>> {
        let remote = self.remote.as_mut()?;
        let reads = ServerReads {
            root: remote.workspace.root().clone(),
            read_roots: remote.workspace.read_roots(),
            tui_roots: remote.workspace.tui_roots().to_vec(),
            session: remote.workspace.session_beside().cloned(),
            answers: self.modes.shared.clone(),
            outside_read: remote.workspace.outside_read(),
        };
        let files = match &remote.chat.files {
            Some(files) => {
                *files.state() = reads;
                files
            }
            None => {
                let asker = remote.chat.panel.as_ref()?.asker();
                let state = Mutex::new(reads);
                let files = Arc::new(ServerFiles { asker, state });
                remote.chat.files.insert(files)
            }
        };
        Some(Arc::clone(files) as _)
    }

    /// Show a file of the server that the conversation names.
    pub(super) fn open_server_file(&mut self, folder: &Path, path: &Path, line: Option<u32>) {
        if let Some(away) = self.chat_away() {
            return self.set_notice(away);
        }
        let Some(path) = server_file(&folder.join(path)) else {
            return self.set_notice(crate::explorer_view::LINK_OUTSIDE_FOLDER);
        };
        let mode = match line {
            Some(_) => DocMode::Source,
            None => DocMode::Rendered,
        };
        self.open_server_path(path, mode, line, None);
    }

    /// Open a file of the server that the chat or a rendered document names,
    /// asking once for a read-only allowance when it lies outside.
    pub(super) fn open_server_path(
        &mut self,
        path: RemotePath,
        mode: DocMode,
        line: Option<u32>,
        anchor: Option<String>,
    ) {
        let Some(remote) = self.remote.as_ref() else {
            return self.set_notice(crate::explorer_view::LINK_OUTSIDE_FOLDER);
        };
        if remote.workspace.opens(&path) {
            return self.open_remote_outside_file(path, mode, line, anchor);
        }
        if !remote
            .workspace
            .features()
            .is_some_and(|features| features.outside_read)
        {
            return self.set_notice(crate::explorer_view::LINK_OUTSIDE_FOLDER);
        }
        let Some(folder) = crate::outside::remote_parent(&path) else {
            return self.set_notice(crate::explorer_view::LINK_OUTSIDE_FOLDER);
        };
        if !remote.workspace.declined(&path) && remote.workspace.can_read(&path) {
            return self.open_remote_outside_file(path, mode, line, anchor);
        }
        match self.modes.shared.outside_remote(folder.as_bytes()) {
            Some(true) => {
                if let Some(remote) = self.remote.as_mut() {
                    remote.workspace.add_read_root(folder);
                }
                self.open_remote_outside_file(path, mode, line, anchor);
            }
            Some(false) => {
                self.set_notice("Opening files from this folder was declined for this session.")
            }
            None => {
                let mut prompt =
                    crate::outside::OutsidePrompt::remote(&path, &folder, mode, line, anchor);
                prompt.server = Some(self.server_name().to_owned());
                self.ask_outside_prompt(prompt);
            }
        }
    }

    /// Open a server file read-only, inside the root or an allowed outside
    /// folder.
    pub(super) fn open_remote_outside_file(
        &mut self,
        path: RemotePath,
        mode: DocMode,
        line: Option<u32>,
        anchor: Option<String>,
    ) {
        let opened = self.open_remote_files(vec![RemoteOpenAs {
            path: path.clone(),
            mode,
            anchor,
        }]);
        if !opened {
            return;
        }
        // Another one that has unsaved edits stays until the user answers.
        let file = self.remote_file.as_mut();
        if let Some((file, line)) = file.filter(|file| file.path() == &path).zip(line) {
            file.go_to_line(line as usize);
        }
        self.set_left_surface(LeftSurface::Preview);
        self.remote_preview_focus_pending = true;
        self.wake.wake();
    }

    /// Show an image of the conversation that is no file of the server.
    pub(super) fn open_server_image(&mut self, image: Image) {
        match self.remote_file.as_mut() {
            // One that has unsaved edits stays until the user answers.
            Some(file) => {
                let outcome = file.request(Intent::OpenImage(image));
                self.drive_remote_file(outcome);
                self.set_left_surface(LeftSurface::Preview);
            }
            None => self.start_server_image(&image),
        }
        self.wake.wake();
    }

    pub(super) fn start_server_image(&mut self, image: &Image) {
        let _ambient = self.wake.enter();
        let Some(view) = RemoteFileView::of_image(image) else {
            return self.set_notice("The image cannot be read.");
        };
        self.close_preview();
        self.remote_preview.clear();
        self.remote_file = Some(view);
        self.set_left_surface(LeftSurface::Preview);
        self.remote_preview_focus_pending = true;
    }

    /// Ask the server for a page that the user wants to see in the browser. It
    /// must be a file inside the folder of the agent once links are followed.
    pub(super) fn look_for_server_page(&mut self, folder: &Path, page: PathBuf) {
        let away = self.chat_away();
        let paths = server_path(folder).zip(server_file(&folder.join(&page)));
        let Some(chat) = self.server_chat() else {
            return;
        };
        let panel = chat.panel.as_ref().filter(|_| away.is_none());
        let Some(((root, path), panel)) = paths.zip(panel) else {
            return self.page_failed(page, "The page is missing or cannot be read");
        };
        let paths = vec![path];
        chat.page = Some((
            page,
            panel.ask(Question::Looks {
                root,
                grant: None,
                paths,
            }),
        ));
    }

    fn open_found_page(&mut self) {
        let Some(chat) = self.server_chat() else {
            return;
        };
        let Some((_, answer)) = &chat.page else {
            return;
        };
        let answer = match answer.try_recv() {
            Err(TryRecvError::Empty) => return,
            answer => answer.ok(),
        };
        let Some((page, _)) = chat.page.take() else {
            return;
        };
        let seen = match answer {
            Some(Answer::Looks(seen)) => seen.into_iter().next(),
            _ => None,
        };
        let opened = match seen {
            Some(FileSeen::Here { path, .. }) if page_kind(&shown_path(&path)).is_some() => {
                self.browser.open_server_page(&path)
            }
            Some(FileSeen::Here { .. }) => Err("The browser does not show files of this kind"),
            Some(FileSeen::Refused) => Err("The page is outside the agent's folder"),
            Some(FileSeen::Gone) | None => Err("The page is missing or cannot be read"),
        };
        match opened {
            Ok(()) => self.page_opened(&page),
            Err(why) => self.page_failed(page, why),
        }
        self.wake.wake();
    }

    /// Ask for the files of the server that match what was typed after `@`.
    pub(super) fn find_server_files(&mut self, folder: &Path, query: String) {
        let Some(chat) = self.server_chat() else {
            return;
        };
        let panel = chat.panel.as_ref().filter(|panel| panel.is_connected());
        if let Some((panel, folder)) = panel.zip(server_path(folder)) {
            let question = Question::Files {
                folder,
                query: query.as_str().into(),
            };
            chat.finding = Some((query, panel.ask(question)));
        }
    }

    /// What it answered, with the question.
    pub(super) fn found_server_files(&mut self) -> Option<(String, Vec<PathBuf>)> {
        let chat = self.server_chat()?;
        let answer = match chat.finding.as_ref()?.1.try_recv() {
            Err(TryRecvError::Empty) => return None,
            answer => answer.ok(),
        };
        let (query, _) = chat.finding.take()?;
        match answer? {
            Answer::Files(files) => Some((query, files.into_iter().map(PathBuf::from).collect())),
            _ => None,
        }
    }

    /// Go on with what waited for the server.
    pub(super) fn step_server_chat(&mut self, now: Instant) {
        let Some(remote) = self.remote.as_mut() else {
            return;
        };
        let chat = &mut remote.chat;
        if chat.has_lost_channel() && chat.channels < MAX_CHANNELS {
            if let Some(client) = &remote.client {
                chat.begin_channel(client, &self.wake);
            }
        }
        let connected = chat.is_connected();
        let worked = |since| now.saturating_duration_since(since) >= WORKED;
        if connected && chat.connected.is_some_and(worked) {
            chat.channels = 1;
        }
        chat.connected = connected.then(|| chat.connected.unwrap_or(now));
        let behind = chat.panel.as_ref().is_some_and(ChatPanel::is_behind);
        let started = chat.starting.as_ref().map(Receiver::try_recv);
        if behind && self.chat_rests() {
            // More happened while Made was away than the server keeps. Opening
            // ends the agent, so it waited for the end of the work.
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
        self.open_found_page();
    }

    /// Whether nothing is lost when the chat's agent ends and opens again.
    fn chat_rests(&self) -> bool {
        let waits = |queued: &Queued| *queued.state() == QueuedState::Waiting;
        !self.works()
            && self.conversation().is_some_and(|it| {
                matches!(it.activity(), Activity::Idle(_))
                    && !it.needs_attention()
                    && !it.queue().iter().any(waits)
            })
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
            "The session on {} ended, or another Made has it now.",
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

#[cfg(test)]
mod tests;
