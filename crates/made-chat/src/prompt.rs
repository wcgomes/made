//! Messages of the user on their way to the agent.

use std::ops::Range;

use serde::{Deserialize, Serialize};

use crate::{ChatError, CommandId, FilePath, Image, Text};

/// A message as the user wrote it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Prompt {
    /// With `command`, what follows the command's name. Without, the whole
    /// message, which reaches the agent as text even when it begins with `/`
    /// or `!`.
    pub text: Text,
    /// A command or skill that the user chose from the list or wrote as the
    /// list has it.
    pub command: Option<CommandId>,
    pub mentions: Vec<Mention>,
    pub images: Vec<Image>,
}

/// A file or folder that the message refers to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mention {
    /// Absolute.
    pub path: FilePath,
    pub folder: bool,
    /// Where the text names it, in bytes, the `@` included.
    pub at: Range<usize>,
}

/// Made's own identifier of a message in the queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PromptId(pub(crate) u64);

impl PromptId {
    /// Unique in the conversation as long as it is open.
    pub fn number(self) -> u64 {
        self.0
    }
}

/// A message that the agent has not accepted yet.
#[derive(Debug, Clone)]
pub struct Queued {
    pub(crate) id: PromptId,
    pub(crate) prompt: Prompt,
    pub(crate) state: QueuedState,
}

impl Queued {
    pub fn id(&self) -> PromptId {
        self.id
    }

    pub fn prompt(&self) -> &Prompt {
        &self.prompt
    }

    pub fn state(&self) -> &QueuedState {
        &self.state
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueuedState {
    /// Goes when the answer ends.
    Waiting,
    /// Kept for the user to send or remove, because the answer before it was
    /// stopped or failed.
    Held,
    /// Given to the connection, not yet accepted.
    Sending,
    /// Not accepted. Kept like a held one.
    Refused(ChatError),
}
