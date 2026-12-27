//! Model, effort and mode, and the commands the agent offers.

use crate::{ChatError, CommandId, Text, ValueId};

/// A setting of the conversation with the values that the agent offers now.
/// One without values is not shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentOption {
    pub kind: OptionKind,
    /// The value in use, also when the user's own configuration chose it.
    /// `None` when the agent does not tell.
    pub current: Option<ValueId>,
    pub values: Vec<OptionValue>,
    /// The agent can change it only as the default of later conversations
    /// too. The control says so before the change.
    pub changes_default: bool,
    pub(crate) changing: Option<ValueId>,
    pub(crate) refused: Option<ChatError>,
}

impl AgentOption {
    pub fn new(kind: OptionKind, current: Option<ValueId>, values: Vec<OptionValue>) -> Self {
        Self {
            kind,
            current,
            values,
            changes_default: false,
            changing: None,
            refused: None,
        }
    }

    pub fn current_value(&self) -> Option<&OptionValue> {
        let current = self.current.as_ref()?;
        self.values.iter().find(|value| value.id == *current)
    }

    /// The value asked for and not yet confirmed by the agent.
    pub fn changing(&self) -> Option<&ValueId> {
        self.changing.as_ref()
    }

    /// Why the last change was refused; `current` is still the earlier value.
    pub fn refused(&self) -> Option<&ChatError> {
        self.refused.as_ref()
    }
}

/// There is at most one option of each kind. An agent with one list for both
/// kinds of mode reports it as `Permission`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OptionKind {
    Model,
    Effort,
    /// How it works, such as planning or building.
    Mode,
    /// What it does without asking.
    Permission,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OptionValue {
    pub id: ValueId,
    pub name: Text,
    pub description: Option<Text>,
    /// In it the agent runs commands without asking: choosing it takes a
    /// confirmation, and it stays marked while in use.
    pub skips_approvals: bool,
}

impl OptionValue {
    pub fn new(id: impl Into<ValueId>, name: impl Into<Text>) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            description: None,
            skips_approvals: false,
        }
    }
}

/// A command or skill that works in the chat.
///
/// A connection leaves out a command that needs the agent's own interface, and
/// one that turns approvals off: that is a value of
/// [`OptionKind::Permission`], where the user is asked first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Command {
    pub id: CommandId,
    pub kind: CommandKind,
    /// As typed after `/`.
    pub name: Text,
    pub description: Text,
    /// What may follow the name.
    pub hint: Option<Text>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandKind {
    Command,
    Skill,
}
