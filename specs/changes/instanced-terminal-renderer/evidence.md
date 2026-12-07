# Evidence: instanced-terminal-renderer

## Baseline (2026-12-06, before the change)

Reference machine: Apple M4 Pro, macOS, release build at commit 7f355a7 (main 0076d91 plus this spec). Harness `scripts/perf/terminal-cpu.sh`, default window size, 3 runs each.

| Workload | Runs (% CPU) | Median |
|---|---|---|
| spinner 20 Hz | 5.4, 3.5, 3.8 | 3.8 |
| stream 20 Hz | 4.0, 4.6, 4.5 | 4.5 |
| stream 100 Hz | 16.1, 16.9, 19.3 | 16.9 |

5 s `sample` of the main thread, stream 100 Hz (run 3): 3287 samples, 351 busy. Inside eframe `run_ui_and_paint` (335):

| Part | Samples | Share of busy |
|---|---|---|
| `TerminalPane::ui` | 135 | 38% |
| └ `TerminalCore::snapshot` (every cell converted, `map_cell`) | 39 | 11% |
| └ `GridRenderer::frame` / `rebuild_rows` | 44 | 13% |
| └ `paint_grid` (row layout, mesh reuse) | 43 | 12% |
| rest of the egui UI pass | 60 | 17% |
| egui-wgpu `paint_and_update_textures` | 106 | 30% |
| └ `CommandEncoder::finish` | 35 | |
| └ `Renderer::update_buffers` (vertex/index copy) | 34 | |
| └ `Queue::submit` | 18 | |
| └ `get_current_texture` | 7 | |
| egui `tessellate` | 14 | 4% |
