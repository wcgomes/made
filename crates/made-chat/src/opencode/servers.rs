//! The MCP servers as OpenCode tells them. The service has them for a folder
//! and all its conversations.

use std::time::Duration;

use serde_json::Value;

use super::content::str_of;
use super::http::{escape, HttpError};
use super::worker::{Input, Step, Worker};
use crate::watch::refused;
use crate::{ChatError, Kept, Reason, Server, ServerId, ServerState, Servers, Switch, Text};

/// How long a server may take to connect; the service waits for it.
const CONNECT: Duration = Duration::from_secs(60);

impl Worker {
    /// Asks for the servers when it is time to, without waiting for them.
    pub(super) fn look_at_servers(&mut self) -> Step {
        if !self.servers.due() {
            return Ok(());
        }
        let client = self.client()?.clone();
        let path = self.at_folder("/api/mcp");
        let inputs = self.sender.clone();
        let run = std::thread::Builder::new()
            .name("opencode-servers".into())
            .spawn(move || {
                let list = client.get(&path).ok().and_then(|answer| read(&answer));
                let _ = inputs.send(Input::Servers(list));
            });
        if run.is_err() {
            self.servers_told(None);
        }
        Ok(())
    }

    pub(super) fn servers_told(&mut self, servers: Option<Servers>) {
        for event in self.servers.listed(servers) {
            self.emit(event);
        }
    }

    pub(super) fn server_changed(&mut self, event: &Value) {
        let place = str_of(&event["location"], "directory");
        if place.is_none_or(|place| place == self.place) {
            self.servers.sign();
        }
    }

    /// Connects a server, also one that is, or takes it away.
    pub(super) fn connect_server(&mut self, server: ServerId, on: bool) -> Step {
        let verb = if on { "connect" } else { "disconnect" };
        let name = escape(server.as_str());
        let path = self.at_folder(&format!("/api/experimental/mcp/{name}/{verb}"));
        let client = self.client()?.clone();
        let inputs = self.sender.clone();
        let named = server.clone();
        let run = std::thread::Builder::new()
            .name("opencode-server".into())
            .spawn(move || {
                let answer = client.request_within(CONNECT, "POST", &path, None);
                let _ = inputs.send(Input::ServerChanged(named, answer.map(drop)));
            });
        if run.is_err() {
            self.emit(refused(server, &ChatError::from(Reason::Refused)));
        } else {
            self.servers.change(server);
        }
        Ok(())
    }

    pub(super) fn server_answered(&mut self, server: ServerId, answer: Result<(), HttpError>) {
        let answer = answer.map_err(|error| Self::refused(&error));
        if let Some(event) = self.servers.changed(server, answer) {
            self.emit(event);
        }
    }
}

/// `None` when it is no list.
fn read(answer: &Value) -> Option<Servers> {
    let list = answer["data"].as_array()?;
    Some(Servers {
        list: list.iter().filter_map(server).collect(),
        switch: Some(Switch {
            kept: Kept::UntilRestart,
        }),
    })
}

fn server(told: &Value) -> Option<Server> {
    let name = str_of(told, "name").filter(|name| !name.is_empty())?;
    let status = &told["status"];
    let state = match str_of(status, "status")? {
        "connected" => ServerState::Connected,
        "pending" => ServerState::Connecting,
        "needs_auth" => ServerState::NeedsSignIn,
        "failed" => ServerState::Failed,
        "disabled" => ServerState::Off,
        // A new one, which is at least not turned off.
        _ => ServerState::On,
    };
    let mut server = Server::new(name, state);
    server.error = str_of(status, "error")
        .filter(|_| state == ServerState::Failed)
        .map(Text::from);
    server.can_reconnect = state == ServerState::Failed;
    Some(server)
}
