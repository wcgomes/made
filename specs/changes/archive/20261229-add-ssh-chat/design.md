# Design: add-ssh-chat

## Architecture

- `made-chat` gains `serde` for `Open` without callbacks, `Action` and `Event` and all they hold. Private numbering such as `Item::revision` is given again on arrival. `Debug` stays free of content. `&'static` lists such as `ImageLimits::media_types` become owned.
- `made-remote` depends on `made-chat`. `chat_link.rs` has the messages; it reuses `browser_link::Link`, moved to a neutral module when that helps. `protocol.rs` gains `Operation::ChatLink { channel, credit, data }`, `Operation::ReplaceChild`, and `Capabilities::chat` (additive within major 1, `#[serde(default)]`).
- `chat_host.rs` in the supervisor owns at most one connection of the tab, opened by agent name through one table. The tab's own thread never waits for an agent.
- `made-app` implements `made_chat::Connection` over the panel's link (`RemoteConnection`). `Workbench`'s chat does not know where an agent runs, beyond a small set of questions about the machine.

## Messages

To the host: `Hello { generation, seen }`, `Open { generation, agent, spec, watch }`, `Action { number, action }`, `Close { generation, limit }`, `Ask { id, question }` for what the app asks of a machine today: folder coverage for CV-11, whether the conversation is stored and how long it is, its last permission mode, program found and version. To the panel: `Opened { generation, outlives }`, said again whenever `outlives` changes and after each `Hello`; `Event { generation, number, after, event }`, where `after` is the number before it; `Taken { action }`, `Answer { id, answer }`, `Behind` (more waited than may be kept).

Large messages are split so that none exceeds the link's limit; images go as raw parts. The host keeps unconfirmed events up to 32 MB. Several `Append` for one item that wait may be merged. The panel confirms in steps.

What the agent has not opened yet is not lost: actions wait for it, and a close, the end of the tab or a later `Open` ends it as soon as it is there.

## More than is kept

The agent goes on (CV-20), so the host drops content and not the connection:

1. The bytes of images go first, largest first; the images become `Missing`.
2. When that is not enough, the items go, with a notice in their place that says so. Requests, answers to the user, and the last of each state stay, and later items arrive.
3. The chat opens the conversation again, which reads it whole, once the agent rests: no work, request, waiting message or background task.

Step 3 happens only when the agent has worked since the conversation opened. One whose opening alone is too large would be too large again; it stays readable with the notice.

The panel keeps at most 64 MB of events that the window has not taken. From 16 MB on a hidden tab is woken to take them, and beyond the limit the channel ends.

## A channel that ends before the connection

What makes no sense ends the channel for both sides and leaves the tab: an empty `ChatLink` piece tells the other side. The desktop then begins another channel with the next number, and both go on as after a lost connection. It does so three times on one connection, and then says in the chat that this failed. The next SSH connection starts anew.

## Terminal and chat in one supervisor

`ReplaceChild { program: None }` ends the pseudo-terminal's program as the local switch does (hang up, then kill after the same time) and leaves the terminal empty. `ReplaceChild { program: Some { target, resume, arguments } }` starts the agent there again. `arguments` are only those that the integration declares (`ChatDecl::kept`, `ChatDecl::prompt`), checked on the server. A tab that begins in chat mode opens its session without an agent in the terminal: `Open` has an additive field for that, sent only to a companion that has `chat`.

What the agent is told as it starts, the words to go on with and messages that waited, is in no file. The supervisor hands it to its `--child` step through a named pipe in the private folder of the tab, so that it is not in the arguments of that step. The agent itself gets it as an argument, which other users of the server can read with `ps`: it has no other way.

The desktop chooses the folder of the agent, as the user does in a shell there; the server enforces no scope of its own, by design.

An interface that works behind the chat (Claude Code) uses `watch` on the server.

## Losing the connection

The link ends with the attachment and the host keeps its connection. After `Attached` and the resnapshot the panel sends `Hello` with the last number it applied; the host drops what is confirmed and sends the rest. Actions carry numbers, and the host ignores one it has taken. An action that was sent and not confirmed is sent again after `Hello`, which tells the last action taken.

## Alternatives

- `made-remote chat` as its own process over a second SSH channel: simpler, but the answer ends with the connection and a password may be asked for again.
- Forwarding stdio of the agent: does not reach stored transcripts, sockets and services.
