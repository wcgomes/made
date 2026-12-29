# Design: add-ssh-chat

## Architecture

- `made-chat` gains `serde` for `Open` without callbacks, `Action` and `Event` and all they hold. Private numbering such as `Item::revision` is given again on arrival. `Debug` stays free of content. `&'static` lists such as `ImageLimits::media_types` become owned.
- `made-remote` depends on `made-chat`. `chat_link.rs` has the messages; it reuses `browser_link::Link`, moved to a neutral module when that helps. `protocol.rs` gains `Operation::ChatLink { credit, data }`, `Operation::ReplaceChild`, and `Capabilities::chat` (additive within major 1, `#[serde(default)]`).
- `chat_host.rs` in the supervisor owns at most one connection of the tab, opened by agent name through one table. The tab's own thread never waits for an agent.
- `made-app` implements `made_chat::Connection` over the panel's link (`RemoteConnection`). `Workbench`'s chat does not know where an agent runs, beyond a small set of questions about the machine.

## Messages

To the host: `Hello { generation, seen }`, `Open { generation, agent, spec, watch }`, `Action { number, action }`, `Close { generation, limit }`, `Ask { id, question }` for what the app asks of a machine today: folder coverage for CV-11, whether the conversation is stored and how long it is, its last permission mode, program found and version. To the panel: `Event { generation, number, event }`, `Taken { action }`, `Answer { id, answer }`, `Behind` (more waited than may be kept: open again).

Large messages are split so that none exceeds the link's limit; images go as raw parts. The host keeps unconfirmed events up to 32 MB. Several `Append` for one item that wait may be merged. The panel confirms in steps.

## Terminal and chat in one supervisor

`ReplaceChild { program: None }` ends the pseudo-terminal's program as the local switch does (hang up, then kill after the same time) and leaves the terminal empty. `ReplaceChild { program: Some { target, resume, arguments } }` starts the agent there again. `arguments` are only those that the integration declares (`ChatDecl::kept`, `ChatDecl::prompt`), checked on the server. A tab that begins in chat mode opens its session without an agent in the terminal: `Open` has an additive field for that, sent only to a companion that has `chat`.

An interface that works behind the chat (Claude Code) uses `watch` on the server.

## Losing the connection

The link ends with the attachment and the host keeps its connection. After `Attached` and the resnapshot the panel sends `Hello` with the last number it applied; the host drops what is confirmed and sends the rest. Actions carry numbers, and the host ignores one it has taken. An action that was sent and not confirmed is sent again after `Hello`, which tells the last action taken.

## Alternatives

- `made-remote chat` as its own process over a second SSH channel: simpler, but the answer ends with the connection and a password may be asked for again.
- Forwarding stdio of the agent: does not reach stored transcripts, sockets and services.
