# Design: rendered-code-copy-and-animated-media

## Approach
Keep the app strictly native (no webview, no scripts) and preserve every existing security and idle-efficiency boundary. Code copying is a lightweight overlay hit in `RenderedView`. Animated GIF and WebP decode multiple frames in `made-explorer` within explicit caps. Declarative SVG animation runs strictly inside the isolated drawing process (`isolated_render/child.rs`) over protocol v2 so untrusted XML parsing and multi-frame rasterization never touch the main app process.

## Significant decisions

### Code block copy button
- Linked from `proposal.md`.
- Register one `Action::CopyCode(code)` / `HitKind::CopyCode` target per non-empty `Code` block in `Flow::build`, keeping `focusables()` and painted `hits()` synchronized for Tab navigation.
- Paint the `24×24` icon button after painting the code rows (outside horizontal `ScrollArea`), pinned to the top-right of the visible block rect (`inner.left + inner.width - CODE_COPY_INSET - size`) and clamped vertically within the visible slice of tall blocks.
- Keep `copied_code: Option<(u32, u64, Instant)>` keyed by `(code_index, code_hash)` so two identical code blocks never share feedback state, and schedule a single `request_repaint_after(remaining)` while the check icon is displayed.
- Paint an opaque `BG_ELEVATED` backing (`BG_HOVER` on hover) with `BORDER` (`BORDER_CONTROL` on hover) stroke and `IconGlyph::Copy` (`TEXT_SECONDARY`/`TEXT_PRIMARY`) or `IconGlyph::Check` (`ACCENT`), honoring press-ownership checks (`self.pressed`) for `HitKind::CopyCode` just like links and summaries.
- Ignore `CopyCode` hits in `drag_started_by` and preserve existing `self.selection` on click.

### GIF and WebP decoding
- Linked from `proposal.md`.
- `image 0.25.10` already provides `GifDecoder` and `WebPDecoder` with `AnimationDecoder::into_frames()`.
- Parse optional NETSCAPE2.0 / ANIMEXTS1.0 loop count for GIF (`0` -> `Infinite`, `n` -> `Finite(n + 1)`, absent -> `Finite(1)`); map WebP `LoopCount::Forever` -> `Infinite` and `LoopCount::Times(n)` -> `Finite(n)`.
- Normalize delays `< 20 ms` to `100 ms` and cap each delay at `60_000 ms`.
- Enforce `MAX_ANIMATION_FRAMES = 300` and `MAX_ANIMATION_PIXEL_BYTES = MAX_IMAGE_PIXEL_BYTES` (128 MiB) while decoding frames sequentially. A truncated trailing frame stops decoding cleanly while retaining already decoded frames.

### Animation playback
- Linked from `proposal.md`.
- One `AnimationPlayer` in `crates/made-app/src/animation.rs` manages `frames: Vec<AnimationFrame>`, `repeat`, `current`, `loops_done`, `frame_started`, `finished`, and `last_pass`.
- Each frame holds an `Arc<ColorImage>` and `Duration`. Only one `TextureHandle` is allocated per animated image and updated in place with `texture.set(..., TextureOptions::LINEAR)` on frame transitions.
- Deduplicate updates within a single egui pass via `ctx.cumulative_pass_nr()`.
- When hidden or scrolled out of view, `advance()` is not called, so zero repaints are scheduled. When re-shown after a long gap, fast-forward cleanly across elapsed duration without spinning. When a finite repeat completes, stop on the final frame and schedule no further repaint.

### Isolated SVG animation (protocol v2)
- Linked from `proposal.md`.
- Bump `isolated_render::PROTOCOL` from `1` to `2` so stale app binaries are refused with the existing restart message.
- `Ask::Image` adds `max_anim_bytes: u64`, encoded/decoded at fixed length.
- `Answer` wire format appends `repeat` (`u8` tag: `0` = `Infinite`, `1` followed by `u32` `n >= 1` = `Finite(n)`), `frame_count: u32`, and `frame_count` records of `(delay_ms: u32, pixels: [u8; w * h * 4])`. Single-frame font answers use `repeat = 0` and `frame_count = 1`.
- `read_answer` validates `repeat` (rejecting unknown tags or `Finite(0)`), `frame_count` (`1` for fonts; `1..=SVG_ANIM_MAX_FRAMES` for SVGs), `size` (for multi-frame `Ask::View`, capped at `SVG_ANIM_VIEW_MAX_SIDE = 1024`), total pixel bytes (when `frame_count > 1`, `<= SVG_ANIM_MAX_BYTES` and for `Ask::Image` also `<= max_anim_bytes`), and `accept(size, frame_count)` **before** allocating pixel buffers.
- `svg_anim.rs` (private module inside `isolated_render`, compiled cleanly without referencing `usvg`/`resvg`/`tiny_skia`/`ttf_parser`/`wuff`) parses XML via `roxmltree 0.20` with `nodes_limit: 200_000` and `allow_dtd: true`.
- Static SVGs return `None` from `svg_anim::analyze`, executing the exact existing single-frame path with zero overhead.
- Supported declarative subset in `svg_anim.rs`: SMIL (`<animate>`, `<animateTransform>`, `<animateMotion>`, `<set>`) with `href`/`xlink:href` `#id` targeting, `dur`/`begin`/`repeatCount`/`repeatDur`/`fill`, `values`/`from`/`to`/`by`/`keyTimes`/`keySplines`/`calcMode`/`additive`, numeric/color/list/`transform`/`d` (matching topology) interpolation, and discrete fallback; CSS `@keyframes` / `@-webkit-keyframes` in `<style>` with tag/`#id`/`.class`/compound/descendant/child/comma selectors and inline `style`, `animation` shorthand/longhands (`name`, `duration`, `delay`, `timing-function` including `cubic-bezier` and `steps`, `iteration-count`, `direction`, `fill-mode`, `play-state`, `transform-origin`). Unsupported constructs are ignored without failing static rendering.
- Animated SVGs compute a cycle duration (capped at `12.0 s`, combining multiple animations by LCM/max finite span up to the cap; `Infinite` if any active animation repeats indefinitely) and target 20 FPS (`50 ms` step). When `cycle_duration / 0.05 > max_frames` or frame-0 render cost lowers `max_frames` under `SVG_ANIM_TIME_BUDGET = 2500 ms`, timestamps are distributed evenly across the full cycle with `delay_ms = round(cycle_duration * 1000 / frame_count)` (clamped to browser bounds) so the full animation plays smoothly within budget. `child.rs` clamps animated `Ask::View` rasterization to `SVG_ANIM_VIEW_MAX_SIDE = 1024`.

## Flow
1. Direct preview (`MediaView`): `MediaLoader` reads bytes -> worker decodes GIF/WebP frames (or sends SVG bytes to drawing child v2) -> `AnimationPlayer` updates `TextureHandle` while visible in `MediaView::ui` (`Rendered` mode).
2. Rendered document (`RenderedView` + `DocumentImages`): parse worker finds image slot -> decode worker decodes GIF/WebP frames (or sends SVG bytes + `max_anim_bytes` to drawing child v2) -> `Reserved::animation_pixels` tracks all retained frames against the 256 MiB document budget (degrading to frame 0 when needed) -> `paint_slot` calls `images.paint_look(...)` only when `rect.intersects(ui.clip_rect())`.

## Security and budget mitigations
- All untrusted SVG XML parsing (including `roxmltree` in `svg_anim.rs`), SMIL/CSS evaluation, and rasterization remain strictly inside the isolated drawing process (`isolated_render/child.rs`) under existing 512 MiB memory, 64 MiB stack, and 5 s drawing limits.
- `svg_anim.rs` strips SMIL elements and `@keyframes` blocks when emitting each frame XML so `usvg` renders clean declarative markup, never executes scripts, and never resolves external references.
- `roxmltree` `nodes_limit` prevents entity/nesting bombs from stalling evaluation before the watchdog kills the child.
- Parent checks all protocol v2 dimensions, frame counts, repeat tags, and byte totals before allocating.
- Per-image animated cap in documents is 32 MiB; every decoded GIF/WebP frame is downscaled to displayed size (`<= 2048` px/side) before checking `DOCUMENT_ANIMATION_MAX_BYTES` and `DECODED_PER_DOCUMENT`. Exceeding caps keeps the longest valid prefix (down to frame 0) without triggering the "some images were not loaded" note since the image itself is shown.
- Frame delays `< 20 ms` normalize to `100 ms` to avoid runaway CPU/GPU repaint loops.
