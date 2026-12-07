# Design: instanced-terminal-renderer

## Approach
The terminal pane keeps computing its content rect, row runs, selection and cursor as today, then adds one `egui_wgpu::Callback` for the grid rect instead of painting shapes. Persistent GPU state lives in egui-wgpu's `CallbackResources` (one `TypeMap` per renderer), not in the callback object, which is rebuilt every frame. In `prepare` the callback compares the pane's GPU-side generations with the CPU-side state it carries and writes only what the GPU lacks; in `paint` it issues the draw calls clipped to the grid rect. Nothing per cell crosses into egui's shape list or vertex buffers.

Alternatives considered: retained row meshes (keeps pixels, keeps row layout per changed row; rejected by the user for the smaller gain); sampling egui's GPU font texture from the shader (`paint` sees only `CallbackResources`, not egui-wgpu's `Renderer` textures, so the font texture cannot be bound); a renderer-owned rasterizer built on `skrifa`/`fontique` (duplicates egui's fallback chain and synthetic styles, high fidelity risk).

Run building (`rebuild_rows`) stays, made cheaper by the incremental snapshot's row ids; the rest of the egui UI pass and VT parsing on the UI thread are untouched. This is the recorded risk under the settled targets.

## Significant decisions

### GPU state, pipeline and lifetime
- `CallbackResources` holds one `GridGpu` value: the pipeline, the shared glyph atlas, and a map from pane id to that pane's instance buffer, row map and generations.
- The pipeline is built from `RenderState.target_format`, taken from `CreationContext::wgpu_render_state` at start-up and inserted into `CallbackResources` then. The fragment output follows egui-wgpu's rule for gamma versus linear framebuffers (`egui.wgsl` `fs_main_gamma_framebuffer` / `fs_main_linear_framebuffer`) with premultiplied alpha blending like egui's. Tests use the same setup through `egui_kittest`'s `WgpuTestRenderer::from_render_state`.
- Each callback carries the target format and an `Arc` of its pane's CPU record store (rows are swapped in only when rebuilt), so no frame clones the grid. If `GridGpu` is missing from `CallbackResources` (first frame, or egui-wgpu recreated its renderer after a device loss), `prepare` builds it from that format and uploads everything.
- A pane that closes pushes its id to a shared eviction list (`Arc<Mutex<Vec<PaneId>>>` held by `GridGpu` and the app); the next `prepare` frees those entries.

### Generations instead of consumed dirty flags
egui-wgpu prepares only callbacks that reach the final paint jobs; a minimized window, a culled pane or a skipped pass never calls `prepare`. So the CPU side never "consumes" dirty state. Each row's content carries a content id (a counter assigned when `GridRenderer` builds new runs for it; a row that moved keeps its id), and the atlas carries a slot count. The callback sends the current row ids and any slots added since the oldest generation the GPU may lack; `prepare` uploads the rows whose id differs from the one the GPU holds for that buffer slot, and the atlas regions above the GPU's slot count. Uploads are batched: contiguous slots go in one `write_buffer` (one staging allocation per run, not per row). A device loss that recreates egui-wgpu's renderer drops `GridGpu` with `CallbackResources`; the next `prepare` rebuilds it and uploads everything.

### Incremental snapshot with row content ids
`TerminalCore::snapshot` today allocates and converts every cell every frame. It becomes `TerminalCore::update_snapshot(&mut TerminalSnapshot)`: with partial damage only the damaged rows are converted; with full damage (alacritty reports a scroll as full damage) each viewport row's raw cells are hashed (character, zero-width characters, colors, flags; no allocation) and a row whose hash matches a row of the kept snapshot is moved from it instead of converted. `TerminalSnapshot` gains `row_ids: Vec<u64>` (a content id per viewport row) and `row_hashes: Vec<u64>` (the raw-row hash each row was taken from).
- **Damage:** `update_snapshot` reads the core's pending damage but does not consume it; the pane keeps calling `take_damage()` after it, as today, and `GridRenderer` keeps using that damage. A kept snapshot that is empty or whose size differs from the core's is converted in full.
- **Ids:** a moved row keeps its source row's id. A converted row that equals the kept row at its position (`CellSnapshot: PartialEq`) keeps that row's id, so alacritty's damage of the old and new cursor rows does not create new ids; otherwise it gets a fresh id from a per-core counter. Ids are not unique: two viewport rows with the same content (blank rows) may share one, and the GPU row map handles that with its free slots. `snapshot()` returns `row_ids` and `row_hashes` of zeros.
- **Matching:** on any damage, full or partial, each damaged row's raw hash is looked up in a map from the kept snapshot's `row_hashes` to row index, and a match moves that row instead of converting it. TUIs redraw shifted content in place with cursor positioning (partial damage on every row), not only through terminal scrolling, and the harness's stream workload does the same; measured after phase 4, matching only on full damage left every row rebuilt and uploaded each frame. Hashes use `std::collections::hash_map::RandomState` (SipHash keyed per process, so terminal output cannot craft collisions) over every field `map_cell` reads (`c`, zero-width characters, `fg`, `bg`, `flags.bits()`); a 64-bit match is trusted without an equality check. Hashing reads every raw cell on full-damage frames only and allocates nothing.
- **Counters:** the core counts converted rows; headless tests read it to assert RE-09's "not converted again" rule.

`GridRenderer` uses `row_ids` to find moved rows instead of searching cells (`rebuild_moved_rows`), and the GPU row map uses the same ids. Callers that need a full owned snapshot keep `snapshot()`.

### Row indirection for scrolling
Instance records hold the column but not the viewport row. Each pane has a ring of row slots in its instance buffer (an instance-rate vertex buffer) and a small row map indexed by ring slot (slot → viewport row and record count) in a data texture; the pipeline uses no storage buffers, so it runs under WebGL2/GLES downlevel limits (Linux GL fallback), with the edge and slot tables also in `Rgba32Uint` data textures read with `textureLoad`. `GridRenderer::rebuild_moved_rows` already finds the previous row a moved row came from; it exposes that mapping (the snapshot's `row_ids`). A scroll rewrites only the row map (one `u32` per row) and the new row's records, as RE-06 requires. Slots are ring slots, one per viewport row; a moved row takes its source row's slot, and when two viewport rows match the same source (repeated rows such as blanks) only the first takes it and the other uploads into a free slot. With a selection active, `GridRenderer` rebuilds every row as today, so a scroll then uploads the whole grid; RE-06's scroll rule is stated for the no-selection case.

### Glyph pixels come from egui, the atlas is ours
- **Key:** cluster text including combining marks, bold, span width in cells, font size, pixels-per-point. Italic is not part of it: italic is not drawn today and stays undrawn.
- **Layout:** each new key is laid out once with egui's fonts exactly as `layout_row` does today, so the same faces, fallback order and system fallback apply.
- **Reading texels:** egui 0.37 apps only reach `FontsView`, whose `image()` clones the whole atlas. The renderer clones it at most once per frame that introduced new keys, after laying out all of that frame's new keys, and copies each glyph's `uv_rect` texels into its own atlas.
- **Placement:** the slot stores the composite the old path drew, with placement from the existing `fit_glyph`, `glyph_offset` and `synthetic_bold_offset` rules and the same pixel rounding as egui's text quads (`row pos + glyph pos + uv_rect.offset`, rounded to the device pixel). Synthetic bold is the over-composite of the two draws, 0.6 pt apart. Color glyphs (`Glyph::is_color`) are stored as color and drawn untinted.
- **Invalidation:** the atlas generation is `font_atlas_generation` together with the egui `TextOptions` (including the color transfer function `theme::sync_text_color_transfer` changes with pixels-per-point) and the pixels-per-point. A change of that generation clears the renderer's atlas and slot cache, marks all panes' rows for re-upload, and keys are laid out again lazily. A key first laid out in the pass where the options changed is not cached, because egui only swaps its atlas at the next pass; that pass is detected by comparing the context's desired `text_options` with `FontsView::options()`, and rows that used an uncached key are resolved again on the next pass. Records hold slot ids, so a clear also invalidates hidden panes' records; they are rebuilt lazily when the pane next draws.

### Cell graphics are rasterized once into the same atlas
Today `cell_glyphs` snaps each edge from the absolute position (`origin + (col + frac) * width`), so at fractional cell widths the same graphic covers a different number of device pixels in different columns. The graphic slot key is therefore the resolved geometry itself: `GraphicKey::new` computes the `cell_glyphs` marks at the cell's absolute position (with egui's line snapping and the scissor rounding) and keys on them relative to the cell origin, positions quantized to 1/8 device pixel; quantizing the phase before snapping was tried and moved snapped lines by a pixel. Box arms keep today's clip to the cell expanded by 0.75 pt. Double lines store a second coverage channel for the background-colored gap, which the shader fills with the cell's background color as today. Small braille and other dots reproduce egui's pre-rasterized discs (scaled, bilinearly sampled, through the font color transfer function), as today's painter draws them; other lines and large dots are rasterized with `vello_cpu` (the version `epaint` already links); axis-aligned rectangles are written directly. Quads are placed at absolute snapped edges taken from a per-pane column-edge table computed on the CPU with `grid_edge` itself (same `f32::round` and operation order), uploaded on resize or scale change, so the shader never rounds. Box arms and crosses are placed today from the unsnapped x; the 1/8-pixel quantization of the resolved geometry bounds their slot count, and arcs, crosses and diagonals keep a measured residual (worst 53/255) judged by the reference screens. The double-line gap is drawn opaque in the cell's background color even when the cell's background is not drawn, as today's opaque stroke is.

### Instance record and passes
- **Record:** one per visible cell. It holds column, atlas slot, foreground and background RGBA8, and flags: underline, strikethrough, wide lead, color glyph, background drawn. Dim and selection are already applied to the colors.
- **Pass 1, backgrounds:** opaque, only for cells whose background differs from the terminal background, as today.
- **Pass 2, glyphs and graphics:** sampled from the atlas.
- **Pass 3, decorations and cursor:** underline and strikethrough as today (1 px lines; blank runs draw none), plus the cursor from the uniform block. Blinking and cursor moves therefore write no instance data.
- **Terminal background:** keeps the alpha that lets the window glass show through, as today.

### Atlas limits
The CPU `GlyphAtlas` is one value shared by all panes, owned by the app and stored in egui's context data; record building borrows it. One shared RGBA atlas starts at 1024×1024 and doubles up to the smaller of 4096 and the device's `max_texture_dimension_2d`. Growth copies the old texture into the new one on the GPU. When it is full at the cap, it is cleared and repopulated from the rows on screen, which RE-10 "Atlas growth" covers. The cap costs up to 64 MB of GPU memory, accepted knowingly; typical use stays at 1024² (4 MB).

### Measuring
`GridGpu` keeps counters (rows uploaded, keys laid out, atlas texels copied) that the headless tests read, so RE-06's upload rules are asserted without timing. The RE-06 per-frame CPU targets come from a probe test that times, on the reference machine, the pane's UI pass plus record building and `prepare` through `egui_kittest`'s wgpu renderer, timing only the UI pass and `update_buffers`/`prepare` (not the readback and device wait), replacing the `full_grid_frame_timing` probe that depends on the old rig.

## Flow
```text
TerminalSnapshot ─> GridRenderer (row runs, content id per row) ─> records for rows with new ids
                                     │
                    new glyph keys ──┴─> egui layout once ─> one atlas image clone per frame ─> slots
                                                              │
TerminalPane::ui ─> egui_wgpu::Callback(grid rect, row ids, slot count) ─prepare─> upload rows/slots the GPU lacks, row map
                                                                        ─paint──> 3 instanced draws, scissored
```

## Architectural boundaries
- `render.rs` keeps font installation, metrics, layout parameters, palette, runs, selection and blink logic. The GPU renderer is a new module beside it (`grid_gpu.rs`, with `grid_gpu.wgsl`) and consumes `RowRuns` and `made_terminal` snapshot types only.
- `cell_glyphs.rs` keeps the graphic classification and snapped geometry and gains a CPU rasterization entry point. Its painter-based drawing is removed with the old path.
- Removed at the end: `paint_grid` and its `lib.rs` re-export, `RowLayoutCache`, row meshes, `settle_font_atlas` and its call in `app.rs`, and the tests that exercise only them. `TerminalPane::grid_paint_count` and `painted_text`, which the idle tests use, keep working: they count drawn grids and record the drawn text from the `RowRuns` handed to the callback.

## Migration and rollback
The old `paint_grid` path stays compiled until the reference screens are approved; until then a test-only switch renders both for comparison. After approval the old path, its caches, its tests and the `old/` comparison images are deleted in the same change. Rollback is reverting the change.
