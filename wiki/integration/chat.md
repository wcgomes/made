# Chat of an Agent Tab

An agent tab shows its conversation as a chat or in the agent's own terminal interface. Contract: [`specs/chat-view.md`](../../specs/chat-view.md). How each agent is connected, measured facts about the five protocols, and CPU numbers: [design of the change](../../specs/changes/archive/20261228-add-chat-view/design.md). The link to a server, its limits and what it keeps while away: [design of the chat over SSH](../../specs/changes/archive/20261229-add-ssh-chat/design.md).

## Where things are

- [`made-chat`](../../crates/made-chat/src/lib.rs) has no UI. One connection per agent (`claude`, `codex`, `opencode`, `acp` for Grok and Antigravity) turns its protocol into the events of [`event.rs`](../../crates/made-chat/src/event.rs), whose promises every connection keeps; `Conversation` applies them. A new agent means one more connection, not a change of the view.
- [`chat_view/`](../../crates/made-app/src/chat_view/mod.rs) draws a `Conversation` and returns `ChatIntent`s. [`workbench/chat.rs`](../../crates/made-app/src/workbench/chat.rs) owns the connection, the switch of modes and the tab's status, folder and name.
- For a tab on a server the connection runs there, in the tab's supervisor ([`chat_host.rs`](../../crates/made-remote/src/chat_host.rs), agents in [`chat_agents.rs`](../../crates/made-remote/src/chat_agents.rs)); [`chat_panel.rs`](../../crates/made-remote/src/chat_panel.rs) is its end on the desktop and [`remote_chat.rs`](../../crates/made-app/src/workbench/remote_chat.rs) asks it what the tab cannot see. Events and actions of `made-chat` travel as they are: a change to one raises `chat_link::VERSION` once a release had the earlier form.

## Decisions

- **Made is no harness.** The agent runs unmodified with its own sign-in, and the chat offers only functions that this agent has, under the agent's names. Nothing is made uniform, except Escape twice (take back), which the user wanted in all five.
- **One writer at a time.** Two clients of one conversation cost memory and can write to it at once; the switch may take a moment instead. A working Claude Code interface may stay behind the chat, which then only reads its transcript.
- **A switch never asks.** The user rejected every question at the switch, also about interrupted work: Made has to carry the work over. Only closing a tab with a working agent asks, in a popover.
- **A message field only for who reads it.** In the view of a subagent the user writes to that subagent or, where its agent lets nobody do that, not at all. Made does not get around such a refusal.
- **Artifacts over the terminal are read, not followed.** Made reads what the agent stored, or asks a service that runs already, after each answer. Where that would need a second process on the conversation (Grok, Antigravity, Codex without its shared server) the terminal has no such control.
- **No single protocol.** ACP would need adapters for Claude Code and Codex that Made would have to ship, and a private server for OpenCode.
- **MCP switches belong to the agent.** Made calls its function or command and never writes its configuration. How long it holds differs: Claude Code per project, OpenCode until its service restarts, Grok and Antigravity for all conversations. Codex has no such function. Antigravity applies it only to a conversation opened later and tells only on or off.
- **Suggestions come from the agent only.** Claude Code is the one that hands its suggested next message to other programs. Codex and OpenCode have none, Grok shows it only in its own interface, and Antigravity's prompts belong to its plugins.
- **Accepted costs.** Arriving lines glide at up to 60 frames per second, so the chat uses more CPU than the terminal; the user preferred it. Release builds use thin LTO and one codegen unit for less work per frame, at the price of a longer build.

## Not visible in the code

- What a running answer survives, measured with the real programs (2026-12): OpenCode and a Codex on its shared server go on without any client. Claude Code, Grok and Antigravity lose it with their process, Antigravity even when `agy acp` keeps its server. Grok survives only with `--leader`.
- Who takes a message to a subagent (2026-12): OpenCode always, because it is a session of its own. Codex tells it per thread (`canAcceptDirectInput`), and Made offers it only while the subagent works, since a finished one would begin another task. Claude Code has the control request `send_task_message` but refuses it from clients that are not its maker's.
- Claude Code's own background mode is no way to switch: `/bg` in the interface starts the current command again, is refused in stream-json, and `-p --resume` is refused while such a session runs.
- Claude Code notes each running interface in `sessions/*.json` of its data folder (`sessionId`, `startedAt` in milliseconds). Made takes a background command as running when it began after that and has no end in the transcript, because an ended interface leaves none there.
- Claude Code replays no messages on `--resume`, which is why the chat reads that transcript. It tells of rules it ignored only on its error output, and never of a changed MCP server, so the list is asked for again after answers and changes.
- Ask Claude Code for suggestions with `promptSuggestions` in `initialize`: older versions ignore the field, but end at the argument `--prompt-suggestions`. There is none for the first answer, in plan mode, or near the plan's limit.
- What an agent tells of its last request differs: Codex counts cached tokens within its input, Claude Code and OpenCode beside it. Grok and Antigravity have fields for it whose meaning is not verified, so the chat leaves them out.
- Grok's shell route can answer the prefixed ACP billing method even when the standalone usage command redirects to the interactive `/usage`. The standalone plan command depends on a background service, which is why the ACP connection is the primary source for a Made chat. [Grok adapter](../../crates/made-chat/src/acp/grok/usage.rs) · [Provider validation record](../../specs/changes/archive/20261229-add-composer-provider-usage/tasks.md#validation-record)
- OpenCode 2.6.7 loads server plugins asynchronously. The usage RPC can be unavailable during startup even when the plugin was discovered. Made supplies the packaged plugin in the inline server configuration when it starts a service. An existing shared service can answer only if it already loaded the plugin. The isolated launch probe confirmed that the inline plugin is loaded alongside global plugins. [Service startup](../../crates/made-chat/src/opencode/service.rs) · [Usage RPC](../../plugins/opencode-made/index.ts)
- OpenCode's experimental path (`/api/experimental/mcp/{server}/connect`) switches servers; `/api/mcp/{server}/…` answers 404. A command's message may lack the words that were typed.
- Grok refuses to switch a server of a folder that it does not trust, and shows it as off.
- An egui popup measures itself in a first pass in which nothing can take the keyboard: ask for the focus again in the next one (`fresh` in [`servers.rs`](../../crates/made-app/src/chat_view/servers.rs)).
- With the display off or the window covered nothing holds frames back, so a motion that asks for `request_repaint()` runs thousands of frames per second. Use `request_repaint_after` with an interval.
