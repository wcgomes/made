//! Why a chat cannot open, go on, or do what was asked.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::fixed::Words;
use crate::Text;

/// A fixed [`Reason`], with the agent's own words where it gave some.
///
/// `Display` and `Debug` show the fixed words only, so an error may be logged.
/// The view shows [`ChatError::detail`] as the agent's words.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatError {
    reason: Reason,
    detail: Option<Text>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Reason {
    /// The installed agent is older than the connection needs.
    TooOld {
        #[serde(with = "crate::fixed::words")]
        needed: Words,
        installed: Text,
    },
    SignedOut,
    /// Another process has the conversation open.
    InUse,
    /// The agent does not have the conversation.
    NotFound,
    /// The agent's program or service could not be started or reached.
    NotStarted,
    /// The agent's process or the connection to it ended.
    Ended,
    /// The agent said something that the connection cannot follow.
    Protocol,
    /// The agent refused what was asked; the conversation goes on.
    Refused,
    /// The request had ended when the answer arrived.
    Withdrawn,
    /// It is a command of the agent's own interface, and nothing was sent.
    NotAMessage,
}

impl ChatError {
    pub fn with_detail(reason: Reason, detail: impl Into<Text>) -> Self {
        Self {
            reason,
            detail: Some(detail.into()),
        }
    }

    pub fn reason(&self) -> &Reason {
        &self.reason
    }

    /// What the agent said about it: content, for the screen only.
    pub fn detail(&self) -> Option<&Text> {
        self.detail.as_ref()
    }
}

impl From<Reason> for ChatError {
    fn from(reason: Reason) -> Self {
        Self {
            reason,
            detail: None,
        }
    }
}

impl fmt::Display for ChatError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self.reason {
            Reason::TooOld { .. } => "the installed agent is too old for the chat",
            Reason::SignedOut => "the agent is not signed in",
            Reason::InUse => "the conversation is in use elsewhere",
            Reason::NotFound => "the agent does not have this conversation",
            Reason::NotStarted => "the agent could not be started",
            Reason::Ended => "the agent has ended",
            Reason::Protocol => "the agent's answer was not understood",
            Reason::Refused => "the agent refused",
            Reason::Withdrawn => "the request had already ended",
            Reason::NotAMessage => {
                "this is a command of the agent's own interface; nothing was sent"
            }
        })
    }
}

impl std::error::Error for ChatError {}
