//! Subagents and background commands.

use std::time::SystemTime;

use serde::{Deserialize, Serialize};

use crate::{Output, TaskId, Text};

/// Work that the conversation started and that has a life of its own.
///
/// The steps of a subagent are the items whose `parent` is its identifier. An
/// [`crate::Event::Task`] for a known task replaces all of it, except that an
/// empty `output` and a missing `prompt`, `result`, `started`, `name`, `model` or
/// `effort` leave what was received.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Task {
    pub id: TaskId,
    /// The subagent that started it; `None` for the main agent.
    pub parent: Option<TaskId>,
    pub kind: TaskKind,
    /// How the agent calls a subagent, such as the name of its definition.
    pub name: Option<Text>,
    /// The model and the effort of a subagent, only as the agent tells them.
    pub model: Option<Text>,
    pub effort: Option<Text>,
    /// The agent that started it goes on meanwhile. `false` also when the
    /// agent does not tell.
    pub background: bool,
    pub description: Text,
    /// What a subagent was told to do.
    pub prompt: Option<Text>,
    /// What a subagent reported at its end.
    pub result: Option<Text>,
    /// Output of a background command.
    pub output: Output,
    pub state: TaskState,
    pub started: Option<SystemTime>,
    pub ended: Option<SystemTime>,
    /// The agent lets a client stop it. Without this no stop control shows.
    pub can_stop: bool,
    /// The agent lets the user write to this subagent itself. Without this it
    /// has no message field.
    pub takes_messages: bool,
}

impl Task {
    pub fn new(id: impl Into<TaskId>, kind: TaskKind, description: impl Into<Text>) -> Self {
        Self {
            id: id.into(),
            parent: None,
            kind,
            name: None,
            model: None,
            effort: None,
            background: false,
            description: description.into(),
            prompt: None,
            result: None,
            output: Output::default(),
            state: TaskState::Running,
            started: None,
            ended: None,
            can_stop: false,
            takes_messages: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TaskKind {
    Subagent,
    /// A background command, with its text.
    Command(Text),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TaskState {
    Running,
    Done,
    Failed,
    Stopped,
    /// The connection ended while it ran. It may turn out to run on.
    Lost,
}

impl TaskState {
    /// Finished by the agent's word.
    pub(crate) fn is_settled(self) -> bool {
        matches!(self, Self::Done | Self::Failed | Self::Stopped)
    }
}
