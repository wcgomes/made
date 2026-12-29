//! What the agent asks the user, and the user's answers.

use crate::fixed::Words;
use crate::{
    ChoiceId, FileChange, FilePath, ItemId, OptionId, QuestionId, RequestId, TaskId, Text,
};
use serde::{Deserialize, Serialize};

/// A permission, question or plan that waits for the user.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Request {
    pub id: RequestId,
    /// The subagent that asks; `None` for the main agent.
    pub task: Option<TaskId>,
    /// The tool call or question it is about, when it is an item.
    pub item: Option<ItemId>,
    /// The agent goes on without the answer, as Codex does with its questions.
    pub optional: bool,
    pub kind: RequestKind,
    #[serde(skip)]
    pub(crate) ticket: u64,
}

impl Request {
    pub fn new(id: impl Into<RequestId>, kind: RequestKind) -> Self {
        Self {
            id: id.into(),
            task: None,
            item: None,
            optional: false,
            kind,
            ticket: 0,
        }
    }

    /// Names this request as it is shown now. An answer carries it, so that a
    /// press meant for one request never answers another: not a changed one,
    /// and not one of a later connection that has the same identifier.
    pub fn ticket(&self) -> Ticket {
        Ticket(self.ticket)
    }

    /// The choices to offer. A request that did not arrive completely, or of
    /// an unknown kind, offers none that allows anything.
    pub fn choices(&self) -> impl Iterator<Item = &Choice> {
        let (choices, complete): (&[Choice], bool) = match &self.kind {
            RequestKind::Permission(asked) => (&asked.choices, asked.incomplete.is_none()),
            RequestKind::Plan(plan) => (&plan.choices, plan.incomplete.is_none()),
            RequestKind::Unknown { choices, .. } => (choices, false),
            RequestKind::Questions(_) => (&[], false),
        };
        choices
            .iter()
            .filter(move |choice| complete || choice.effect != Effect::Allow)
    }

    pub(crate) fn same_as(&self, other: &Self) -> bool {
        self.id == other.id
            && self.task == other.task
            && self.item == other.item
            && self.optional == other.optional
            && self.kind == other.kind
    }

    /// Whether the request offers `answer`.
    pub(crate) fn offers(&self, answer: &Answer) -> bool {
        match answer {
            Answer::Choice { choice, reason } => self
                .choices()
                .any(|offered| offered.id == *choice && (offered.takes_reason || reason.is_none())),
            Answer::Replies(replies) => match &self.kind {
                RequestKind::Questions(asked) => asked.accepts(replies),
                _ => false,
            },
            Answer::Skip => {
                matches!(&self.kind, RequestKind::Questions(asked) if asked.can_skip)
            }
        }
    }
}

/// See [`Request::ticket`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Ticket(pub(crate) u64);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RequestKind {
    Permission(Permission),
    Questions(Questions),
    Plan(PlanApproval),
    /// A request this release does not know. The view names it and leads to
    /// the terminal; only choices that refuse are offered.
    Unknown {
        name: Text,
        choices: Vec<Choice>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Permission {
    /// Everything that is asked for, complete and unchanged.
    pub subjects: Vec<Subject>,
    /// What the agent wrote about it. Shown apart and marked as its words.
    pub reason: Option<Text>,
    /// Set when the connection does not have all of the content.
    pub incomplete: Option<Incomplete>,
    /// Allowing once and refusing, and those further ones that came with the
    /// request. Never one that the agent did not send.
    pub choices: Vec<Choice>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Subject {
    Command {
        command: Text,
        directory: Option<FilePath>,
    },
    Changes(Vec<FileChange>),
    Files {
        access: Access,
        paths: Vec<FilePath>,
    },
    /// A host or a complete address.
    Address(Text),
    Tool {
        name: Text,
        input: Text,
    },
    /// Anything else, with English words for what it is.
    Other {
        #[serde(with = "crate::fixed::words")]
        label: Words,
        content: Text,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Access {
    Read,
    Write,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Incomplete {
    /// The agent did not send the content.
    Missing,
    /// The agent shortened it.
    Cut,
    /// It exceeds a limit of Made.
    TooLarge,
}

/// One way to decide. The view makes its words from the fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    pub id: ChoiceId,
    pub effect: Effect,
    pub lasts: Lasts,
    /// What it covers beyond this request; empty when it covers just that.
    pub covers: Vec<Cover>,
    /// Where a lasting choice is kept, in English words, such as "your user
    /// settings".
    pub stored: Option<Text>,
    /// The agent's own words for it, when the fields do not say it all.
    pub label: Option<Text>,
    /// The user may say why.
    pub takes_reason: bool,
}

impl Choice {
    pub fn new(id: impl Into<ChoiceId>, effect: Effect, lasts: Lasts) -> Self {
        Self {
            id: id.into(),
            effect,
            lasts,
            covers: Vec::new(),
            stored: None,
            label: None,
            takes_reason: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Effect {
    Allow,
    /// The agent goes on, knowing that it was refused.
    Refuse,
    /// Refuses and stops the answer.
    RefuseAndStop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Lasts {
    Once,
    /// Until the conversation is closed.
    Conversation,
    /// Until the user removes it.
    Always,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Cover {
    /// A rule in the agent's own form, such as a command's beginning.
    Rule(Text),
    Folder(FilePath),
    Host(Text),
    /// The conversation changes to this mode.
    Mode {
        name: Text,
        skips_approvals: bool,
    },
}

/// A plan submitted for approval.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanApproval {
    /// Markdown.
    pub text: Text,
    pub incomplete: Option<Incomplete>,
    pub choices: Vec<Choice>,
}

/// Questions that are answered together.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Questions {
    /// What the agent says before them.
    pub text: Option<Text>,
    pub questions: Vec<Question>,
    /// The agent accepts that the user does not answer.
    pub can_skip: bool,
}

impl Questions {
    fn accepts(&self, replies: &[Reply]) -> bool {
        let once = replies.iter().enumerate().all(|(index, reply)| {
            replies[..index]
                .iter()
                .all(|earlier| earlier.question != reply.question)
        });
        let known = replies.iter().all(|reply| {
            self.questions
                .iter()
                .any(|question| question.id == reply.question && question.accepts(reply))
        });
        let complete = self.questions.iter().all(|question| {
            !question.required
                || replies
                    .iter()
                    .any(|reply| reply.question == question.id && !reply.is_empty())
        });
        once && known && complete
    }
}

/// One question. A yes-or-no question has two options.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Question {
    pub id: QuestionId,
    /// A short title.
    pub header: Option<Text>,
    pub text: Text,
    pub options: Vec<QuestionOption>,
    /// Several options may be chosen.
    pub multiple: bool,
    pub written: Written,
    pub required: bool,
}

impl Question {
    /// A required question with one choice and no answer in own words.
    pub fn new(
        id: impl Into<QuestionId>,
        text: impl Into<Text>,
        options: Vec<QuestionOption>,
    ) -> Self {
        Self {
            id: id.into(),
            header: None,
            text: text.into(),
            options,
            multiple: false,
            written: Written::No,
            required: true,
        }
    }

    fn accepts(&self, reply: &Reply) -> bool {
        (self.multiple || reply.selected.len() <= 1)
            && (self.written != Written::No || reply.written.is_none())
            && reply
                .selected
                .iter()
                .all(|chosen| self.options.iter().any(|option| option.id == *chosen))
    }
}

/// Whether the user may answer in own words, and in which kind of field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Written {
    No,
    Text,
    Number,
    /// Hidden while typed, and not kept in the conversation.
    Secret,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionOption {
    pub id: OptionId,
    pub label: Text,
    pub description: Option<Text>,
}

impl QuestionOption {
    pub fn new(id: impl Into<OptionId>, label: impl Into<Text>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            description: None,
        }
    }
}

/// What the user decided about a request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Answer {
    /// For a permission, a plan or an unknown request.
    Choice {
        choice: ChoiceId,
        reason: Option<Text>,
    },
    /// For questions. One without a reply was left open.
    Replies(Vec<Reply>),
    /// The user does not answer the questions.
    Skip,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reply {
    pub question: QuestionId,
    pub selected: Vec<OptionId>,
    pub written: Option<Text>,
}

impl Reply {
    fn is_empty(&self) -> bool {
        self.selected.is_empty() && self.written.as_ref().is_none_or(|text| text.is_empty())
    }
}
