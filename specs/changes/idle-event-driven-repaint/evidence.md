# Evidence: idle-event-driven-repaint

## Baseline (0.1) — 2026-12-02, reference machine (macOS 27.2, Apple silicon), Made release from `~/Applications/Made.app`

Case (c), SSH tab visible, window unfocused, idle; two `ssh` children attached:
- `top -l 13 -s 5`, 60 s: CPU 16.5–38.8%, typical 24–27%; POWER 17.9–39.3; 26 threads; idle wakeups counter +621 over 55 s (≈11/s as reported by `top` IDLEW).
- 5 s `sample` of the main thread: 1880 samples; 720 inside eframe `run_ui_and_paint`, of which ~600 under `made_app::render::paint_grid` (text layout).
- `ssh` children: 0.0% CPU.

Earlier the same day (PID 36484, 93 min uptime): 20–26% CPU, 31 threads, 11:21 of user CPU.

Not measured, with reason:
- (a) local tab unfocused and (b) focused blinking: the running instance is the user's working session, so its tabs were not switched; these cases are measured on the development build at 5.2 and compared to the cadence-derived expectation (150 ms idle cadence = ~6.7 full frames/s).
- (d) companion on the server: no non-interactive SSH access from this session; to be measured with the user at 5.2.

## After the change (6.2) — 2026-12-02, reference machine (macOS 27.2, Apple silicon), release build of branch `claude/idle-event-driven-repaint` (uncommitted tree)

Separate instance (private HOME and TMPDIR, so the user's running Made was not touched), one local tab, idle, launched frontmost; the user switched to Activity Monitor during the run, so the window was unfocused for most of it:
- `top -l 13 -s 5`, 60 s: CPU 0.0–0.3%, mean ≈0.05% (baseline case (c): typical 24–27%); idle wakeups counter +2 over 60 s (baseline ≈11/s); 19–20 threads.
- 5 s `sample`: 4122 main-thread samples, 0 inside eframe `run_ui_and_paint` (baseline 720 of 1880).
- RE-01 unfocused target (<0.5%): met for one local tab. RE-08 proxy: process idle wakeups ≈0.03/s.

Headless evidence (automated, this platform): RE-01 `idle_repaint` (7 configurations, 0 frames idle; blink ≤2 frames/s); RE-02 `idle_wake` (22 sources within budget) and the in-crate SSH idle module; RE-03 `idle_hidden` and the hidden SSH test (≤40 frames / 10 s, drained every ≤500 ms); RE-05 client RE-05 unit tests and `supervisor_idle` (≤2 loop passes/s with the production spool bound); RE-06 `renderer` release probe: unchanged 200×60 median 0.84 ms, one changed row 0.87–0.89 ms.

Not measured, with reason:
- RE-01 with an SSH tab and the companion side of RE-05/RE-08: needs the user's SSH access (non-interactive ssh from this session fails).
- RE-01 focused with a blinking cursor, RE-02 end-to-end latency in the real window, RE-04 minimized with output: need driving the window (typing, minimizing); to be measured with the user.
- Linux and Windows: UNVERIFIED (Windows code paths not compiled from this machine).

### SSH tab (6.2) — 2026-12-02, same machine; server: local Apple `container` (Ubuntu 26.04, arm64, glibc 2.43)

Separate release instance of the branch (private HOME, short TMPDIR); companion built from the branch for `aarch64-unknown-linux-gnu` (rust:1-bookworm), installed under `0.0.0-dev`. One local tab plus one SSH terminal tab on the server, idle:
- Client, window unfocused, `top -l 13 -s 5`: CPU 0.0% in all 13 samples; idle-wakeup counter unchanged (baseline case (c): 24–27%, ≈11/s). RE-01 SSH target (<0.5%): met.
- Client, window focused: CPU 0.0% in all 13 samples. The bash prompt's cursor did not blink (steady by default), so this is the no-blink focused case; the blinking case remains covered only by `idle_repaint` (≤2 frames/s).
- Companion (supervisor + `--stdio` + shell), 60 s via `/proc` per-thread counters: 3 CPU ticks (≈0.05%); context switches: main loop 61 (≈1/s, Grok inventory tick while Grok is on the server), PTY monitor 61 (1 s exit fallback), file-watch threads 95 + 80 (inotify events from other sessions writing in the shared spool/Grok directories, not a timer). No thread above ≈1.6 wakes/s; no 1 ms loop (the pre-change supervisor slept 1 ms per pass). RE-05 and RE-08 companion side: met.
- Open workspace screen connected over SSH (browse `--stdio` only): client 0.0–0.3%, browse process 0 wakeups in 60 s.

Still not measured: RE-04 minimized with output, RE-02 latency in the real window, focused window with a blinking cursor. Linux/Windows clients: UNVERIFIED.
