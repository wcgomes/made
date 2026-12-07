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

## Metric change: %CPU is not comparable on Apple silicon

`top` %CPU varied by more than 2× between rounds for the same binary (old renderer at stream 100 Hz: 16.9, 19.5, 5.4), because it measures time and macOS changes core type and frequency with machine load. From 2026-12-07 the harness reads `proc_pid_rusage` over 15 s (`scripts/perf/rusage.py`): instructions and cycles retired per second, plus CPU time. Instructions repeat within a few percent across runs.

## After the change, three-way (2026-12-07, interleaved, 3 runs each, medians)

Old = main 0076d91, new = branch at cfd2880, Ghostty 1.4.0 (`scripts/perf/ghostty-cpu.sh`, 200×55 window, default config).

| Workload | Old instr/s (G) | New | Ghostty | Old cycles/s (G) | New | Ghostty | Old CPU % | New | Ghostty |
|---|---|---|---|---|---|---|---|---|---|
| spinner 20 Hz | 0.112 | 0.058 | 0.051 | 0.110 | 0.073 | 0.066 | 8.0 | 5.4 | 4.2 |
| stream 20 Hz | 0.204 | 0.088 | 0.124 | 0.122 | 0.113 | 0.101 | 9.0 | 5.5 | 6.4 |
| stream 100 Hz | 0.744 | 0.311 | 0.488 | 0.448 | 0.288 | 0.278 | 30.1 | 21.4 | 12.9 |

New versus old: 48–58% fewer instructions, 7–36% fewer cycles. New versus Ghostty: fewer instructions on both streams, 6–12% more cycles. CPU time stays higher than Ghostty at 100 Hz with nearly equal cycles, so Made's threads run at lower frequency (efficiency cores), which costs less energy than the percentage suggests.

Remaining main-thread split at stream 100 Hz (`sample`, after the row-reuse fix): the egui UI pass about 25%, VT parsing about 17%, egui-wgpu encode and submit about 36%, the grid's own code under 1% of CPU.
