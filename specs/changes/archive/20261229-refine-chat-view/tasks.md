# Tasks: refine-chat-view

Readiness: `analyze` must pass before implementation; review runs `verify` against the persisted spec.

## Global constraints
- No content in logs or `Debug`. Core files do not name integrations.
- An idle chat runs no frames; an idle terminal tab polls at most one file length every 2 s.

## Interfaces
- 2.1 produces `made_chat::Made { model, effort, tokens, spent }` as `Item::made`, on the answer items of a request, consumed by 2.2.
- 3.1 produces `Action::LookBack` and `Event::Earlier { items, whole }`, consumed by 3.2 and 3.3.

## 1. Surface and marks
- [x] 1.1 Popover (path: crates/made-app/src/close_question_ui.rs) (executor: main)
- [x] 1.2 Pulsing icon (path: crates/made-app/src/chat_view/{kit,item}.rs) (executor: main)
- [x] 1.3 Surface (path: crates/made-app/src/theme.rs, specs/made-ui-ux.md) (executor: main)
- [x] 1.4 Open a task once (path: crates/made-app/src/chat_view/mod.rs) (executor: main)

## Checkpoint
- [x] verify Running command, Opened twice, Small question

## 2. How an answer was made
- [x] 2.1 Claude Code, Codex, OpenCode, and the model for ACP agents (path: crates/made-chat/src) (executor: main)
- [x] 2.2 The line (path: crates/made-app/src/chat_view/{list,words}.rs) (executor: main)

## Checkpoint
- [x] verify How an answer was made, Effort not told

## 3. Artifacts
- [x] 3.1 Look back in the connections (path: crates/made-chat/src) (executor: main)
- [x] 3.2 Gallery with earlier items, and going to them (path: crates/made-app/src/chat_view/{gallery,list,mod}.rs) (executor: main)
- [x] 3.3 Terminal mode (path: crates/made-app/src/workbench/{chat,chat_ui}.rs, crates/made-app/src/integrations) (executor: main)

## Checkpoint
- [x] verify Artifact at the start of a long conversation, Artifacts beside the terminal, New artifact in the terminal

## 4. Subagents and references
- [x] 4.1 `Task::takes_messages`, `Action::PromptTask`, `Conversation::{tell, told}`, Codex and OpenCode (path: crates/made-chat/src) (executor: main)
- [x] 4.2 Message field of a subagent, and none where nobody takes one (path: crates/made-app/src/chat_view/{mod,composer,tasks}.rs, crates/made-app/src/workbench/chat.rs) (executor: main)
- [x] 4.3 More of a long task, command or result (path: crates/made-app/src/chat_view/tasks.rs) (executor: main)
- [x] 4.4 References in the history (path: crates/made-app/src/chat_view/{numbered,text_block,item}.rs) (executor: main)

## Checkpoint
- [x] verify Subagent that takes messages, Nobody to write to, Message that was not taken, Long task, Reference in the history

## 5. Effort and questions
- [x] 5.1 Levels of effort in full lines (path: crates/made-app/src/chat_view/options.rs) (executor: main)
- [x] 5.2 A question that waits only in its card (path: crates/made-app/src/chat_view/item.rs) (executor: main)

## Checkpoint
- [x] verify Many levels, Question on screen once
