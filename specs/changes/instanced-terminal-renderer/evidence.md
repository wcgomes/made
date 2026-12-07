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

## RE-09 verdict (cycles, from the three-way table above)

- Stream 100 Hz versus the old renderer: 0.448 → 0.288 G cycles/s, 36% fewer (target ≥ 30%): met.
- Versus Ghostty: spinner 20 Hz +10.6% (0.073 vs 0.066), stream 20 Hz +11.9% (0.113 vs 0.101), stream 100 Hz +3.6% (0.288 vs 0.278); target within 15%: met on all three.

## RE-06 frame cost (probe `gpu_grid_frame_cost`, release, 200×60 pane at ppp 2.0, UI pass + record building + `prepare`, no submit or device wait)

| Case | Median | p90 | Target |
|---|---|---|---|
| Unchanged grid | 0.032 ms | 0.038 ms | 2 ms |
| One changed row | 0.054 ms | 0.063 ms | 3 ms |
| One new line scrolling the grid | 0.119 ms | 0.139 ms | — |
| Whole grid redrawn in place, shifted by one | 0.118 ms | — | — |
| Every row changed | 0.418 ms | — | — |

## Checks at cfd2880

- `env -u BROWSER cargo test -p made-app --no-fail-fast`: 2617 passed, 0 failed, 16 ignored. With `BROWSER` set (this session runs inside Made), the 6 `launch_env_characterization` tests fail on the environment only.
- `cargo test -p made-terminal`: pass. `cargo clippy --workspace --all-targets -- -D warnings`: clean. `cargo fmt --all --check`: clean.
- Reference screens: 51 images approved by the user side by side on 2026-12-07, committed as references.
