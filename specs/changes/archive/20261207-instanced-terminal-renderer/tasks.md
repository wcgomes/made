# Tasks: instanced-terminal-renderer

Readiness: `analyze` must pass before implementation; review runs `verify` against the persisted spec.

## Global constraints
- eframe/egui/egui-wgpu stay at 0.37; wgpu stays at the version eframe links (30.x), used through `eframe::wgpu` and `eframe::egui_wgpu`. New dependencies of `made-app`: `bytemuck` 1 with feature `derive`, `vello_cpu` at the version `epaint` already links (0.2); dev-dependency `egui_kittest` 0.37 with features `wgpu`, `snapshot`.
- The GPU renderer consumes only `made_terminal` snapshot types and `render.rs` run types; no `alacritty_terminal` type crosses into `made-app`.
- Idle and pacing guarantees RE-01 to RE-05 and RE-08 and their tests (`idle_repaint`, `idle_wake`, `idle_hidden`) keep passing unchanged; `TerminalPane::grid_paint_count` and `painted_text` keep their meaning.
- All four targets build and pass the headless suite; native rendering and reference-image comparison run on macOS only, other platforms skip with a logged reason and are recorded `UNVERIFIED`.
- Harness runs: release build, isolated `HOME`/`TMPDIR`, default window size, 6 s warm-up, then 15 s of `proc_pid_rusage` (`scripts/perf/rusage.py`): cycles, instructions and CPU time per second; three runs per workload, the median compared with the target.
- Reference-image comparison: `egui_kittest` threshold 0.6, at most 0.1% differing pixels per image (the test sets kittest's absolute `max_failed_pixels` to floor(0.001 × width × height) per image), pixels-per-point 1.0, 1.5 and 2.0.

## Interfaces
- 1.1 produces `scripts/perf/terminal-cpu.sh <workload> <hz> [runs]` (workloads `spinner`, `stream`) building the release app first and printing one line per run `workload=<w> hz=<hz> run=<n> ginstr_s=… gcycles_s=… cpu=… grid=CxR ticks_s=…` and a final `median_ginstr_s=… median_gcycles_s=… median_cpu=…`; consumed by 1.2 and 5.2.
- 2.1 produces `crates/made-app/tests/reference_screens.rs`, rendering named screens through `egui_kittest` wgpu snapshots into `crates/made-app/tests/snapshots/terminal/<name>@<ppp>.png`, consumed by 2.2, 4.3 and 5.1.
- 3.0 produces `TerminalCore::update_snapshot(&mut TerminalSnapshot)` (does not consume damage), `TerminalSnapshot::row_ids: Vec<u64>` and `row_hashes: Vec<u64>`, and a converted-row counter on `TerminalCore`, consumed by 3.1 and 4.1.
- 3.1 produces `grid_gpu::CellRecord` (`#[repr(C)]`, `bytemuck::Pod`), `GridRenderer` content ids per viewport row (from `row_ids`), and `grid_gpu::build_row_records(&RowRuns, &GridPalette, &mut GlyphAtlas) -> Vec<CellRecord>`, consumed by 3.3 and 4.1.
- 3.2 produces `grid_gpu::GlyphAtlas` with `slot_for(&GlyphKey | &GraphicKey, &egui::Context) -> SlotId`, the atlas generation and the counters of the design's Measuring section, consumed by 3.3.

## 1. Measurement harness and baseline
- [x] 1.1 Commit the TUI-like workload and harness script (spinner and status box redrawn under synchronized output; optional one streamed line per tick), with usage notes in the script header (RE-09) (path: scripts/perf/terminal-cpu.sh, scripts/perf/tui_workload.py) (executor: main)
- [x] 1.2 Record the baseline for spinner 20 Hz, stream 20 Hz and stream 100 Hz with the committed harness, plus a 5 s `sample` split of the main thread (RE-09) (path: specs/changes/instanced-terminal-renderer/evidence.md) (executor: main)

## Checkpoint
- [x] verify RE-09 "Harness reproducible"

## 2. Reference screens with the current renderer
- [x] 2.1 Add the reference-screen test: feed fixed byte streams into a `TerminalCore`, render the terminal pane through `egui_kittest`'s wgpu renderer at each pixels-per-point, and write PNGs for every screen RE-10 lists; skip with a logged reason when no adapter exists or the OS is not macOS (RE-10) (path: crates/made-app/tests/reference_screens.rs, crates/made-app/Cargo.toml) (executor: builder, tier: standard)
- [x] 2.2 Capture the old renderer's images as the comparison set (RE-10) (path: crates/made-app/tests/snapshots/terminal/old/) (executor: main)

## Checkpoint
- [x] the reference-screen test produces the old set on macOS and skips cleanly elsewhere

## 3. GPU renderer core
- [x] 3.0 Test first, then implement the incremental snapshot per the design: `TerminalCore::update_snapshot(&mut TerminalSnapshot)` with the damage, id, matching and counter rules of the design; switch `TerminalPane` to it (still calling `take_damage()` after) and `GridRenderer` to `row_ids` for moved rows; emulation tests prove that cells, cursor, size and the other non-id fields equal `snapshot()` after random output, scrolls, resizes, alternate screen and scrollback offset changes, the first update on an empty kept snapshot, and "update, take damage, no output, update"; tests assert a damaged but unchanged row keeps its id, a scrolled row keeps its id, and the conversion counter for undamaged and moved rows is zero; fix the `TerminalSnapshot` literals in tests so the workspace compiles (RE-09) (path: crates/made-terminal/src/emulation.rs, crates/made-terminal/src/lib.rs, crates/made-terminal/tests/emulation.rs, crates/made-app/src/render.rs, crates/made-app/src/terminal_view.rs, crates/made-app/tests/renderer.rs and other tests that build `TerminalSnapshot` literals) (executor: builder, tier: standard)
- [x] 3.1 Test first, then implement content ids per viewport row in `GridRenderer` from the snapshot's `row_ids` (a moved row keeps its id), `CellRecord` and record building from row runs: colors with dim and selection applied, flags, wide lead, graphics routed to graphic keys (RE-06) (path: crates/made-app/src/render.rs, crates/made-app/src/grid_gpu.rs, crates/made-app/tests/renderer.rs) (executor: builder, tier: standard)
- [x] 3.2 Test first, then implement `GlyphAtlas` per the design: glyph keys laid out once through egui fonts, at most one `FontsView::image()` clone per frame with new keys, texels copied at `uv_rect` with today's placement, synthetic bold over-composite and color glyphs; graphic keys with snapped width, height and phase rasterized from `cell_glyphs` geometry (`vello_cpu` for lines and circles, gap channel for double lines); atlas generation including text options and pixels-per-point; growth to the cap and clear-and-repopulate; counters (RE-06, RE-10) (path: crates/made-app/src/grid_gpu.rs, crates/made-app/src/cell_glyphs.rs) (executor: builder, tier: standard)
- [x] 3.3 Pipeline, WGSL shader and `egui_wgpu::Callback` per the design: `GridGpu` in `CallbackResources` built from the target format at start-up, per-pane instance ring and row map, generation comparison in `prepare`, eviction list for closed panes, rebuild after device loss, the three passes with egui's blending and framebuffer rule, cursor and blink from uniforms only (RE-06, RE-10) (path: crates/made-app/src/grid_gpu.rs, crates/made-app/src/grid_gpu.wgsl, crates/made-app/src/app.rs) (executor: builder, tier: standard)

## Checkpoint
- [x] headless tests with the counters assert RE-06 "Blink frame cost" (zero uploads), "One changed row", "Scrolling output" (one row uploaded) and "Skipped frames"

## 4. Switch the pane to the GPU renderer
- [x] 4.1 `TerminalPane` paints the grid through the callback for local and SSH panes, keeping input, selection, IME and overlays unchanged and keeping `grid_paint_count`/`painted_text`; a test-only switch keeps the old path for comparison (RE-06, RE-10) (path: crates/made-app/src/terminal_view.rs, crates/made-app/src/render.rs) (executor: builder, tier: standard)
- [x] 4.2 Tests for RE-10 "Scale change" (pixels-per-point, font size, text options) and "Atlas growth" (fill to the cap, clear and repopulate), and the RE-06 frame-cost probe through `egui_kittest`'s wgpu renderer (path: crates/made-app/tests/renderer.rs, crates/made-app/tests/reference_screens.rs) (executor: builder, tier: standard)
- [x] 4.3 Render the reference screens with the new renderer, produce side-by-side images with the old set, and get the user's approval; fix and repeat until approved (RE-10) (path: crates/made-app/tests/snapshots/terminal/) (executor: main)

## Checkpoint
- [x] user approved the new reference images (RE-10 visual acceptance)
- [x] verify RE-10 "Missing glyph", "Box drawing joins", "Selection and cursor", "Scale change", "Atlas growth"

## 5. Remove the old path, measure, record
- [x] 5.1 Delete `paint_grid` and its `lib.rs` re-export, `RowLayoutCache`, row meshes, `settle_font_atlas` and its call in `app.rs`, the painter drawing in `cell_glyphs`, the comparison switch, the tests that exercise only those (in `tests/renderer.rs` and `render.rs` unit tests) and `snapshots/terminal/old/`; the reference-screen test compares against the approved images (RE-10) (path: crates/made-app/src/render.rs, crates/made-app/src/cell_glyphs.rs, crates/made-app/src/app.rs, crates/made-app/src/lib.rs, crates/made-app/tests/) (executor: builder, tier: standard)
- [x] 5.2 Run the RE-06 probe and the RE-09 workloads on the reference machine; record results with the baseline and the `sample` split, and the split for any missed target (RE-06, RE-09) (path: specs/changes/instanced-terminal-renderer/evidence.md) (executor: main)
- [x] 5.3 Full suite, clippy with warnings denied, and fmt on all crates (executor: main)

## Checkpoint
- [x] verify RE-06 targets, RE-09 "Fewer instructions than the old renderer" and "Ghostty reference recorded", RE-10 "Reference screens"; idle tests unchanged and passing
