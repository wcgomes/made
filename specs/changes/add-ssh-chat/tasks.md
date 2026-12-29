# Tasks: add-ssh-chat

Readiness: `analyze` must pass before implementation; review runs `verify` against the persisted spec.

## Global constraints
- Protocol major stays 1; every new field and operation is additive and sent only to a companion that has the capability.
- OS-specific code only in `made-platform`. Core files of `made-app` do not name integrations. No content in logs or `Debug`.
- The staged artifact list and its hashes change only if a new file is needed; the companion's size is reported before and after.
- Local tabs behave as before; the thread of the window never waits for the server.

## 1. Wire and host
- [x] 1.1 `serde` in made-chat, with a round trip test of every variant (path: crates/made-chat/src) (executor: builder, tier: standard)
- [x] 1.2 Link, protocol, capability (path: crates/made-remote/src/{chat_link,protocol,client}.rs) (executor: builder, tier: standard)
- [x] 1.3 Host with numbering, resumption, limits, end within 5 s (path: crates/made-remote/src/{chat_host,supervisor,main}.rs) (executor: builder, tier: standard)
- [x] 1.4 Replace the child, open without an agent (path: crates/made-remote/src/supervisor.rs) (executor: builder, tier: standard)

## Checkpoint
- [ ] Connection lost during an answer, Permission asked while disconnected, Closing: host tests with the scripted agent

## 2. App
- [ ] 2.1 `RemoteConnection` and questions about the machine (path: crates/made-app/src) (executor: builder, tier: standard)
- [ ] 2.2 Modes, switch, trust per server, closing for SSH tabs (path: crates/made-app/src/workbench) (executor: builder, tier: standard)
- [ ] 2.3 Files, images and artifacts from the server (path: crates/made-app/src/chat_view) (executor: builder, tier: standard)

## Checkpoint
- [ ] every scenario of CV-20 maps to a test

## 3. Real server
- [ ] 3.1 An Apple `container` with sshd and OpenCode: chat, switch in both directions while working, lost connection; removed afterwards (executor: main)
