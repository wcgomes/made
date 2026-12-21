# Proposal: Rendered code block copy button and animated media playback

## Intent
Rendered Markdown and HTML documents lack a quick way to copy a code block, and animated GIF, WebP, and declarative SVG images freeze on their first frame in both rendered documents and direct file preview. This change adds an icon-only copy control on rendered code blocks and enables bounded, idle-safe playback of animated GIF, animated WebP, and declaratively animated SVG images across both surfaces without introducing a webview or running scripts.

## Scope
- `specs/made-ui-ux.md` `Rendered Markdown and HTML view`: icon-only Copy button pinned to the visible top-right of each non-empty code block, with tooltip, feedback check icon, and keyboard operability.
- `specs/made-ui-ux.md` `Image, SVG and font view`: multi-frame playback for animated GIF, animated WebP, and declaratively animated SVG (SMIL and CSS `@keyframes`) while visible in the file view.
- `specs/made-ui-ux.md` `Images in rendered documents`: multi-frame playback for animated GIF, animated WebP, and declaratively animated SVG images in Markdown and HTML while visible in the viewport, accounted against existing per-document budgets.
- `specs/made-ui-ux.md` `Isolated SVG and font drawing`: drawing protocol v2 carrying bounded multi-frame SVG answers so all XML parsing, SMIL/CSS evaluation, and rasterization remain strictly inside the isolated drawing process.

## Non-goals
- No webview runtime or browser engine.
- No JavaScript/`<script>` execution in SVGs or HTML.
- No audio, video, or playback scrubber/pause controls.
- No animation of images scrolled out of view, in hidden tabs, in SVG `Source` mode, or after a finite loop completes.
- No changes to static SVG rendering overhead or icon rendering.

## Approach
1. Add `IconGlyph::Copy` and a pinned `HitKind::CopyCode` overlay control inside `RenderedView` that copies the full raw text of the code block and displays a 1.5 s check confirmation.
2. Extend `made_explorer::media::decode::DecodedImage` with optional multi-frame data (`delay_ms`, `extra_frames`, `repeat`) for animated GIF and WebP under existing dimension and pixel-byte caps, normalizing delays below 20 ms to 100 ms.
3. Add a shared `AnimationPlayer` in `made-app` that updates a single GPU texture handle per animated image, fast-forwards cleanly across hidden gaps, stops cleanly after finite repeats, and schedules `request_repaint_after` only while visible and running.
4. Upgrade the isolated drawing process protocol to v2 and add a declarative SMIL + CSS `@keyframes` evaluator (`svg_anim.rs`) inside `isolated_render`, invoked only by `isolated_render/child.rs` using `roxmltree` with explicit node limits, falling back to static frame 0 when budgets or time limits are exceeded.

Expanded technical rationale, wire format, and security trade-offs live in [design.md](design.md).

## Decision index
- **Single-texture animation playback:** One `TextureHandle` per animated image updated in place on frame change rather than uploading one texture per frame; keeps GPU memory bounded and avoids atlas churn ([design.md#animation-playback](design.md#animation-playback)).
- **Browser delay clamping:** GIF/WebP frame delays `< 20 ms` normalize to `100 ms`, capped at `60_000 ms`, matching standard browser behavior and preventing spin repaints ([design.md#gif-and-webp-decoding](design.md#gif-and-webp-decoding)).
- **Protocol v2 bounded multi-frame SVG answers:** All declarative SVG animation parsing and frame rasterization run inside the isolated drawing process; static SVGs stay 1 frame with zero extra cost, and the parent validates frame count, dimensions, and byte budget before allocating ([design.md#isolated-svg-animation-protocol-v2](design.md#isolated-svg-animation-protocol-v2)).
- **Per-image and per-document RAM budgets:** Animated images cap at 32 MiB per image in documents (and 90 frames / 32 MiB for SVGs); if multi-frame exceeds remaining document budget, playback degrades cleanly to a shorter prefix or frame 0 without triggering the "some images were not loaded" note ([design.md#security-and-budget-mitigations](design.md#security-and-budget-mitigations)).
- **Copy control pinned to visible area:** Code block copy button is an opaque `24×24` control at the top-right of the visible block rect outside the horizontal scroll content, keyed per code block instance + hash so identical blocks never collide, keeping it reachable for wide or tall code blocks without interfering with text selection ([design.md#code-block-copy-button](design.md#code-block-copy-button)).

## Clarifications
- **Q:** What scope should this delivery cover for animations?
  **A:** Full scope: code block copy button + animated GIF and WebP + declaratively animated SVG (SMIL and CSS `@keyframes` evaluated inside the isolated drawing process).
- **Q:** How should the contract change be documented?
  **A:** Create a spec change bundle under `specs/changes/` updating the relevant requirements in `specs/made-ui-ux.md` and the isolated drawing protocol.
