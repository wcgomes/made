# Proposal: Terminal-only frames without the UI pass

## Intent
After the instanced renderer, the terminal grid costs under 1% of a core, yet Made still does 27% more work than Ghostty on a 20 Hz spinner (0.065 vs 0.051 G instructions/s, `specs/changes/archive/20261207-instanced-terminal-renderer/evidence.md`). Every frame runs the full egui pass and re-tessellates and re-uploads the whole UI, although only terminal rows changed. Frames whose only change is terminal content should draw the grid over the last UI frame instead.

## Scope
- `resource-efficiency` domain: a new requirement for terminal-only frames and its CPU target; RE-01..RE-10 keep holding.
- Made's native run loop: replace eframe's loop with Made's own loop on winit, egui-winit and egui-wgpu, with the same widgets, windows and platform behavior.

## Non-goals
- Changing what the UI draws or how it behaves; changing the terminal core (`alacritty_terminal` stays) or the VT parsing thread (a later change).
- Multi-viewport or child-window support (Made uses none).
- Persistence, accesskit or the glow backend (Made builds none of them).

## Approach
Made owns the event loop. It runs the full egui pass when anything other than terminal content may have changed: input, an egui repaint request, a timer, a change to terminal state the UI shows (title, scrollbar, size, cursor shape), resize or scale. Otherwise a terminal-only frame takes the visible panes' snapshots, builds their changed rows, runs the grid `prepare`, and re-renders the previous frame's egui primitives from the GPU buffers already uploaded, with the grid drawn in its callbacks. Details in [design.md](design.md).

## Decision index
- **Own loop over eframe:** eframe 0.37 always runs the egui pass and tessellation on every repaint and exposes no hook to reuse the last frame (`run_ui_and_paint`); the app model is already decoupled from eframe (test harnesses call `AppModel::logic`/`ui` directly). See [design.md#own-loop](design.md#own-loop).
- **Reuse egui-wgpu's uploaded buffers:** `Renderer::render` reads the buffers the last `update_buffers` wrote, so a terminal-only frame draws the same primitives without uploading UI geometry. See [design.md#terminal-only-frame](design.md#terminal-only-frame).
- **Conservative fallback:** any doubt runs the full pass; a terminal-only frame must be pixel-identical to the full frame it replaces.
- **Target:** spinner 20 Hz instructions/s at most Ghostty's at the same grid; no stream workload worse than before this change by more than 5% (user decision, 2026-12-07).

## Clarifications
- **Q:** Which path for the fixed per-frame cost: own loop that reuses the UI, or lower frame rate for output without interaction?
  **A:** Own loop that reuses the UI (user decision, 2026-12-07).
- **Q:** Which target closes the change?
  **A:** Spinner at 20 Hz at or below Ghostty's instructions per second, measured with the committed harness at the same grid (user decision, 2026-12-07).
- **Q:** Main-screen TUIs (output scrolling into history) change the scrollbar on each new line, which the UI pass draws. Do those frames stay full passes, or may the scrollbar lag behind terminal content?
  **A:** The scrollbar may trail output by up to 250 ms (user decision, 2026-12-07). It is drawn only while the pointer is over the pane, so a hidden scrollbar costs nothing; a shown one is refreshed by a full frame at most 4 times a second while output alone changes it.
- **Q:** Keep the eframe loop as a fallback for one release?
  **A:** No (user decision, 2026-12-07): one start-up path; the smoke run on all three CI platforms guards it.

## Parked (2026-12-07, user decision)
Not implemented. The readiness review (`analyze`) found the change not ready: the terminal pump (PTY read, DSR replies, cwd, exit, title, OSC 52) runs inside `AppModel::logic`, and the paced terminal wake is an egui repaint request, so a terminal-only frame needs a new pump path and wake channel; eframe also supplies the system font provider, the native Dock icon, hidden-until-first-paint, invisible-window and Wayland redraw-timeout repaint, synchronous Windows resize repaint and the IME output-before-commands order, all of which an own loop must port; 31 files import egui/wgpu through eframe; Windows and Linux cannot be verified without CI. Re-measured gain was small: spinner 0.057 vs Ghostty 0.050 G instructions/s (+14%, about 0.6 points of CPU), while both streams are already 38–42% below Ghostty. Revisit only if the per-frame cost matters again (for example many visible panes) or if eframe gains a hook to reuse the last frame.
