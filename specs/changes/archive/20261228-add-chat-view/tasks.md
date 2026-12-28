# Tasks: add-chat-view

Readiness: `analyze` must pass before implementation; review runs `verify` against the persisted spec.

One branch, `feat/chat-view`, and one pull request, on which the user tries the result and asks for adjustments.

## Global constraints

- Lowest versions, those the connections were tested with: Claude Code 2.1.358, Codex 0.180.0, OpenCode 2.6.7, Grok Build 1.0.116, Antigravity 1.6.4. A lower one is entered only after the tests of 7.2 ran with it.
- New crate `crates/made-chat`: conversation model, connection interface and the five connections. No `egui`, `eframe`, `wgpu` or `winit`, no dependency on `made-app`, plain threads and channels as in the other crates, so that `made-remote` can use it later. OS-specific code stays in `made-platform` (`cross_platform` test).
- `made-app` core files do not name integrations (`integration_modules` test): an integration declares its connection in its own module.
- Agent processes start with the program path, folder and environment contribution of the integration's direct launch, without a shell, and without a permission mode except the one a switch keeps. Identifiers pass `valid_session_id` first.
- One reader thread per connection. It wakes the window through `wake::wake_paced`, and only for the visible tab or a change of status.
- No conversation content in `Debug` output, errors, logs or panics: content types print their kind and length only.
- Bounds: 8 MiB for one protocol message, 256 KiB of shown output per tool call with the rest dropped in the middle and said so, 64 MiB of decoded images per window.
- Text at 30 frames per second at most, motion at the display's rate (the gliding of arriving lines at about 60 at most), motions of at most 200 ms.
- The strings that `scope_boundary.rs` and `integration_modules.rs` ban change only as far as the modified `V1 Scope Boundary` allows: other agents stay banned.
- Tests that need a real agent are `#[ignore]`, use a throwaway folder, and delete the sessions they create by identifier.
- Interface texts are English and name no protocol. `cargo fmt`, `clippy -D warnings` and the complete test suite pass at every checkpoint.

## Interfaces

- 1.1 produced the interface of `crates/made-chat`, documented in its `lib.rs`, `event.rs` and `connection.rs`, which are authoritative. It differs from the first plan where the facts of 0.1 asked for it: capabilities arrive with `Event::Opened`, commands are part of `Action::Prompt`, `Open.options` carries model, effort, mode and permission, and an answer names the ticket of the request on screen.
- 1.1 is used by every later task. 2.x and 5.x produce one `fn open(Open, Sender<Event>, Waker) -> Result<Box<dyn Connection>, ChatError>` each.
- 3.1 produces `rendered_view::document`, a document without background or scroll area that lays out for a width, reports its height, paints a visible range and accepts appended text; used by 3.2.
- `crates/made-app/src/chat_view/mod.rs` holds the contract between 3.2 and 4.x (`ChatView`, `ChatContext`, `ChatIntent`), written before both so that they can be built at the same time. The view draws and tells; the tab acts.
- 4.1 produces `Integration::chat() -> Option<ChatDecl>` and `Workbench::mode() -> TabMode::{Terminal, Chat}`; used by 4.2 onwards.

## 0. Facts from real sessions

- [x] 0.1 With the user's consent, already given for disposable sessions, record in `design.md` and correct the spec in place where a fact differs: Codex through its shared server from chat to interface and back, within a minute of closing the interface, and its question tool in and out of planning; whether each agent's commands, skills, file references, images, plan approval, subagents, background commands and stop work through its connection, and what each reports; whether instructions, skills and Made's plugin load there; how to read a Claude Code transcript as history; how each agent's store marks a conversation begun through its connection (Grok Build's `session_kind`, Antigravity's summary, a `threadSource` for Codex); how the permission mode in use is learned from each interface and set on both sides; whether Codex accepts `decline`; which conversation variable and process ancestry a command of each connection carries, for the browser helper; whether the browser's CLI opens a local file or needs a page served on loopback. Delete the sessions. (executor: main)

## Checkpoint
- [x] A table in `design.md` says, per agent, which capability is offered, and no scenario of the spec contradicts it. A capability that an agent lacks and the spec demands for each agent goes to the user.

## 1. Conversation model

- [x] 1.1 Create `made-chat` with the model, the interface, a scripted fake connection, and tests: order, appended text, late and repeated events, requests withdrawn or answered twice, unknown items, bounds, content absent from `Debug`. (path: crates/made-chat/) (executor: builder, tier: standard, effort: raised; open decision: shape of the event and item types)

## Checkpoint
- [x] verify Unknown content; Withdrawn request; Queue and stop, all against the fake

## 2. First two connections (CV-04 to CV-10, CV-12, CV-14 on the side of the connection)

- [x] 2.1 OpenCode: find or start its service as its interface does, state, events with a fresh read after every reconnect, actions; tests against a scripted local server. (path: crates/made-chat/src/opencode/) (executor: builder, tier: standard) [P]
- [x] 2.2 Claude Code: process, control messages, partial text, history from the transcript, subagents and background tasks, orderly end; tests against a scripted program. (path: crates/made-chat/src/claude/) (executor: builder, tier: standard) [P]

## Checkpoint
- [x] `#[ignore]` tests pass with the real programs: answer, approval, refusal, question, image, stop, reopen

## 3. Drawing (CV-04 to CV-10, CV-13)

- [x] 3.1 Separate parsing, row layout and painting of `RenderedView` from its frame, add appending that parses only the unfinished end, highlight an open code block without starting again, and keep the file preview unchanged. Reference: `chat-proto/REPORT.md` of the prototype, whose numbers are in `design.md`. (path: crates/made-app/src/rendered_view.rs, crates/made-app/src/rendered_view/) (executor: builder, tier: standard, effort: raised for shared code)
- [x] 3.2 Chat view: list of items with only the near ones laid out, following the end, tool calls, diffs, images, notices, requests, questions, plans, tasks, message field with lists, attachments, queue, model and effort. (path: crates/made-app/src/chat_view/) (executor: builder, tier: standard)
- [x] 3.3 Name, model, effort and background of subagents from each connection, as far as the agent tells them (CV-09). (path: crates/made-chat/src/{claude,opencode,codex,acp}/) (executor: builder, tier: standard)
- [x] 3.4 The design the user approved on 2026-12-27: message field, menus, lists, requests, subagents and commands, images, steps, calls, states, with the explorer's icons (CV-04 to CV-10). (path: crates/made-app/src/chat_view/, theme.rs) (executor: builder, tier: standard)
- [x] 3.5 Connections: context in use, and taking back, restoring and branching with each agent's functions (CV-06, CV-16). (path: crates/made-chat/) (executor: builder, tier: standard, effort: raised, can lose the user's work)
- [x] 3.6 After 3.4 and 3.5: their view, cards for video, sound and PDF, copying an answer, searching the conversation, references to attached images in the text (CV-05), and the panel of artifacts in the design the user approved on 2026-12-28 (CV-04, CV-06, CV-10, CV-16, CV-17). (path: crates/made-app/src/chat_view/, workbench/chat.rs) (executor: builder, tier: standard)
- [x] 3.7 After 3.6: list of models with groups, filter, marks of the makers, context and prices as the agent tells them (CV-06), asked for by the user on 2026-12-28. (path: crates/made-chat/src/*/options.rs, settings.rs, crates/made-app/src/chat_view/options.rs, assets) (executor: builder, tier: standard)
- [x] 3.8 Compact list of models, MCP servers and times of messages (CV-06, CV-18, CV-19), asked for by the user on 2026-12-28. (path: crates/made-chat/, crates/made-app/src/chat_view/) (executor: builder for the connections, main for the views)

## Checkpoint
- [x] verify Answer as it is produced; Reading while it works; Long command; Hidden characters; Incomplete request; Request while typing; Long answer; Idle chat, with the fake connection
- [x] Look at screenshots at 1280×800 and 720×480, with and without the browser beside

## 4. Tabs, choice and switch

- [x] 4.1 Tab mode, connection lifetime, status, name, explorer following, `BROWSER` and the closing question from the connection; screens for an old version and a missing sign-in (CV-01, CV-12, CV-15, AIA-07); `V1_SCOPE.chat_ui` and the scope tests follow the modified requirement. (path: crates/made-app/src/workbench.rs, app.rs, integrations/, integration_status.rs, tests/scope_boundary.rs, tests/integration_modules.rs, tests/degraded.rs) (executor: builder, tier: standard, effort: raised; open decision: how the two modes share the per-tab state of an integration)
- [x] 4.2 First question, remembered choice and trusted folders with their reach (CV-02, CV-11), in the preference store without losing the update preference. (path: crates/made-app/src/preferences.rs, open_workspace.rs, ui.rs) (executor: builder, tier: scoped)
- [x] 4.3 (CV-03) Switch button beside the globe, its questions, waiting for the end, transition and failure. (path: crates/made-app/src/ui.rs, chat_view/, browser/view.rs) (executor: builder, tier: standard)
- [x] 4.4 Identifiers of conversations begun in the chat, their place in the session list, and the mode in which resumed and active sessions open. (path: crates/made-remote/src/sessions/, crates/made-app/src/recent_sessions.rs, open_workspace.rs) (executor: builder, tier: standard)

## Checkpoint
- [x] verify CV-01, CV-02, CV-03, CV-11 with OpenCode and Claude Code
- [x] The user tries OpenCode and Claude Code in a local build; adjustments go into this change

## 5. Other three connections

- [x] 5.1 Codex: shared server when it runs, else own process; the client of `made-remote` for the socket is reused or moved, not copied. (path: crates/made-chat/src/codex/) (executor: builder, tier: standard)
- [x] 5.2 ACP with Grok Build and Antigravity: common part and what each adds. (path: crates/made-chat/src/acp/) (executor: builder, tier: standard) [P]

## Checkpoint
- [x] The real-program tests of phase 2 pass for all five; verify Same conversation in both modes for each

## 6. The rest of the tab

- [x] 6.1 Page feedback into the message field, HTML pages in the browser, browser commands from chat conversations, and the browser instruction for OpenCode, which its plugin attaches today only from the interface (CV-10, CV-15, AB-10, AB-14). (path: crates/made-app/src/browser/, chat_view/) (executor: builder, tier: standard)
- [x] 6.2 Marker tests of CV-14 for all connections and a forced end; the source scan of `claude_privacy.rs` also covers `made-chat`, with the transcript reader as its only exception; diagnostics rows. (path: crates/made-app/tests/, crates/made-app/src/diagnostics.rs) (executor: builder, tier: scoped)
- [x] 6.3 `PRIVACY.md`, `README.md` and `THIRD-PARTY` notices if a dependency was added. The wiki follows after review. (executor: main)

## Checkpoint
- [x] verify CV-07 to CV-10, CV-12, CV-14, CV-15

## 7. Delivery

- [x] 7.1 Measure CV-13 in the complete release build against the terminal, with a real agent working, and record it in `design.md`. (executor: main)
- [x] 7.2 Real-program tests of all five once more; `verify` of every scenario; independent review with the lenses security, performance, verification and experience. (executor: main)
- Not run with a real agent: approvals, images and taking back with Grok Build (its limit was reached), controlling applications from the chat, a switch of the mode in a window on a lit screen, and anything on Linux and Windows.
- [ ] 7.3 CI on macOS, Linux and Windows; pull request. What nobody ran with a real agent on Linux and Windows is said in the pull request. (executor: main)
