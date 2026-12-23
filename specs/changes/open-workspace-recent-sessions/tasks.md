# Tasks: open-workspace-recent-sessions

Readiness: `analyze` must pass before implementation; review runs `verify` against the persisted spec.

## Global constraints

- Work on a feature branch from `main`; no push, merge or release without the user.
- Test-first: write the scenario's test, see it fail, implement. Fixtures are synthetic and built in the test; never copy a real session store into the repository, and never open the developer's own stores from a test (set the data-directory variables or `HOME` to a temporary folder).
- Never run a CLI's delete, archive or purge command against real data. Probes use a scratch data directory.
- Limits: `MAX_SESSIONS = 200`, `SOURCE_DEADLINE = 5 s`, title 1,000 characters (first-prompt label 120), folder 4096 bytes, branch 255 bytes, identifier `[A-Za-z0-9_-]{1,128}` not starting with `-`. Per conversation file at most the first 1 MiB and the last 128 KiB are read.
- No new network, no process spawned by a reader, no `.write`/create on a store. Workspace lints apply; no new warnings; `cargo fmt`.
- Windows builds the app but not the companion; readers must compile and work there for Local.
- `claude_privacy.rs` forbids `.claude` paths in the Claude Code follow sources and `made-remote/src/claude.rs`. Keep that test unchanged; the reader goes in its own module, outside those files, with its own tests.

## Known store facts (observed 2026-12-22 on macOS; archive, headless and moved-folder facts confirmed in 1.1 with the Claude Agent SDK 0.3.356 on synthetic sessions, and in program documentation)

| Program | Store | Fields | Leave out |
|---|---|---|---|
| Claude Code 2.1.356 | `$CLAUDE_CONFIG_DIR` or `~/.claude`, `projects/<encoded folder>/<id>.jsonl` | last `custom-title.customTitle`, else last `ai-title.aiTitle`, else first non-meta user text; `cwd` and `gitBranch` on message lines (`cwd` was found up to 687 KB from the start); titles were within 34 KB of the end; a `relocated.relocatedCwd` line replaces `cwd`; `claude --resume <id>` finds a session from any folder | first message with `isSidechain: true`, files with no message, `entrypoint` starting `sdk-`; archived: `projects/<folder>/<id>/archived.json` with `archived: true`, unless a user message is newer than its `at` |
| Codex 0.179.0 | `$CODEX_HOME` or `~/.codex`, `state_5.sqlite`, table `threads` | `id`, `name`, `title`, `preview`, `cwd`, `git_branch`, `created_at_ms`, `updated_at_ms`, `recency_at_ms` | `archived = 1`, `thread_source` other than `user`, `source` = `exec`; `title` can be the whole first prompt, so it is a label when equal to `first_user_message` (compared inside the query, never selected) |
| OpenCode 2.6.7 | `$XDG_DATA_HOME` or `~/.local/share`, `opencode/opencode.db`, table `session_v2`; a database from before it has only `session`, which 2.x leaves behind unchanged after copying it | `id`, `title`, `directory`, `time_created`, `time_updated` (ms); no branch | `parent_id` not null, `time_archived` not null |
| Grok Build 1.0.116 | `$GROK_HOME` or `~/.grok`, `sessions/<encoded folder>/<id>/summary.json` | `info.id`, `info.cwd`, `generated_title`, `session_summary`, `head_branch`, `created_at`, `updated_at`, `last_active_at` | `session_kind` = `subagent`, `subagent_resume` or `headless`; `num_messages` = 0; archived marker: its dashboard only drops the row and `/resume` still lists it, so none is expected |
| Antigravity CLI 1.6.2 | `~/.gemini/antigravity-cli`, `conversation_summaries.db`, table `conversation_summaries` | `conversation_id`, `title`, `preview`, `workspace_uris` (JSON array of `file://` URIs), `last_modified_time`; no branch | `parent_conversation_id` not empty, `killed = 1`; archived: `annotations/<id>.pbtxt` has `archived:true` (small text file without conversation text) |

Database opening: `state_5.sqlite` was in WAL mode with no `-wal`/`-shm` beside it, and a plain read-only open failed. All three databases use WAL. Rule: `-wal` and `-shm` both present, open `mode=ro`; `-wal` without `-shm`, failed read; `-journal` present, wait and retry; none present, open `mode=ro&immutable=1`, which takes no lock, and accept the rows only when size, modification time and the header's change counter are the same before and after and no `-wal` or `-journal` appeared, else retry. Retries end at `SOURCE_DEADLINE` as a failed read. An SQLite error of a retried read is never shown as `unrecognized format`. Select named columns only, never `*`; a missing table or column is `unrecognized format`.

## Interfaces

- 1.2 produces in `made_remote::sessions`: `enum SessionProgram { Antigravity, Claude, Codex, Grok, OpenCode }`; `struct SessionRecord { program, id: String, title: Option<String>, directory: String (UTF-8, absolute; a session in a folder that is not UTF-8 is unlisted), directory_state: DirectoryState { Ready, Missing, Unreadable }, branch: Option<String>, created_ms: Option<i64>, updated_ms: i64 }`; `enum SourceFailure { Unreadable, UnrecognizedFormat, TimedOut }`; `struct SessionList { now_ms: i64, home: Option<String>, records: Vec<SessionRecord>, truncated: bool, failures: Vec<(SessionProgram, SourceFailure)> }`; `fn read_sessions(programs: &[SessionProgram], env: &Environment) -> SessionList`; `fn valid_session_id(&str) -> bool`; `fn resume_arguments(SessionProgram, id: &str) -> Option<Vec<OsString>>`, the only definition of those arguments. Consumed by 2.1, 3.1, 3.2.
- 2.1 needs no capability flag: staging compares the server's helper with the shipped one byte for byte before a browse grant or a tab, so an older helper shows as SSH-06 `UpdateRequired`, never as a connected one. It produces `BrowseOperation::{BrowseSessions { programs }, BrowseSessionsResult { offset, data: Chunk, done }, BrowseResumeCheck { program, path }, BrowseResumeChecked { program, path, result: ResumeCheck { Ready, FolderMissing, FolderUnreadable, ProgramMissing } }}` (JSON of `SessionList`, checked with `SessionList::is_valid` on arrival; total under 4 MiB, which 200 records at their limits fit) and an optional `resume: Option<String>` on `Operation::Open`, omitted from the wire when `None`. Consumed by 2.2.
- 3.1 produces `TerminalTarget`-independent resume data on the launch path (`LaunchRequest::resume: Option<ResumeSession { id }>`), and `Integration::session_program() -> Option<SessionProgram>` (`None` by default, so an integration without sessions is valid), through which reader and resume arguments are reached. Consumed by 3.2, 4.1.
- 3.2 produces the headless model `made_app::recent_sessions::RecentSessions` (per-host state, filter, selection, generation) with `rows()`, `state()`, `set_filter()`, `select()`, `activate()`. Consumed by 4.1.

## 1. Readers

- [x] 1.1 Probe the unknowns in scratch data directories, using each CLI's own help and docs first: how Claude Code marks an archived session (`Ctrl+E` in `/resume`) and a headless one; which archived marker Antigravity CLI stores outside conversation text; whether each resume command accepts a session from its folder and what `claude --resume` needs when the session moved folder (`relocated`, worktrees); whether Codex `name`/`title` can both be prompt text; the journal mode of every database. Record the answers in the table above. When an archived marker cannot be read inside the boundary, stop and ask the user, because the spec promises those sessions are absent. (executor: main)
- [x] 1.2 `crates/made-remote/src/sessions.rs` with one submodule per program, `Cargo.toml` (`rusqlite`, feature `bundled`, exact version), tests in `crates/made-remote/tests/sessions.rs`: fields, title precedence, exclusions, invalid identifiers, unsafe text, unknown schema, WAL states, symlink escape, giant file, 5,000 sessions, deadline, a store relocated by its variable, store files byte-identical after the read, markers absent from the serialized list. (executor: builder, tier: standard)
- [x] 1.3 Prove the companion still builds and starts on its Linux targets with glibc 2.31 with bundled SQLite, and record the size change of app and companion. Result (aarch64, release): companion 9,963,752 to 13,007,648 bytes, highest symbol GLIBC_2.30; app not measured. (path: `.github/workflows/ci-ssh-remote.yml` only if the container lacks a C compiler) (executor: main)

## Checkpoint

- [ ] `cargo test -p made-remote` passes; `Hostile identifiers`, `Stores are left as they were`, `Large stores stay bounded` and the reader half of `Conversations never surface` hold.

## 2. Server side

- [x] 2.1 Protocol and companion: `crates/made-remote/src/protocol.rs` (operations, bounds), `main.rs` (`browse_sessions`; launch arguments from `resume_arguments`, Grok without `dashboard`; folder revalidated), closed-surface comments; tests in `crates/made-remote/tests/protocol.rs`, `session_resume.rs`: markers absent from frames and companion logs, round trip, older companion, unbounded and hostile replies, one start across a reattach. (executor: main)
- [x] 2.2 Client: `crates/made-app/src/remote_workspace.rs` (browse purpose, one read in flight, chunk reassembly, stale discard, second validation, update-required state, resume launch); tests in `crates/made-app/tests/remote_workspace.rs`. (executor: main)

## Checkpoint

- [ ] `Remote session list`, `Remote session resume and reconnect` and `Remote session failures stay contained` pass against the loopback companion.

## 3. App model

- [x] 3.1 Resume launch: `crates/made-app/src/integrations/mod.rs` and each integration (AIA-07 declarations), `tui.rs`, `workbench.rs`, `open_workspace.rs`, `app.rs`; no fallback-directory retry for a resume; reader and resume of a relocated store use the same environment; the tab remembers the session it was opened for until its program reports another or ends; lookup of the live session id per integration for `An open session is selected, not duplicated`. Tests in `crates/made-app/tests/integration_modules.rs`, `open_workspace.rs`, `workspace_tabs.rs`. (executor: main)
- [x] 3.2 `crates/made-app/src/recent_sessions.rs`: merge, age text, filter, states, selection by session, generation; Local worker with a repaint wake (`RE-02`), nothing scheduled for ages (`RE-01`); triggers in `app.rs`. States include detection running, helper unavailable and update required, and a read starts when detection finishes. Markers absent from app state, logs and the copied report. Tests in a new `crates/made-app/tests/recent_sessions.rs` plus `idle_repaint.rs` and `idle_wake.rs`. (executor: main)

## Checkpoint

- [ ] `Resuming each program's session`, `Resume arguments are declared per integration`, `Missing folder`, `A double click opens one tab`, `Filter`, `Ages read naturally`, `Rows do not move under the pointer`, the whole of `Conversations never surface` (Local and SSH), `No reading without the screen` pass; launch-argument tests of the launch buttons are unchanged and pass.

## 4. Screen

- [x] 4.1 `crates/made-app/src/ui.rs` and the new `recent_sessions_view.rs`: split in `open_workspace_surface` and segment switch painted in the brand row but registered before the host bar, because `brand_row_ui` runs last to keep Close at the end of the Tab order; host, browse and launch notices move out of `folder_area_ui`, which paints them inside the tree area today, to a band above the sides, while the 1000-entry and unreadable-child notices stay with the tree; `screen_keyboard` ignores tree keys and Cmd/Ctrl+Enter while the folder side is hidden; `sessions_side_ui`, launch bar wrapping in `launch_bar_ui`, Tab order, tooltips and accessible names, `ScreenCommand` variants, Escape in the filter; reuse `theme.rs` fills, scroll style and icons; `theme.rs` only for a missing glyph. Tests in `crates/made-app/tests/ui_model.rs`. (executor: main)
- [ ] 4.2 Run the app (`run` skill) with synthetic stores at 900×600, 1280×800, 1920×1200 and 720×480; compare screenshots with the mockups and correct spacing, truncation, hover and focus. Then open one real session of each installed CLI, with the user's agreement, because a resume changes that session. (executor: main)

## Checkpoint

- [ ] `One merged list, newest first`, `Row text degrades cleanly`, `Loading, empty and partial failure`, `Compact layout switches sides`, `Keyboard only`, `Launch buttons fit half the card` and the modified `Open Workspace Screen` scenarios pass.
- [ ] `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` pass. State: fmt and clippy pass; the last full suite had 4,530 passes and 4 failing tests. Three SVG animation tests (`media_view`, `rendered_images`) fail the same way on main at 3b4da31. `supervisor_idle` with a bound Claude spool fails intermittently (3 loop passes, limit 2), only with `grok` on `PATH`; it was seen on this branch and not on main, the supervisor code is unchanged, and one same binary both failed and passed.

## Deletion facts (probed 2026-12-22 on synthetic stores in a scratch home)

| Program | Deletion | Observed |
|---|---|---|
| Antigravity CLI 1.6.2 | `agy conversations clean --yes <id>` | without `--yes` it refuses when not interactive; unknown id exits 1 |
| Claude Code | none; Agent SDK 0.3.356 `deleteSession` removes `projects/<folder>/<id>.jsonl`, then `projects/<folder>/<id>/` | read in its source and type notes |
| Codex 0.179.0 | `codex delete --force <id>` | without `--force` it refuses when not interactive; unknown id exits 1 |
| Grok Build 1.0.116 | `grok sessions delete <id>` | asks nothing; unknown id exits 0 |
| OpenCode 2.6.7 | `opencode session delete <id>` | works through its background service, which it starts when none runs; unknown id exits 1 |

All of them work from any folder and left the other session in place.

## 4b. After the user's first trial

- [x] 4b.1 OpenCode reader takes `session_v2` when it exists; test with both tables. (executor: main)
- [x] 4b.2 No sessions side without an agent: `ui.rs`, `app.rs`, `recent_sessions.rs`; scenario `No agent on the host` in `ui_model.rs`. (executor: main)
- [x] 4b.3 Deletion: `made_remote::sessions` (`delete_arguments`, `delete_session`), browse operations `BrowseSessionDelete`/`BrowseSessionDeleted`, client and companion on a thread of its own, `app.rs`, `recent_sessions_view.rs`; tests with stand-in programs only, never a real store. (executor: main)
- [x] 4b.4 `PRIVACY.md`, `README.md`, wiki; fresh review of 4b: two reviewers, then a re-review with every finding resolved. Accepted: a Claude Code deletion whose data folder cannot be changed at all is told as partly done; after leaving a server mid-deletion, the session can be opened for up to 60 seconds. Full suite: 4,618 passes, 3 failures, the SVG animation tests that also fail on main. (executor: main)

## 5. Delivery

- [x] 5.1 `PRIVACY.md` and `README.md`: say what is read, where, and that it stays in memory and on the SSH connection. (executor: main)
- [ ] 5.2 Test against a real SSH server when the user has one available; otherwise record it as `UNVERIFIED`. Current state: `UNVERIFIED`. (executor: main)
- [ ] 5.3 Fresh review (security and privacy, UI, performance lenses), `verify`, wiki update (security, layout, ADR), then ask the user before `archive`. (executor: main)
