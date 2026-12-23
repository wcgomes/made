# Tasks: open-workspace-active-sessions

Readiness: `analyze` must pass before implementation; review runs `verify` against the persisted spec. State: outcome awaits the user's approval; the fresh-context read of `analyze` is pending.

## Observed facts (2026-12-22, macOS)

Probed in a scratch home with a local stand-in model, so without the user's sessions, accounts or quota. The services the probes started were stopped and their data deleted.

| Program | Listing | Status | Attach | Delete while running |
|---|---|---|---|---|
| Claude Code 2.1.356 | `claude agents --json`: `id`, `pid`, `kind`, `cwd`, `sessionId`, `name`, `startedAt`, `status`, `state` | documented: `status` `busy`/`waiting`/`idle`; `state` `working`/`blocked`/`done`/`failed`/`stopped` (background only) | `claude attach <id>`, documented, background only; not run | `claude stop <id>` (also takes the full UUID) exits 0 and the session leaves the listing, then its files can go. Removing the file without stopping leaves the process alive and listed. `claude rm` keeps the conversation and can remove a worktree: do not use |
| OpenCode 2.6.7 | `opencode api get /api/session/active`: `{"data":{"ses_…":{"type":"running"}}}`; idle ones are absent | running only; pending `/api/session/{id}/permission` and `/form` tell attention (from its API description, not exercised) | not run | `opencode session delete <id>` exits 0, stops the run and deletes it |
| Codex 0.179.0 | app-server socket, WebSocket frames: `thread/loaded/list`, `thread/list`, `thread/read` | `idle`, `active` + `waitingOnApproval`/`waitingOnUserInput`, `systemError`, `notLoaded`; `idle` and `active` seen, the flags only in its generated schema | `thread/resume` from a second connection is accepted while a turn runs; the TUI was not run | `codex delete --force <id>` exits 0, and the thread leaves the server |
| Grok Build 1.0.116 | `~/.grok/active_sessions.json` (already read by Made); `grok leader list --json` lists processes, not sessions | only through the `grok-made` hook log | none found | not probed: no trash outside tabs |
| Antigravity CLI 1.6.2 | `agy agentview`, `agy server status`: text or its own screen; no JSON option found | in its own screen | not probed | not probed: its server does not start without a signed-in account |

- `opencode service status` prints `stopped` without starting the service: ask it before `opencode api`.
- `codex app-server daemon version` fails when no server listens and starts none. The app-server protocol is marked experimental.
- An OpenCode run ends as `interrupted` when an `opencode run` client is killed; a prompt sent through the service goes on with no client.
- Codex `delete` also accepts a session name, which is why `open-workspace-recent-sessions` requires a UUID.

## Global constraints
- `open-workspace-recent-sessions` is archived first; its files are the base of every task.
- Tests use stand-in programs and scratch homes; no real store, service or account.
- Interval 5 s after an answer, limit 5 s per source, 100 rows, only while the screen shows (RE-01, RE-08).

## 1. Facts still open
- [ ] 1.1 In a scratch home: does the OpenCode TUI with `--session <id>` join a run of the service without interrupting it; does `codex resume <id>` join a server thread or need `--remote`; can `claude attach` be a tab's direct child; do interactive Claude Code sessions of other terminals appear in the listing. Measure the cost of each listing. A program that cannot attach follows the spec's "opens nothing" rule. (executor: main)

## 2. Tabs
- [ ] 2.1 One dot and one word per tab: `ui.rs` (`paint_workspace_tab_session_dots`, width helpers, `sessions_summary`, reusing `member_icon_session_status`), tests in `ui_model.rs`; scenario `Several sessions, one dot`. (executor: main)

## 3. Sources
- [ ] 3.1 `made_remote::sessions::active`: record type, per-program readers for Claude Code, OpenCode and Grok Build, merge and bounds; tests with stand-ins. (executor: builder, tier: standard)
- [ ] 3.2 Codex reader over its socket; Unix only until Windows is verified. Delivered last and separable. (executor: builder, tier: standard)
- [ ] 3.3 Browse operation for the active list, companion and client, older helpers left out. (executor: main)

## 4. Screen
- [ ] 4.1 Merge with Made's tabs, interval and wake rules in `app.rs`; both sections in `recent_sessions.rs`. (executor: main)
- [ ] 4.2 Rows, headings, order that holds under the pointer, attach launch. (executor: main)
- [ ] 4.3 Stop and delete, Local and SSH. (executor: main)

## Checkpoint
- [ ] Every scenario of `spec.md` has a passing test; fmt, clippy and the full suite pass.

## 5. Delivery
- [ ] 5.1 `PRIVACY.md`, `README.md`, wiki; fresh review (security, data, performance, experience); `verify`; ask before `archive`. (executor: main)
