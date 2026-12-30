//! Taking back messages, restoring them, and branching the conversation, each
//! with the agent's own function and under the agent's own names.
//!
//! Made does none of this itself: it changes no file, keeps no copy and never
//! writes to a stored conversation. A connection asks its agent and then
//! reports what the agent says it did.

use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

use crate::fixed::Words;
use crate::{ChatError, Command, ConversationId, FilePath, ItemId, PointId, Text, UserMessage};

/// What the agent itself offers and lets a client use. The default is an
/// agent that offers nothing.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnFunctions {
    /// They are not part of [`crate::Conversation::commands`]; see
    /// [`crate::Conversation::own_commands`].
    #[serde(with = "crate::fixed::list")]
    pub commands: &'static [OwnCommand],
    /// Pressing Escape twice opens the list of messages, or tells that they
    /// are taken back in the terminal without a [`Self::take_back`], while the
    /// agent does not work and the message field is empty. An Escape that
    /// stopped an answer is not the first of the two.
    pub escape_twice: Option<EscapeTwice>,
    pub take_back: Option<TakingBack>,
    pub branch: Option<Branching>,
    /// Commands that the agent has in its own interface only. The first is the
    /// one that takes back, if [`Self::escape_twice`] is there for it.
    pub only_there: Vec<Text>,
}

/// A command of the agent's own interface that a connection carries out with
/// a function of the agent. It is never sent as text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnCommand {
    pub function: Function,
    /// As typed after `/`.
    #[serde(with = "crate::fixed::words")]
    pub name: Words,
    #[serde(with = "crate::fixed::list")]
    pub aliases: &'static [&'static str],
    /// The name that a branch gets may follow.
    pub takes_name: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Function {
    TakeBack,
    Restore,
    Branch,
    /// Shows the MCP servers.
    Servers,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct EscapeTwice {
    /// The most time between the two. `None` when the agent sets no limit.
    pub within: Option<Duration>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TakingBack {
    /// The command lets the user choose the message in a list and confirm.
    /// Otherwise it acts at once on the last message, and again on the one
    /// before.
    pub chosen: bool,
    pub files: FileRule,
    /// [`crate::Conversation::restore`] works until the next message.
    pub restorable: bool,
    /// The messages come back when the chat closes before the next message.
    pub returns_unsent: bool,
    /// Background commands that still run end with it, and maybe subagents.
    pub ends_commands: bool,
}

/// What happens to files when messages are taken back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FileRule {
    /// They stay as they are.
    Stay,
    /// The user chooses a [`Scope`].
    Chosen(Restored),
    /// They always go back with the messages.
    Always(Restored),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Restored {
    /// What was changed by hand later in such a file is lost for good.
    /// Otherwise it is overwritten too, but restoring brings it back.
    pub loses_later_changes: bool,
    /// What is changed by hand in such a file while messages are taken back
    /// is lost for good when more are taken back or when they are restored.
    pub loses_changes_meanwhile: bool,
    /// Kinds of change that the agent does not cover, or not always.
    #[serde(with = "crate::fixed::list")]
    pub not_covered: &'static [NotCovered],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NotCovered {
    /// Files that only a command in the shell changed.
    Commands,
    Subagents,
    /// Symbolic and hard links.
    Links,
    /// New files over 2 MiB.
    LargeFiles,
    /// Any file outside a Git project, or outside the folder of the
    /// conversation in one.
    OutsideGit,
    /// Files that Git ignores.
    Ignored,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Branching {
    /// A branch may start before a message, see [`Point::can_branch`].
    /// Otherwise it is always the whole conversation.
    pub before_message: bool,
}

/// What is taken back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Scope {
    Both,
    Conversation,
    Files,
}

impl Scope {
    pub(crate) fn conversation(self) -> bool {
        self != Self::Files
    }

    pub(crate) fn files(self) -> bool {
        self != Self::Conversation
    }
}

/// The messages that can be chosen, oldest first.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Points {
    pub points: Vec<Point>,
    /// Older messages exist that are not part of it.
    pub more: bool,
}

/// A message of the user to go back to, which means to before it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Point {
    pub id: PointId,
    /// Its item, when the agent tells which. The item may not be loaded.
    pub item: Option<ItemId>,
    /// The message, or as much of it as the agent tells.
    pub text: Text,
    pub sent: Option<SystemTime>,
    /// What can be taken back here. Without `Conversation` the messages stay,
    /// as with the first message of Claude Code; empty when nothing can.
    pub scopes: Vec<Scope>,
    pub can_branch: bool,
}

/// What taking back would do, asked without changing anything.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Preview {
    /// The files that would change, where the agent tells. An empty list says
    /// that none would.
    pub files: Option<Vec<FilePath>>,
    /// Lines that the files would gain and lose.
    pub lines: Option<(u64, u64)>,
    /// Why the agent cannot restore files here.
    pub refused: Option<ChatError>,
}

/// What became of taking back or restoring, told part by part: one can fail
/// after the other was done.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rewound {
    pub function: Function,
    pub conversation: Part,
    pub files: Part,
    /// The files that the agent says it changed.
    pub changed: Vec<FilePath>,
    /// Files that the agent left as they are although they belong to it.
    pub skipped: usize,
    /// After taking back: the message, for the field. After restoring: the
    /// message that is in the conversation again, to leave the field.
    pub message: Option<UserMessage>,
    /// Why a part is not `Changed`.
    pub error: Option<ChatError>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Part {
    /// Not asked for. It is as it was.
    NotAsked,
    Changed,
    /// Asked for, and as it was before. Without an error there was nothing to
    /// change.
    Unchanged,
    /// Asked for, and the agent did not say what became of it.
    Unknown,
}

impl Rewound {
    /// Nothing changed, because of `error`.
    pub(crate) fn refused(function: Function, scope: Scope, error: ChatError) -> Self {
        Self::failed(function, scope, Part::Unchanged, error)
    }

    pub(crate) fn failed(function: Function, scope: Scope, part: Part, error: ChatError) -> Self {
        let asked = |asked| if asked { part } else { Part::NotAsked };
        Self {
            function,
            conversation: asked(scope.conversation()),
            files: asked(scope.files()),
            changed: Vec::new(),
            skipped: 0,
            message: None,
            error: Some(error),
        }
    }

    /// Everything asked for was done.
    pub fn is_complete(&self) -> bool {
        self.error.is_none()
    }
}

/// A new conversation that begins as a copy. The original is unchanged. The
/// view opens it in a new tab, with the options of this chat.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Branch {
    pub conversation: ConversationId,
    /// For [`crate::Open::branch`] of the new tab, every time that it opens.
    pub of: Option<BranchOf>,
    /// The message before which it begins, for the field of the new tab.
    pub message: Option<UserMessage>,
}

/// The original of a branch that its agent makes only when it opens.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchOf {
    pub conversation: ConversationId,
    /// The last entry that belongs to the branch; all when `None`.
    pub until: Option<Text>,
    pub name: Option<Text>,
}

/// What a text in the message field asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Typed {
    /// An own function of the agent. `name` is what a branch shall be called.
    Own {
        function: Function,
        name: Option<Text>,
    },
    /// The agent has this command, or this form of it, in its own interface
    /// only. The chat says so and offers the terminal.
    OnlyThere,
    /// A message, or a command that the agent offers to the chat.
    Message,
}

impl OwnFunctions {
    /// Own functions come first, as in the agent's interface, then the
    /// commands that the agent `offered`, by name or alias, and those it
    /// knows only in its own interface.
    pub(crate) fn recognize(&self, text: &str, offered: &[Command], only_there: &[Text]) -> Typed {
        let Some(typed) = text.trim().strip_prefix('/') else {
            return Typed::Message;
        };
        let (name, rest) = typed
            .split_once(char::is_whitespace)
            .map_or((typed, ""), |(name, rest)| (name, rest.trim()));
        let own = self
            .commands
            .iter()
            .find(|own| own.name == name || own.aliases.contains(&name));
        if let Some(own) = own {
            return if rest.is_empty() || own.takes_name {
                Typed::Own {
                    function: own.function,
                    name: (!rest.is_empty()).then(|| rest.into()),
                }
            } else {
                Typed::OnlyThere
            };
        }
        let offered = offered.iter().any(|command| {
            command.name.as_str() == name
                || command.aliases.iter().any(|alias| alias.as_str() == name)
        });
        let only_there = !offered
            && (self
                .only_there
                .iter()
                .chain(only_there)
                .any(|only| **only == *name));
        if only_there {
            Typed::OnlyThere
        } else {
            Typed::Message
        }
    }
}
