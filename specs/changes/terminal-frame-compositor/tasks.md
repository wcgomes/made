# Tasks: terminal-frame-compositor

Readiness: `analyze` must pass before implementation; review runs `verify` against the persisted spec.

## Global constraints
- Branch `perf/instanced-terminal-renderer`, main checkout `/Users/wyller/Repos/made`; builders run one at a time there, no worktrees.
- egui, egui-winit, egui-wgpu and winit at the versions eframe 0.37 uses today (`Cargo.lock`); no new GUI framework.
- One window only; no child viewports, persistence or accesskit.
- `AppModel::logic` and `AppModel::ui` keep their signatures and stay callable by the existing test harnesses (`tests/app_harness`, `tests/idle_harness`).
- Measurement: `scripts/perf/terminal-cpu.sh` and `scripts/perf/ghostty-cpu.sh --cols <Made cols> --rows <Made rows>`, 3 interleaved runs, instructions per second (RE-09 method).
- Commit messages end with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`; no push.

## Interfaces
- 2.1 produces `crates/made-app/src/native_loop/` with `pub fn run(options: WindowOptions, app: Box<dyn FnOnce(&Startup) -> NativeApp>) -> ExitCode`-shaped entry (exact shape the builder's choice), a `Startup { ctx: egui::Context, render_state: egui_wgpu::RenderState }`, and a window handle type implementing `HasWindowHandle` for `made-platform`; consumed by 2.2 and 3.x.
- 3.1 produces `TerminalView::update_grid(&mut self, ctx: &egui::Context) -> GridUpdate` (snapshot + row build outside the UI pass, the same code `ui` runs) and `GridUpdate::ui_visible_change: bool`; consumed by 3.2.
- 3.2 produces a `Compositor` independent of winit (device, queue, `egui_wgpu::Renderer`, kept `Vec<ClippedPrimitive>` and `ScreenDescriptor`) with `full_frame(...)` and `terminal_frame(...)`, and counters `ui_passes` and `terminal_only_frames`; testable with `egui_kittest::wgpu::create_render_state`.

## 1. Baseline
- [x] 1.1 Record per-run instructions, cycles and CPU for spinner 20, stream 20, stream 100 at HEAD and Ghostty at Made's grid in `evidence.md` (path: specs/changes/terminal-frame-compositor/evidence.md) (executor: main)

## 2. Own loop, same behavior
- [ ] 2.1 Replace `eframe::run_native` with Made's loop on winit + `egui_winit::State` + egui-wgpu: window attributes from `app::native_options` (size limits, icon, transparency, macOS full-size content view, hidden titlebar, borderless Windows/Linux), `wgpu_options` (DX12 composition swapchain), repaint scheduling from egui's repaint delay, `ViewportCommand` handling (Close, CancelClose, StartDrag, BeginResize, Minimized, Maximized), platform output (clipboard, cursor, IME area), logic-only frames when minimized or occluded, `clear_color`, `on_exit`, traffic lights positioning (port eframe's `native/macos.rs`), the raw handle for `native_backdrop`/`window_chrome`, `GridShared::install`, `--smoke-test`, and the start-up refusal window. Remove the eframe dependency if nothing else needs it. Tests first where headless: options mapping (replace `native_options_for` tests), command handling, logic-only gating (paths: crates/made-app/src/{main.rs,app.rs,native_loop/**}, crates/made-app/Cargo.toml) (executor: builder, tier: standard)
- [ ] 2.2 Run the release app on macOS: smoke run, idle CPU and frames (RE-01), hidden-tab and occluded behavior (RE-03, RE-04), window chrome by hand-free checks the builder can script; record results (executor: main)

## Checkpoint
- [ ] verify RE-13 "Smoke run" (macOS run; Linux and Windows via CI on push, else `UNVERIFIED`), RE-13 "Occluded window does not paint", RE-01..RE-04 tests, full `made-app` suite, clippy, fmt

## 3. Terminal-only frames
- [ ] 3.1 Move each visible pane's snapshot update and row build out of `TerminalView::ui` into `update_grid`, called by `ui` and by the terminal-only path; report UI-visible changes (title, scroll position, grid size, cursor shape and visibility, selection, history length while the scrollbar is shown) (paths: crates/made-app/src/terminal_view.rs, crates/made-app/src/workbench.rs as needed) (executor: builder, tier: standard)
- [ ] 3.2 `Compositor` with full and terminal-only frames over kept primitives, grid `prepare` called directly; frame-kind decision in the loop (input, egui repaint due, timer, resize, scale, focus, visibility, UI-visible terminal change, scrollbar 250 ms rule); counters. Tests first: spinner frames are terminal-only and upload no UI geometry; input, egui repaint, UI-visible change force full frames; scrollbar rule; terminal-only frame pixel-identical to a full frame after scroll, in-place redraw, blink and block rows (paths: crates/made-app/src/native_loop/**, crates/made-app/src/grid_gpu/** as needed, crates/made-app/tests/compositor.rs) (executor: builder, tier: standard)

## Checkpoint
- [ ] verify RE-11 all scenarios by tests; RE-01..RE-10 tests; full suite, clippy, fmt

## 4. Evidence
- [ ] 4.1 Measure spinner/stream workloads against 1.1 and Ghostty; record per-run results and verdict for RE-12; label Linux and Windows `UNVERIFIED` unless CI ran them (path: specs/changes/terminal-frame-compositor/evidence.md) (executor: main)

## Checkpoint
- [ ] verify RE-12 "Spinner versus Ghostty" and "No stream regression"
