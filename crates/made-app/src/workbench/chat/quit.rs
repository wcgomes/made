//! What an agent of this computer still does when Made quits goes on without
//! it, where the agent can do that.
//!
//! - A conversation in a service of the agent needs nothing.
//! - A chat whose agent finishes on its own is only left. That agent has nobody
//!   to ask any more, so one that already waits for the user is not left.
//! - Any other conversation goes to the background of its agent. Claude Code
//!   waits there for the user; Grok Build and Antigravity refuse what they would
//!   have to ask about. That interrupts a running command, so the agent is told
//!   to look at what is done.

use std::path::Path;
use std::time::Duration;

use made_chat::{Connection, OptionKind, ValueId};
use made_remote::sessions::SessionProgram;
use made_terminal::PtyProcess;

use super::{Link, Step};
use crate::integrations::{Began, ChatDecl, GoOn, RecordedPermission};
use crate::session_map::SessionActivity;
use crate::tab_mode::{TabMode, CLOSE_LIMIT};
use crate::terminal_view::TerminalPane;
use crate::tui::ResumeSession;
use crate::workbench::Workbench;

/// What the agent is told of.
const CAUSE: &str = "Closing Made";

/// How long an interface has to end by itself. In the middle of a command
/// Claude Code takes about a second, and Antigravity up to two.
const HANGS_UP: Duration = Duration::from_millis(2500);

/// Ends the program in a terminal, and says which permission mode it was in.
/// It writes one down at its end only where that changed since the last one.
fn end_interface(
    mut child: PtyProcess,
    folder: &Path,
    recorded: Option<(RecordedPermission, String)>,
) -> Option<ValueId> {
    let length = |(recorded, id): &(RecordedPermission, String)| (recorded.length)(folder, id);
    let before = recorded.as_ref().and_then(length);
    let ended_itself = child.hang_up(HANGS_UP);
    let _ = child.terminate();
    let (recorded, id) = recorded?;
    let since = |length| (recorded.since)(folder, &id, length);
    let mode = before
        .and_then(since)
        .or_else(|| since(0).filter(|_| ended_itself))
        .unwrap_or_else(|| recorded.strictest.to_owned());
    Some(mode.into())
}

impl Workbench {
    /// Let what works in this tab go on after Made, right before the tab is
    /// shut down. A server does that by itself.
    pub(crate) fn leave_work(&mut self) {
        // Between two processes there is none to go on.
        if self.is_remote() || matches!(self.modes.step, Some(Step::Ending { .. })) {
            return;
        }
        if self.modes.mode == TabMode::Chat && !self.modes.behind {
            self.leave_chat();
        } else {
            self.leave_interface();
        }
    }

    fn leave_chat(&mut self) {
        let Some((_, program, decl)) = self.chat_entry() else {
            return;
        };
        // The agent does not know yet of what a switch brings.
        let hands_over = self.hands_over();
        let brought = self.modes.unfinished.take().filter(|_| hands_over);
        let works = self.agent_works()
            || self.background_tasks().next().is_some()
            || self.modes.carries.is_some()
            || brought.is_some();
        let outlives = self.outlives_chat();
        let folder = self.chat_folder();
        let may_tell = self.may_tell();
        let Some(chat) = self.modes.chat.as_mut().filter(|_| works) else {
            return;
        };
        let Link::Open { connection, .. } = &chat.link else {
            return;
        };
        let mut requests = chat.conversation.requests().iter();
        let asks = requests.any(|request| !request.optional);
        let leaves = !asks && brought.is_none() && connection.can_leave();
        if (outlives || leaves) && may_tell {
            // What waits for the end of the answer goes to the agent now.
            for id in chat.waiting_messages() {
                if let Some(action) = chat.conversation.prompt_now(id) {
                    chat.dispatch(action);
                }
            }
        }
        if outlives {
            return;
        }
        let conversation = chat.id();
        let options = chat.options_in_use();
        let end: Box<dyn FnOnce(Box<dyn Connection>) + Send> = if leaves {
            Box::new(|connection| connection.leave_at_work(CLOSE_LIMIT))
        } else {
            // It goes on with a message of Made.
            let background = decl.background.filter(|_| may_tell);
            let (Some(background), Some(id)) = (background, conversation.clone()) else {
                return;
            };
            let interrupted = self.agent_works() || self.modes.carries.is_some();
            let Some(message) = brought.or_else(|| self.told_to_go_on(interrupted, CAUSE)) else {
                return;
            };
            Box::new(move |connection| {
                connection.close(CLOSE_LIMIT);
                (background.go_on)(GoOn {
                    folder,
                    conversation: id,
                    options,
                    message,
                    began: None,
                });
            })
        };
        let link = self.modes.chat.as_mut().map(|chat| &mut chat.link);
        if let Some(Link::Open { connection, events }) = link.map(std::mem::take) {
            let key = conversation.map(|id| (program, id));
            let shared = &self.modes.shared;
            shared.end(key, self.wake.clone(), move || {
                end(connection);
                // Without its reader the connection would end by itself before.
                drop(events);
            });
        }
    }

    /// Whether the agent may get a message although the user cannot be asked
    /// about its folder any more.
    fn may_tell(&mut self) -> bool {
        let declined = self.modes.chat.as_ref().is_none_or(|chat| chat.declined);
        let folder = self.chat_directory().map(Path::to_path_buf);
        !declined
            && folder.is_some_and(|folder| {
                !matches!(self.untrusted_folder(&folder), None | Some(Ok(Some(_))))
            })
    }

    fn leave_interface(&mut self) {
        // It may only show a session that runs outside the tab.
        let resumed = self.resume.as_ref();
        if resumed.is_some_and(ResumeSession::needs_interface) {
            return;
        }
        let Some((program, decl, conversation)) = self.interface_at_work() else {
            return;
        };
        let Some(background) = decl.background else {
            return;
        };
        let hands_over = self.hands_over();
        let brought = self.modes.unfinished.take().filter(|_| hands_over);
        let interrupted =
            self.chat_entry().is_none() || self.agent_works() || self.modes.carries.is_some();
        let folder = match self.chat_entry() {
            Some(_) => self.chat_folder(),
            None => self
                .session_root()
                .map_or_else(|| self.terminal_cwd.clone(), Path::to_path_buf),
        };
        let Some(message) = brought.or_else(|| self.told_to_go_on(interrupted, CAUSE)) else {
            return;
        };
        let child = self.terminal.as_mut().and_then(TerminalPane::take_child);
        let Some(child) = child else {
            return;
        };
        // What the user started in a shell may have got arguments of its own.
        let launched = self.modes.launched_on;
        let launched = launched.filter(|_| self.chat_entry().is_some());
        let began = launched.map(|at| Began {
            at,
            options: self.modes.carried().cloned().collect(),
        });
        let recorded = background.recorded.map(|it| (it, conversation.clone()));
        let key = Some((program, conversation.clone()));
        let end = move || {
            let mode = end_interface(child, &folder, recorded);
            (background.go_on)(GoOn {
                folder,
                conversation,
                options: Vec::from_iter(mode.map(|mode| (OptionKind::Permission, mode))),
                message,
                began,
            });
        };
        self.modes.shared.end(key, self.wake.clone(), end);
    }

    /// The agent in the terminal and its conversation: the one of the tab, or
    /// one that works in a shell because the user started it there.
    fn interface_at_work(&self) -> Option<(SessionProgram, ChatDecl, String)> {
        if let Some((_, program, decl)) = self.chat_entry() {
            let conversation = if self.modes.behind {
                self.modes.chat.as_ref()?.id()
            } else {
                self.conversation_to_open().ok()?
            };
            return Some((program, decl, conversation?));
        }
        let program = self.shell_agents().find(|program| {
            matches!(
                crate::ui::tab_session_state(self, *program).0,
                Some(SessionActivity::Busy | SessionActivity::Attention)
            )
        })?;
        let mut entries = self.integrations.iter();
        let entry = entries.find(|entry| entry.session_program() == Some(program))?;
        Some((program, entry.chat()?, self.open_session(program)?))
    }
}
