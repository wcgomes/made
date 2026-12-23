# Tasks: open-workspace-active-sessions

Readiness: `analyze` must pass before implementation; review runs `verify` against the persisted spec. State: the user approved the outcome on 2026-12-22; the fresh-context read of `analyze` ran on 2026-12-22 and its 15 findings are resolved in `spec.md`, except the choices listed under Interfaces.

## Observed facts (2026-12-22, macOS)

Probed in a scratch home with a local stand-in model, so without the user's sessions, accounts or quota. The services the probes started were stopped and their data deleted.

| Program | Listing | Status | Attach | Delete while running |
|---|---|---|---|---|
| Claude Code 2.1.356 | `claude agents --json`: `id`, `pid`, `kind`, `cwd`, `sessionId`, `name`, `startedAt`, `status`, `state` | documented: `status` `busy`/`waiting`/`idle`; `state` `working`/`blocked`/`done`/`failed`/`stopped` (background only) | `claude attach <id>`, background only: joins a running turn, and hanging up leaves it running. Interactive sessions are listed with `kind` `interactive` and no `id` | `claude stop <id>` (also takes the full UUID) exits 0 and the session leaves the listing, then its files can go. Removing the file without stopping leaves the process alive and listed. `claude rm` keeps the conversation and can remove a worktree: do not use |
| OpenCode 2.6.7 | `opencode api get /api/session/active`: `{"data":{"ses_…":{"type":"running"}}}`; idle ones are absent | running only; pending `/api/session/{id}/permission` and `/form` tell attention (from its API description, not exercised) | the TUI with `--session <id>` joins the run, and closing it leaves it running | `opencode session delete <id>` exits 0, stops the run and deletes it |
| Codex 0.179.0 | app-server socket, WebSocket frames: `thread/loaded/list`, `thread/list`, `thread/read` | `idle`, `active` + `waitingOnApproval`/`waitingOnUserInput`, `systemError`, `notLoaded`; `idle` and `active` seen, the flags only in its generated schema | `codex resume <id>`, with or without `--remote unix://`, joins the server's thread and leaves it running; a plain `codex` uses a server that listens, so it is listed too | `codex delete --force <id>` exits 0, and the thread leaves the server |
| Grok Build 1.0.116 | `~/.grok/active_sessions.json` (already read by Made); `grok leader list --json` lists processes, not sessions | only through the `grok-made` hook log | none found | not probed: no trash outside tabs |
| Antigravity CLI 1.6.2 | `conversation_summaries.db`: `status` `CASCADE_RUN_STATUS_RUNNING`/`_IDLE`, `not_fully_idle`; `presence/<id>.lock` is held open and locked by the process that has the conversation open, and stays on disk after it (probed with the user's account and permission, Hydrogen model, conversation deleted) | running and idle; waiting for an approval reads as running | none: a second process is let in, so a row outside tabs opens nothing | `agy conversations clean --yes <id>` skips an open conversation and still exits 0 |

- `opencode service status` prints `stopped` without starting the service: ask it before `opencode api`.
- `codex app-server daemon version` fails when no server listens and starts none. The app-server protocol is marked experimental.
- An OpenCode run ends as `interrupted` when an `opencode run` client is killed; a prompt sent through the service goes on with no client.
- Codex `delete` also accepts a session name, which is why `open-workspace-recent-sessions` requires a UUID.

## Global constraints
- Tests use stand-in programs and scratch homes; no real store, service or account.
- Interval 5 s after an answer, limit 5 s per source, 100 rows, only while the screen shows (RE-01, RE-08).

## Interfaces and choices
- Antigravity CLI: `fcntl(F_GETLK)` on `presence/<id>.lock` where the platform's locks answer it, else `/proc/locks` on Linux; not on Windows. The OS code lives in `made-platform`.
- Codex socket: `$CODEX_HOME/app-server-control/app-server-control.sock`, default `~/.codex`; not on Windows. A missing or refusing socket means no server and no failure.
- OpenCode: `opencode service status` first; ids not in the stored list are not listed.
- Stop limit 10 s of the 60 s of a deletion. A local tab's end is proven by the exit of its terminal's child; an SSH tab's by the confirmation of its teardown.
- Attach: `claude attach <id>` with the 8-digit id of the listing, `opencode --session <id>`, `codex resume <id>`. The record carries that id; it is checked like a session id.
- A change in which sessions are active reads the stored list once more.

`made_remote::sessions` gains (serde, `deny_unknown_fields`, `Debug` without titles or folders, like its neighbours):

```rust
pub const MAX_ACTIVE: usize = 100;
pub enum ActiveStatus { Attention, Running, Idle, Open }
pub struct ActiveSession {
    pub program: SessionProgram,
    pub id: String,
    /// What the program's attach takes; `None` when it cannot attach.
    pub attach: Option<String>,
    /// Runs in the program's background, where Made can stop it.
    pub background: bool,
    pub title: Option<String>,
    pub directory: Option<String>,
    pub directory_state: Option<DirectoryState>,
    pub status: ActiveStatus,
    pub since_ms: Option<i64>,
}
pub struct ActiveList { pub now_ms: i64, pub sessions: Vec<ActiveSession>, pub failures: Vec<(SessionProgram, SourceFailure)> }
impl ActiveList { pub fn is_valid(&self) -> bool }
/// `programs`: the detected ones, each with the executable its launch uses.
pub fn read_active(programs: &[(SessionProgram, PathBuf)], environment: &Environment) -> ActiveList;
pub fn attach_arguments(program: SessionProgram, attach: &str) -> Option<Vec<OsString>>;
/// What is known to run the session that is to be deleted.
pub enum DeletionStart { Inactive, Background, TabClosed }
// delete_session(program, id, start, executable, environment)
// SessionDeletion gains: Running (Inactive, but a source says it is active), NotStopped, StoppedOnly
```

- `Inactive`: active in a source means `Running` and nothing is deleted. `Background`: Claude Code is stopped by the short id its own listing gives for that UUID, then polled until gone; OpenCode and Codex go straight to their deletion. `TabClosed`: wait up to the stop limit until no source has it, else `NotStopped`. A source that gives no answer in time means `NotStopped`; one that refuses the question or is off means not active.

## 1. Facts still open
- [x] 1.1 Attaching and cost, see the table: Claude Code, OpenCode and Codex join a running session; Grok Build and Antigravity CLI do not. One listing takes 10 to 70 ms. (executor: main)

## 2. Tabs
- [x] 2.1 One dot and one word per tab: `ui.rs` (`paint_workspace_tab_session_dots`, width helpers, `sessions_summary`, reusing `member_icon_session_status`), tests in `ui_model.rs`; scenario `Several sessions, one dot` and every scenario of the MODIFIED tab requirements, for each program, Local and SSH (`fake_integration.rs`, `workspace_tabs.rs`). (executor: main)

- [x] 2.2 Tab tooltip as one marked line per fact (asked for by the user on 2026-12-23): `TabTooltip` and `tab_tooltip_ui` in `ui.rs`, folder and branch from `workbench.rs`. (executor: main)
- [x] 2.3 Grok Build starts without `dashboard` (asked for by the user on 2026-12-23): `integrations/grok/mod.rs`, `made-remote/src/main.rs` and the launch tests. (executor: main)

## 3. Sources
- [x] 3.1 `made_remote::sessions::active`: record type, per-program readers for Claude Code, OpenCode, Grok Build and Antigravity CLI, merge and bounds, no log or disk write; tests with stand-ins. (executor: builder, tier: standard)
- [x] 3.2 Codex reader over its socket; Unix only until Windows is verified. Delivered last and separable. (executor: builder, tier: standard)
- [x] 3.3 Browse operation for the active list, companion and client, older helpers left out. (executor: main)

## 4. Screen
- [x] 4.1 Merge with Made's tabs, interval and wake rules in `app.rs`; both sections in `recent_sessions.rs`. (executor: main)
- [x] 4.2 Rows, headings, one selection across sections, filter, failure line, accessible names, rows that hold under the pointer, attach launch. (executor: main)
- [x] 4.3 Stop and delete, Local and SSH. (executor: main)

## Checkpoint
- Review findings of 2026-12-23 resolved: other active sessions of a tab are counted across its programs and also when idle; an attached tab is remembered until its deletion ends; each program is asked and shown on its own, Local and SSH; a crashed listing blocks a deletion. Known limits: a Grok Build entry whose process identifier another process took over stays active; OpenCode costs two short runs per running session and round.
- [ ] Every scenario of `spec.md` has a passing test; fmt, clippy and the full suite pass.

## 5. Delivery
- [ ] 5.1 `PRIVACY.md`, `README.md`, wiki; fresh review (security, data, performance, experience); `verify`; ask before `archive`. (executor: main)
