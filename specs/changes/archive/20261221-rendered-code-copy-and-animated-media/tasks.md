# Tasks: rendered-code-copy-and-animated-media

Readiness: `analyze` must pass before implementation; review runs `verify` against the persisted spec.

## Global constraints
- Keep Made native with no webview and no `<script>` execution in SVGs or HTML.
- Keep `usvg`, `resvg`, `tiny_skia`, `ttf_parser`, `wuff`, and `Decoded::Font(` strictly out of files other than `crates/made-app/src/isolated_render/child.rs` (and existing `Decoded::Font(` in `media_view.rs`), verified by `tests/isolated_render.rs::only_the_drawing_process_names_the_renderers`; confine `roxmltree` / `svg_anim.rs` to `isolated_render` and call `svg_anim::analyze` only from `isolated_render/child.rs`.
- Preserve `RE-01`/`RE-03` idle efficiency: never schedule repaints for static images, off-screen images, hidden tabs, `SvgMode::Source`, or finished finite animations, and never schedule 0 ms delays.
- Do not modify lines inside `// BEGIN remote-path (AIA-02)` pinned blocks.
- Keep `cargo fmt --check` clean and `cargo clippy --tests -- -D warnings` warning-free.
- Do not commit, archive, or push until the user confirms.

## Interfaces
- `theme::IconGlyph::Copy` consumed by `rendered_view.rs`.
- `made_explorer::media::decode::{RepeatCount, DecodedFrame, normalize_frame_delay_ms, MAX_ANIMATION_FRAMES, MAX_ANIMATION_PIXEL_BYTES}` and extended `DecodedImage` consumed by `animation.rs`, `media_view.rs`, `rendered_images.rs`, and `isolated_render.rs`.
- `animation::{AnimationFrame, AnimationPlayer}` consumed by `media_view.rs` and `rendered_images.rs`.
- `isolated_render::svg_anim::{analyze, AnimationPlan}` consumed only by `isolated_render/child.rs`.
- Drawing protocol v2 (`Ask::Image { wanted, max_anim_bytes }`, multi-frame `Answer` / `Picture`, `Accept = FnOnce([u32; 2], u32) -> u32 + Send`) shared by `isolated_render.rs`, `child.rs`, `media_view.rs`, and `rendered_images.rs`.

## 1. Code block copy button
- [x] 1.1 Add `IconGlyph::Copy` and painting geometry (path: `crates/made-app/src/theme.rs`) (executor: main)
- [x] 1.2 Add `HitKind::CopyCode`, `Action::CopyCode`, `Code::copy_target`, and `Flow::code_text` for non-empty code blocks (path: `crates/made-app/src/rendered_view/flow.rs`) (executor: main)
- [x] 1.3 Render opaque pinned copy icon button keyed by `(code_index, hash)`, keyboard activation, `Copy code` / `Copied` feedback timer + tooltip, press-ownership check, and selection-safe pointer handling (path: `crates/made-app/src/rendered_view.rs`) (executor: main)
- [x] 1.4 Add tests for Markdown/HTML code block copy, horizontal & vertical scroll reachability, duplicate blocks confirming independently, selection preservation, Tab/Enter/Space activation, `Copied` reversion without idle repaints, and empty block omission (path: `crates/made-app/tests/rendered_view.rs`) (executor: main)

## Checkpoint
- [x] verify `Code blocks have a copy button` and `the_painter_and_tab_agree_on_every_target_of_a_document` pass

## 2. Animated GIF and WebP playback
- [x] 2.1 Add `RepeatCount`, `DecodedFrame`, delay normalization, and bounded multi-frame GIF/WebP decoding (path: `crates/made-explorer/src/media.rs`) (executor: main)
- [x] 2.2 Add GIF/WebP multi-frame, delay normalization, loop count, truncated trailing frame, frame-cap, and pixel-byte cap tests (path: `crates/made-explorer/tests/media.rs`) (executor: main)
- [x] 2.3 Create `AnimationPlayer` with single-texture updates, pass deduplication, gap fast-forward, finite-repeat stopping, and unit tests (path: `crates/made-app/src/animation.rs`, `crates/made-app/src/lib.rs`) (executor: main)
- [x] 2.4 Wire `AnimationPlayer` into `MediaView` (`ImageContent`) (path: `crates/made-app/src/media_view.rs`) (executor: main)
- [x] 2.5 Wire `AnimationPlayer`, per-frame downscaling to displayed size, `DOCUMENT_ANIMATION_MAX_BYTES`, `Reserved::animation_pixels` (degrading cleanly without the withheld note), and viewport-gated `paint_look` into `DocumentImages` and `RenderedView` (path: `crates/made-app/src/rendered_images.rs`, `crates/made-app/src/rendered_view.rs`) (executor: main)
- [x] 2.6 Add tests for animated GIF/WebP playback in `MediaView` (including finite-repeat stop and no hidden repaints) and viewport-gated playback/budgeting/pixel-cap degradation in `RenderedView` (path: `crates/made-app/tests/media_view.rs`, `crates/made-app/tests/rendered_images.rs`) (executor: main)

## Checkpoint
- [x] verify `Animated and multi-image files` and `Animated images play while visible in rendered documents` (GIF/WebP) pass

## 3. Declaratively animated SVG via isolated drawing process (protocol v2)
- [x] 3.1 Add `roxmltree = "0.20"` dependency matching `Cargo.lock` (path: `crates/made-app/Cargo.toml`) (executor: main)
- [x] 3.2 Upgrade `isolated_render` to protocol v2 with multi-frame validation, `max_anim_bytes`, and updated unit tests (path: `crates/made-app/src/isolated_render.rs`) (executor: main)
- [x] 3.3 Implement declarative SMIL + CSS `@keyframes` analyzer and frame serializer with unit tests (path: `crates/made-app/src/isolated_render/svg_anim.rs`) (executor: main)
- [x] 3.4 Integrate `svg_anim` into `isolated_render/child.rs` with `SVG_ANIM_VIEW_MAX_SIDE = 1024` clamp, frame time/byte budgets, and static fast path (path: `crates/made-app/src/isolated_render/child.rs`) (executor: main)
- [x] 3.5 Wire multi-frame `SvgImage` / `SvgContent` playback into `MediaView` (`Rendered` mode only) and `DocumentImages::decode_svg` (path: `crates/made-app/src/media_view.rs`, `crates/made-app/src/rendered_images.rs`) (executor: main)
- [x] 3.6 Add integration tests for animated SVG in `MediaView` (including `Source` mode stopping repaints), `RenderedView`, and `isolated_render` (including forged protocol v2 `repeat`/size/byte/frame-count rejection, budget degradation, and script refusal) (path: `crates/made-app/tests/media_view.rs`, `crates/made-app/tests/rendered_images.rs`, `crates/made-app/tests/isolated_render.rs`) (executor: main)

## Checkpoint
- [x] verify `Animated SVG renders declaratively`, `Animated images play while visible in rendered documents` (SVG), `Animated SVG draws frames only in the drawing process`, and `only_the_drawing_process_names_the_renderers` pass

## 4. Full verification and independent review
- [x] 4.1 Run `cargo fmt --check`, clippy, and all affected test suites (executor: main)
- [x] 4.2 Run fresh independent `reviewer` subagent with spec `verify` against this change bundle and resolve any findings (executor: reviewer)
