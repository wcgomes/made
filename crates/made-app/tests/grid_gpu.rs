//! The instanced grid renderer through egui-wgpu: a small grid drawn by the
//! paint callback inside an `egui_kittest` harness with the wgpu renderer, and
//! the upload counters of RE-06 read from the renderer's `CallbackResources`.
//!
//! Needs a wgpu adapter; without one the tests report why on stderr and
//! return.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Mutex};

use eframe::egui::{self, vec2, Color32};
use eframe::egui_wgpu::{RenderState, RendererOptions, WgpuSetup};
use eframe::wgpu;
use egui_kittest::{
    wgpu::{create_render_state, default_wgpu_setup, WgpuTestRenderer},
    Harness,
};
use made_app::grid_gpu::{
    paint_callback, CursorPaint, GlyphAtlas, GlyphKey, GpuCounters, GridCallback, GridGeometry,
    GridGpu, PaneEvictions, PaneId, RecordParams, RecordStore,
};
use made_app::render::{
    cursor_painted, install_terminal_font, rgb, terminal_content_layout, CellMetrics, GridPalette,
    GridRenderer, PaintOptions, DEFAULT_FONT_SIZE,
};
use made_terminal::{CursorShape, TerminalCore, TerminalSize, TerminalSnapshot};

use made_app::{
    diagnostics::DiagnosticLog, grid_gpu::GridShared, metrics::Metrics, tui::TerminalTarget,
    TerminalPane,
};

const ROWS: usize = 10;
const COLS: usize = 40;
const MARGIN: f32 = 8.0;

/// The setup of the kittest renderer with the limits of the GL backend that
/// egui-wgpu falls back to on Linux (WebGL2 downlevel limits, 8192 texels as
/// egui sets it): no storage buffers in any stage, so wgpu's validation fails
/// any pipeline that needs one, whichever adapter the test runs on.
fn downlevel_setup() -> WgpuSetup {
    let mut setup = default_wgpu_setup();
    if let WgpuSetup::CreateNew(create) = &mut setup {
        create.device_descriptor = Arc::new(|_adapter| wgpu::DeviceDescriptor {
            label: Some("downlevel test device"),
            required_limits: wgpu::Limits {
                max_texture_dimension_2d: 8192,
                ..wgpu::Limits::downlevel_webgl2_defaults()
            },
            ..Default::default()
        });
    }
    setup
}

/// A render state with a headless adapter, or why there is none.
fn render_state() -> Result<RenderState, String> {
    catch_unwind(AssertUnwindSafe(|| {
        create_render_state(downlevel_setup(), RendererOptions::PREDICTABLE)
    }))
    .map_err(|panic| {
        let reason = panic
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| panic.downcast_ref::<&str>().map(|text| (*text).to_owned()))
            .unwrap_or_else(|| "unknown error".to_owned());
        format!("no wgpu adapter available: {reason}")
    })
}

fn measure_metrics() -> CellMetrics {
    let ctx = egui::Context::default();
    install_terminal_font(&ctx);
    ctx.set_missing_glyph_policy(egui::MissingGlyphPolicy::Tofu);
    ctx.run_ui(egui::RawInput::default(), |_| {})
        .textures_delta
        .clear();
    CellMetrics::from_context(&ctx, DEFAULT_FONT_SIZE)
}

/// One pane: a terminal, the CPU state the grid renderer keeps for it, and
/// the handles its callbacks carry.
struct Pane {
    core: TerminalCore,
    snapshot: TerminalSnapshot,
    renderer: GridRenderer,
    store: Arc<RecordStore>,
    atlas: Arc<Mutex<GlyphAtlas>>,
    id: PaneId,
    evictions: PaneEvictions,
    format: eframe::wgpu::TextureFormat,
    metrics: CellMetrics,
    palette: GridPalette,
    cursor_on: bool,
    /// Fill the atlas past its first size in the next pass.
    grow_atlas: bool,
    /// Small glyphs of this many sizes to load in the next pass.
    preload_slots: usize,
    /// Font size in points.
    font_size: f32,
    /// A font size to switch to in the next pass, measuring its cells there.
    new_font_size: Option<f32>,
    /// Fill the atlas to its cap in the next pass, so it is emptied in it.
    fill_atlas: bool,
}

impl Pane {
    fn new(state: &RenderState, metrics: CellMetrics) -> Self {
        Self::sized(state, metrics, ROWS, COLS)
    }

    fn sized(state: &RenderState, metrics: CellMetrics, rows: usize, cols: usize) -> Self {
        let max_dimension = state.device.limits().max_texture_dimension_2d;
        Self {
            core: TerminalCore::with_size(TerminalSize { rows, cols }, 100),
            snapshot: TerminalSnapshot::default(),
            renderer: GridRenderer::new(metrics),
            store: Arc::new(RecordStore::new()),
            atlas: Arc::new(Mutex::new(GlyphAtlas::new(max_dimension))),
            id: PaneId::next(),
            evictions: PaneEvictions::new(),
            format: state.target_format,
            metrics,
            palette: GridPalette::default(),
            cursor_on: true,
            grow_atlas: false,
            preload_slots: 0,
            font_size: DEFAULT_FONT_SIZE,
            new_font_size: None,
            fill_atlas: false,
        }
    }

    fn draw(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        ctx.set_missing_glyph_policy(egui::MissingGlyphPolicy::Tofu);
        let pane = ctx.content_rect();
        if let Some(size) = self.new_font_size.take() {
            self.font_size = size;
            self.metrics = CellMetrics::from_context(&ctx, size);
            self.renderer.set_metrics(self.metrics);
        }
        let content = terminal_content_layout(pane, self.metrics, true, 0.0);
        let palette = self.palette;
        ui.painter().rect_filled(pane, 0.0, rgb(palette.background));
        self.core.update_snapshot(&mut self.snapshot);
        let damage = self.core.take_damage();
        self.renderer.frame(&self.snapshot, &damage, None, &palette);
        let options = PaintOptions {
            font_size: self.font_size,
            metrics: self.metrics,
            focused: true,
            cursor_blink_on: self.cursor_on,
        };
        let ppp = ctx.pixels_per_point();
        {
            let mut atlas = self.atlas.lock().unwrap();
            if std::mem::take(&mut self.grow_atlas) {
                // Big glyphs, each its own slot, until the image doubles.
                let mut size = 60.0;
                while atlas.dimension() == 1024 {
                    size += 0.5;
                    let key = GlyphKey::new("W", false, 1, size, ppp, self.metrics.width);
                    atlas.slot_for(&key, &ctx);
                    assert!(size < 400.0, "the atlas never grew");
                }
            }
            for step in 0..std::mem::take(&mut self.preload_slots) {
                let key = GlyphKey::new(
                    "W",
                    false,
                    1,
                    8.0 + step as f32 * 0.01,
                    ppp,
                    self.metrics.width,
                );
                atlas.slot_for(&key, &ctx);
            }
            if std::mem::take(&mut self.fill_atlas) {
                // Big glyphs, each its own slot, until the atlas is full at
                // its cap and empties itself.
                let epoch = atlas.begin_frame(&ctx);
                let mut step = 0;
                while atlas.epoch() == epoch {
                    let key = GlyphKey::new(
                        "W",
                        false,
                        1,
                        60.0 + step as f32 * 0.01,
                        ppp,
                        self.metrics.width,
                    );
                    atlas.slot_for(&key, &ctx);
                    step += 1;
                    assert!(step < 20_000, "the atlas never filled up");
                }
            }
            let params = RecordParams {
                origin: content.origin,
                font_size: self.font_size,
                metrics: self.metrics,
                pixels_per_point: ppp,
            };
            Arc::make_mut(&mut self.store).sync(
                &mut self.renderer,
                &palette,
                &mut atlas,
                &ctx,
                params,
            );
            atlas.end_frame(&ctx);
        }
        let cursor = self.snapshot.cursor;
        let callback = GridCallback {
            pane: self.id,
            target_format: self.format,
            evictions: self.evictions.clone(),
            atlas: Arc::clone(&self.atlas),
            store: Arc::clone(&self.store),
            geometry: GridGeometry {
                origin: content.origin,
                metrics: self.metrics,
                pixels_per_point: ppp,
                cols: self.snapshot.size.cols,
                rows: self.snapshot.size.rows,
            },
            cursor: cursor_painted(cursor, options).then_some(CursorPaint {
                col: cursor.col,
                row: cursor.row,
                shape: cursor.shape,
                focused: true,
                color: palette.cursor,
            }),
        };
        ui.painter()
            .add(paint_callback(content.grid_rect, callback));
    }
}

struct Rig {
    state: RenderState,
    harness: Harness<'static, Pane>,
}

impl Rig {
    /// A rig with a render state of its own (kittest wants a fresh one for
    /// every harness), or None, with the reason on stderr, without an adapter.
    fn new(ppp: f32) -> Option<Self> {
        match render_state() {
            Ok(state) => Some(Self::with_state(&state, ppp)),
            Err(reason) => {
                eprintln!("skipping the GPU grid test: {reason}");
                None
            }
        }
    }

    fn with_state(state: &RenderState, ppp: f32) -> Self {
        Self::build(state, ppp, None)
    }

    /// A rig whose atlas, shared by the pane's records, is capped at
    /// `atlas_max` texels a side.
    fn with_atlas_max(ppp: f32, atlas_max: u32) -> Option<Self> {
        match render_state() {
            Ok(state) => Some(Self::build(&state, ppp, Some(atlas_max))),
            Err(reason) => {
                eprintln!("skipping the GPU grid test: {reason}");
                None
            }
        }
    }

    fn build(state: &RenderState, ppp: f32, atlas_max: Option<u32>) -> Self {
        let metrics = measure_metrics();
        let size = metrics.pixel_size(TerminalSize {
            rows: ROWS,
            cols: COLS,
        }) + vec2(MARGIN * 2.0, MARGIN * 2.0);
        let mut pane = Pane::new(state, metrics);
        if let Some(max) = atlas_max {
            pane.atlas = Arc::new(Mutex::new(GlyphAtlas::new(max)));
        }
        let mut harness = Harness::builder()
            .with_size(size)
            .with_pixels_per_point(ppp)
            .with_context_setup(install_terminal_font)
            .renderer(WgpuTestRenderer::from_render_state(state.clone()))
            .build_ui_state(|ui, pane: &mut Pane| pane.draw(ui), pane);
        // The font installed by the context setup applies from the next pass.
        harness.step();
        Self {
            state: state.clone(),
            harness,
        }
    }

    fn pane(&mut self) -> &mut Pane {
        self.harness.state_mut()
    }

    /// Feed output and run one pass without drawing it.
    fn feed_and_step(&mut self, bytes: &str) {
        self.pane().core.feed(bytes.as_bytes());
        self.harness.step();
    }

    /// Run one pass and draw it.
    fn frame(&mut self, bytes: &str) -> egui::ColorImage {
        self.feed_and_step(bytes);
        self.draw()
    }

    fn draw(&mut self) -> egui::ColorImage {
        let image = self.harness.render().expect("rendered");
        let size = [image.width() as usize, image.height() as usize];
        egui::ColorImage::from_rgba_unmultiplied(size, image.as_raw())
    }

    fn counters(&self) -> GpuCounters {
        self.state
            .renderer
            .read()
            .callback_resources
            .get::<GridGpu>()
            .map(GridGpu::counters)
            .unwrap_or_default()
    }

    fn has_pane(&self, pane: PaneId) -> bool {
        self.state
            .renderer
            .read()
            .callback_resources
            .get::<GridGpu>()
            .is_some_and(|gpu| gpu.has_pane(pane))
    }

    fn panes(&self) -> usize {
        self.state
            .renderer
            .read()
            .callback_resources
            .get::<GridGpu>()
            .map_or(0, GridGpu::pane_count)
    }
}

/// Lines of text to show, one per row, from the home position.
fn screen(lines: &[&str]) -> String {
    let mut bytes = String::from("\x1b[2J\x1b[H");
    for (row, line) in lines.iter().enumerate() {
        bytes.push_str(&format!("\x1b[{};1H{line}", row + 1));
    }
    bytes
}

const LINES: [&str; ROWS] = [
    "the quick brown fox jumps over",
    "THE QUICK BROWN FOX JUMPS OVER",
    "0123456789 abcdefghijklmnopqrstuvwxyz",
    "{}[]()<>;:,.!?/\\|-_=+*&^%$#@~",
    "second line of the screen",
    "fifth ABC xyz 123",
    "sixth",
    "seventh",
    "eighth",
    "ninth",
];

/// Styles, box drawing, blocks, braille and wide glyphs over the last rows.
const STYLED: &str = concat!(
    "\x1b[7;1H\x1b[44m blue \x1b[0m \x1b[4munder\x1b[0m \x1b[9mstrike\x1b[0m \x1b[7minv\x1b[0m \x1b[1mbold\x1b[0m \x1b[2mdim\x1b[0m",
    "\x1b[8;1H\x1b[38;5;208;48;5;17mcolor\x1b[0m \x1b[3mitalic\x1b[0m \x1b[1;4;31mbold under\x1b[0m",
    "\x1b[9;1H\u{250c}\u{2500}\u{2500}\u{252c}\u{2500}\u{2510} \u{2554}\u{2550}\u{2557} \u{2588}\u{2593}\u{2592}\u{2591} \u{2800}\u{28ff}\u{2847} \u{4e2d}\u{6587}x",
    "\x1b[10;1H\u{2502}  \u{2502}  \u{2502} \u{2551} \u{2551} \u{2580}\u{2584}\u{258c}\u{2590} \u{256d}\u{2500}\u{256e}",
);

fn lit_pixels(image: &egui::ColorImage, background: Color32) -> usize {
    image
        .pixels
        .iter()
        .filter(|pixel| **pixel != background)
        .count()
}

#[test]
fn the_tests_run_on_a_device_without_storage_buffers() {
    let state = match render_state() {
        Ok(state) => state,
        Err(reason) => {
            eprintln!("skipping the GPU grid test: {reason}");
            return;
        }
    };
    let limits = state.device.limits();
    assert_eq!(limits.max_storage_buffers_per_shader_stage, 0);
    assert_eq!(limits.max_uniform_buffer_binding_size, 16384);
}

#[test]
fn the_first_frame_uploads_every_row_and_the_glyphs() {
    let Some(mut rig) = Rig::new(1.0) else {
        return;
    };
    let image = rig.frame(&screen(&LINES));
    let counters = rig.counters();
    assert_eq!(counters.rows_uploaded, ROWS as u64);
    assert!(counters.atlas_texels_uploaded > 0);
    assert_eq!(counters.edge_uploads, 1);
    assert_eq!(rig.panes(), 1);
    // Something was drawn: far more than the cursor's pixels.
    assert!(lit_pixels(&image, rgb(GridPalette::default().background)) > 500);
}

#[test]
fn blink_frames_upload_nothing() {
    let Some(mut rig) = Rig::new(1.0) else {
        return;
    };
    // A blinking block cursor.
    rig.frame(&format!("{}\x1b[1 q", screen(&LINES)));
    let first = rig.counters();
    let on = rig.frame("");
    let steady = rig.counters();
    rig.pane().cursor_on = false;
    let off = rig.frame("");
    rig.pane().cursor_on = true;
    rig.frame("");
    let after = rig.counters();
    assert_eq!(steady, first, "an unchanged frame writes no cell data");
    assert_eq!(after, first, "blinking writes no cell data");
    assert_ne!(on.pixels, off.pixels, "the cursor did blink");
}

#[test]
fn one_changed_row_uploads_one_row_and_no_glyphs() {
    let Some(mut rig) = Rig::new(1.0) else {
        return;
    };
    rig.frame(&screen(&LINES));
    let before = rig.counters();
    // The row's characters are all in the atlas already.
    rig.frame("\x1b[2;1Hfox jumps");
    let after = rig.counters();
    assert_eq!(after.rows_uploaded, before.rows_uploaded + 1);
    assert_eq!(after.atlas_texels_uploaded, before.atlas_texels_uploaded);
    assert_eq!(after.edge_uploads, before.edge_uploads);
}

#[test]
fn scrolling_uploads_the_new_row_only() {
    let Some(mut rig) = Rig::new(1.0) else {
        return;
    };
    // A full screen of text whose characters the next lines reuse.
    rig.frame(&screen(&LINES[..ROWS - 1]));
    rig.frame(&format!("\x1b[{ROWS};1Hfifth abc xyz"));
    let before = rig.counters();
    for line in 0..4 {
        rig.frame(&format!("\r\nsixth {line}"));
        let after = rig.counters();
        assert_eq!(
            after.rows_uploaded,
            before.rows_uploaded + line + 1,
            "one row per scrolled line"
        );
        assert_eq!(
            after.atlas_texels_uploaded, before.atlas_texels_uploaded,
            "glyphs already in the atlas are not uploaded again"
        );
    }
}

#[test]
fn rows_changed_while_no_frame_was_drawn_show_up_in_the_next_one() {
    let (Some(mut skipping), Some(mut steady)) = (Rig::new(1.0), Rig::new(1.0)) else {
        return;
    };
    skipping.frame(&screen(&LINES));
    let before = skipping.counters();
    // The window is minimized: output continues and passes run, but no frame
    // reaches egui-wgpu, so `prepare` never runs.
    skipping.feed_and_step("\x1b[2;1Hfox jumps");
    skipping.feed_and_step("\x1b[5;1Hthe quick");
    assert_eq!(skipping.counters(), before);
    let restored = skipping.draw();
    let after = skipping.counters();
    assert_eq!(
        after.rows_uploaded,
        before.rows_uploaded + 2,
        "both rows changed since the last prepare are uploaded"
    );

    // The same output drawn on every frame looks the same.
    steady.frame(&screen(&LINES));
    steady.frame("\x1b[2;1Hfox jumps");
    let expected = steady.frame("\x1b[5;1Hthe quick");
    assert_eq!(restored.pixels, expected.pixels);
}

#[test]
fn a_closed_pane_frees_its_gpu_state_in_the_next_prepare() {
    let Some(mut rig) = Rig::new(1.0) else {
        return;
    };
    rig.frame(&screen(&LINES));
    let closed = rig.pane().id;
    assert_eq!(rig.panes(), 1);
    // The harness draws another pane from now on: two hold GPU state.
    rig.pane().id = PaneId::next();
    rig.frame("");
    assert_eq!(rig.panes(), 2);
    // The first one closes; the next prepare frees it.
    rig.pane().evictions.push(closed);
    rig.frame("");
    assert_eq!(rig.panes(), 1);
    let id = rig.pane().id;
    assert!(rig.has_pane(id));
    assert!(!rig.has_pane(closed));
    // Frames of the pane that is left upload nothing.
    let before = rig.counters();
    rig.frame("");
    assert_eq!(rig.counters(), before);
}

#[test]
fn a_new_scale_uploads_everything_again() {
    let Some(mut rig) = Rig::new(1.0) else {
        return;
    };
    rig.frame(&screen(&LINES));
    let before = rig.counters();
    rig.harness.set_pixels_per_point(2.0);
    rig.harness.step();
    rig.frame("");
    let after = rig.counters();
    assert_eq!(after.rows_uploaded, before.rows_uploaded + ROWS as u64);
    assert!(after.atlas_texels_uploaded > before.atlas_texels_uploaded);
    assert_eq!(after.edge_uploads, before.edge_uploads + 1);
}

/// How many pixels of `actual` differ from `expected` by more than 40 in some
/// channel.
fn differing_pixels(actual: &egui::ColorImage, expected: &egui::ColorImage) -> usize {
    assert_eq!(actual.size, expected.size);
    actual
        .pixels
        .iter()
        .zip(&expected.pixels)
        .filter(|(a, b)| {
            a.to_array()
                .iter()
                .zip(b.to_array())
                .any(|(a, b)| a.abs_diff(b) > 40)
        })
        .count()
}

#[test]
fn scrolling_output_with_repeated_rows_and_skipped_frames_draws_what_a_pane_drawing_every_frame_draws(
) {
    for ppp in [1.0, 1.5] {
        scroll_and_compare(ppp);
    }
}

fn scroll_and_compare(ppp: f32) {
    // `steady` draws every frame; `skipping` misses some, which are never
    // prepared, and must still show the same screen when it draws.
    let (Some(mut steady), Some(mut skipping)) = (Rig::new(ppp), Rig::new(ppp)) else {
        return;
    };
    let mut seed = 12345_u32;
    let mut next = move |modulus: u32| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 16) % modulus
    };
    let words = [
        "alpha",
        "beta",
        "gamma",
        "",
        "",
        "delta  ",
        "\u{2500}\u{2500}\u{2500}",
        "x",
    ];
    let total = steady.pane().core.snapshot().cells.len();
    let mut drawn = 0;
    for frame in 0..60 {
        // Several lines, with blank and repeated ones, or an edit in place.
        let mut bytes = String::new();
        for _ in 0..next(4) {
            bytes.push_str(words[next(words.len() as u32) as usize]);
            bytes.push_str("\r\n");
        }
        if next(5) == 0 {
            bytes.push_str(&format!("\x1b[{};1Hedit {frame}", 1 + next(ROWS as u32)));
        }
        steady.pane().core.feed(bytes.as_bytes());
        skipping.pane().core.feed(bytes.as_bytes());
        steady.harness.step();
        skipping.harness.step();
        let expected = steady.draw();
        if frame % 7 == 3 || frame % 11 == 5 {
            continue;
        }
        let actual = skipping.draw();
        drawn += 1;
        let differing = differing_pixels(&actual, &expected);
        assert!(
            differing * 1000 < actual.pixels.len(),
            "frame {frame}: {differing} of {} pixels differ ({total} cells)",
            actual.pixels.len()
        );
    }
    assert!(drawn > 40);
}

#[test]
fn the_cursor_shapes_draw() {
    let Some(mut rig) = Rig::new(1.0) else {
        return;
    };
    let background = rgb(GridPalette::default().background);
    let block = lit_pixels(&rig.frame(&screen(&[])), background);
    assert!(block > 0, "the block cursor is drawn");
    for (shape, bytes, name) in [
        (CursorShape::Underline, "\x1b[4 q", "underline"),
        (CursorShape::Bar, "\x1b[6 q", "bar"),
    ] {
        let image = rig.frame(bytes);
        assert_eq!(rig.pane().snapshot.cursor.shape, shape);
        let lit = lit_pixels(&image, background);
        assert!(lit > 0, "{name} cursor is drawn");
        assert_ne!(lit, block, "{name} differs from the block");
    }
}

#[test]
fn the_atlas_texture_grows_keeping_what_it_holds() {
    let Some(mut rig) = Rig::new(1.0) else {
        return;
    };
    let before = rig.frame(&screen(&LINES));
    let uploaded = rig.counters();
    assert_eq!(uploaded.atlas_growths, 0);

    // The CPU atlas doubles in the next pass; the GPU copies the texture it
    // has into a larger one instead of uploading the glyphs it holds again.
    rig.pane().grow_atlas = true;
    let after = rig.frame("");
    let grown = rig.counters();
    assert_eq!(grown.atlas_growths, 1);
    assert_eq!(grown.rows_uploaded, uploaded.rows_uploaded);
    assert_eq!(after.pixels, before.pixels, "the glyphs survived the copy");

    // Slots added after the growth are written into the new texture.
    let again = rig.frame("\x1b[2;1Hfox jumps");
    assert_ne!(again.pixels, before.pixels);
    assert_eq!(rig.counters().atlas_growths, 1);
}

#[test]
fn the_slot_table_grows_past_its_first_size_and_still_draws_what_a_fresh_pane_draws() {
    let (Some(mut fresh), Some(mut new)) = (Rig::new(1.0), Rig::new(1.0)) else {
        return;
    };
    // Glyphs of many sizes take the first slots in the first pass, so the
    // letters drawn in it are in slots past the slot table's first size.
    new.pane().preload_slots = 1100;
    let letters: Vec<char> = (0xA1_u32..0x52F)
        .filter_map(char::from_u32)
        .filter(|letter| letter.is_alphabetic())
        .take(ROWS * COLS)
        .collect();
    let mut bytes = String::new();
    for (index, row) in letters.chunks(COLS).enumerate() {
        if index > 0 {
            bytes.push_str("\r\n");
        }
        bytes.extend(row);
    }
    let expected = fresh.frame(&bytes);
    let actual = new.frame(&bytes);
    let slots = new.pane().atlas.lock().unwrap().slot_count();
    assert!(slots > 1024, "{slots} slots");
    let differing = differing_pixels(&actual, &expected);
    assert!(
        differing * 1000 < actual.pixels.len(),
        "{differing} of {} pixels differ",
        actual.pixels.len()
    );
    // And the screen is not blank.
    assert!(lit_pixels(&actual, rgb(GridPalette::default().background)) > 2000);
}

/// Scale change (RE-10): a new font size is drawn correctly in the next frame,
/// with every row built again for the new cells.
#[test]
fn a_new_font_size_draws_what_a_fresh_pane_draws_at_that_size() {
    let (Some(mut changed), Some(mut fresh)) = (Rig::new(1.0), Rig::new(1.0)) else {
        return;
    };
    let bytes = format!("{}{STYLED}", screen(&LINES));
    changed.frame(&bytes);
    let before = changed.counters();

    changed.pane().new_font_size = Some(11.0);
    let actual = changed.frame("");
    fresh.pane().new_font_size = Some(11.0);
    let expected = fresh.frame(&bytes);

    let after = changed.counters();
    assert_eq!(after.rows_uploaded, before.rows_uploaded + ROWS as u64);
    assert_eq!(after.edge_uploads, before.edge_uploads + 1);
    assert_eq!(actual.pixels, expected.pixels);
    let background = rgb(GridPalette::default().background);
    assert!(lit_pixels(&actual, background) > 500);
}

/// Scale change (RE-10), the pixels-per-point half: the atlas is rebuilt and
/// the next frame is what a pane at that scale draws.
#[test]
fn a_new_scale_draws_what_a_fresh_pane_draws_at_that_scale() {
    let (Some(mut changed), Some(mut fresh)) = (Rig::new(1.0), Rig::new(2.0)) else {
        return;
    };
    let bytes = format!("{}{STYLED}", screen(&LINES));
    changed.frame(&bytes);
    let epoch = changed.pane().atlas.lock().unwrap().epoch();
    changed.harness.set_pixels_per_point(2.0);
    changed.harness.step();
    // The window keeps its size in pixels when the scale changes; give it the
    // size in points of the fresh pane's window.
    let points = fresh.harness.ctx.content_rect().size();
    changed.harness.set_size(points);
    changed.harness.step();
    let actual = changed.frame("");
    let expected = fresh.frame(&bytes);
    assert!(
        changed.pane().atlas.lock().unwrap().epoch() > epoch,
        "the atlas was rebuilt for the new scale"
    );
    assert_eq!(actual.pixels, expected.pixels);
}

/// Atlas growth (RE-10): the atlas fills up to its cap and is emptied, the
/// rows on screen are laid out into it again, and the frame is what it was.
#[test]
fn a_full_atlas_is_emptied_and_the_screen_drawn_again() {
    // Starts at 1024 texels a side, grows to 2048 and stops there.
    let Some(mut rig) = Rig::with_atlas_max(1.0, 2048) else {
        return;
    };
    let bytes = format!("{}{STYLED}", screen(&LINES));
    let before = rig.frame(&bytes);
    let uploaded = rig.counters();
    let epoch = rig.pane().atlas.lock().unwrap().epoch();

    rig.pane().fill_atlas = true;
    let after = rig.frame("");
    let atlas = rig.pane().atlas.clone();
    let atlas = atlas.lock().unwrap();
    assert!(atlas.epoch() > epoch, "the full atlas was emptied");
    assert_eq!(atlas.dimension(), 2048, "it grew to its cap first");
    drop(atlas);
    let counters = rig.counters();
    assert!(counters.atlas_growths >= 1);
    assert_eq!(
        counters.rows_uploaded,
        uploaded.rows_uploaded + ROWS as u64,
        "every row was built again for the new slots"
    );
    assert_eq!(after.pixels, before.pixels, "the glyphs are all back");
    // The thousands of big glyphs the test laid out may have made egui
    // replace its own atlas, which empties this one again in the next pass;
    // after that frames are as quiet as any.
    rig.frame("");
    let quiet = rig.counters();
    let again = rig.frame("");
    assert_eq!(rig.counters(), quiet);
    assert_eq!(again.pixels, before.pixels);
}

/// A real terminal pane (a remote one, which needs no child) and what drives
/// it, drawn by an `egui_kittest` harness with the wgpu renderer.
struct PaneApp {
    pane: Option<TerminalPane>,
    /// A second pane drawn beside the first.
    other: Option<TerminalPane>,
    metrics: Metrics,
    log: DiagnosticLog,
}

impl PaneApp {
    fn new(two_panes: bool) -> Self {
        let make = || {
            TerminalPane::open_remote(
                TerminalTarget::RemoteShell {
                    authority: made_remote::protocol::AuthorityId([3; 16]),
                },
                10,
                40,
            )
        };
        Self {
            pane: Some(make()),
            other: two_panes.then(make),
            metrics: Metrics::new(),
            log: DiagnosticLog::new(),
        }
    }

    fn draw(&mut self, ui: &mut egui::Ui) {
        ui.ctx()
            .set_missing_glyph_policy(egui::MissingGlyphPolicy::Tofu);
        let platform = made_platform::host_platform();
        ui.painter()
            .rect_filled(ui.max_rect(), 0.0, rgb(GridPalette::default().background));
        let area = ui.max_rect();
        let panes = [self.pane.as_mut(), self.other.as_mut()];
        let count = panes.iter().flatten().count().max(1);
        let width = area.width() / count as f32;
        for (index, pane) in panes.into_iter().flatten().enumerate() {
            let rect = egui::Rect::from_min_size(
                area.min + vec2(width * index as f32, 0.0),
                vec2(width, area.height()),
            );
            ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                pane.ui(ui, &platform, &mut self.metrics, &mut self.log);
            });
        }
        // The app ends the atlas frame once, after every pane.
        GridShared::end_frame(ui.ctx());
    }
}

struct PaneRig {
    state: RenderState,
    harness: Harness<'static, PaneApp>,
}

impl PaneRig {
    fn new(ppp: f32, two_panes: bool) -> Option<Self> {
        Self::with_atlas_max(ppp, two_panes, None)
    }

    /// A rig whose shared atlas is capped at `atlas_max` texels a side.
    fn with_atlas_max(ppp: f32, two_panes: bool, atlas_max: Option<u32>) -> Option<Self> {
        let state = match render_state() {
            Ok(state) => state,
            Err(reason) => {
                eprintln!("skipping the GPU grid test: {reason}");
                return None;
            }
        };
        let install = state.clone();
        let mut harness = Harness::builder()
            .with_size(vec2(640.0, 220.0))
            .with_pixels_per_point(ppp)
            .with_context_setup(move |ctx| {
                install_terminal_font(ctx);
                GridShared::install(ctx, &install);
                if let (Some(max), Some(shared)) = (atlas_max, GridShared::get(ctx)) {
                    *shared.atlas.lock().unwrap() = GlyphAtlas::new(max);
                }
            })
            .renderer(WgpuTestRenderer::from_render_state(state.clone()))
            .build_ui_state(
                |ui, app: &mut PaneApp| app.draw(ui),
                PaneApp::new(two_panes),
            );
        harness.step();
        Some(Self { state, harness })
    }

    fn pane(&mut self) -> &mut TerminalPane {
        self.harness
            .state_mut()
            .pane
            .as_mut()
            .expect("the first pane is open")
    }

    fn feed(&mut self, bytes: &str) {
        self.pane().feed_remote_output(bytes.as_bytes());
        self.harness.step();
    }

    /// Feed both panes and run one pass.
    fn feed_both(&mut self, first: &str, second: &str) {
        let app = self.harness.state_mut();
        let panes = [app.pane.as_mut(), app.other.as_mut()];
        for (pane, bytes) in panes.into_iter().flatten().zip([first, second]) {
            pane.feed_remote_output(bytes.as_bytes());
        }
        self.harness.step();
    }

    /// The atlas epoch: it counts how often the shared atlas was emptied.
    fn atlas_epoch(&self) -> u64 {
        let shared = GridShared::get(&self.harness.ctx).expect("installed");
        let epoch = shared.atlas.lock().unwrap().epoch();
        epoch
    }

    fn frame(&mut self, bytes: &str) -> egui::ColorImage {
        self.feed(bytes);
        self.draw()
    }

    fn draw(&mut self) -> egui::ColorImage {
        let image = self.harness.render().expect("rendered");
        let size = [image.width() as usize, image.height() as usize];
        egui::ColorImage::from_rgba_unmultiplied(size, image.as_raw())
    }

    fn gpu<T>(&self, read: impl FnOnce(&GridGpu) -> T) -> Option<T> {
        self.state
            .renderer
            .read()
            .callback_resources
            .get::<GridGpu>()
            .map(read)
    }

    fn rows_uploaded(&self) -> u64 {
        self.gpu(|gpu| gpu.counters().rows_uploaded).unwrap_or(0)
    }

    fn panes(&self) -> usize {
        self.gpu(GridGpu::pane_count).unwrap_or(0)
    }
}

#[test]
fn a_terminal_pane_draws_its_grid_through_the_callback() {
    for ppp in [1.0, 1.5, 2.0] {
        let Some(mut new) = PaneRig::new(ppp, false) else {
            return;
        };
        let bytes = format!("{}{STYLED}", screen(&LINES));
        let actual = new.frame(&bytes);

        assert_eq!(new.panes(), 1);
        assert!(new.rows_uploaded() > 0);
        let pane = new.pane();
        assert!(pane.grid_paint_count() > 0);
        assert!(pane.painted_text().contains("the quick brown fox"));
        let lit = lit_pixels(&actual, rgb(GridPalette::default().background));
        assert!(lit > 1000, "{lit} lit pixels");

        // An unchanged frame writes nothing; a changed row writes one row.
        let rows = new.rows_uploaded();
        new.frame("");
        assert_eq!(new.rows_uploaded(), rows);
        new.frame("\x1b[2;1Hfox jumps");
        assert_eq!(new.rows_uploaded(), rows + 1, "one changed row, one upload");
    }
}

#[test]
fn a_closed_terminal_pane_frees_its_gpu_state() {
    let Some(mut rig) = PaneRig::new(1.0, true) else {
        return;
    };
    rig.frame(&screen(&LINES));
    assert_eq!(rig.panes(), 2);
    // The pane closes: dropping it reports its id; the next frame frees it.
    rig.harness.state_mut().pane = None;
    rig.harness.step();
    rig.draw();
    assert_eq!(rig.panes(), 1);
}

/// A full screen of mixed text, colors, wide glyphs and box drawing.
fn busy_screen(rows: usize, cols: usize) -> String {
    let mut bytes = String::new();
    for row in 0..rows {
        let text = "row {row:03} \x1b[1mbold\x1b[0m \x1b[4munder\x1b[0m \x1b[38;2;10;200;30mgreen\x1b[0m \x1b[44mblue bg\x1b[0m \u{2554}\u{2550}\u{2557} \u{754c}\u{2713} caf\u{e9} "
            .replace("{row:03}", &format!("{row:03}"))
            .repeat((cols / 55).max(1));
        bytes.push_str(&format!("\x1b[{};1H{text}", row + 1));
    }
    bytes
}

/// RE-06 frame cost of a full 200x60 grid at 2x on the machine it runs on:
/// the UI pass of the pane (snapshot, runs, records), tessellation, and
/// egui-wgpu's texture and buffer preparation, which runs the callback's
/// `prepare`. The submission and the wait for the device are not timed. Run
/// on the reference machine with
/// `cargo test -p made-app --release --test grid_gpu -- --ignored --nocapture frame_cost`.
#[test]
#[ignore = "timing probe, run in release on the reference machine"]
fn gpu_grid_frame_cost() {
    const BIG_ROWS: usize = 60;
    const BIG_COLS: usize = 200;
    const PPP: f32 = 2.0;
    let state = match render_state() {
        Ok(state) => state,
        Err(reason) => {
            eprintln!("skipping the frame cost probe: {reason}");
            return;
        }
    };
    let ctx = egui::Context::default();
    install_terminal_font(&ctx);
    ctx.set_pixels_per_point(PPP);
    ctx.set_missing_glyph_policy(egui::MissingGlyphPolicy::Tofu);
    let run = |ctx: &egui::Context, size: egui::Vec2, draw: &mut dyn FnMut(&mut egui::Ui)| {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
            ..Default::default()
        };
        ctx.run_ui(input, |ui| draw(ui))
    };
    // The font takes effect in the next pass.
    for _ in 0..2 {
        let output = run(&ctx, vec2(100.0, 100.0), &mut |_| {});
        let mut renderer = state.renderer.write();
        for (id, deltas) in &output.textures_delta.set {
            for delta in deltas {
                renderer.update_texture(&state.device, &state.queue, *id, delta);
            }
        }
    }
    let metrics = CellMetrics::from_context(&ctx, DEFAULT_FONT_SIZE);
    let size = metrics.pixel_size(TerminalSize {
        rows: BIG_ROWS,
        cols: BIG_COLS,
    }) + vec2(MARGIN * 2.0, MARGIN * 2.0);
    GridShared::install(&ctx, &state);

    // The real pane, a remote one (it needs no child), resized by its first
    // pass to what fits.
    let mut app = PaneApp::new(false);
    app.pane
        .as_mut()
        .expect("open")
        .feed_remote_output(busy_screen(BIG_ROWS, BIG_COLS).as_bytes());

    let screen = eframe::egui_wgpu::ScreenDescriptor {
        size_in_pixels: [(size.x * PPP).ceil() as u32, (size.y * PPP).ceil() as u32],
        pixels_per_point: PPP,
    };
    let frame = |app: &mut PaneApp| -> std::time::Duration {
        let started = std::time::Instant::now();
        let mut output = run(&ctx, size, &mut |ui| app.draw(ui));
        let jobs = ctx.tessellate(std::mem::take(&mut output.shapes), PPP);
        let mut renderer = state.renderer.write();
        for (id, deltas) in &output.textures_delta.set {
            for delta in deltas {
                renderer.update_texture(&state.device, &state.queue, *id, delta);
            }
        }
        let mut encoder = state
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
        let buffers =
            renderer.update_buffers(&state.device, &state.queue, &mut encoder, &jobs, &screen);
        let elapsed = started.elapsed();
        // Not timed: hand the work to the device and wait for it.
        state
            .queue
            .submit(buffers.into_iter().chain([encoder.finish()]));
        let _ = state.device.poll(wgpu::PollType::wait_indefinitely());
        for id in &output.textures_delta.free {
            renderer.free_texture(id);
        }
        elapsed
    };
    // First frames lay out and upload everything.
    for _ in 0..5 {
        frame(&mut app);
    }
    let text = app.pane.as_ref().expect("open").painted_text();
    let (rows, cols) = (
        text.lines().count(),
        text.lines()
            .map(|line| line.chars().count())
            .max()
            .unwrap_or(0),
    );
    println!("pane grid {rows}x{cols}");
    assert!(
        rows >= BIG_ROWS - 4 && cols >= BIG_COLS - 8,
        "the pane does not fill a 200x60 grid"
    );

    let mut time = |label: &str, change: &mut dyn FnMut(&mut TerminalPane, u32)| {
        let mut samples = Vec::new();
        for tick in 0..120 {
            change(app.pane.as_mut().expect("open"), tick);
            samples.push(frame(&mut app));
        }
        samples.sort();
        let ms = |duration: std::time::Duration| duration.as_secs_f64() * 1000.0;
        println!(
            "{label}: median {:.3} ms, p90 {:.3} ms, max {:.3} ms",
            ms(samples[samples.len() / 2]),
            ms(samples[samples.len() * 9 / 10]),
            ms(samples[samples.len() - 1]),
        );
    };
    time("unchanged 200x60", &mut |_, _| {});
    time("one changed row", &mut |pane, tick| {
        pane.feed_remote_output(format!("\x1b[30;1H{:08}", tick + 1).as_bytes());
    });
    time("one new line scrolling the grid", &mut |pane, tick| {
        pane.feed_remote_output(
            format!("\x1b[{BIG_ROWS};1H\r\nline {tick:05} of streamed output").as_bytes(),
        );
    });
    // What a TUI does: every row rewritten in place, with the content one
    // row higher and one new row at the bottom.
    time(
        "whole grid redrawn in place, shifted by one",
        &mut |pane, tick| {
            let mut out = String::new();
            for row in 0..BIG_ROWS {
                let line = tick as usize + row + 1;
                out.push_str(&format!(
                "\x1b[{};1H{line:06} streaming line with some text payload abcdefghijklmnopqrstuvwxyz\x1b[K",
                row + 1
            ));
            }
            pane.feed_remote_output(out.as_bytes());
        },
    );
    // Every row has new text: all of them are built and uploaded.
    time("every row changes", &mut |pane, tick| {
        let mut out = String::new();
        for row in 0..BIG_ROWS {
            out.push_str(&format!(
                "\x1b[{};1H{tick:06} {row:03} streaming line with some text payload abcdefghijklmnopqrstuvwxyz 0123456789\x1b[K",
                row + 1
            ));
        }
        pane.feed_remote_output(out.as_bytes());
    });
    let counters = state
        .renderer
        .read()
        .callback_resources
        .get::<GridGpu>()
        .map(GridGpu::counters)
        .unwrap_or_default();
    println!("counters {counters:?}");
}

#[test]
fn content_redrawn_in_place_one_row_higher_builds_and_uploads_one_row() {
    let Some(mut rig) = Rig::new(1.0) else {
        return;
    };
    rig.frame(&screen(&LINES[..ROWS - 1]));
    let built = rig.pane().store.rows_built();
    let before = rig.counters();

    // A TUI rewrites every row with cursor positioning: all rows are damaged
    // but the content only moved up by one.
    let mut redraw = String::new();
    for row in 0..ROWS - 2 {
        redraw.push_str(&format!("\x1b[{};1H{}\x1b[K", row + 1, LINES[row + 1]));
    }
    redraw.push_str(&format!("\x1b[{};1Htenth abc\x1b[K", ROWS - 1));
    redraw.push_str(&format!("\x1b[{ROWS};1H\x1b[K"));
    rig.frame(&redraw);
    let after = rig.counters();
    assert_eq!(rig.pane().store.rows_built(), built + 1);
    assert_eq!(after.rows_uploaded, before.rows_uploaded + 1);
    assert_eq!(after.buffer_writes, before.buffer_writes + 1);
    assert_eq!(after.atlas_texels_uploaded, before.atlas_texels_uploaded);
}

#[test]
fn contiguous_changed_rows_are_uploaded_in_one_write() {
    let Some(mut rig) = Rig::new(1.0) else {
        return;
    };
    rig.frame(&screen(&LINES));
    let before = rig.counters();
    // Four neighbouring rows change; their slots are neighbours too.
    let mut redraw = String::new();
    for row in 2..6 {
        redraw.push_str(&format!("\x1b[{};1Habc {row}", row + 1));
    }
    rig.frame(&redraw);
    let after = rig.counters();
    assert_eq!(after.rows_uploaded, before.rows_uploaded + 4);
    assert_eq!(after.buffer_writes, before.buffer_writes + 1);

    // Two separate runs are two writes.
    let before = after;
    rig.frame("\x1b[1;1Hxyz 1\x1b[9;1Hxyz 2");
    let after = rig.counters();
    assert_eq!(after.rows_uploaded, before.rows_uploaded + 2);
    assert_eq!(after.buffer_writes, before.buffer_writes + 2);
}

/// Scales at which a row is a fractional number of device pixels high, so the
/// snapped height of a row differs from one row to the next.
const FRACTIONAL_SCALES: [f32; 5] = [1.0, 1.25, 1.5, 1.75, 2.0];

/// A row of blocks, shades, halves and box lines, numbered `k`: its blocks
/// snap their edges from where the row falls.
fn block_line(k: usize) -> String {
    format!("\u{2588}\u{2588}\u{2588}\u{2588}\u{2593}\u{2593}{k}\u{2580}\u{2584}\u{2502}\u{2502}")
}

/// Why two frames that must be the same are not, or nothing.
fn exact_difference(actual: &egui::ColorImage, expected: &egui::ColorImage) -> Option<String> {
    assert_eq!(actual.size, expected.size);
    let differing: Vec<usize> = actual
        .pixels
        .iter()
        .zip(&expected.pixels)
        .enumerate()
        .filter_map(|(index, (a, b))| (a != b).then_some(index))
        .collect();
    let first = *differing.first()?;
    Some(format!(
        "{} pixels differ, the first at ({}, {})",
        differing.len(),
        first % actual.size[0],
        first / actual.size[0],
    ))
}

/// A row of blocks is drawn from edges snapped at the position it was built
/// for. Scrolled to another row, at a scale where rows are a fractional number
/// of device pixels high, it must be drawn with the edges of the row it is on,
/// as a pane that never scrolled draws it.
#[test]
fn scrolled_block_rows_draw_what_a_pane_writing_them_in_place_draws() {
    const LINES_WRITTEN: usize = 13;
    for ppp in FRACTIONAL_SCALES {
        let (Some(mut scrolled), Some(mut fresh)) = (Rig::new(ppp), Rig::new(ppp)) else {
            return;
        };
        let mut actual = None;
        for k in 1..=LINES_WRITTEN {
            let separator = if k == 1 { "" } else { "\r\n" };
            actual = Some(scrolled.frame(&format!("{separator}{}", block_line(k))));
        }
        let lines: Vec<String> = (LINES_WRITTEN + 1 - ROWS..=LINES_WRITTEN)
            .map(block_line)
            .collect();
        let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
        let expected = fresh.frame(&screen(&lines));
        let actual = actual.expect("lines were written");
        assert_eq!(
            exact_difference(&actual, &expected),
            None,
            "scale {ppp}: scrolled rows differ from rows written in place"
        );
    }
}

/// The same when the rows are not scrolled but redrawn one row higher with
/// cursor positioning, as a full-screen program does.
#[test]
fn block_rows_redrawn_one_row_higher_draw_what_a_pane_writing_them_in_place_draws() {
    const SHIFTS: usize = 3;
    for ppp in FRACTIONAL_SCALES {
        let (Some(mut shifted), Some(mut fresh)) = (Rig::new(ppp), Rig::new(ppp)) else {
            return;
        };
        let lines =
            |first: usize| -> Vec<String> { (first..first + ROWS).map(block_line).collect() };
        let refs = |lines: &[String]| -> String {
            screen(&lines.iter().map(String::as_str).collect::<Vec<_>>())
        };
        shifted.frame(&refs(&lines(1)));
        let mut actual = None;
        for shift in 1..=SHIFTS {
            let mut redraw = String::new();
            for (row, line) in lines(1 + shift).iter().enumerate() {
                redraw.push_str(&format!("\x1b[{};1H{line}\x1b[K", row + 1));
            }
            actual = Some(shifted.frame(&redraw));
        }
        let expected = fresh.frame(&refs(&lines(1 + SHIFTS)));
        assert_eq!(
            exact_difference(&actual.expect("rows were redrawn"), &expected),
            None,
            "scale {ppp}: redrawn rows differ from rows written in place"
        );
    }
}

/// The grid asked for a repaint in the previous pass.
fn grid_repaint_requested(ctx: &egui::Context) -> bool {
    ctx.repaint_causes().iter().any(|cause| {
        cause
            .file
            .replace('\\', "/")
            .ends_with("grid_gpu/shared.rs")
    })
}

/// The atlas fills up while the second pane builds its records, after the
/// first built its own: the first pane's records are of an epoch that is over
/// and it is not drawn in that pass. The pass asks for another, where it is.
#[test]
fn a_pane_the_atlas_was_emptied_under_draws_in_the_repaint_that_follows() {
    const CAP: u32 = 48;
    let first = "\x1b[1;1Habcdefgh";
    let second = "\x1b[1;1Hijklmnopqrstuv";
    let (Some(mut small), Some(mut large)) = (
        PaneRig::with_atlas_max(1.0, true, Some(CAP)),
        PaneRig::new(1.0, true),
    ) else {
        return;
    };
    let epoch = small.atlas_epoch();
    small.feed_both(first, second);
    large.feed_both(first, second);
    assert!(
        small.atlas_epoch() > epoch,
        "the second pane's glyphs emptied the atlas"
    );
    assert_eq!(large.atlas_epoch(), 0, "the large atlas was not emptied");
    // egui reports the causes of a pass in the next one.
    small.harness.step();
    large.harness.step();
    assert!(
        grid_repaint_requested(&small.harness.ctx),
        "the pass that emptied the atlas asked for another"
    );
    let (actual, expected) = (small.draw(), large.draw());
    assert_eq!(
        exact_difference(&actual, &expected),
        None,
        "both panes are drawn in the pass after the atlas was emptied"
    );
    assert!(
        lit_pixels(&actual, rgb(GridPalette::default().background)) > 100,
        "the panes show their text"
    );
    small.harness.step();
    assert!(
        !grid_repaint_requested(&small.harness.ctx),
        "a pass that emptied nothing asks for nothing"
    );
}
