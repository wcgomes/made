//! The chat of an agent tab: draws a [`Conversation`] and tells the tab what
//! the user wants. It starts nothing and reads no file by itself.

use std::path::PathBuf;

use eframe::egui::Ui;
use made_chat::{
    Answer, Conversation, Image, OptionKind, Prompt, PromptId, TaskId, Ticket, ValueId,
};

/// What the user did, for the tab to carry out, in order.
#[derive(Debug, Clone, PartialEq)]
pub enum ChatIntent {
    /// A new message. It waits in the conversation's queue when the agent works.
    Send(Prompt),
    /// Sends a waiting message now.
    SendQueued(PromptId),
    /// Takes a waiting message back; the view has put it into the field when
    /// the user wanted to edit it.
    RemoveQueued(PromptId),
    Stop,
    Answer {
        ticket: Ticket,
        answer: Answer,
    },
    SetOption {
        option: OptionKind,
        value: ValueId,
    },
    StopTask(TaskId),
    FollowTask {
        task: TaskId,
        open: bool,
    },
    LoadOlder {
        parent: Option<TaskId>,
    },
    /// The user typed after `@`. The answer goes into [`ChatContext::files`].
    FindFiles(String),
    /// A paste chord. The tab reads the clipboard and calls
    /// [`ChatView::attach_image`] or [`ChatView::insert_text`].
    Paste,
    OpenLink(String),
    /// Shows a file in Made, at a line when one is given.
    OpenFile {
        path: PathBuf,
        line: Option<u32>,
    },
    /// Shows an HTML page in the browser of the tab.
    OpenPage(PathBuf),
    /// Loads one remote image that the user asked to see.
    LoadImage(String),
    /// From a state that the chat cannot help with, such as a missing sign-in.
    UseTerminal,
    /// Opens a conversation that ended again, in the chat.
    Reopen,
}

/// What the view needs besides the conversation.
pub struct ChatContext<'a> {
    /// Name of the agent, for texts such as the one of an empty chat.
    pub agent: &'static str,
    /// The tab is on screen and may take the keyboard.
    pub active: bool,
    /// Files for the latest `FindFiles`, best first, relative to the folder.
    pub files: &'a [PathBuf],
    /// The query that `files` answers.
    pub files_for: &'a str,
}

/// State of the view of one tab: what is typed, attached, open and scrolled.
#[derive(Default)]
pub struct ChatView {}

impl ChatView {
    /// Draws the chat into the whole of `ui`.
    pub fn show(
        &mut self,
        _ui: &mut Ui,
        _conversation: &Conversation,
        _context: &ChatContext<'_>,
    ) -> Vec<ChatIntent> {
        Vec::new()
    }

    /// Puts text into the message field at the cursor.
    pub fn insert_text(&mut self, _text: &str) {}

    /// Puts a reference to a file into the message field at the cursor.
    pub fn insert_file(&mut self, _path: PathBuf) {}

    pub fn attach_image(&mut self, _image: Image) {}

    /// Typed text or attachments that closing the chat would lose.
    pub fn has_draft(&self) -> bool {
        false
    }

    /// Gives the keyboard to the message field in the next frame.
    pub fn focus(&mut self) {}
}
