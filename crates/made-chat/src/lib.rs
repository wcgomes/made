//! The chat of an agent tab without its drawing: the conversation model, the
//! interface that every agent connection implements, and a scripted fake.
//!
//! # How the parts work together
//!
//! 1. The owner (the tab) keeps a [`Conversation`] and calls the `open`
//!    function of the agent's connection with an [`Open`], the sending half of
//!    a channel and a [`Waker`].
//! 2. The connection turns what its agent says into [`Event`]s and puts them
//!    in the channel through an [`Outlet`]. [`Event`] lists the order and the
//!    promises a connection keeps.
//! 3. The owner takes the events from the channel and gives each to
//!    [`Conversation::apply`], which returns a [`Change`]: what to draw again.
//! 4. The view reads the conversation. For what the user does it calls a
//!    method such as [`Conversation::answer`] or
//!    [`Conversation::next_prompt`]. These return an [`Action`] only when the
//!    action is allowed at that moment, and [`Conversation::dispatch`] gives
//!    it to the connection.
//!
//! The model holds no thread, clock or lock, and knows no agent.
//!
//! # Content stays out of diagnostics
//!
//! `Debug` of every type here prints kinds and lengths, never text, paths,
//! identifiers or image bytes, and [`ChatError`] displays fixed words. Code
//! that adds a type with content uses [`Text`] and [`FilePath`] to keep that.
//! The types do hold content as the agent sent it: the view escapes control
//! and direction-changing characters when it draws.

#![forbid(unsafe_code)]

pub mod acp;
mod change;
pub mod claude;
pub mod codex;
mod connection;
mod conversation;
mod error;
mod event;
pub mod fake;
mod fixed;
mod item;
mod items;
mod look;
pub mod opencode;
mod options;
mod output;
mod process;
mod prompt;
mod request;
mod rewind;
mod servers;
mod task;
mod text;
mod usage;
mod watch;
pub mod wire;

pub use acp::{antigravity, grok};
pub use change::{Change, ItemChange, ListChange, ListWhat, What};
pub use connection::{Action, Connection, Open, Outlet, Wake, Waker};
pub use conversation::{AnswerError, Asked, Conversation, Earlier, Older};
pub use error::{ChatError, Reason};
pub use event::{
    Activity, CacheUse, Capabilities, ContextPart, ContextUse, Cost, Event, ImageLimits, Opened,
    Outcome,
};
pub use item::{
    AnswerText, Diff, FileChange, FileChangeKind, Image, ImageSource, Item, ItemKind, ItemState,
    Made, Notice, NoticeKind, Plan, PlanStep, QuestionRecord, StepState, Thinking, Tool, ToolUse,
    Unknown, UserMessage,
};
pub use items::MAX_IMAGES;
pub use look::{may_name_file, Found};
pub use options::{
    AgentOption, Command, CommandKind, Maker, ModelFacts, OptionKind, OptionValue, Price, Provider,
};
pub use output::{Output, MAX_OUTPUT};
pub use prompt::{Mention, Prompt, PromptId, Queued, QueuedState};
pub use request::{
    Access, Answer, Choice, Cover, Effect, Incomplete, Lasts, Permission, PlanApproval, Question,
    QuestionOption, Questions, Reply, Request, RequestKind, Subject, Ticket, Written,
};
pub use rewind::{
    Branch, BranchOf, Branching, EscapeTwice, FileRule, Function, NotCovered, OwnCommand,
    OwnFunctions, Part, Point, Points, Preview, Restored, Rewound, Scope, TakingBack, Typed,
};
pub use servers::{Kept, Server, ServerState, Servers, Switch};
pub use task::{Task, TaskKind, TaskState};
pub use text::{
    ChoiceId, CommandId, ConversationId, FilePath, ItemId, OptionId, PointId, ProviderId,
    QuestionId, RequestId, ServerId, TaskId, Text, ValueId,
};
pub use usage::{ProviderUsage, UsageBalance, UsageBilling, UsageWindow};
