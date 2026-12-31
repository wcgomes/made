//! What a connection reports.

use std::collections::VecDeque;

use crate::items::images_mut;
use crate::{
    AgentOption, Branch, ChatError, Command, ConversationId, FilePath, Image, Item, ItemId,
    ItemState, Made, OptionKind, OwnFunctions, PointId, Points, Preview, Prompt, PromptId, Request,
    RequestId, Rewound, ServerId, Servers, Task, TaskId, Text,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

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
/// - **Settings:** [`Event::Options`], [`Event::Commands`] and
///   [`Event::OnlyThere`] always carry the complete list, again whenever it
///   changes, such as the efforts of another model. They may come at any time
///   after `Opened`.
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
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Event {
    /// The agent answered and the conversation is open.
    Opened(Opened),
    /// The conversation has, or changed to, this identifier.
    Identity(ConversationId),
    /// Its name. Empty when it has none any more.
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
    /// The answer to `Action::LookBack`: the items of the main conversation that
    /// may name a file or have an image, without the rest of them. Oldest
    /// first; loaded ones may be among them.
    Earlier {
        items: VecDeque<Item>,
        /// Nothing before them was left out.
        whole: bool,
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
    /// Tells more of an item of the main conversation.
    Made {
        id: ItemId,
        made: Made,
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
    /// A message that another view gave to the connection, for the
    /// conversation or a task. The agent has not accepted it yet, or refused
    /// it. Only [`crate::Conversation::replay`] tells it.
    Given {
        task: Option<TaskId>,
        id: PromptId,
        prompt: Prompt,
        refused: Option<ChatError>,
    },
    Options(Vec<AgentOption>),
    /// The earlier value stays.
    OptionRefused {
        option: OptionKind,
        error: ChatError,
    },
    Commands(Vec<Command>),
    /// Commands the agent has only in its own interface, as typed after `/`.
    /// Never listed as commands that work in the chat; typing one offers the
    /// terminal instead of sending it to the model.
    OnlyThere(Vec<Text>),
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
    ProviderUsage(Option<crate::ProviderUsage>),
    /// What the conversation has cost so far.
    Cost(Cost),
    /// The agent began to shorten the conversation it works from, or ended.
    Compacting(bool),
    /// What the user may want to write next, told after an answer. It is
    /// forgotten once the next message is taken.
    Suggestion(Text),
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
    /// Every image that it holds, in a fixed order, for a sender that has a
    /// better way for their bytes than text.
    pub fn images_mut(&mut self) -> Vec<&mut Image> {
        match self {
            Self::History { items, .. } | Self::Older { items, .. } => items
                .iter_mut()
                .flat_map(|item| images_mut(&mut item.kind))
                .collect(),
            Self::Earlier { items, .. } => items
                .iter_mut()
                .flat_map(|item| images_mut(&mut item.kind))
                .collect(),
            Self::Item(item) => images_mut(&mut item.kind).iter_mut().collect(),
            Self::Rewound(Rewound {
                message: Some(message),
                ..
            })
            | Self::Branched(Ok(Branch {
                message: Some(message),
                ..
            })) => message.images.iter_mut().collect(),
            Self::Given { prompt, .. } => prompt.images.iter_mut().collect(),
            _ => Vec::new(),
        }
    }

    /// Whether it may matter for a tab that is not visible.
    pub fn concerns_hidden_tab(&self) -> bool {
        !matches!(
            self,
            Self::History { .. }
                | Self::Older { .. }
                | Self::Earlier { .. }
                | Self::Item(_)
                | Self::Append { .. }
                | Self::ItemState { .. }
                | Self::Task(_)
                | Self::TaskOutput { .. }
                | Self::Options(_)
                | Self::OptionRefused { .. }
                | Self::Commands(_)
                | Self::OnlyThere(_)
                | Self::Servers(_)
                | Self::ServerRefused { .. }
                | Self::Context(_)
                | Self::ProviderUsage(_)
                | Self::Points(_)
                | Self::Preview { .. }
                | Self::Restorable(_)
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Opened {
    /// `None` while the agent has not named a new conversation.
    pub conversation: Option<ConversationId>,
    /// Version of the agent, for diagnostics.
    pub version: Option<Text>,
    pub capabilities: Capabilities,
}

/// What the view may offer. What depends on a single thing is a field of that
/// thing, such as [`Task::can_stop`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capabilities {
    /// `None` when the agent takes no images.
    pub images: Option<ImageLimits>,
    /// The agent accepts a message during an answer.
    pub prompt_during_answer: bool,
    pub own: OwnFunctions,
}

/// Tokens of the model's context, as the agent counts them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextUse {
    pub used: u64,
    pub total: u64,
    /// What the used ones are, in the agent's order. Empty when it does not
    /// tell.
    pub parts: Vec<ContextPart>,
    pub cache: Option<CacheUse>,
}

/// What of the input of the last request the provider had in its cache.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CacheUse {
    pub read: u64,
    pub written: u64,
    /// All of it: read, written and new.
    pub input: u64,
}

impl CacheUse {
    /// `None` where nothing was read or written: not every model has one, and
    /// some agents then tell zeros.
    pub(crate) fn of(read: &Value, written: &Value, input: Option<u64>) -> Option<Self> {
        let count = |told: &Value| told.as_u64().unwrap_or(0);
        let (read, written) = (count(read), count(written));
        let input = input?.max(read.saturating_add(written));
        (read > 0 || written > 0).then_some(Self {
            read,
            written,
            input,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextPart {
    pub name: Text,
    pub tokens: u64,
}

impl ContextPart {
    /// The parts that have a count, of names and counts.
    pub(crate) fn list<const N: usize>(parts: [(&str, Option<u64>); N]) -> Vec<Self> {
        let parts = parts.into_iter().filter_map(|(name, tokens)| {
            Some(Self {
                name: name.into(),
                tokens: tokens.filter(|tokens| *tokens > 0)?,
            })
        });
        parts.collect()
    }
}

/// What a conversation cost, as the agent counts it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cost {
    /// In millionths of a US dollar.
    pub millionths: u64,
    /// The agent reckons with list prices: a plan may cost something else.
    pub estimate: bool,
}

impl Cost {
    /// `None` for no cost, which an agent also tells when it does not know.
    pub(crate) fn of(dollars: f64, estimate: bool) -> Option<Self> {
        let millionths = (dollars * 1e6).round();
        (1.0..1e15).contains(&millionths).then_some(Self {
            millionths: millionths as u64,
            estimate,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageLimits {
    /// Bytes of one encoded image.
    pub bytes: usize,
    pub per_prompt: usize,
    #[serde(with = "crate::fixed::list")]
    pub media_types: &'static [&'static str],
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Outcome {
    /// There was none since the conversation was opened.
    None,
    Completed,
    /// By the user, here or in another window.
    Stopped,
    /// With an error, which an item tells.
    Failed,
}
