//! What a conversation consists of.

use std::fmt;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

use crate::{CommandId, FilePath, ItemId, Mention, Output, Question, Reply, TaskId, Text};

/// One entry of the conversation, or of a subagent's own conversation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Item {
    pub id: ItemId,
    /// The subagent it belongs to; `None` in the main conversation.
    pub parent: Option<TaskId>,
    pub kind: ItemKind,
    pub state: ItemState,
    /// When the user sent it, or when it was finished. `None` while it runs
    /// and where nobody knows.
    pub at: Option<SystemTime>,
    /// How the request that ended with this item was answered.
    pub made: Option<Made>,
    #[serde(skip)]
    pub(crate) revision: u64,
}

/// What gave one part of an answer, as far as the agent tells: an answer that
/// uses tools takes several requests to a model.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Made {
    /// The name of the model.
    pub model: Option<Text>,
    pub effort: Option<Text>,
    /// The tokens that the model wrote, and the time from the request to the
    /// last of them, without that of the tools.
    pub written: Option<(u64, Duration)>,
}

impl Item {
    /// An item of the main conversation.
    pub fn new(id: impl Into<ItemId>, kind: ItemKind, state: ItemState) -> Self {
        Self {
            id: id.into(),
            parent: None,
            kind,
            state,
            at: None,
            made: None,
            revision: 0,
        }
    }

    /// The same item, sent or finished at `at`.
    pub fn at(mut self, at: Option<SystemTime>) -> Self {
        self.at = at;
        self
    }

    /// The same item, in the conversation of a subagent.
    pub fn of(mut self, task: TaskId) -> Self {
        self.parent = Some(task);
        self
    }

    /// Changes when the content was replaced, and never repeats in a
    /// conversation. While it stays, text only grew at its end, so a view may
    /// keep what it laid out and add from the length it knew. The state is not
    /// part of it.
    pub fn revision(&self) -> u64 {
        self.revision
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ItemState {
    /// Text is still arriving, or the tool still works.
    Running,
    Done,
    Failed,
    /// The user refused it.
    Refused,
    /// The answer was stopped or the connection lost before it was finished.
    Interrupted,
}

impl ItemState {
    pub fn is_finished(self) -> bool {
        self != Self::Running
    }

    /// Finished by the agent's word. An interrupted item may go on when the
    /// connection returns; one of these does not.
    pub(crate) fn is_settled(self) -> bool {
        matches!(self, Self::Done | Self::Failed | Self::Refused)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ItemKind {
    User(UserMessage),
    Answer(AnswerText),
    Thinking(Thinking),
    Tool(Box<Tool>),
    Plan(Plan),
    /// A question the agent asked with its own tool, and what was answered.
    Question(QuestionRecord),
    Notice(Notice),
    Unknown(Unknown),
}

/// A message of the user, sent from here, from the terminal or from another
/// window.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserMessage {
    pub text: Text,
    /// The command or skill it ran.
    pub command: Option<CommandId>,
    pub mentions: Vec<Mention>,
    pub images: Vec<Image>,
}

/// Markdown.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnswerText {
    pub text: Text,
    pub images: Vec<Image>,
}

/// Markdown. Empty where the agent says only that it thinks.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Thinking {
    pub text: Text,
}

/// What the agent plans: a list of steps, a document, or both.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    /// Markdown.
    pub text: Text,
    pub steps: Vec<PlanStep>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanStep {
    pub text: Text,
    pub state: StepState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StepState {
    Open,
    Running,
    Done,
    Dropped,
}

/// A question as asked, with the replies once there are some.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionRecord {
    pub questions: Vec<Question>,
    pub replies: Vec<Reply>,
    /// The user did not want to answer.
    pub skipped: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notice {
    pub kind: NoticeKind,
    pub text: Text,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NoticeKind {
    Information,
    Warning,
    Error,
    /// A limit of the user's account or of the model.
    Limit,
    /// The agent shortened the conversation it works from.
    Compaction,
}

/// Something this release does not know. The view shows a plain line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unknown {
    /// The agent's name for it.
    pub name: Text,
}

/// A tool call. An [`crate::Event::Item`] for a known call replaces all of it,
/// except that an empty `output` leaves the output received so far.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tool {
    /// What it does and to what, for the line in plain words.
    pub what: ToolUse,
    /// The agent's own words about this call.
    pub description: Option<Text>,
    /// The complete input as readable text, where `what` does not say it all.
    pub input: Option<Text>,
    pub output: Output,
    pub changes: Vec<FileChange>,
    pub images: Vec<Image>,
    /// Shown without opening the call.
    pub error: Option<Text>,
    pub exit_code: Option<i32>,
    /// The subagent or background command that it started.
    pub task: Option<TaskId>,
}

impl Tool {
    pub fn new(what: ToolUse) -> Self {
        Self {
            what,
            description: None,
            input: None,
            output: Output::default(),
            changes: Vec::new(),
            images: Vec::new(),
            error: None,
            exit_code: None,
            task: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToolUse {
    Command {
        command: Text,
        directory: Option<FilePath>,
    },
    Read(FilePath),
    /// Creates, changes, moves or deletes files; `Tool::changes` has them once
    /// they are known.
    Edit(Vec<FilePath>),
    List(FilePath),
    /// Searches files.
    Search {
        pattern: Text,
        place: Option<FilePath>,
    },
    WebSearch(Text),
    Fetch(Text),
    /// Starts a subagent.
    Delegate(Text),
    Skill(Text),
    /// Any other tool, a server's included, by its name.
    Other(Text),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileChange {
    pub path: FilePath,
    pub kind: FileChangeKind,
    pub diff: Diff,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FileChangeKind {
    Added,
    Modified,
    Deleted,
    Moved { from: FilePath },
}

/// Agents report a change in one of two forms.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Diff {
    /// The hunks of a unified diff, with or without file headers.
    Patch(Text),
    /// The text replaced and its replacement: the whole file or a part of it.
    Texts { before: Text, after: Text },
    /// The agent did not say what changed.
    Unknown,
}

/// An image that the user sent or the agent produced.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Image {
    pub source: ImageSource,
    pub name: Option<Text>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ImageSource {
    /// The encoded file.
    Data {
        media_type: Text,
        #[serde(with = "crate::fixed::bytes")]
        bytes: Arc<[u8]>,
    },
    File(FilePath),
    /// On another server: requested only when the user asks for it.
    Remote(Text),
    /// The agent named an image that it did not deliver, or the conversation
    /// has too many to keep this one.
    Missing,
}

impl fmt::Debug for ImageSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Data { bytes, .. } => write!(f, "Data(<{} bytes>)", bytes.len()),
            Self::File(path) => f.debug_tuple("File").field(path).finish(),
            Self::Remote(address) => f.debug_tuple("Remote").field(address).finish(),
            Self::Missing => f.write_str("Missing"),
        }
    }
}
