# Proposal: Chat View

## Intent

People who are not at ease in a terminal should be able to work with the agents Made supports. A tab that runs an agent gets a second way to show it: a chat, with readable answers, approvals and questions as controls, and visible subagents and background commands. Made stays light: a tab runs one interface of its agent at a time, never both.

## Scope

A new `chat-view` domain for local tabs of Antigravity, Claude Code, Codex, Grok Build and OpenCode, on every desktop release target. Changes to realized requirements: the scope boundary, the launch and privacy rules of Claude Code, the direct launches of Antigravity, Codex and Grok Build, the workspace layout, the session list with its resume and active sessions, the declared launch policy, motion, idle frames, the browser panel and its feedback.

## Non-goals

- SSH tabs. They follow in a change of their own; until then they have no chat and no switch. The conversation model and the agent connections stay free of UI code so that the remote helper can run them.
- Agents typed in a shell tab, and conversations that run in a process outside the tab, such as Claude Code's agent view.
- Showing chat and terminal of one conversation at the same time, or switching in the middle of an answer without stopping it.
- Rebuilding screens that exist only in an agent's own interface, such as its settings. The switch leads to them.
- Signing in to an agent, choosing a provider, and any model access of Made's own.
- Other agents.

## Approach

In chat mode Made runs or reaches the agent without its interface, through the structured interface that the agent itself offers, and draws the conversation natively. In terminal mode nothing changes from today. Switching ends one and opens the same conversation in the other. Each integration declares its connection; a UI-free crate holds the conversation model and the five connections.

## Decision index

- **Artifacts (CV-17):** the control is at the top, not at the message field, which serves the next message. Only what the conversation itself names is listed, so that nothing is searched or stored.
- **MCP servers (CV-18):** asked for by the user on 2026-12-28, who also approved that the switch of Grok Build and Antigravity is saved by these agents in their own settings for all conversations; the list says so. Codex has no such function and gets no switch.
- **Times (CV-19):** asked for by the user on 2026-12-28: only while a message is pointed at, so that the conversation stays quiet.
- **Taking back and branching (CV-16):** in this change, as the user decided on 2026-12-28, only with each agent's own commands and functions. Made is the interface of the agents and adds no function of its own. Escape twice is the chat's own shortcut to that function, the same with every agent, as the user decided later that day.
- **One mode at a time:** decided by the user for lightness; the switch need not be instant. Without its interface an idle agent took less memory in four of five programs (OpenCode about half, Grok Build half, Antigravity a third less, Codex slightly less, Claude Code the same), measured on macOS with isolated configurations.
- **No single protocol:** ACP serves Grok Build and Antigravity. OpenCode's `acp` starts a private server beside the shared one, and Claude Code and Codex speak it only through adapters that Made would have to ship. Each agent therefore uses its own interface ([connections](design.md#connections)).
- **Proven before the spec:** on 2026-12-27 a conversation went from structured mode to the real interface and back in all five agents and kept its content; approvals were answered in all five and questions in four. Codex's question was not provoked ([evidence](design.md#evidence)).
- **Claude Code:** the user's own unmodified `claude`, signed in by the user, in its documented print mode with streaming JSON. The user decided on 2026-12-27 that it may ship when it works as Orca does, which was checked: Orca also starts the user's own `claude` through its streaming mode. OpenCode's "Claude Agent" starts the user's `claude` with a Claude plan too. Anthropic's page "Legal and compliance" allows a user to sign in to the unmodified program with their own subscription, and forbids offering a Claude.ai login inside another product, handling its credentials, removing a sign-in method, and using the names as a product name (CV-12). It does not name a graphical interface over the program explicitly; this is accepted as a residual risk. Its documentation announces `--bare` as future default of print mode, without the plan's sign-in, hooks and skills: 7.2 checks that they load.
- **Remembered choice:** Made asks once, at the first agent launch, and then uses the mode the user last chose, by that question or by the switch. No settings screen is added.
- **Folder trust in the chat:** structured modes ran commands in a folder that the same program's interface then asked about. Made asks before the first chat in a folder and keeps the answer itself; it changes no trust list of an agent. The reach follows Claude Code's own rule: the repository, without others inside it, and the home folder only for the running Made. For Claude Code this question is the only one, because its streaming mode never asks.
- **Permissions stay the agent's:** Made starts a new conversation without a permission mode, so the agent asks by the user's own configuration. A switch keeps the mode in use, because Claude Code otherwise returns to the configured one, which can ask for less.
- **Session list:** Claude Code and Codex record chats like runs without an interface, which Made's list leaves out. Made therefore keeps the identifiers of conversations begun in its chat. Claude Code's own session picker does not show them; they open there by identifier. Accepted as a limit.
- **Drawing:** a prototype showed that parsing again only the unfinished end of the answer costs about what the same text costs in Made's terminal, while parsing the whole answer doubles the work and has frames of 19 ms ([measurements](design.md#measurements)). Text is drawn at up to 30 frames per second and motion at the display's rate.
- **Conversation content:** the user approved on 2026-12-24 that Made loads it for display. It stays out of logs, diagnostics and files of Made.

## Clarifications

- **Q:** Must switching be instant and possible during an answer?
  **A:** No. Users will mostly stay in the mode they prefer; both must be fast and use few resources.
- **Q:** May the hook of Claude Code answer permissions while its interface runs?
  **A:** No longer needed: in chat mode the interface does not run.
- **Q:** In which order are agents delivered, and what about SSH?
  **A:** OpenCode and Claude Code first, then Codex, Grok Build and Antigravity; SSH last.
- **Q:** Which mode opens first?
  **A:** Made asks at the first use and remembers the choice.
