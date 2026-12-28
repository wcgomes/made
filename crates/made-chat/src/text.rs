//! Strings, paths and identifiers whose `Debug` never shows what they hold.

use std::fmt;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

/// A time as the agents write it into stored conversations.
pub(crate) fn moment(text: &str) -> Option<SystemTime> {
    let time = text.parse::<jiff::Timestamp>().ok()?;
    let since = u64::try_from(time.as_millisecond()).ok()?;
    Some(SystemTime::UNIX_EPOCH + Duration::from_millis(since))
}

/// Text of a conversation. `Debug` prints its length only.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Text(String);

impl Text {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn into_string(self) -> String {
        self.0
    }

    pub(crate) fn push(&mut self, more: &str) {
        self.0.push_str(more);
    }
}

impl Deref for Text {
    type Target = str;
    fn deref(&self) -> &str {
        &self.0
    }
}

impl From<String> for Text {
    fn from(text: String) -> Self {
        Self(text)
    }
}

impl From<&str> for Text {
    fn from(text: &str) -> Self {
        Self(text.to_owned())
    }
}

impl fmt::Debug for Text {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Text(<{} bytes>)", self.0.len())
    }
}

/// A path the agent or the user named. `Debug` prints its length only.
#[derive(Clone, PartialEq, Eq)]
pub struct FilePath(PathBuf);

impl FilePath {
    pub fn as_path(&self) -> &Path {
        &self.0
    }

    pub fn into_path_buf(self) -> PathBuf {
        self.0
    }
}

impl Deref for FilePath {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

impl From<PathBuf> for FilePath {
    fn from(path: PathBuf) -> Self {
        Self(path)
    }
}

impl From<&str> for FilePath {
    fn from(path: &str) -> Self {
        Self(PathBuf::from(path))
    }
}

impl fmt::Debug for FilePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "FilePath(<{} bytes>)", self.0.as_os_str().len())
    }
}

/// Identifiers are cheap to clone. Their `Debug` prints the length only: some
/// agents use a question or a label as its own identifier.
macro_rules! identifier {
    ($($(#[$doc:meta])* $name:ident),+ $(,)?) => {$(
        $(#[$doc])*
        #[derive(Clone, PartialEq, Eq, Hash)]
        pub struct $name(Arc<str>);

        impl $name {
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl From<&str> for $name {
            fn from(id: &str) -> Self {
                Self(Arc::from(id))
            }
        }

        impl From<String> for $name {
            fn from(id: String) -> Self {
                Self(Arc::from(id))
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, concat!(stringify!($name), "(<{} bytes>)"), self.0.len())
            }
        }
    )+};
}

identifier!(
    /// The agent's identifier of the conversation, which either mode opens.
    ConversationId,
    /// An item, unique in the conversation, subagents included. A connection
    /// makes one up where the agent has none.
    ItemId,
    /// A subagent or background command.
    TaskId,
    /// A request, unique as long as the connection lives.
    RequestId,
    /// A choice of a permission or plan.
    ChoiceId,
    /// A question inside a request.
    QuestionId,
    /// An option of a question.
    OptionId,
    /// A message to go back to or to branch at.
    PointId,
    /// A value of a model, effort or mode.
    ValueId,
    /// A provider of models.
    ProviderId,
    /// A command or skill the agent reported.
    CommandId,
    /// An MCP server, as the agent names it.
    ServerId,
);
