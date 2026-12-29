//! The MCP servers of a conversation, with the agent's own switch for each.

use crate::{ChatError, ServerId, Text};
use serde::{Deserialize, Serialize};

/// What the agent tells about its servers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Servers {
    /// In the agent's own order. Empty when none is configured.
    pub list: Vec<Server>,
    /// `None` where the agent lets nobody turn a server on or off.
    pub switch: Option<Switch>,
    /// Servers whose change it answers: it is from after the agent has done
    /// that. The user goes on waiting for the change of any other.
    pub answers: Vec<ServerId>,
}

/// What turning a server on or off does. It is the agent's own function, and
/// the agent keeps what was chosen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Switch {
    /// How long the agent keeps it, and where it holds.
    pub kept: Kept,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kept {
    /// For all conversations in the folder, until the agent's service
    /// restarts.
    UntilRestart,
    /// For all conversations in the project.
    Project,
    /// For all conversations.
    Everywhere,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Server {
    pub id: ServerId,
    pub name: Text,
    pub state: ServerState,
    /// How many tools it has, when the agent tells.
    pub tools: Option<usize>,
    /// Why it failed, in the agent's words.
    pub error: Option<Text>,
    /// The agent can be asked to connect it again.
    pub can_reconnect: bool,
    /// Its state was chosen after the conversation was opened and holds only
    /// when it is opened again.
    pub after_reopening: bool,
    /// What the user chose and the agent has not confirmed.
    #[serde(skip)]
    pub(crate) changing: Option<bool>,
    #[serde(skip)]
    pub(crate) refused: Option<ChatError>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ServerState {
    /// Turned on; the agent does not tell whether it is connected.
    On,
    Connecting,
    Connected,
    NeedsSignIn,
    Failed,
    Off,
}

impl Server {
    pub fn new(id: impl Into<ServerId>, state: ServerState) -> Self {
        let id = id.into();
        Self {
            name: id.as_str().into(),
            id,
            state,
            tools: None,
            error: None,
            can_reconnect: false,
            after_reopening: false,
            changing: None,
            refused: None,
        }
    }

    /// Whether it is on, or will be when the agent has done what the user
    /// chose.
    pub fn is_on(&self) -> bool {
        self.changing.unwrap_or(self.state != ServerState::Off)
    }

    pub fn is_changing(&self) -> bool {
        self.changing.is_some()
    }

    /// Why the last change did not happen.
    pub fn refused(&self) -> Option<&ChatError> {
        self.refused.as_ref()
    }
}

impl Servers {
    pub fn new(list: Vec<Server>, switch: Option<Switch>) -> Self {
        Self {
            list,
            switch,
            answers: Vec::new(),
        }
    }

    /// How many work, or are on where the agent tells no more.
    pub fn ready(&self) -> usize {
        let ready = |server: &&Server| {
            matches!(server.state, ServerState::Connected | ServerState::On) && server.is_on()
        };
        self.list.iter().filter(ready).count()
    }

    /// What the user waits for goes on until it is answered. Why a change did
    /// not happen stays until the server is another way or the user tries
    /// again.
    pub(crate) fn go_on_from(&mut self, before: &Self) {
        let answers = std::mem::take(&mut self.answers);
        for server in &mut self.list {
            let mut before = before.list.iter();
            let Some(known) = before.find(|known| known.id == server.id) else {
                continue;
            };
            if !answers.contains(&server.id) {
                server.changing = known.changing;
            }
            if known.state == server.state {
                server.refused.clone_from(&known.refused);
            }
        }
    }

    pub(crate) fn get_mut(&mut self, id: &ServerId) -> Option<&mut Server> {
        self.list.iter_mut().find(|server| server.id == *id)
    }
}
