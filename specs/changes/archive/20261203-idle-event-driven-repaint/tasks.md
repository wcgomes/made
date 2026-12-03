# Tasks: idle-event-driven-repaint

Readiness: `analyze` must pass before implementation; review runs `verify` against the persisted spec.

## Global constraints
- Client targets: macOS arm64/x64, Linux x64 X11/Wayland, Windows x64. Companion targets: Linux glibc x86_64/aarch64, macOS x86_64/arm64. No new OS-specific code outside `made-platform`, except in `made-remote` (companion) which is already Unix-only on the server side.
- Domain crates stay UI-free: no `egui` outside `made-app`. Wakes cross crate boundaries as a plain callback (see Interfaces).
- Keep `crate::metrics::ACTIVE_REPAINT_INTERVAL` (14 ms) for frames while output is flowing or input/animation is in progress; idle cadences and "pending work → poll" loops are removed.
- A wake is called after the send it announces and never while holding a lock the UI thread takes.
- "Requests a frame" in tests means the repaint deadline seen by the idle harness (egui repaint callback, which sees in-pass requests and requests from other threads).
- Hidden-tab coalescing window: 300 ms (250 ms left no room for the window's own frames under the 4 frames per second cap); a hidden pump stopped by its per-frame cap asks for another coalesced wake.
- Visible pump stopped by its per-frame cap asks for a frame at `ACTIVE_REPAINT_INTERVAL`.
- Tests are written first and must fail before the matching implementation.
- Every changed crate passes `cargo clippy --all-targets -- -D warnings` and `cargo fmt --check`; no new suppressions.

## Interfaces
- 1.1 produces `crates/made-app/tests/idle_harness/mod.rs`: `IdleApp::new(AppHarness)`, `IdleApp::run_idle(Duration) -> IdleReport { frames, frame_times, repaint_requested, reasons }`, `IdleApp::input(events)`; `AppHarness::window_focused: Option<bool>`. Done.
- 2.1 produces `pub type Wake = std::sync::Arc<dyn Fn() + Send + Sync>;` in `made-terminal`, `made-explorer` and `made-bridge` (`made-remote` keeps `Client::set_wake`). Worker constructors or a `set_wake` take it and call it after every send the UI consumes. The callback is visibility-blind; the app's closure decides between an immediate and a coalesced wake.
- 2.2 produces `made_app::wake::AppWake` (`Clone`), built by `AppModel` from the context of its first `logic` pass, with `wake()` (`request_repaint_after` 1 ms, one pass; egui runs two passes for a zero delay) and `wake_after(Duration)` (`request_repaint_after`, one pass); paced wakes dedupe through an armed-until deadline so only the first wake in a window reaches egui. Workbenches and app states receive it when created or when it first exists.
- 4.2 produces a blocking wait on `made_remote::client::ClientStream` (data, exit, stderr end or timeout), implemented by `made_platform::ssh::SshProcess`.

## 0. Baseline
- [x] 0.1 Record baseline on the reference machine (evidence.md). Cases (a), (b) on the dev build and (d) with the user's help are measured at 6.2. (executor: main)

## 1. Idle and wake tests first
- [x] 1.1 Idle harness. (path: crates/made-app/tests/idle_harness/, app_harness/mod.rs) (executor: main)
- [x] 1.2 Idle tests for RE-01 local configurations: local unfocused, local focused blinking (≤20 frames on phase boundaries), OpenCode connected (fake bridge client), Claude Code live session idle (fake), Grok tab idle (fake), Open workspace screen, notice expiry (one frame at the deadline). Confirm they fail today. (path: crates/made-app/tests/idle_repaint.rs) (executor: builder)
- [x] 1.3 Per-source wake tests for RE-02 local sources reachable from the app harness: PTY output and exit, tree load, watcher event, file view load, git status/diff/branches/discard/worktree results, bridge connection/snapshot/event, Claude/Grok follow, TUI detection, file operation, rendered document/media result, Open workspace results, update events. Each: idle app, deliver one result, assert a frame is requested with no other trigger. Confirm the failing ones. (path: crates/made-app/tests/idle_wake.rs) (executor: builder)
- [x] 1.4 In-crate tests with the fake remote stream bench in `workbench.rs`: SSH visible idle runs no frames; every remote message kind (terminal output, root listing, file view, git, branches, discards, sessions, Claude/Grok state, disconnect, prompt) requests a frame; hidden busy SSH tab ≤40 frames in 10 s. Local hidden `yes` tab: ≤40 frames in 10 s, no hidden grid paint, never stalled >300 ms, first frame after switching shows latest output. (path: crates/made-app/src/workbench.rs tests, crates/made-app/tests/idle_repaint.rs) (executor: main)

## Checkpoint
- [x] The new tests compile and fail for the expected reasons; existing suites still pass.

## 2. Wake plumbing
- [x] 2.1 Add `Wake` and call it after every send in workers: PTY reader and monitor (crates/made-terminal/src/pty.rs); watcher, preview, preview refresh, media, save (crates/made-explorer/src/); bridge accept, connection threads and event delivery (crates/made-bridge/src/server.rs, events.rs). [P] (executor: builder)
- [x] 2.2 Add `AppWake` and hand it to workbenches and app-wide states, replacing `frame_ctx` uses for waking. (path: crates/made-app/src/wake.rs, app.rs, workbench.rs, integrations/) (executor: main)
- [x] 2.3 Wire `AppWake` into every `made-app` worker that the UI polls, including the tree loader, watcher installer and preview loader spawned in explorer_view.rs, and every thread named `made-*` in crates/made-app/src (git, worktree, discards, file ops, updates, TUI detection, shell-root check, Claude spool/agents, Grok plugin/diagnostics, rendered images, isolated render, media, highlight, open-workspace git, workspace prepare, SSH probe/stage/attach/close/grok install/remote preview, host name, trash probe). (executor: builder)
- [x] 2.4 Remote client wakes on every delivered message kind; non-terminal messages wake regardless of tab visibility; terminal output of a hidden remote tab wakes coalesced; reconnect attempt threads wake on completion (replacing the 50 ms `reconnect_wake` poll). (path: crates/made-remote/src/client.rs, crates/made-app/src/workbench.rs) (executor: main)
- [x] 2.5 Timers: shell-root revalidation and Claude Code liveness run on worker/timer threads and wake only on a state change; notice TTL, git status debounce, SSH reconnect backoff and the update check schedule one frame at their real deadline. (paths: crates/made-app/src/workbench.rs, app.rs, updates.rs, integrations/claude_code/{follow,tab}.rs) (executor: main)

## Checkpoint
- [x] verify RE-02 per-source wake tests pass.

## 3. Remove polling cadences
- [x] 3.1 Remove the idle cadences at the end of the local tick (150 ms / 50 ms) and the visible-remote 50 ms poll; request 14 ms only while output flowed this frame, a pump hit its cap, or input/animation is in progress. (path: crates/made-app/src/workbench.rs, terminal_view.rs) (executor: main)
- [x] 3.2 Replace every "pending work → poll" request with wakes: app.rs (TUI detection, Open workspace busy, update busy), ui.rs, workbench.rs remote busy phases, grok/diagnostics.rs, explorer_view.rs, rendered_view.rs, media_view.rs, diff_view.rs. Keep requests that drive a visible animation or progress indicator. (executor: main)
- [x] 3.3 Hidden-tab output: wake with `wake_after(HIDDEN_COALESCE)` (300 ms); drain without painting the hidden grid; re-arm while output remains queued. (paths: crates/made-app/src/terminal_view.rs, workbench.rs) (executor: main)

## Checkpoint
- [ ] verify RE-01, RE-03 scenarios: idle and hidden-tab tests pass; manual check on the reference machine that typing, scrolling, tab switching, explorer, preview, git and SSH feel unchanged.

## 4. SSH transport and background threads without periodic polling
- [x] 4.1 Test: an idle client over a counting fake stream makes at most a few loop passes per second and heartbeat and request timeouts still fire. Confirm failing. (path: crates/made-remote/src/client.rs tests) (executor: main)
- [x] 4.2 Client: add a blocking wait to `ClientStream` (data, child exit, stderr end, or timeout), implement it in `SshProcess` (crates/made-platform/src/ssh.rs) with a notification from its reader/stderr threads and an exit waiter; the client loop waits until the next deadline (heartbeat, request expiry, prompt) or a queued write/cancel/answer notifies it. Retry paths (held replies, writer `WouldBlock`) may use short waits only while they hold data. (paths: crates/made-remote/src/client.rs, crates/made-platform/src/ssh.rs) (executor: builder)
- [x] 4.3 Companion: replace the main loop's and the attachment writer's 1 ms sleeps (supervisor.rs) and the watcher's 20 ms `recv_timeout` (filesystem.rs) with blocking waits on one event channel plus the next deadline (lease expiry, Claude/Grok ticks no faster than today). (paths: crates/made-remote/src/supervisor.rs, filesystem.rs) (executor: builder)
- [x] 4.4 RE-08: PTY child monitor waits on the child instead of polling every 15 ms; bridge accept blocks instead of sleeping 10 ms; explorer watcher debounce waits without a timeout while no event is pending. Existing exit, connection and file-change tests must pass. (paths: crates/made-terminal/src/pty.rs, crates/made-bridge/src/server.rs, crates/made-explorer/src/watch.rs) (executor: builder)

## Checkpoint
- [x] verify RE-05, RE-08: transport tests pass; existing remote suites (`remote_workspace`, `remote_watch`, `remote_file_ops`, `ssh_servers`, made-remote tests) pass.

## 5. Cheap frames
- [x] 5.1 Add a test-visible row layout counter, write the RE-06 tests (unchanged frame lays out no row; one changed row lays out one), then cache laid-out rows keyed by row content, style, font and scale; cursor and selection overlays stay out of the cached row. Renderer image tests must match. (path: crates/made-app/src/render.rs, crates/made-app/tests/renderer.rs) (executor: builder)

## 6. Evidence
- [x] 6.1 Full `cargo test --workspace`, clippy and fmt.
- [ ] 6.2 Measure on the reference machine against 0.1: RE-01 (idle CPU unfocused/focused, one local + one SSH tab), RE-02 latency, RE-04 (minimized with output), RE-05 (client and companion wakeups), RE-06 (frame CPU), RE-08 (thread wakeups); record in evidence.md with platform labels; update `wiki/performance.md` and `wiki/architecture.md` through the wiki ingest step. (executor: main) Partial: local idle measured; SSH, focused blink, RE-04 and real RE-02 latency pending the user (evidence.md).

## Checkpoint
- [ ] verify all scenarios; CPU targets met or gaps reported.
