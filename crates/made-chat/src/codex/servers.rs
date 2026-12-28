//! The MCP servers as Codex tells them. It lets nobody turn one on or off.

use serde_json::{json, Value};

use super::content::string;
use super::session::{Ours, Phase, Session};
use crate::{Server, ServerState, Servers, Text};

/// Servers after which no further page is asked for.
const ENOUGH: usize = 200;

impl Session {
    /// Asks for the servers when it is time to.
    pub(super) fn look_at_servers(&mut self) {
        if self.servers.due() {
            self.ask_servers(Vec::new(), None);
        }
    }

    /// Asks for what follows the servers of earlier pages.
    fn ask_servers(&mut self, before: Vec<Server>, cursor: Option<&str>) {
        // Without the thread it would start all of them once more.
        let mut params = json!({ "threadId": self.thread, "detail": "toolsAndAuthOnly" });
        if let Some(cursor) = cursor {
            params["cursor"] = cursor.into();
        }
        self.ask("mcpServerStatus/list", params, Ours::Servers(before));
    }

    pub(super) fn servers_told(&mut self, mut servers: Vec<Server>, answer: Result<Value, Value>) {
        let answer = answer.unwrap_or_default();
        let page = answer.get("data").and_then(Value::as_array);
        let list = page.map(|page| {
            servers.extend(page.iter().filter_map(server));
            servers
        });
        let next = string(&answer, "nextCursor").filter(|_| page.is_some_and(|it| !it.is_empty()));
        let list = match (list, next) {
            (Some(list), Some(next)) if list.len() < ENOUGH => {
                return self.ask_servers(list, Some(next));
            }
            (list, _) => list,
        };
        let servers = list.map(|list| Servers { list, switch: None });
        for event in self.servers.listed(servers) {
            self.emit(event);
        }
    }

    /// One started, or could not. The list may say less about why.
    pub(super) fn server_changed(&mut self, params: &Value) {
        if let Some(name) = string(params, "name") {
            let id = id(name, string(params, "environmentId"));
            let error = string(params, "error").map(Text::from);
            self.servers.reason(id.into(), error);
        }
        // It is asked when it is open in any case.
        if matches!(self.phase, Phase::Open) {
            self.servers.sign();
        }
    }
}

/// Each environment may have a server with the same name.
fn id(name: &str, environment: Option<&str>) -> String {
    match environment {
        Some(environment) => format!("{environment}/{name}"),
        None => name.to_owned(),
    }
}

fn server(told: &Value) -> Option<Server> {
    let name = string(told, "name").filter(|name| !name.is_empty())?;
    let state = match string(told, "runtimeStatus") {
        Some("connected") => ServerState::Connected,
        Some("starting") => ServerState::Connecting,
        Some("authenticationRequired") => ServerState::NeedsSignIn,
        Some("failed" | "cancelled") => ServerState::Failed,
        Some("disabled") => ServerState::Off,
        // Not started yet, or it cannot say.
        _ => ServerState::On,
    };
    let mut server = Server::new(name, state);
    server.id = id(name, string(told, "environmentId")).into();
    let tools = told.get("tools").and_then(Value::as_object);
    server.tools = tools
        .map(serde_json::Map::len)
        .filter(|_| state == ServerState::Connected);
    server.error = string(told, "toolsError")
        .filter(|_| state == ServerState::Failed)
        .map(Text::from);
    Some(server)
}
