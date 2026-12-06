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
| CPU with a TUI-like workload, 1700×1080 window (2026-12-06, Apple M4 Pro) | spinner 10 Hz 2.3% (was 6.4%); spinner 20 Hz 4.1% (11.2%); stream 20 Hz 4.7% (16.0%); stream 100 Hz 16.0% (34.0%) | Release builds with a frame counter; see [Terminal frame cost](#terminal-frame-cost) |

## How the numbers are produced

- Active repaint cadence is calibrated to 14 ms and runs only while output flows or input/animation is in progress; idle frames are zero.
- Activation, cwd, preview, and layout metrics end at the **first submitted paint pass** via an end-of-pass callback, not at the start of UI work.
- Startup is measured to an interactive terminal/root listing for a 10,000-file workspace; tree loading is lazy and off the UI thread.
- `cwd_to_root` measures validated OSC 7 report to Explorer root change, not a shell prompt scrape.
- Frame pacing is measured with harness frame intervals in software rendering; it is not a native click-to-pixel or hardware 60 fps claim.
- Hidden-work evidence includes three live tabs with sustained output, zero hidden grid paints, and bounded hidden queues/scrollback.

## Terminal frame cost

While a TUI animates or streams, CPU is frames times cost per frame; the 2026-12-06 pass cut both. Rules that keep it low:

- **Output wakes its own frame.** Visible terminal output (local and SSH) wakes the window paced to the 14 ms cadence, so a frame that consumed output asks for no follow-up; only a pump backlog or pending input does. The removed follow-up doubled frames (a 10 Hz spinner ran 20 frames/s).
- **Rows are cached by content, not position.** A row keeps its laid-out glyphs and their tessellated mesh relative to its top; a row that scrolled reuses the layout, runs and mesh of the row it moved from, translated. A frame lays out and tessellates only rows whose cells are new.
- **Mid-pass atlas growth.** egui normalizes text uvs by the font atlas size when the pass ends, and a glyph laid out after the grid painted can grow the atlas; `render::settle_font_atlas`, called last in `AppModel::ui`, rescales the uvs of the meshes painted that pass.
- **Cadence stays at 14 ms.** Lowering it under sustained output (an adaptive 30 fps) was rejected: `opencode-session-follow` asks for 60 fps sustained output.
- **What remains.** The per-frame floor is egui-wgpu copying every vertex to the GPU and submitting (about a third of the main thread's frame), plus the Metal driver threads. Removing it needs a retained terminal renderer (own wgpu pipeline and buffers in a paint callback, with egui's font texture); deferred as high cost and risk for the remaining gain.

Method: an isolated release instance (private `HOME`/`TMPDIR`) with a temporary frame counter, a `.zshrc` that runs a Python workload (spinner and status box redrawn in place, optionally streaming lines), `top` over 15 s and `sample` for the stack split.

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
