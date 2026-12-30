//! The artifacts of the conversation that the terminal of an agent tab shows
//! (CV-17). They are read from what the agent stores, beside the program and
//! without a part in its conversation: when the tab shows a conversation, and
//! again after each answer.

use std::ffi::OsStr;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::Duration;

use eframe::egui::{self, Rect, Ui};
use made_chat::{Conversation, ConversationId, Found, Open};

use super::chat::Chat;
use super::remote_chat::server_path;
use super::{Content, Workbench};
use crate::chat_view::{ChatContext, ChatIntent, ChatView};
use crate::tab_mode::TabMode;
use crate::terminal_view::TerminalPane;

/// How long the agent may take to store the end of its answer.
const STORED: Duration = Duration::from_millis(500);

pub(super) struct Beside {
    id: String,
    chat: Box<Chat>,
    /// It is being read.
    pending: Option<Receiver<Option<Found>>>,
    /// Something new may be in it.
    due: bool,
    worked: bool,
    /// An answer ended here, and what it left running is not known yet.
    unread: bool,
    /// Its interface runs something in the background.
    runs: bool,
}

impl Beside {
    pub(super) fn chat(&mut self) -> &mut Chat {
        &mut self.chat
    }

    pub(super) fn conversation(&self) -> &Conversation {
        &self.chat.conversation
    }

    pub(super) fn view(&self) -> &ChatView {
        &self.chat.view
    }

    pub(super) fn folder(&self) -> PathBuf {
        self.chat.folder.clone()
    }
}

impl Workbench {
    /// Whether the agent that rests in the terminal has work in the background,
    /// or may have: what it wrote last is not read yet.
    pub(super) fn terminal_runs_more(&self) -> bool {
        let beside = self.modes.beside.as_ref();
        beside.is_some_and(|it| it.runs || it.unread)
            && self.terminal.as_ref().is_some_and(TerminalPane::is_running)
    }

    /// What was found of the conversation in the terminal.
    #[doc(hidden)]
    pub fn conversation_beside(&self) -> Option<&Conversation> {
        self.modes.beside.as_ref().map(Beside::conversation)
    }

    /// The chat of the tab becomes what its terminal shows.
    #[cfg(test)]
    pub(super) fn pretend_beside(&mut self) {
        let chat = self.modes.chat.take().unwrap();
        self.modes.mode = TabMode::Terminal;
        self.modes.beside = Some(Beside {
            id: "one".to_owned(),
            chat,
            pending: None,
            due: false,
            worked: false,
            unread: false,
            runs: false,
        });
    }

    /// Follows the conversation in the terminal.
    pub(super) fn step_beside(&mut self) {
        let shows = self.mode() == TabMode::Terminal && self.content() == Content::Terminal;
        let entry = self.chat_entry().filter(|_| shows);
        let look = entry.and_then(|(tui, program, decl)| Some((tui, program, decl.look?)));
        let Some((tui, program, look)) = look else {
            self.modes.beside = None;
            return;
        };
        // Between two conversations, or before the first message.
        let Ok(Some(id)) = self.terminal_conversation(program) else {
            self.modes.beside = None;
            return;
        };
        let works = self.agent_works();
        let folder = self.chat_folder();
        if self.modes.beside.as_ref().is_none_or(|it| it.id != id) {
            self.modes.beside = Some(Beside {
                id: id.clone(),
                chat: Box::new(Chat::of(folder.clone())),
                pending: None,
                due: true,
                worked: works,
                unread: false,
                // As the chat knew it, until it is looked at.
                runs: std::mem::take(&mut self.modes.ran_behind),
            });
        }
        let server = self.is_remote();
        let far = self.server_asker().zip(server_path(&folder));
        let (visible, wake) = (self.visible, self.wake.clone());
        let Some(beside) = self.modes.beside.as_mut() else {
            return;
        };
        beside.due |= beside.worked && !works;
        beside.unread |= beside.due && beside.worked;
        let again = std::mem::replace(&mut beside.worked, works) && !works;
        if let Some(pending) = &beside.pending {
            match pending.try_recv() {
                Err(TryRecvError::Empty) => return,
                Ok(Some(found)) => {
                    beside.runs = found.runs;
                    beside.chat.conversation = Conversation::found(found);
                }
                Ok(None) | Err(TryRecvError::Disconnected) => {}
            }
            beside.pending = None;
            beside.unread &= beside.due;
        }
        // What is on a server is never looked for here.
        if !beside.due || !visible || (server && far.is_none()) {
            return;
        }
        beside.due = false;
        let open = Open {
            program: PathBuf::from(OsStr::new(tui.descriptor().program)),
            arguments: Vec::new(),
            folder,
            environment: Vec::new(),
            conversation: Some(ConversationId::from(id.as_str())),
            branch: None,
            options: Vec::new(),
        };
        let (sender, pending) = mpsc::channel();
        beside.pending = Some(pending);
        // Without a thread the channel ends, and nothing was found.
        let _ = std::thread::Builder::new()
            .name("made-artifacts".to_owned())
            .spawn(move || {
                if again {
                    std::thread::sleep(STORED);
                }
                let found = match (&far, &open.conversation) {
                    (Some((asker, folder)), Some(id)) => asker.find(folder, id),
                    _ => look(&open),
                };
                let _ = sender.send(found);
                wake.wake();
            });
    }

    /// Does something for the panel over the terminal as for that of the chat,
    /// which stays as the user left it.
    pub(super) fn for_beside(&mut self, act: impl FnOnce(&mut Self)) {
        let Some(mut beside) = self.modes.beside.take() else {
            return;
        };
        let chat = self.modes.chat.replace(beside.chat);
        act(self);
        if let Some(own) = std::mem::replace(&mut self.modes.chat, chat) {
            beside.chat = own;
            self.modes.beside = Some(beside);
        }
    }

    /// The panel over the terminal closes on Escape, which the program does
    /// not get.
    pub(crate) fn take_panel_keys(&mut self, ui: &Ui) {
        let Some(beside) = self.modes.beside.as_mut() else {
            return;
        };
        if beside.chat.view.panel().is_none() || egui::Popup::is_any_open(ui.ctx()) {
            return;
        }
        let escape = |input: &mut egui::InputState| {
            input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)
        };
        if self.visible && ui.input_mut(escape) {
            beside.chat.view.close_panel();
            self.focus_terminal_again(ui);
        }
    }

    pub(crate) fn panel_over_terminal(&self) -> Option<Rect> {
        self.modes.beside.as_ref()?.chat.view.panel()
    }

    /// Draws the panel over the terminal in `body`.
    pub(crate) fn panel_over_terminal_ui(&mut self, ui: &mut Ui, body: Rect) {
        let browser = self.browser.is_available();
        let active = self.visible && self.modes.asks_nothing() && self.outside_prompts.is_empty();
        let agent = self.agent_name();
        let folder = self
            .modes
            .beside
            .as_ref()
            .map(|beside| beside.chat.folder.clone());
        let far = folder.as_deref().and_then(|folder| self.chat_files(folder));
        let Some(beside) = self.modes.beside.as_mut() else {
            return;
        };
        let chat = &mut beside.chat;
        if let Some(far) = far {
            chat.view.read_from(far);
        }
        let mut intents: Vec<ChatIntent> = Vec::new();
        let context = ChatContext {
            agent,
            active,
            files: &[],
            files_for: "",
            folder: &chat.folder,
            browser,
            mark: None,
            branch: None,
            image_form: "",
        };
        let closed = chat
            .view
            .show_panel(ui, body, &chat.conversation, &context, &mut intents);
        if closed {
            self.focus_terminal_again(ui);
        }
        if active {
            self.modes.note_beside(intents);
        }
    }

    fn focus_terminal_again(&self, ui: &Ui) {
        let terminal = self.terminal.as_ref();
        if let Some(id) = terminal.and_then(|terminal| terminal.focus_id()) {
            ui.memory_mut(|memory| memory.request_focus(id));
        }
        ui.ctx().request_repaint();
    }
}
