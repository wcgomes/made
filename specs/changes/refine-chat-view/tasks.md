# Tasks: refine-chat-view

Readiness: `analyze` must pass before implementation; review runs `verify` against the persisted spec.

## Global constraints
- No content in logs or `Debug`. Core files do not name integrations.
- An idle chat runs no frames; an idle terminal tab polls at most one file length every 2 s.

## Interfaces
- 2.1 produces `made_chat::Made { model, effort, tokens, spent }` as `Item::made`, on the answer items of a request, consumed by 2.2.
- 3.1 produces `Action::LookBack` and `Event::Earlier { items, whole }`, consumed by 3.2 and 3.3.

## 1. Surface and marks
- [ ] 1.1 Popover (path: crates/made-app/src/close_question_ui.rs) (executor: main)
- [ ] 1.2 Pulsing icon (path: crates/made-app/src/chat_view/{kit,item}.rs) (executor: main)
- [ ] 1.3 Surface (path: crates/made-app/src/theme.rs, specs/made-ui-ux.md) (executor: main)
- [ ] 1.4 Open a task once (path: crates/made-app/src/chat_view/mod.rs) (executor: main)

## Checkpoint
- [ ] verify Running command, Opened twice, Small question

## 2. How an answer was made
- [ ] 2.1 Claude Code, Codex, OpenCode, and the model for ACP agents (path: crates/made-chat/src) (executor: main)
- [ ] 2.2 The line (path: crates/made-app/src/chat_view/{list,words}.rs) (executor: main)

## Checkpoint
- [ ] verify How an answer was made, Effort not told

## 3. Artifacts
- [ ] 3.1 Look back in the connections (path: crates/made-chat/src) (executor: main)
- [ ] 3.2 Gallery with earlier items, and going to them (path: crates/made-app/src/chat_view/{gallery,list,mod}.rs) (executor: main)
- [ ] 3.3 Terminal mode (path: crates/made-app/src/workbench/{chat,chat_ui}.rs, crates/made-app/src/integrations) (executor: main)

## Checkpoint
- [ ] verify Artifact at the start of a long conversation, Artifacts beside the terminal, New artifact in the terminal
