//! The interface between a tab and the connection to its agent.

use std::ffi::OsString;
use std::fmt;
use std::path::PathBuf;
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::Duration;

use crate::{
    Answer, ChatError, ConversationId, Event, OptionKind, Prompt, PromptId, RequestId, TaskId,
    ValueId,
};

/// The connection to one conversation of one agent.
///
/// Each agent has one function
/// `fn open(Open, Sender<Event>, Waker) -> Result<Box<dyn Connection>, ChatError>`.
/// It returns without waiting for the agent: an error is what is known at
/// once, such as a missing program, and all else arrives as events, a failed
/// opening included. What the agent can do comes with [`Event::Opened`].
pub trait Connection: Send {
    /// Hands over an action without waiting for its effect, which arrives as
    /// events. An error means that the action did not reach the agent.
    ///
    /// Callers use [`crate::Conversation::dispatch`], which puts a refused
    /// action back.
    fn send(&self, action: Action) -> Result<(), ChatError>;

    /// Ends the connection in the agent's own way, and after `limit` by force,
    /// with the processes that it and the agent started. It returns when they
    /// have ended, so it is called on a worker thread. A pending request is
    /// not answered by it, least of all approved.
    ///
    /// Dropping a connection without closing it ends its processes at once.
    fn close(self: Box<Self>, limit: Duration);
}

/// What the user asks of the agent. The conversation makes them; see its
/// methods.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// A message, or a command or skill with what follows it.
    Prompt {
        id: PromptId,
        prompt: Prompt,
    },
    Answer {
        request: RequestId,
        answer: Answer,
    },
    /// Stops the answer. Background tasks go on.
    Stop,
    SetOption {
        option: OptionKind,
        value: ValueId,
    },
    StopTask(TaskId),
    /// Asks for the items before the oldest one of a list.
    LoadOlder {
        parent: Option<TaskId>,
    },
    /// The user opened or left a task. While it is open, the connection
    /// reports its steps or output as they come, where that costs something,
    /// such as reading a file or another session. It ignores this where they
    /// come anyway.
    Follow {
        task: TaskId,
        open: bool,
    },
}

/// What a connection starts from. The caller has checked `conversation` as it
/// does before an identifier reaches a command line.
///
/// `Debug` prints no values: arguments and environment may hold credentials.
#[derive(Clone)]
pub struct Open {
    /// The agent's program, as the direct launch of its integration finds it.
    pub program: PathBuf,
    /// Arguments that the integration adds to every launch, such as the folder
    /// of Made's plugin.
    pub arguments: Vec<OsString>,
    pub folder: PathBuf,
    /// Variables that the integration adds for a direct launch.
    pub environment: Vec<(OsString, OsString)>,
    /// `None` begins a new conversation.
    pub conversation: Option<ConversationId>,
    /// The values in use before a switch of modes, to be kept. What is missing
    /// stays as the user configured the agent.
    pub options: Vec<(OptionKind, ValueId)>,
}

impl fmt::Debug for Open {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Open")
            .field("arguments", &self.arguments.len())
            .field("environment", &self.environment.len())
            .field("conversation", &self.conversation)
            .field("options", &self.options)
            .finish_non_exhaustive()
    }
}

/// Called right after an event is queued, so that the owner can sleep until
/// there is something to take. It is cheap, does not block, and is never
/// called while a lock is held.
pub type Waker = Arc<dyn Fn(Wake) + Send + Sync>;

/// Why the owner is woken. A hidden tab needs a frame for `Status` only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wake {
    Content,
    Status,
}

/// The sending side of a connection: the channel and the waker together.
#[derive(Clone)]
pub struct Outlet {
    events: Sender<Event>,
    waker: Waker,
}

impl Outlet {
    pub fn new(events: Sender<Event>, waker: Waker) -> Self {
        Self { events, waker }
    }

    /// Queues an event and wakes the owner. False when the owner is gone and
    /// the connection may end.
    pub fn send(&self, event: Event) -> bool {
        let wake = if event.concerns_hidden_tab() {
            Wake::Status
        } else {
            Wake::Content
        };
        let sent = self.events.send(event).is_ok();
        if sent {
            (self.waker)(wake);
        }
        sent
    }
}
