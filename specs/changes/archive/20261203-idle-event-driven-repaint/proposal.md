# Proposal: Idle event-driven repaint

## Intent
Made is an interface; the work happens in the TUIs it hosts. Yet an idle Made window on macOS uses about 20–25% CPU, because the UI redraws the whole window on a fixed polling cadence even when nothing changed, and the SSH transport wakes every millisecond. Made should be near zero CPU at rest and stay fast and fluid when something does happen, for local and SSH workspaces alike.

## Scope
- New domain `resource-efficiency` (source spec `specs/resource-efficiency.md`, created on archive).
- The app event loop and every background source that feeds it: local PTY, explorer tree/watcher/preview, git status/diff/branches/worktrees, bridge (OpenCode), Claude Code and Grok follow, updates, TUI detection, file operations, rendered/media views, Open workspace screen, SSH probes and the remote client.
- The SSH remote client transport in the app and the `made-remote` companion on the server.
- Painting while the window is minimized or occluded.
- Short fixed-period wakeups of client background threads (PTY child monitor, bridge accept loop, explorer watcher).
- Cost of a frame whose terminal grid did not change.
- Automated idle-repaint regression tests and recorded idle CPU evidence.

## Non-goals
- Moving VT parsing off the UI thread.
- Changing the GPU backend, eframe/egui versions, or the 14 ms cadence used while the UI is actively changing.
- Changing remote latency budgets, protocol heartbeats, or the SSH wire protocol.
- Memory reduction or energy work beyond the CPU and wakeup outcomes below.

## Approach
Replace "poll every frame, so keep frames coming" with "sleep until something wakes the window". Every background source signals the window when it delivers something; timers schedule a frame only at their real deadline and only when the expiry changes what is shown; periodic internal checks run off the UI thread and wake it only on a change. Hidden-tab output keeps being consumed but at a coalesced cadence. The SSH client and companion block on their pipes/sockets instead of sleeping in 1 ms loops. Terminal rows that did not change reuse their previous text layout, so frames that must happen (cursor blink, other-surface updates) are cheap. Tests assert that an idle app requests no frame.

Measured baseline (2026-12-02, macOS, Made release, one SSH tab visible, idle): 20–26% CPU; the main thread spent ~36% of samples inside `run_ui_and_paint`, mostly terminal text relayout in `render::paint_grid`; idle cadence is 150 ms local, 50 ms with a connected bridge or a visible SSH tab; the remote client transport sleeps 1 ms per loop.

## Decision index
- **New domain `resource-efficiency`:** idle cost spans local, SSH and every integration; no existing domain owns it. The existing frame-pacing and hidden-tab guarantees in `opencode-session-follow` and `ssh-remote-workspaces` stay unchanged.
- **No timer fallback poll while idle:** a periodic safety-net frame would keep a floor of CPU and hide missing wakes. Instead, every source has a wake and a test proving it (RE-02). Cost if wrong: a missed wake shows stale state until the next input; the per-source tests are the mitigation.
- **Hidden-tab output coalesced to at most 4 wakes per second:** keeps the child unblocked and queues bounded without driving the visible tab's frame rate.
- **Unfocused-window blink is not re-specified:** `specs/made-ui-ux.md` already requires a steady cursor without focus and the code implements it with window focus (`terminal_view.rs`); the unfocused idle test guards it.
- **Hidden output drains at least every 300 ms:** draining a fast producer completely at 4 wakes per second would move parsing cost to the UI thread; a child may be slowed by backpressure, as today, but never stalled longer than one coalescing window. 250 ms was planned, but with the window's own frames it exceeded the 4 frames per second cap.
- **Idle tests run in real time with an eframe-faithful harness:** the app uses `Instant` for blink, notices and debounces; the harness (`tests/idle_harness`) runs logic and UI inside one egui pass like eframe and runs a frame only at the deadline the app asked for. Frame counts come from the harness, not a new `Metrics` counter.
- **SSH idle and wake tests live in-crate:** the remote client reaches a workbench only through the attach thread, so they use the existing in-crate fake-stream bench in `workbench.rs`.
- **Wake is captured on the first logic pass:** `AppModel` builds `AppWake` from the context its first `logic` receives and hands it to workbenches and app states; constructors and test call sites stay unchanged.
- **Blocking SSH transport:** `SshProcess` (`made-platform`) already reads the `ssh` child's pipes on its own threads and the client polls its channels every millisecond; the stream gains a blocking wait until data, exit or a deadline, so the client sleeps without `poll(2)`, which also works on Windows. The companion replaces its 1 ms loops with one event channel waited with the next deadline.
- **Row layout reuse is in scope:** even with no idle frames, blink and other-surface frames repaint the grid; reusing unchanged rows makes those frames cheap.
- **Numeric targets:** frame counts are deterministic and asserted on all platforms; CPU percentages are SHOULD-level, measured on the macOS reference machine, and labeled `UNVERIFIED` elsewhere until measured.

## Clarifications
- **Q:** Do the fixes cover local and SSH work?
  **A:** Yes. Event-driven repaint, row reuse and the regression tests cover both; the blocking transport is SSH-only and covers the client and the server companion.

## Wiki conflicts to resolve on ingest
- `wiki/architecture.md` says VT parsing runs off the UI thread; `TerminalPane::pump` feeds the core on the UI thread (`crates/made-app/src/terminal_view.rs`).
- `wiki/performance.md` and `wiki/architecture.md` describe the 14 ms cadence without the idle cadences (150 ms / 50 ms) this change removes.
