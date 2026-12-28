//! The MCP servers of an agent of this protocol, which has no words for them:
//! each agent says how it is asked.

use serde_json::Value;

use super::{words, Ours, Phase, Session};
use crate::acp::Query;
use crate::watch::refused;
use crate::{ChatError, Kept, Reason, Server, ServerId, ServerState, Servers, Switch, Text};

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
        // One after the other: they may write into the same file.
        self.switches.push_back((query, server, on));
        if self.switches.len() == 1 {
            self.switch_next();
        }
    }

    fn switch_next(&mut self) {
        if let Some((query, server, on)) = self.switches.front().cloned() {
            self.query(query, true, Ours::Server(server, on));
        }
    }

    pub(super) fn servers_told(&mut self, answer: Result<&Value, &Value>) {
        let mut list = answer.ok().and_then(|answer| self.agent.listed(answer));
        if let Some(list) = list
            .as_ref()
            .filter(|_| self.agent.lists_settings() && !self.servers.is_stale())
        {
            // What it does not list was not taken, whatever it answered.
            for (id, on) in std::mem::take(&mut self.switched) {
                let is_so = |server: &Server| (server.state != ServerState::Off) == on;
                let known = list.iter().find(|server| server.id == id);
                if known.is_some_and(|server| !is_so(server)) {
                    let error = Err(Reason::Refused.into());
                    let event = self.servers.changed(id, error);
                    event.into_iter().for_each(|event| self.emit(event));
                }
            }
        }
        let servers = list.take().map(|mut list| {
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
            // Both agents write it into the user's settings.
            let kept = Kept::Everywhere;
            Servers::new(list, Some(Switch { kept }))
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
        self.switches.pop_front();
        self.switch_next();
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
