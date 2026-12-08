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

## After the change, three-way, first attempt (2026-12-07) — SUPERSEDED

Invalid: Ghostty ignored its config under a private HOME and ran at 99×35, and the workload drew at the pty's start size, not the final grid. Kept for history; see the matched-grid result below.

Old = main 0076d91, new = branch at cfd2880, Ghostty 1.4.0 (`scripts/perf/ghostty-cpu.sh`, 200×55 window, default config).

| Workload | Old instr/s (G) | New | Ghostty | Old cycles/s (G) | New | Ghostty | Old CPU % | New | Ghostty |
|---|---|---|---|---|---|---|---|---|---|
| spinner 20 Hz | 0.112 | 0.058 | 0.051 | 0.110 | 0.073 | 0.066 | 8.0 | 5.4 | 4.2 |
| stream 20 Hz | 0.204 | 0.088 | 0.124 | 0.122 | 0.113 | 0.101 | 9.0 | 5.5 | 6.4 |
| stream 100 Hz | 0.744 | 0.311 | 0.488 | 0.448 | 0.288 | 0.278 | 30.1 | 21.4 | 12.9 |

New versus old: 48–58% fewer instructions, 7–36% fewer cycles. New versus Ghostty: fewer instructions on both streams, 6–12% more cycles. CPU time stays higher than Ghostty at 100 Hz with nearly equal cycles, so Made's threads run at lower frequency (efficiency cores), which costs less energy than the percentage suggests.

Remaining main-thread split at stream 100 Hz (`sample`, after the row-reuse fix): the egui UI pass about 25%, VT parsing about 17%, egui-wgpu encode and submit about 36%, the grid's own code under 1% of CPU.

## RE-09 verdict in cycles (first attempt) — SUPERSEDED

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

## Three-way at matched grid (2026-12-07, final)

Harness after ef6a685: the workload re-reads its size every tick and writes grid and ticks to a stats file; Ghostty is sized by CLI flags (`--cols 114 --rows 49`) to Made's default grid. Old = main 0076d91 with the same harness, new = branch at ef6a685, Ghostty 1.4.0. Interleaved per workload, 3 runs each. Every run drew at 114×49 and reached the same tick rate in all three apps (≈18.8/s at 20 Hz, ≈82/s at 100 Hz), so no terminal throttled the workload.

Medians:

| Workload | Instr/s (G) old | new | Ghostty | new vs old | new vs Ghostty | Cycles/s (G) old | new | Ghostty | CPU % old | new | Ghostty |
|---|---|---|---|---|---|---|---|---|---|---|---|
| spinner 20 Hz | 0.110 | 0.065 | 0.051 | −41% | +27% | 0.083 | 0.074 | 0.069 | 3.1 | 2.6 | 2.0 |
| stream 20 Hz | 0.203 | 0.081 | 0.130 | −60% | −38% | 0.109 | 0.082 | 0.070 | 3.1 | 2.4 | 2.5 |
| stream 100 Hz | 0.743 | 0.307 | 0.521 | −59% | −41% | 0.338 | 0.261 | 0.240 | 12.1 | 9.9 | 10.5 |

**RE-09 verdict (instructions, target ≥ 35% fewer than old on each workload): met** (−41%, −60%, −59%). Ghostty reference: Made does fewer instructions on both streams and 27% more on the spinner; that gap is the fixed per-frame cost (full egui pass for every frame), the target of the next spec.

Per-run output:

```
old     workload=spinner hz=20 run=1 ginstr_s=0.110 gcycles_s=0.093 cpu=4.1 nj_s=760308 grid=114x49 ticks_s=18.7
old     workload=spinner hz=20 run=2 ginstr_s=0.116 gcycles_s=0.083 cpu=3.1 nj_s=438144 grid=114x49 ticks_s=18.8
old     workload=spinner hz=20 run=3 ginstr_s=0.109 gcycles_s=0.071 cpu=2.9 nj_s=105174 grid=114x49 ticks_s=18.7
old     median_ginstr_s=0.110 median_gcycles_s=0.083 median_cpu=3.1
new     workload=spinner hz=20 run=1 ginstr_s=0.081 gcycles_s=0.092 cpu=3.1 nj_s=2257049 grid=114x49 ticks_s=18.8
new     workload=spinner hz=20 run=2 ginstr_s=0.056 gcycles_s=0.074 cpu=2.3 nj_s=165679 grid=114x49 ticks_s=18.8
new     workload=spinner hz=20 run=3 ginstr_s=0.065 gcycles_s=0.065 cpu=2.6 nj_s=572617 grid=114x49 ticks_s=18.7
new     median_ginstr_s=0.065 median_gcycles_s=0.074 median_cpu=2.6
ghostty workload=spinner hz=20 run=1 ginstr_s=0.050 gcycles_s=0.062 cpu=2.0 nj_s=2271329 grid=114x49 ticks_s=18.8
ghostty workload=spinner hz=20 run=2 ginstr_s=0.057 gcycles_s=0.080 cpu=2.2 nj_s=4216230 grid=114x49 ticks_s=18.8
ghostty workload=spinner hz=20 run=3 ginstr_s=0.051 gcycles_s=0.069 cpu=2.0 nj_s=3928809 grid=114x49 ticks_s=18.9
ghostty median_ginstr_s=0.051 median_gcycles_s=0.069 median_cpu=2.0
old     workload=stream hz=20 run=1 ginstr_s=0.203 gcycles_s=0.109 cpu=3.1 nj_s=730674 grid=114x49 ticks_s=18.7
old     workload=stream hz=20 run=2 ginstr_s=0.203 gcycles_s=0.109 cpu=3.1 nj_s=112218 grid=114x49 ticks_s=18.8
old     workload=stream hz=20 run=3 ginstr_s=0.205 gcycles_s=0.114 cpu=3.3 nj_s=113670 grid=114x49 ticks_s=18.9
old     median_ginstr_s=0.203 median_gcycles_s=0.109 median_cpu=3.1
new     workload=stream hz=20 run=1 ginstr_s=0.082 gcycles_s=0.084 cpu=2.4 nj_s=863496 grid=114x49 ticks_s=18.9
new     workload=stream hz=20 run=2 ginstr_s=0.081 gcycles_s=0.080 cpu=2.3 nj_s=114093 grid=114x49 ticks_s=18.7
new     workload=stream hz=20 run=3 ginstr_s=0.081 gcycles_s=0.082 cpu=2.4 nj_s=131151 grid=114x49 ticks_s=18.7
new     median_ginstr_s=0.081 median_gcycles_s=0.082 median_cpu=2.4
ghostty workload=stream hz=20 run=1 ginstr_s=0.130 gcycles_s=0.066 cpu=2.6 nj_s=1704578 grid=114x49 ticks_s=18.7
ghostty workload=stream hz=20 run=2 ginstr_s=0.130 gcycles_s=0.070 cpu=2.5 nj_s=1867636 grid=114x49 ticks_s=18.8
ghostty workload=stream hz=20 run=3 ginstr_s=0.130 gcycles_s=0.079 cpu=2.2 nj_s=2237696 grid=114x49 ticks_s=18.9
ghostty median_ginstr_s=0.130 median_gcycles_s=0.070 median_cpu=2.5
old     workload=stream hz=100 run=1 ginstr_s=0.743 gcycles_s=0.366 cpu=10.7 nj_s=1089622 grid=114x49 ticks_s=83.1
old     workload=stream hz=100 run=2 ginstr_s=0.741 gcycles_s=0.325 cpu=12.1 nj_s=363654 grid=114x49 ticks_s=82.2
old     workload=stream hz=100 run=3 ginstr_s=0.749 gcycles_s=0.338 cpu=12.2 nj_s=834207 grid=114x49 ticks_s=82.1
old     median_ginstr_s=0.743 median_gcycles_s=0.338 median_cpu=12.1
new     workload=stream hz=100 run=1 ginstr_s=0.305 gcycles_s=0.218 cpu=8.7 nj_s=906983 grid=114x49 ticks_s=82.3
new     workload=stream hz=100 run=2 ginstr_s=0.317 gcycles_s=0.261 cpu=9.9 nj_s=895717 grid=114x49 ticks_s=82.3
new     workload=stream hz=100 run=3 ginstr_s=0.307 gcycles_s=0.292 cpu=11.9 nj_s=620814 grid=114x49 ticks_s=82.2
new     median_ginstr_s=0.307 median_gcycles_s=0.261 median_cpu=9.9
ghostty workload=stream hz=100 run=1 ginstr_s=0.520 gcycles_s=0.240 cpu=10.6 nj_s=5637182 grid=114x49 ticks_s=82.3
ghostty workload=stream hz=100 run=2 ginstr_s=0.525 gcycles_s=0.261 cpu=10.5 nj_s=7441544 grid=114x49 ticks_s=82.5
ghostty workload=stream hz=100 run=3 ginstr_s=0.521 gcycles_s=0.206 cpu=7.8 nj_s=4444887 grid=114x49 ticks_s=83.1
ghostty median_ginstr_s=0.521 median_gcycles_s=0.240 median_cpu=10.5
```

Why instructions: the delivery review ran fixed work on a performance core and under `taskpolicy -b` (efficiency core): the same instructions took 63% more cycles. Cycles and CPU time therefore vary with core placement; instructions repeat within a few percent (see the per-run lines).

## Platforms

- macOS (Apple M4): measured above; reference screens pass.
- Linux (GL fallback): `UNVERIFIED`. The pipeline uses no storage buffers and is tested under `downlevel_webgl2` limits on Metal only; no real GL adapter was run.
- Windows (DX12): `UNVERIFIED`. Not run.

## Known residuals (accepted at delivery review)

- `update_snapshot` is O(grid) when rows move (scroll or shifted in-place redraw): about 75 µs per frame at 200×60, close to a full `snapshot()`; under 1% of a core at 100 Hz. Removing it needs row indirection in `TerminalSnapshot`; deferred to the IO-thread spec.
- With a selection active, scrolling rebuilds and uploads every row (0.5–1.3 ms per frame depending on glyphs).
- The atlas keeps a CPU copy of its pixels (up to 64 MB at the 4096² cap); each pane keeps its snapshot and a spare cell buffer (≈1 MB at 200×60, hidden tabs included); a closed pane's GPU buffers are freed on the next `prepare` of any pane.
- Two panes thrashing a full atlas at its cap repaint continuously (each clear requests one more frame).
