//! The MCP servers as Claude Code tells them.

use serde_json::Value;

use super::tools::string;
use crate::{Kept, Server, ServerState, Servers, Switch, Text};

/// `None` when it is no list. A server has more there, such as its command
/// and its address, which nobody here takes.
pub(super) fn read(body: &Value) -> Option<Servers> {
    let list = body.get("mcpServers")?.as_array()?;
    Some(Servers {
        list: list.iter().filter_map(server).collect(),
        // It keeps them with the project.
        switch: Some(Switch {
            kept: Kept::Project,
        }),
    })
}

fn server(told: &Value) -> Option<Server> {
    let name = string(told, "name").filter(|name| !name.is_empty())?;
    let state = match string(told, "status")? {
        "connected" => ServerState::Connected,
        "pending" => ServerState::Connecting,
        "needs-auth" => ServerState::NeedsSignIn,
        "failed" => ServerState::Failed,
        "disabled" => ServerState::Off,
        // A new one, which is at least not turned off.
        _ => ServerState::On,
    };
    let mut server = Server::new(name, state);
    let tools = told.get("tools").and_then(Value::as_array).map(Vec::len);
    server.tools = tools.filter(|_| state == ServerState::Connected);
    server.error = string(told, "error")
        .filter(|_| state == ServerState::Failed)
        .map(Text::from);
    server.can_reconnect = state == ServerState::Failed;
    Some(server)
}
