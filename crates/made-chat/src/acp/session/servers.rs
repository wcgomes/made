//! The MCP servers of an agent of this protocol, which has no words for them:
//! each agent says how it is asked.

use serde_json::Value;

use super::{words, Ours, Phase, Session};
use crate::acp::Query;
use crate::watch::refused;
use crate::{ChatError, Kept, Reason, ServerId, ServerState, Servers, Switch, Text};

impl Session {
    /// Asks for the servers when it is time to.
    pub(super) fn look_at_servers(&mut self) {
        if self.servers.due() {
            let query = self.agent.servers(&self.id);
            self.query(query, false, Ours::Servers);
        }
    }

    fn query(&mut self, query: Query, changes: bool, what: Ours) {
        match query {
            Query::Ask(method, params) => drop(self.ask(method, params, what)),
            Query::Run(arguments) => {
                self.sent += 1;
                self.ours.insert(self.sent, what);
                self.beside.run(self.sent, arguments, changes);
            }
        }
    }

    pub(super) fn switch_server(&mut self, server: ServerId, on: bool) {
        let query = self.agent.switch(&self.id, &server, on);
        let Some(query) = query.filter(|_| self.servers.is_told()) else {
            return self.emit(refused(server, &Reason::Refused.into()));
        };
        self.servers.change(server.clone());
        self.query(query, true, Ours::Server(server, on));
    }

    pub(super) fn servers_told(&mut self, answer: Result<&Value, &Value>) {
        let list = answer.ok().and_then(|answer| self.agent.listed(answer));
        let servers = list.map(|mut list| {
            for server in &mut list {
                let Some(on) = self.switched.get(&server.id).copied() else {
                    continue;
                };
                if on == (server.state != ServerState::Off) {
                    self.switched.remove(&server.id);
                    continue;
                }
                // The agent took it for the next time.
                server.state = if on {
                    ServerState::On
                } else {
                    ServerState::Off
                };
                server.tools = None;
                server.error = None;
                server.after_reopening = true;
            }
            Servers {
                list,
                // Both agents write it into the user's settings.
                switch: Some(Switch {
                    kept: Kept::Everywhere,
                }),
            }
        });
        for event in self.servers.listed(servers) {
            self.emit(event);
        }
    }

    pub(super) fn server_switched(
        &mut self,
        server: ServerId,
        on: bool,
        answer: Result<&Value, &Value>,
    ) {
        let answer = match answer {
            Ok(_) => {
                self.switched.insert(server.clone(), on);
                Ok(())
            }
            Err(error) => Err(ChatError::with_detail(Reason::Refused, words(error))),
        };
        if let Some(event) = self.servers.changed(server, answer) {
            self.emit(event);
            // A command that took too long may have done it.
            self.servers.ask();
        }
    }

    /// The agent said that a server changed, and why where it failed.
    pub(super) fn server_changed(&mut self, about: Option<(ServerId, Option<Text>)>) {
        if let Some((server, reason)) = about {
            self.servers.reason(server, reason);
        }
        // It is asked when it is open in any case.
        if matches!(self.phase, Phase::Open) {
            self.servers.sign();
        }
    }

    /// Whether an answer over the limit was about servers. The conversation
    /// does not need it.
    pub(super) fn servers_too_long(&mut self, id: Option<&Value>) -> bool {
        let id = id.and_then(Value::as_u64);
        let is_list = |id: &u64| matches!(self.ours.get(id), Some(Ours::Servers));
        let Some(id) = id.filter(is_list) else {
            return false;
        };
        self.ours.remove(&id);
        self.servers_told(Err(&Value::Null));
        true
    }
}
