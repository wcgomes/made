//! What an event changed, so that only that is laid out and drawn again.

use crate::{ItemId, TaskId};

/// The result of [`crate::Conversation::apply`]. Empty when an event repeated
/// what was known or came too late.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Change {
    /// Single items, each named once.
    pub items: Vec<ItemChange>,
    /// Lists that were replaced or got older items.
    pub lists: Vec<ListChange>,
    /// Activity or requests: what the tab's status depends on. Also what the
    /// agent suggests to write next, and whether it shortens the conversation.
    pub status: bool,
    pub requests: bool,
    pub tasks: bool,
    pub options: bool,
    pub commands: bool,
    /// The MCP servers.
    pub servers: bool,
    pub queue: bool,
    /// Identifier, title, directory, version or capabilities.
    pub about: bool,
    /// How much of the model's context is in use, or what was paid.
    pub context: bool,
    /// Taking back, restoring or branching: what can be chosen or restored,
    /// what a preview says, or what became of it.
    pub rewind: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemChange {
    pub id: ItemId,
    /// The list that has it: a subagent's, or the main one.
    pub parent: Option<TaskId>,
    pub what: What,
}

/// Later ones include the earlier: a replaced item may have a new state too.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum What {
    /// Only the state.
    State,
    /// Text was added at the end, from this length in bytes on. For a tool
    /// call it is the output that grew.
    Appended { from: usize },
    /// The content is another. Its revision changed.
    Replaced,
    /// New, at the end of its list.
    Added,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListChange {
    /// `None` for the main list.
    pub parent: Option<TaskId>,
    pub what: ListWhat,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListWhat {
    /// Its items are others. Those that are the same kept their revision.
    /// Replacing the main list also empties those of the subagents.
    Replaced,
    /// This many older items are now before those that were there, and whether
    /// more exist may have changed.
    Older(usize),
}

impl Change {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Adds a later change, for a view that applies several events per frame.
    pub fn merge(&mut self, later: Self) {
        for change in later.items {
            match self.items.iter_mut().find(|known| known.id == change.id) {
                Some(known) => known.what = known.what.and(change.what),
                None => self.items.push(change),
            }
        }
        self.lists.extend(later.lists);
        self.status |= later.status;
        self.requests |= later.requests;
        self.tasks |= later.tasks;
        self.options |= later.options;
        self.commands |= later.commands;
        self.servers |= later.servers;
        self.queue |= later.queue;
        self.about |= later.about;
        self.context |= later.context;
        self.rewind |= later.rewind;
    }
}

impl What {
    fn and(self, later: Self) -> Self {
        match (self, later) {
            (Self::Added, _) | (_, Self::Added) => Self::Added,
            (Self::Replaced, _) | (_, Self::Replaced) => Self::Replaced,
            // The first one has the shortest length.
            (Self::Appended { from }, _) | (_, Self::Appended { from }) => Self::Appended { from },
            (Self::State, Self::State) => Self::State,
        }
    }
}
