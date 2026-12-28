//! What a connection reports.

use crate::{
    AgentOption, Branch, ChatError, Command, ConversationId, FilePath, Item, ItemId, ItemState,
    OptionKind, OwnFunctions, PointId, Points, Preview, PromptId, Request, RequestId, Rewound,
    ServerId, Servers, Task, TaskId, Text,
};

/// A connection reports everything as one of these, in the order in which it
/// happened.
///
/// # What a connection promises
///
/// - **Opening:** [`Event::Opened`] first. Then, for a conversation that
///   exists, `Activity::Loading` and one [`Event::History`] with the newest
///   page, collected before it is sent. Then tasks and requests that are
///   pending, and the activity. A new conversation has no history event. An
///   opening that fails ends with `Activity::Ended` and the reason.
/// - **Settings:** [`Event::Options`] and [`Event::Commands`] always carry the
///   complete list, again whenever it changes, such as the efforts of another
///   model. They may come at any time after `Opened`.
/// - **Servers:** [`Event::Servers`] comes soon after `Opened` where the agent
///   tells about its MCP servers, and again when it changed as far as the
///   agent says so. It always carries the complete list. An
///   `Action::ListServers` brings a list, unless it is the one that is known.
///   A `SwitchServer` or `ReconnectServer` is answered by exactly one
///   [`Event::ServerRefused`] or by a list from after the agent has done
///   it, which names the server in `answers`.
///   Without a way to ask the agent there is no list.
/// - **Times:** an item in a history has [`Item::at`] where the agent keeps
///   it. A live item may leave it out.
/// - **Messages of the user:** the connection reports each as an item of kind
///   `User`, once, whether or not the agent echoes it, directly before
///   [`Event::PromptAccepted`]. After that, exactly one `Activity::Idle` ends
///   the answer to it. A message given during an answer belongs to that
///   answer, unless the agent begins another for it.
/// - **Answers:** an [`Event::Item`] that is `Running`, then [`Event::Append`]
///   for each piece, then the item or [`Event::ItemState`] with its end. Where
///   the agent does not say that a text ended, the next item ends it. Pieces
///   for an unknown or a finished item are ignored.
/// - **Repeating:** an item or task that is known may be reported again in
///   full, for example after a reconnect of a connection with stable
///   identifiers. What is the same changes nothing. An unfinished version of
///   something settled is taken as late and ignored.
/// - **Requests:** each [`Event::Request`] is followed by one
///   [`Event::RequestEnded`], however it ended. The connection keeps its own
///   list of pending requests and refuses an answer for any other with
///   [`crate::Reason::Withdrawn`]. The outcome shows in the item: a refused
///   tool call is `Refused`, and a question or plan has its item from the
///   beginning, with the replies or the state added at the end.
/// - **Unknown content:** an item of kind `Unknown`, or a request of kind
///   `Unknown`, never silence. Messages that carry nothing for the user, such
///   as token counts, are left out.
/// - **Taking back and branching:** listing and a preview change nothing. The
///   connection acts only while the agent does not work, and otherwise reports
///   that nothing changed. When the conversation changed, or may have, it is
///   read again from the agent: [`Event::RequestEnded`] for the requests that
///   went with it, then the main [`Event::History`] and the tasks that still
///   run, and after them exactly one [`Event::Rewound`]. When it cannot be read
///   again, the history says so in a notice or the connection ends.
/// - **The end:** `Activity::Ended` is the last event.
#[derive(Debug, Clone)]
pub enum Event {
    /// The agent answered and the conversation is open.
    Opened(Opened),
    /// The conversation has, or changed to, this identifier.
    Identity(ConversationId),
    Title(Text),
    /// The folder in which the agent works now.
    Directory(FilePath),
    Activity(Activity),
    /// Replaces the list of the main conversation, and with it all subagents,
    /// or the list of one subagent. Oldest first.
    History {
        parent: Option<TaskId>,
        items: Vec<Item>,
        /// Older items exist.
        more: bool,
    },
    /// The answer to `Action::LoadOlder`: goes before the items there are.
    /// Oldest first; known ones are skipped.
    Older {
        parent: Option<TaskId>,
        items: Vec<Item>,
        more: bool,
    },
    /// Adds an item at the end of its list, or updates the one with its
    /// identifier in its place. An empty text leaves what was received.
    Item(Item),
    /// Adds text to an answer, thinking or plan, or output to a tool call.
    Append {
        id: ItemId,
        text: Text,
    },
    ItemState {
        id: ItemId,
        state: ItemState,
    },
    Task(Task),
    /// More output of a background command.
    TaskOutput {
        id: TaskId,
        text: Text,
    },
    Request(Request),
    /// Answered, withdrawn, or out of time.
    RequestEnded(RequestId),
    /// The answer did not reach the agent; the request still waits.
    AnswerRefused {
        request: RequestId,
        error: ChatError,
    },
    PromptAccepted(PromptId),
    PromptRefused {
        prompt: PromptId,
        error: ChatError,
    },
    Options(Vec<AgentOption>),
    /// The earlier value stays.
    OptionRefused {
        option: OptionKind,
        error: ChatError,
    },
    Commands(Vec<Command>),
    /// All MCP servers.
    Servers(Servers),
    /// The answer to a `SwitchServer` or `ReconnectServer` that did not work.
    /// The earlier state stays.
    ServerRefused {
        server: ServerId,
        error: ChatError,
    },
    /// `None` when the agent does not tell, such as after messages were taken
    /// back.
    Context(Option<ContextUse>),
    /// The answer to `Action::ListPoints`.
    Points(Result<Points, ChatError>),
    /// The answer to `Action::Preview`.
    Preview {
        point: PointId,
        preview: Result<Preview, ChatError>,
    },
    /// Whether `Action::Restore` has something to restore. Also for messages
    /// that were taken back in the terminal.
    Restorable(bool),
    /// The answer to `Action::TakeBack` and `Action::Restore`.
    Rewound(Rewound),
    /// The answer to `Action::Branch`.
    Branched(Result<Branch, ChatError>),
}

impl Event {
    /// Whether it may matter for a tab that is not visible.
    pub fn concerns_hidden_tab(&self) -> bool {
        !matches!(
            self,
            Self::History { .. }
                | Self::Older { .. }
                | Self::Item(_)
                | Self::Append { .. }
                | Self::ItemState { .. }
                | Self::Task(_)
                | Self::TaskOutput { .. }
                | Self::Options(_)
                | Self::OptionRefused { .. }
                | Self::Commands(_)
                | Self::Servers(_)
                | Self::ServerRefused { .. }
                | Self::Context(_)
                | Self::Points(_)
                | Self::Preview { .. }
                | Self::Restorable(_)
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opened {
    /// `None` while the agent has not named a new conversation.
    pub conversation: Option<ConversationId>,
    /// Version of the agent, for diagnostics.
    pub version: Option<Text>,
    pub capabilities: Capabilities,
}

/// What the view may offer. What depends on a single thing is a field of that
/// thing, such as [`Task::can_stop`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Capabilities {
    /// `None` when the agent takes no images.
    pub images: Option<ImageLimits>,
    /// The agent accepts a message during an answer.
    pub prompt_during_answer: bool,
    pub own: OwnFunctions,
}

/// Tokens of the model's context, as the agent counts them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContextUse {
    pub used: u64,
    pub total: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageLimits {
    /// Bytes of one encoded image.
    pub bytes: usize,
    pub per_prompt: usize,
    pub media_types: &'static [&'static str],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Activity {
    /// Before `Opened`, and while a lost connection is being restored.
    Connecting,
    /// Earlier messages are on their way.
    Loading,
    Idle(Outcome),
    /// An answer is being produced, or waits for the user.
    Working,
    /// Nothing more comes. The conversation can be opened again.
    Ended(ChatError),
}

/// How the last answer ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// There was none since the conversation was opened.
    None,
    Completed,
    /// By the user, here or in another window.
    Stopped,
    /// With an error, which an item tells.
    Failed,
}
