# Performance

Made's v1 performance evidence is a final release-build pass on Linux x64 under **Xvfb/llvmpipe software rendering**. It is explicitly not a hardware-GPU, native-desktop, macOS, or Windows result. The measurements and method are recorded below and summarized in the [v1 evidence record](records/20261026-v1-evidence.md). Product targets are SHOULD-level in [`specs/changes/archive/20261029-opencode-session-follow-v1/spec.md`](../specs/changes/archive/20261029-opencode-session-follow-v1/spec.md).

## Final measured results

Environment: AMD Ryzen 9 7900X3D (12C/24T), 15.9 GB RAM; no `/dev/dri`; Vulkan lavapipe + llvmpipe; Xvfb 1280×800 and 720×480; release build; isolated `HOME`/`XDG_*`/`TMPDIR`; 10,000-file workspace and three live tabs.

| Measurement | Result | Budget / note |
|---|---|---|
| Startup, 10,000 files, first tab | 108.7–115.3 ms | 2,000 ms; release/Xvfb software |
| Startup, later tabs | 8.9–14.4 ms | 2,000 ms; per-tab preparation |
| `cwd_to_root` | 3.29–3.74 ms | 500 ms; report to Explorer root |
| Tab activation | 2.94–4.68 ms | Product activation to submitted paint pass |
| Terminal input-to-render | 5.11–5.39 ms | 50 ms; release path |
| Preview roundtrip | 7.5–10.7 ms | Open plus close |
| Explorer hide | 3–6 ms | No explicit spec budget |
| Frame p95 after 14 ms repaint calibration | 14.86–15.80 ms | Under 16.667 ms; idle, normal, flood, hidden-output, 3 tabs |
| Hidden grid paints | 0 | Hidden tabs consume bounded output without painting |
| Hidden 3-tab memory | Bounded | Observation from the run, not a long-duration leak test |
| Idle CPU, one local tab, unfocused (2026-12-02, Apple silicon) | ≈0.05% (was 24–27% with an SSH tab) | Event-driven repaint; see [evidence](../specs/changes/archive/20261203-idle-event-driven-repaint/evidence.md) |
| CPU with a TUI-like workload, 1700×1080 window (2026-12-06, Apple M4 Pro) | spinner 10 Hz 2.3% (was 6.4%); spinner 20 Hz 4.1% (11.2%); stream 20 Hz 4.7% (16.0%); stream 100 Hz 16.0% (34.0%) | `top` %CPU, not comparable across runs; current numbers in [Measuring terminal CPU](#measuring-terminal-cpu) |

## Agent Browser

Measured on 2026-12-24 on an Apple M4 Pro, macOS 27.2, release build, installed Chrome, a page of 1280×800 points at two pixels per point, from the event Made sends to the decoded image (egui adds at most one frame). Contract: AB-09 in [`agent-browser`](../specs/agent-browser.md).

| Measurement | Result | Budget |
|---|---|---|
| Click to the changed image, 30 clicks | median 37 ms, worst 40 ms | 100 ms |
| Scrolling with a wheel event every 16 ms | 55 images per second | 30 per second |
| Still page on screen | no images; about 4 wakeups per second in the whole process | RE-08 |

Repeat with `scripts/stage-browser.sh release` and `cargo test --release -p made-app --lib -- --ignored --nocapture live_page_speed`. Debug builds decode images many times slower: never judge fluidity in one.

## How the numbers are produced

- Active repaint cadence is calibrated to 14 ms and runs only while output flows or input/animation is in progress; idle frames are zero.
- Activation, cwd, preview, and layout metrics end at the **first submitted paint pass** via an end-of-pass callback, not at the start of UI work.
- Startup is measured to an interactive terminal/root listing for a 10,000-file workspace; tree loading is lazy and off the UI thread.
- `cwd_to_root` measures validated OSC 7 report to Explorer root change, not a shell prompt scrape.
- Frame pacing is measured with harness frame intervals in software rendering; it is not a native click-to-pixel or hardware 60 fps claim.
- Hidden-work evidence includes three live tabs with sustained output, zero hidden grid paints, and bounded hidden queues/scrollback.

## Terminal frame cost

While a TUI animates or streams, CPU is frames times cost per frame. Contract: RE-06, RE-09, RE-10 in [`specs/resource-efficiency.md`](../specs/resource-efficiency.md); design and evidence in [the archived change](../specs/changes/archive/20261207-instanced-terminal-renderer/design.md).

- **Output wakes its own frame.** Visible terminal output (local and SSH) wakes the window paced to the 14 ms cadence; a frame that consumed output asks for no follow-up. The removed follow-up doubled frames.
- **The grid is drawn on the GPU per cell** (`crates/made-app/src/grid_gpu/`): one record per cell, rows addressed through a row map, so a moved row changes only its map entry. Exception: rows with block, shade or square graphics are rebuilt when they move, because their edges are snapped from the absolute row (fractional row heights left 1-px gaps).
- **The snapshot is incremental.** `TerminalCore::update_snapshot` converts only damaged rows and matches moved rows by hash on any damage: TUIs redraw in place (partial damage on every row), so matching only on full damage rebuilt everything. Still O(grid) when rows move (about 75 µs at 200×60), accepted.
- **Cadence stays at 14 ms.** An adaptive 30 fps was rejected: `opencode-session-follow` asks for 60 fps sustained output. AutoVsync already stops frames above the display rate.
- **What remains (2026-12-07):** the egui pass and egui-wgpu tessellation, upload and submit of the whole UI every frame, and VT parsing on the UI thread. The grid itself is under 1% of a core.
- **Compositor parked.** Skipping the egui pass for terminal-only frames needs Made's own winit loop instead of eframe; its readiness review found the terminal pump, wake channel and many eframe behaviors (system font provider, Dock icon, hidden-until-first-paint, Wayland redraw timeout, IME output order) to port, for a measured gain of about 0.6 CPU points. Proposal and findings: commit `7257264`.
- **VT core kept.** `libghostty-vt` would not lower CPU (parsing is a small share); it stays an option only for ZWJ sequences or Kitty images ([0004](decisions/0004-alacritty-terminal-fallback.md)).

### Large output

A burst is limited by how much a frame takes from the queue, not by parsing.

- **Reads are joined while they wait** (`crates/made-terminal/src/output.rs`, and `client.rs` and `supervisor.rs` of `made-remote`): macOS gives 1 KiB per PTY read and Linux up to 4 KiB, and every queue is bounded in chunks. Without joining, a frame took at most 128 of them. On a server, the output that waits is also bounded in bytes (128 KiB between the program and Made's process there, and 128 KiB in the queue to the client, with bounded socket buffers): whatever comes after a Ctrl-C waits behind it on a slow connection.
- **A visible terminal parses for at most 7 ms per frame** (`VISIBLE_PUMP_BUDGET`), whatever the bytes, so a fast computer takes more and a slow one still paints and reads keys.
- 2026-12-26, Apple M4 Pro, release build, `cat` of 58 MB of coloured lines: local 7.0 s before, 0.7 s after; SSH tab to a container on the same computer 4 to 9 s before, 0.7 s after. Endless output (`yes`) takes about 0.8 of a core now, 0.2 before, for more than ten times the output.
- Unchanged by this: idle 0.0% CPU, spinner at 20 Hz 2%, stream at 60 Hz 4%. While an agent animates, the main thread waits 99.5% of the time.

Git status of a local tab is read again no sooner than four times what the last read took (at most 5 s) while files keep changing; the first change is still read after 200 ms.

### Measuring terminal CPU

- Harness: `scripts/perf/terminal-cpu.sh <spinner|stream> <hz> [runs]` and `scripts/perf/ghostty-cpu.sh ... --cols C --rows R`; compare medians of **instructions retired** per second.
- Do not compare `top` %CPU or cycles across runs on Apple silicon: the same work took 63% more cycles on an efficiency core, and %CPU moved more than 2× between rounds of one binary. Instructions repeat within a few percent.
- Size Ghostty to Made's grid (Made's default window is 114×49); the workload's output scales with the grid.
- Ghostty 1.4 ignores `$HOME/.config/ghostty/config` under a private `HOME`; pass settings as CLI flags (`--config-default-files=false --window-width= --window-height=`).
- Made and Ghostty start the shell at a default pty size and resize afterwards, so a workload must re-read its size every tick (`tui_workload.py` does).
- 2026-12-07 at 114×49, G instructions/s (Made / Ghostty): spinner 20 Hz 0.057 / 0.050, stream 20 Hz 0.081 / 0.130, stream 100 Hz 0.304 / 0.521; old egui painter 0.110 / 0.203 / 0.743.

## Interpretation rules

- **Software versus hardware:** all final p95/frame values are software-rendered. Hardware-GPU pacing and a reference-machine input latency remain pending. Do not claim hardware 60 fps from this pass.
- **Product metric versus native input:** tab activation and input-to-render are product-path measurements. They are not native keypress-to-photon measurements.
- **Bounded memory:** “bounded” means no unbounded queue/scrollback growth was observed in the measured run; it is not a soak/leak test.
- **Earlier passes:** the historical 16.675–20.195 ms software p95 and 172–277 ms 10k startup predate the final 14 ms repaint/paint-timing fixes. Use the final release table above for the current build.
- **Scope:** Xvfb has no window manager; WSL2 is not a native Linux desktop. Native X11/Wayland, macOS, Windows/ConPTY, native IME/clipboard/mouse, and live real-OpenCode switching remain pending.

## Commands and evidence

```bash
cargo build --release -p made-app
cargo test -p made-app --test performance

# General smoke shape used for software evidence; isolate HOME/XDG/TMPDIR.
Xvfb :99 -screen 0 1280x800x24 -ac -listen tcp &
DISPLAY=127.0.0.1:99 LIBGL_ALWAYS_SOFTWARE=1 WINIT_UNIX_BACKEND=x11 \
  target/release/made-app --smoke-test 2500 /path/to/workspace
```

Method and results are recorded above; current results and caveats are also summarized in the [v1 evidence record](records/20261026-v1-evidence.md). Platform interpretation: [Platform matrix](testing/platform-matrix.md). The raw evidence tree and historical run logs were removed after summarization; do not read old pre-terminal-first numbers as current certification.

Related: [Testing strategy](testing/strategy.md), [Platform matrix](testing/platform-matrix.md), [Architecture](architecture.md).
