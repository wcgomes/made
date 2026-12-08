# Proposal: Instanced terminal renderer

## Intent
Made hosts the TUIs where the real work happens, so CPU it spends drawing competes with that work. Idle cost is already near zero (`resource-efficiency` RE-01), but while a TUI animates or streams Made still spends a large share of a core: the terminal grid is turned into egui text layout and tessellated meshes on the CPU and every vertex is copied to the GPU each frame. Terminals such as Alacritty and Ghostty keep the grid on the GPU as per-cell data and draw it with a shader; Made should do the same.

## Scope
- Domain `resource-efficiency`: RE-06 (frame cost) is modified; sustained-output CPU targets and rendering fidelity are added.
- The terminal grid drawing of local and SSH tabs: text, backgrounds, cell-drawn graphics (box drawing, blocks, braille and the other ranges `cell_glyphs.rs` draws as geometry), cursor, selection, decorations.
- A committed, reproducible measurement harness for the sustained-output workloads, and recorded before/after evidence on the reference machine.

## Non-goals
- Replacing the VT core (`alacritty_terminal`) with `libghostty-vt`; that is a later change behind the `TerminalCore` boundary, and this renderer consumes only Made-owned snapshot types so it does not depend on the core.
- Removing eframe or decoupling terminal frames from egui UI passes (the compositor step); the rest of the window keeps redrawing through egui as today.
- Moving VT parsing off the UI thread.
- Changing the 14 ms active cadence, idle behavior (RE-01 to RE-05, RE-08), terminal fonts, palette, or any other surface (explorer, editor, diff, media, Open workspace screen).
- New terminal features (ligatures, images, grapheme-cluster shaping).

## Approach
The terminal pane draws through a wgpu paint callback with its own pipeline. Each visible cell becomes a small per-cell record (glyph slot, colors, attributes) kept in a GPU buffer; a frame rewrites only the records of rows that changed and issues a few draw calls. Each glyph is laid out once with egui's fonts (same faces and fallback order as today) and its pixels are copied into a glyph atlas owned by the renderer; cell-drawn graphics are rasterized once into the same atlas from today's snapped geometry. Scrolling moves rows through a row map instead of re-uploading them. The egui text layout, tessellation and vertex upload for the grid go away. Everything outside the grid stays in egui.

Baseline measured 2026-12-06 on the reference machine (Apple M4 Pro, release build, isolated `HOME`, default window size, TUI-like workload: a spinner and status box redrawn in place under synchronized output, optionally streaming one line per tick): spinner 20 Hz 5.3–7.3% CPU; stream 20 Hz 7.8–10.2%; stream 100 Hz 27.3–30.1%. A 5 s `sample` at stream 100 Hz: the main thread carries about 80% of process CPU (`ps -M`); of its busy samples, about 34% is egui-wgpu vertex copy and submit, 34% terminal row building and layout (`TerminalPane::ui` → `rebuild_rows`, `paint_grid`), 11% egui tessellation, 20% the rest of the UI and the event loop. That first measurement used an ad-hoc workload. The committed harness (`scripts/perf/terminal-cpu.sh`, median of three runs, recorded in `evidence.md`) gives spinner 20 Hz 3.8%, stream 20 Hz 4.5%, stream 100 Hz 16.9%, close to `wiki/performance.md`; These later proved unreliable as a metric (see clarifications); RE-09 ended up in instructions retired. Its `sample` also shows `TerminalCore::snapshot` converting every cell every frame (11% of the main thread's busy samples), which RE-09's "scale with rows that change" rule covers, so the change also makes the snapshot incremental.

## Decision index
- **Instanced per-cell renderer over retained row meshes:** chosen by the user. It removes glyph layout and tessellation for the grid as well as the vertex upload (most of the main thread's busy work; run building stays, so the gain is below the 80% the sample buckets suggest), at the cost of re-implementing glyph rasterization, font fallback and cell graphics; retained row meshes would have kept today's pixels but left row layout in every frame that changes rows.
- **Glyph pixels from egui, atlas owned by the renderer:** each new glyph is laid out once with egui's fonts (same faces, fallback order and system fallback) and its texels are copied into the renderer's atlas; cell graphics are rasterized once from today's snapped geometry. Keeps glyph coverage and rasterization without a second font stack; see [design](design.md#glyph-pixels-come-from-egui-the-atlas-is-ours).
- **Pixel identity is dropped as a requirement:** a different drawing path cannot guarantee egui's exact pixels; RE-10 restates fidelity as observable properties plus reviewed reference images, replacing the RE-06 pixel-identity rule and its "Rendering unchanged" scenario.
- **RE-06 frame-time targets stay at 2 ms / 3 ms** and now include the renderer's GPU preparation on the UI thread; the change adds upload rules instead of tightening times.
- **No runtime switch to the old renderer:** the old path stays only until parity tests pass, then is removed, so there is one renderer to maintain.
- **Incremental snapshot (added after the harness baseline, main-session ruling):** `TerminalCore` updates a kept snapshot instead of building a new one, converting only damaged rows, and gives each row a content id that survives scrolling; it feeds both run building and the GPU row map. Cost if wrong: the work grows by one task in `made-terminal`.
- **Consumes `made_terminal` snapshot types only:** keeps the later `libghostty-vt` swap independent of this change.
- **Targets compare one committed harness:** CPU percentages are SHOULD-level on the reference machine and `UNVERIFIED` elsewhere, as in RE-01.

## Clarifications
- **Q:** Which retained renderer shape?
  **A:** Instanced per-cell renderer with its own glyph atlas (user choice, 2026-12-06).
- **Q:** Which CPU targets?
  **A:** Spinner 20 Hz ≤ 2%, stream 20 Hz ≤ 3%, stream 100 Hz ≤ 8% (user choice, more aggressive than the proposed 2.5/4/12%). Risk recorded: the estimate leaves the rest of the egui UI, VT parsing on the UI thread and Metal threads in place, so the 100 Hz target may need the later compositor or IO-thread change; a miss is reported with the measured split, not hidden.
- **Q:** How is visual fidelity accepted without pixel identity?
  **A:** Reference screens captured with the old and new renderer, approved by the user side by side, then committed as references with a small tolerance.
- **Q:** Readiness review rulings (main session, 2026-12-06), each recorded in the design: scrolling uses a row map so moved rows are not re-uploaded; GPU state is synchronized by generations compared in `prepare`, not consumed dirty flags; reference-image tolerance is the `egui_kittest` default threshold 0.6 with at most 0.1% differing pixels, compared on macOS only; atlas starts at 1024² and doubles to at most 4096² or the device limit, then clears and repopulates; harness takes the median of three runs.
  **A:** Recorded as rulings; reported to the user for approval with the plan.
- **Q:** %CPU targets (2/3/8%) proved unmeasurable: the same binary varied more than 2x between rounds on Apple silicon. Which metric closes the change?
  **A:** Cycles per second from `proc_pid_rusage` (user decision, 2026-12-07): at least 30% fewer than the old renderer at 100 Hz streaming and within 15% of Ghostty on every workload. Keep `alacritty_terminal` as the VT core (user decision, 2026-12-07): measured VT parsing is a small share, the renderer is independent of it, and `libghostty-vt` is only worth revisiting for ZWJ sequences or Kitty images.
- **Q:** The delivery review showed cycles also vary with core type (63% more on an efficiency core for the same work) and that the Ghostty runs had used a different grid. Which metric closes the change?
  **A:** Instructions retired per second, at least 35% fewer than the old renderer on each workload; Ghostty at the same grid recorded as reference only (user decision, 2026-12-07). Measured: −41%, −60%, −59%. Ghostty does 27% fewer instructions on the spinner, which is the fixed per-frame egui cost; that gap is the target of the next (compositor) spec.
