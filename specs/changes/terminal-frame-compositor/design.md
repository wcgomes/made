# Design: terminal-frame-compositor

## Own loop
eframe 0.37 runs, on every `RedrawRequested`, `take_egui_input` → `run_ui(logic + ui)` → `tessellate` → `Painter::paint_and_update_textures` (`eframe-0.37.0/src/native/wgpu_integration.rs` `run_ui_and_paint`); the painter and winit state are private, and the `App` trait has no hook to skip the pass. Made therefore owns a winit `ApplicationHandler` built from the reusable libraries: `egui_winit::State` (input, platform output, clipboard, IME, viewport info) and egui-wgpu (`setup`, `Renderer`, surface management modeled on `egui_wgpu::winit::Painter`). Made needs one window only, so the ~1,100 lines of eframe's multi-viewport code are not reproduced.

What Made uses from eframe today and must keep (inventory 2026-12-07): `NativeOptions` window attributes (size limits, icon, transparency, macOS full-size content view and hidden titlebar, borderless Windows/Linux), `wgpu_options` (DX12 composition swapchain on Windows), the `HasWindowHandle` frame handle for native backdrop, drag handling, zoom and traffic lights, `set_traffic_lights_position`, `frame.wgpu_render_state()` (backend check, `GridShared::install`), `ViewportCommand` (Close, CancelClose, StartDrag, BeginResize, Minimized, Maximized), `clear_color`, `on_exit`, the logic-only path for minimized or occluded windows, repaint scheduling from `request_repaint_after`, and `run_ui_native` for the start-up refusal window. Persistence, accesskit, child viewports and file drops are unused.

Alternative rejected: forking eframe and adding a reuse hook. It keeps the whole multi-viewport path and makes upgrades a merge; the own loop is smaller than the part of eframe Made uses.

## Terminal-only frame
egui-wgpu's `Renderer::render(&self, pass, primitives, screen)` draws from the vertex and index buffers the last `update_buffers` wrote, and calls each callback's `paint` again (`egui-wgpu-0.37.0/src/renderer.rs` `render`, `update_buffers`). The loop keeps the last frame's `ClippedPrimitive`s and `ScreenDescriptor`. For a terminal-only frame it:

1. Takes each visible pane's snapshot and builds its changed rows (the same code the pane's `ui` runs today, moved behind a function both paths call).
2. Runs the grid `prepare` directly on `CallbackResources` (it lives there already), so new rows and the row map are uploaded.
3. Encodes one render pass with `Renderer::render` over the kept primitives; the grid callbacks' `paint` draws the new state.
4. Presents.

No `run_ui`, no tessellation, no `update_buffers` for UI geometry. Textures are untouched.

## Deciding the frame kind
Wake sources are split: terminal output wakes through a terminal-only channel (the existing paced wake), everything else through egui's repaint request. A frame is terminal-only when all hold: no winit input event since the last frame, egui requested no repaint (its `repaint_delay` from the last pass is not due), no timer due, the window size, scale, focus and visibility are unchanged, and for every visible pane the UI-visible terminal state is unchanged (title, scroll position, grid size, cursor shape and visibility, selection, and history length only while the scrollbar is shown, with a full frame at most every 250 ms for it). Otherwise the frame is full. The first frame after any full frame may be terminal-only.

## Migration and rollback
The model (`AppModel::logic`, `AppModel::ui`) does not change; the test harnesses already call it directly. The switch is in `main.rs`: the new loop replaces `eframe::run_native`, with no fallback to eframe (user decision); the `--smoke-test` run on the three CI platforms guards start-up. eframe stays a dependency only if the start-up refusal window keeps `run_ui_native`; otherwise that window moves onto the new loop and eframe is removed.
