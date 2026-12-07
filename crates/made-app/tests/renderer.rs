//! Renderer tests: cell metrics, grouped runs, truecolor/style mapping,
//! selection, resize, and damage/version rebuilding. No GPU or display is used.

use eframe::egui::{self, pos2, vec2, Rect};
use made_app::render::{
    build_row_runs, install_terminal_font, terminal_content_layout, CellMetrics, CellPoint,
    GridPalette, GridRenderer, PaintOptions, SelectionRange, DEFAULT_FONT_SIZE,
};
use made_terminal::{
    CellSnapshot, CursorSnapshot, DamageLine, TerminalColor, TerminalCore, TerminalDamage,
    TerminalSize, TerminalSnapshot,
};

fn cell(ch: char, fg: TerminalColor, bg: TerminalColor) -> CellSnapshot {
    CellSnapshot {
        ch,
        fg,
        bg,
        ..CellSnapshot::default()
    }
}

fn snapshot(version: u64, rows: usize, cols: usize, cells: Vec<CellSnapshot>) -> TerminalSnapshot {
    TerminalSnapshot {
        size: TerminalSize { rows, cols },
        cursor: CursorSnapshot::default(),
        cells,
        alternate_screen: false,
        title: Some("renderer test".to_owned()),
        cwd: None,
        display_offset: 0,
        version,
        row_ids: vec![0; rows],
        row_hashes: vec![0; rows],
    }
}

#[test]
fn cell_metrics_convert_between_pixels_and_cells() {
    let metrics = CellMetrics::new(8.0, 16.0);
    assert_eq!(
        metrics.grid_size(vec2(80.0, 48.0)),
        TerminalSize { rows: 3, cols: 10 }
    );
    assert_eq!(
        metrics.pixel_size(TerminalSize { rows: 3, cols: 10 }),
        vec2(80.0, 48.0)
    );

    // Degenerate measurements are clamped instead of producing a zero-width
    // grid that would divide by zero in the renderer.
    let clamped = CellMetrics::new(0.0, f32::NAN);
    assert!(clamped.width >= 1.0);
    assert!(clamped.height >= 1.0);
}

#[test]
fn contiguous_cells_group_and_truecolor_maps_to_the_run() {
    let palette = GridPalette::default();
    let metrics = CellMetrics::new(8.0, 16.0);
    let cells = vec![
        cell('a', TerminalColor::Default, TerminalColor::Default),
        cell('b', TerminalColor::Default, TerminalColor::Default),
        cell(
            'c',
            TerminalColor::Rgb(1, 2, 3),
            TerminalColor::Rgb(4, 5, 6),
        ),
    ];
    let snap = snapshot(1, 1, 3, cells);
    let mut renderer = GridRenderer::new(metrics);
    let rows = renderer.frame(
        &snap,
        &TerminalDamage {
            full: true,
            lines: Vec::new(),
        },
        None,
        &palette,
    );

    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].runs.len(), 2);
    assert_eq!(rows[0].runs[0].text, "ab");
    assert_eq!(rows[0].runs[0].cells, 2);
    assert_eq!(rows[0].runs[1].text, "c");
    assert_eq!(rows[0].runs[1].style.foreground, [1, 2, 3]);
    assert_eq!(rows[0].runs[1].style.background, [4, 5, 6]);
    assert_eq!(rows[0].covered_cells(), 3);
}

#[test]
fn inverse_and_selection_styles_are_visible_in_runs() {
    let palette = GridPalette::default();
    let mut inverse = cell(
        'x',
        TerminalColor::Rgb(10, 20, 30),
        TerminalColor::Rgb(40, 50, 60),
    );
    inverse.attributes.inverse = true;
    let runs = build_row_runs(0, &[inverse], None, &palette);
    assert_eq!(runs[0].style.foreground, [40, 50, 60]);
    assert_eq!(runs[0].style.background, [10, 20, 30]);

    let cells = vec![
        cell('a', TerminalColor::Default, TerminalColor::Default),
        cell('b', TerminalColor::Default, TerminalColor::Default),
        cell('c', TerminalColor::Default, TerminalColor::Default),
    ];
    let selection = SelectionRange::new(CellPoint::new(0, 1), CellPoint::new(0, 1));
    let runs = build_row_runs(0, &cells, Some(selection), &palette);
    assert_eq!(runs.len(), 3);
    assert!(runs[1].style.selected);
    assert_eq!(runs[1].style.background, palette.selection_background);
    assert_eq!(runs[1].style.foreground, palette.selection_foreground);
}

#[test]
fn wide_glyph_and_spacer_become_a_two_cell_run() {
    let palette = GridPalette::default();
    let mut wide = cell('界', TerminalColor::Default, TerminalColor::Default);
    wide.wide = true;
    let spacer = CellSnapshot {
        wide_spacer: true,
        ..CellSnapshot::default()
    };
    let runs = build_row_runs(
        0,
        &[
            cell('a', TerminalColor::Default, TerminalColor::Default),
            wide,
            spacer,
            cell('b', TerminalColor::Default, TerminalColor::Default),
        ],
        None,
        &palette,
    );
    assert_eq!(runs.len(), 3);
    assert_eq!(runs[1].text, "界");
    assert_eq!(runs[1].cells, 2);
    assert!(runs[1].wide);
}

#[test]
fn damage_and_version_only_rebuild_affected_rows() {
    let palette = GridPalette::default();
    let metrics = CellMetrics::new(8.0, 16.0);
    let cells = vec![
        cell('a', TerminalColor::Default, TerminalColor::Default),
        cell('b', TerminalColor::Default, TerminalColor::Default),
        cell('c', TerminalColor::Default, TerminalColor::Default),
        cell('d', TerminalColor::Default, TerminalColor::Default),
    ];
    let first = snapshot(1, 2, 2, cells.clone());
    let mut renderer = GridRenderer::new(metrics);

    let rows = renderer
        .frame(
            &first,
            &TerminalDamage {
                full: true,
                lines: Vec::new(),
            },
            None,
            &palette,
        )
        .to_vec();
    let original_row_zero = rows[0].clone();
    assert!(renderer.last_rebuild_was_full());
    assert_eq!(renderer.last_rebuild_rows(), 2);

    // Same version and no damage: no work.
    let rows = renderer
        .frame(&first, &TerminalDamage::default(), None, &palette)
        .to_vec();
    assert_eq!(renderer.last_rebuild_rows(), 0);
    assert_eq!(rows[0], original_row_zero);

    // New version, one damaged line: only row one is rebuilt.
    let mut second = first.clone();
    second.version = 2;
    second.cells[3] = cell('z', TerminalColor::Default, TerminalColor::Default);
    let rows = renderer
        .frame(
            &second,
            &TerminalDamage {
                full: false,
                lines: vec![DamageLine {
                    row: 1,
                    left: 1,
                    right: 1,
                }],
            },
            None,
            &palette,
        )
        .to_vec();
    assert_eq!(renderer.last_rebuild_rows(), 1);
    assert!(!renderer.last_rebuild_was_full());
    assert_eq!(rows[0], original_row_zero);
    assert_eq!(rows[1].runs[0].text, "cz");

    // A selection change dirties only the selected row.
    let selection = SelectionRange::new(CellPoint::new(0, 0), CellPoint::new(0, 1));
    renderer.frame(
        &second,
        &TerminalDamage::default(),
        Some(selection),
        &palette,
    );
    assert_eq!(renderer.last_rebuild_rows(), 1);
    assert!(renderer.row(0).unwrap().runs[0].style.selected);
}

#[test]
fn resize_rebuilds_the_whole_viewport() {
    let palette = GridPalette::default();
    let metrics = CellMetrics::new(8.0, 16.0);
    let mut renderer = GridRenderer::new(metrics);
    let first = snapshot(
        1,
        1,
        1,
        vec![cell('a', TerminalColor::Default, TerminalColor::Default)],
    );
    renderer.frame(
        &first,
        &TerminalDamage {
            full: true,
            lines: Vec::new(),
        },
        None,
        &palette,
    );

    let resized = snapshot(
        2,
        2,
        3,
        vec![cell('x', TerminalColor::Default, TerminalColor::Default); 6],
    );
    let rows = renderer.frame(
        &resized,
        &TerminalDamage {
            full: true,
            lines: Vec::new(),
        },
        None,
        &palette,
    );
    assert_eq!(rows.len(), 2);
    assert_eq!(renderer.size(), TerminalSize { rows: 2, cols: 3 });
    assert!(renderer.last_rebuild_was_full());
    assert_eq!(renderer.last_rebuild_rows(), 2);
}

#[test]
fn terminal_core_escape_sequences_reach_truecolor_runs() {
    let palette = GridPalette::default();
    let mut core = TerminalCore::with_size(TerminalSize { rows: 2, cols: 8 }, 100);
    core.feed(b"\x1b[38;2;12;34;56mT\x1b[0m");
    let snap = core.snapshot();
    let damage = core.take_damage();
    let mut renderer = GridRenderer::new(CellMetrics::new(8.0, 16.0));
    let rows = renderer.frame(&snap, &damage, None, &palette);
    assert_eq!(rows[0].runs[0].text, "T");
    assert_eq!(rows[0].runs[0].style.foreground, [12, 34, 56]);
}

#[test]
fn hidden_cells_keep_the_column_of_the_following_visible_cell() {
    let palette = GridPalette::default();
    let mut hidden = cell('x', TerminalColor::Default, TerminalColor::Default);
    hidden.attributes.hidden = true;
    let runs = build_row_runs(
        0,
        &[
            hidden,
            cell('a', TerminalColor::Default, TerminalColor::Default),
        ],
        None,
        &palette,
    );
    assert_eq!(runs.len(), 2);
    assert!(runs[0].text.is_empty());
    assert_eq!(runs[1].start_col, 1);
    assert_eq!(runs[1].text, "a");
}

#[test]
fn palette_maps_ansi_cube_and_grayscale() {
    let palette = GridPalette::default();
    assert_eq!(palette.indexed(1), palette.ansi[1]);
    assert_eq!(palette.indexed(16), [0, 0, 0]);
    assert_eq!(palette.indexed(231), [255, 255, 255]);
    assert_eq!(palette.indexed(244), [128, 128, 128]);
}

/// A context with the terminal font, and a driver that paints one frame.
struct PaintRig {
    ctx: egui::Context,
    metrics: CellMetrics,
    palette: GridPalette,
}

impl PaintRig {
    fn new() -> Self {
        let ctx = egui::Context::default();
        install_terminal_font(&ctx);
        // Fonts take effect at the start of the next pass.
        ctx.run_ui(egui::RawInput::default(), |_| {})
            .textures_delta
            .clear();
        Self {
            ctx,
            metrics: CellMetrics::new(8.0, 16.0),
            palette: GridPalette::default(),
        }
    }

    /// Paint `renderer`'s current rows once and return what was painted.
    fn paint(
        &self,
        renderer: &mut GridRenderer,
        cursor: CursorSnapshot,
        options: PaintOptions,
        pixels_per_point: f32,
    ) -> Vec<egui::epaint::ClippedShape> {
        let mut input = egui::RawInput::default();
        if let Some(viewport) = input.viewports.get_mut(&input.viewport_id) {
            viewport.native_pixels_per_point = Some(pixels_per_point);
        }
        let size = renderer.size();
        let pane = Rect::from_min_size(
            pos2(0.0, 0.0),
            self.metrics.pixel_size(size) + vec2(40.0, 40.0),
        );
        let content = terminal_content_layout(pane, self.metrics, true, 0.0);
        let palette = self.palette;
        let mut output = self.ctx.run_ui(input, |ui| {
            renderer.paint(ui.painter(), &content, cursor, options, &palette);
        });
        output.textures_delta.clear();
        output.shapes
    }

    fn options(&self) -> PaintOptions {
        PaintOptions {
            font_size: DEFAULT_FONT_SIZE,
            metrics: self.metrics,
            focused: true,
            cursor_blink_on: true,
        }
    }
}

/// A screen of mixed content: plain text, bold, color, underline, wide and
/// fallback glyphs, box drawing, and a selection-free background run.
fn busy_screen(rows: usize, cols: usize) -> (TerminalCore, GridRenderer) {
    let size = TerminalSize { rows, cols };
    let mut core = TerminalCore::with_size(size, 100);
    for row in 0..rows {
        let text = "row {row:03} \x1b[1mbold\x1b[0m \x1b[4munder\x1b[0m \x1b[38;2;10;200;30mgreen\x1b[0m \x1b[44mblue bg\x1b[0m \u{2554}\u{2550}\u{2557} \u{754c}\u{2713} caf\u{e9} "
            .replace("{row:03}", &format!("{row:03}"))
            .repeat((cols / 55).max(1));
        let line = format!("\x1b[{};1H{text}", row + 1);
        core.feed(line.as_bytes());
    }
    let renderer = GridRenderer::new(CellMetrics::new(8.0, 16.0));
    (core, renderer)
}

fn frame(core: &mut TerminalCore, renderer: &mut GridRenderer, palette: &GridPalette) {
    let snap = core.snapshot();
    let damage = core.take_damage();
    renderer.frame(&snap, &damage, None, palette);
}

#[test]
fn an_unchanged_frame_lays_out_no_row() {
    let rig = PaintRig::new();
    let (mut core, mut renderer) = busy_screen(24, 80);
    frame(&mut core, &mut renderer, &rig.palette);
    let cursor = core.snapshot().cursor;

    let first = rig.paint(&mut renderer, cursor, rig.options(), 1.0);
    assert_eq!(renderer.layouts().last_frame_rows_laid_out(), 24);

    // The renderer saw the same version again: nothing is rebuilt either.
    frame(&mut core, &mut renderer, &rig.palette);
    assert_eq!(renderer.last_rebuild_rows(), 0);
    let second = rig.paint(&mut renderer, cursor, rig.options(), 1.0);
    assert_eq!(renderer.layouts().last_frame_rows_laid_out(), 0);
    assert_eq!(renderer.layouts().rows_laid_out(), 24);
    assert_eq!(first, second, "a cached frame paints the same shapes");
}

#[test]
fn a_changed_row_is_the_only_row_laid_out() {
    let rig = PaintRig::new();
    let (mut core, mut renderer) = busy_screen(24, 80);
    frame(&mut core, &mut renderer, &rig.palette);
    let cursor = core.snapshot().cursor;
    rig.paint(&mut renderer, cursor, rig.options(), 1.0);

    core.feed(b"\x1b[10;1Hchanged");
    frame(&mut core, &mut renderer, &rig.palette);
    // The cursor leaving its row damages that row too, but its runs are
    // unchanged, so only the edited row needs text layout.
    assert!(renderer.last_rebuild_rows() >= 1);
    let cursor = core.snapshot().cursor;
    let shapes = rig.paint(&mut renderer, cursor, rig.options(), 1.0);
    assert_eq!(renderer.layouts().last_frame_rows_laid_out(), 1);

    // The cached rows around it paint what a cold cache would.
    let mut cold = GridRenderer::new(rig.metrics);
    cold.frame(
        &core.snapshot(),
        &TerminalDamage {
            full: true,
            lines: Vec::new(),
        },
        None,
        &rig.palette,
    );
    let expected = rig.paint(&mut cold, cursor, rig.options(), 1.0);
    assert_eq!(cold.layouts().last_frame_rows_laid_out(), 24);
    assert_eq!(shapes, expected);
}

#[test]
fn scrolled_rows_keep_their_layout() {
    let rig = PaintRig::new();
    let (mut core, mut renderer) = busy_screen(24, 80);
    frame(&mut core, &mut renderer, &rig.palette);
    let cursor = core.snapshot().cursor;
    rig.paint(&mut renderer, cursor, rig.options(), 1.0);

    // One new line at the bottom scrolls every other row up by one.
    core.feed(b"\x1b[24;1H\r\nscrolled in");
    frame(&mut core, &mut renderer, &rig.palette);
    // Only the new line's runs are built; the others are the rows above's.
    assert_eq!(renderer.last_rebuild_rows(), 1);
    let cursor = core.snapshot().cursor;
    let shapes = rig.paint(&mut renderer, cursor, rig.options(), 1.0);
    assert_eq!(renderer.layouts().last_frame_rows_laid_out(), 1);

    // The moved rows paint what a cold cache would.
    let mut cold = GridRenderer::new(rig.metrics);
    cold.frame(
        &core.snapshot(),
        &TerminalDamage {
            full: true,
            lines: Vec::new(),
        },
        None,
        &rig.palette,
    );
    let expected = rig.paint(&mut cold, cursor, rig.options(), 1.0);
    assert_eq!(renderer.rows(), cold.rows());
    assert_eq!(shapes, expected);

    // Blank lines: the first two are new, then a third repeats the rows
    // that are already blank, and every row above takes the layout of the
    // row it moved from.
    for (feed, laid_out) in [(&b"\r\n\r\n"[..], 2), (&b"\r\n"[..], 0)] {
        core.feed(feed);
        frame(&mut core, &mut renderer, &rig.palette);
        let cursor = core.snapshot().cursor;
        let shapes = rig.paint(&mut renderer, cursor, rig.options(), 1.0);
        assert_eq!(renderer.layouts().last_frame_rows_laid_out(), laid_out);
        let mut cold = GridRenderer::new(rig.metrics);
        cold.frame(
            &core.snapshot(),
            &TerminalDamage {
                full: true,
                lines: Vec::new(),
            },
            None,
            &rig.palette,
        );
        let expected = rig.paint(&mut cold, cursor, rig.options(), 1.0);
        assert_eq!(renderer.rows(), cold.rows());
        assert_eq!(shapes, expected);
    }
}

#[test]
fn a_scale_or_font_change_lays_out_every_row() {
    let rig = PaintRig::new();
    let (mut core, mut renderer) = busy_screen(24, 80);
    frame(&mut core, &mut renderer, &rig.palette);
    let cursor = core.snapshot().cursor;
    rig.paint(&mut renderer, cursor, rig.options(), 1.0);

    rig.paint(&mut renderer, cursor, rig.options(), 2.0);
    assert_eq!(renderer.layouts().last_frame_rows_laid_out(), 24);
    rig.paint(&mut renderer, cursor, rig.options(), 2.0);
    assert_eq!(renderer.layouts().last_frame_rows_laid_out(), 0);

    let larger = PaintOptions {
        font_size: DEFAULT_FONT_SIZE + 1.0,
        ..rig.options()
    };
    rig.paint(&mut renderer, cursor, larger, 2.0);
    assert_eq!(renderer.layouts().last_frame_rows_laid_out(), 24);
}

#[test]
fn a_blink_frame_lays_out_no_text_row() {
    let rig = PaintRig::new();
    let (mut core, mut renderer) = busy_screen(24, 80);
    core.feed(b"\x1b[5 q");
    frame(&mut core, &mut renderer, &rig.palette);
    let cursor = core.snapshot().cursor;
    assert!(cursor.visible && cursor.blinking);
    let on = rig.paint(&mut renderer, cursor, rig.options(), 1.0);

    let off_options = PaintOptions {
        cursor_blink_on: false,
        ..rig.options()
    };
    let off = rig.paint(&mut renderer, cursor, off_options, 1.0);
    assert_eq!(renderer.layouts().last_frame_rows_laid_out(), 0);
    assert!(off.len() < on.len(), "the hidden cursor paints less");
    let on_again = rig.paint(&mut renderer, cursor, rig.options(), 1.0);
    assert_eq!(renderer.layouts().last_frame_rows_laid_out(), 0);
    assert_eq!(on, on_again);
}

#[test]
fn a_selection_change_lays_out_only_the_selected_rows() {
    let rig = PaintRig::new();
    let (mut core, mut renderer) = busy_screen(24, 80);
    frame(&mut core, &mut renderer, &rig.palette);
    let snap = core.snapshot();
    rig.paint(&mut renderer, snap.cursor, rig.options(), 1.0);

    let selection = SelectionRange::new(CellPoint::new(3, 0), CellPoint::new(4, 5));
    renderer.frame(
        &snap,
        &TerminalDamage::default(),
        Some(selection),
        &rig.palette,
    );
    rig.paint(&mut renderer, snap.cursor, rig.options(), 1.0);
    assert_eq!(renderer.layouts().last_frame_rows_laid_out(), 2);
}

/// egui replaces the font atlas when it fills up or the text options change,
/// and it may happen twice while a renderer does not paint (a hidden tab).
/// When another tab refills the new atlas past where the first renderer left
/// it, the fill and size it saw tell it nothing: the generation every pass
/// notes does, and its rows are laid out again instead of pointing into the
/// old atlas.
#[test]
fn an_atlas_replaced_while_a_renderer_skipped_frames_lays_out_again() {
    let rig = PaintRig::new();
    let (mut core, mut renderer) = busy_screen(24, 80);
    frame(&mut core, &mut renderer, &rig.palette);
    let cursor = core.snapshot().cursor;
    rig.paint(&mut renderer, cursor, rig.options(), 1.0);
    assert_eq!(renderer.layouts().last_frame_rows_laid_out(), 24);

    // The shown tab: the same screen and glyphs the first one never drew.
    let (mut shown_core, mut shown) = busy_screen(24, 80);
    shown_core.feed(b"\x1b[24;1HQWXYZJK 0123456789 !@#$%^&*() <>?{}[]|~ \xce\xb1\xce\xb2\xce\xb3");
    frame(&mut shown_core, &mut shown, &rig.palette);
    let shown_cursor = shown_core.snapshot().cursor;
    let original = rig
        .ctx
        .global_style()
        .visuals
        .text_options
        .color_transfer_function;
    let other = if original == egui::epaint::FontColorTransferFunction::Gamma(0.8) {
        egui::epaint::FontColorTransferFunction::DARK_MODE_DEFAULT
    } else {
        egui::epaint::FontColorTransferFunction::Gamma(0.8)
    };
    let before = made_app::render::font_atlas_generation(&rig.ctx);
    for transfer in [other, original] {
        rig.ctx.all_styles_mut(|style| {
            style.visuals.text_options.color_transfer_function = transfer;
        });
        // The atlas is rebuilt when the next pass begins, which notes it as
        // the app's frame does; the passes paint only the shown tab.
        rig.ctx
            .run_ui(egui::RawInput::default(), |ui| {
                made_app::render::font_atlas_generation(ui.ctx());
            })
            .textures_delta
            .clear();
        rig.paint(&mut shown, shown_cursor, rig.options(), 1.0);
    }
    assert!(
        made_app::render::font_atlas_generation(&rig.ctx) > before,
        "the atlas was replaced"
    );

    rig.paint(&mut renderer, cursor, rig.options(), 1.0);
    assert_eq!(
        renderer.layouts().last_frame_rows_laid_out(),
        24,
        "cached galleys point into a replaced atlas"
    );
}

/// Frame cost of a full 200x60 grid. Run with
/// `cargo test -p made-app --release --test renderer -- --ignored --nocapture`.
#[test]
#[ignore = "timing probe"]
fn full_grid_frame_timing() {
    let rig = PaintRig::new();
    let (mut core, mut renderer) = busy_screen(60, 200);
    frame(&mut core, &mut renderer, &rig.palette);
    let cursor = core.snapshot().cursor;
    rig.paint(&mut renderer, cursor, rig.options(), 2.0);

    let mut time = |renderer: &mut GridRenderer, label: &str, change: &mut dyn FnMut(&mut _)| {
        let mut samples = Vec::new();
        for _ in 0..60 {
            change(&mut core);
            frame(&mut core, renderer, &rig.palette);
            let cursor = core.snapshot().cursor;
            let started = std::time::Instant::now();
            let shapes = rig.paint(renderer, cursor, rig.options(), 2.0);
            // Tessellation runs on the UI thread in every frame too.
            let _ = rig.ctx.tessellate(shapes, 2.0);
            samples.push(started.elapsed());
        }
        samples.sort();
        println!(
            "{label}: median {:?} p90 {:?} (laid out {} rows last frame)",
            samples[samples.len() / 2],
            samples[samples.len() * 9 / 10],
            renderer.layouts().last_frame_rows_laid_out(),
        );
    };
    time(&mut renderer, "unchanged 200x60", &mut |_| {});
    let mut tick = 0_u32;
    time(
        &mut renderer,
        "one changed row",
        &mut |core: &mut TerminalCore| {
            tick += 1;
            core.feed(format!("\x1b[30;1H{tick:08}").as_bytes());
        },
    );
}

fn frame_incremental(
    core: &mut TerminalCore,
    kept: &mut TerminalSnapshot,
    renderer: &mut GridRenderer,
    palette: &GridPalette,
) {
    core.update_snapshot(kept);
    let damage = core.take_damage();
    renderer.frame(kept, &damage, None, palette);
}

fn cold_rows(snapshot: &TerminalSnapshot, palette: &GridPalette) -> Vec<made_app::render::RowRuns> {
    let mut cold = GridRenderer::new(CellMetrics::new(8.0, 16.0));
    cold.frame(
        snapshot,
        &TerminalDamage {
            full: true,
            lines: Vec::new(),
        },
        None,
        palette,
    );
    cold.rows().to_vec()
}

#[test]
fn rows_scrolled_by_the_incremental_snapshot_are_found_by_their_ids() {
    let palette = GridPalette::default();
    let (mut core, mut renderer) = busy_screen(24, 80);
    let mut kept = TerminalSnapshot::default();
    frame_incremental(&mut core, &mut kept, &mut renderer, &palette);
    assert!(renderer.last_rebuild_was_full());

    // One new line scrolls every other row up by one; only it is built.
    core.feed(b"\x1b[24;1H\r\nscrolled in");
    frame_incremental(&mut core, &mut kept, &mut renderer, &palette);
    assert_eq!(renderer.last_rebuild_rows(), 1);
    assert_eq!(renderer.rows(), cold_rows(&kept, &palette).as_slice());

    // Blank lines repeat rows that are blank already.
    for (feed, built) in [(&b"\r\n\r\n"[..], 2), (&b"\r\n"[..], 0)] {
        core.feed(feed);
        frame_incremental(&mut core, &mut kept, &mut renderer, &palette);
        assert_eq!(renderer.last_rebuild_rows(), built);
        assert_eq!(renderer.rows(), cold_rows(&kept, &palette).as_slice());
    }

    // Scrolling the viewport back through history moves rows too.
    core.scroll(1);
    frame_incremental(&mut core, &mut kept, &mut renderer, &palette);
    assert_eq!(renderer.last_rebuild_rows(), 1);
    assert_eq!(renderer.rows(), cold_rows(&kept, &palette).as_slice());
}

#[test]
fn a_row_with_a_known_id_keeps_its_runs_without_its_cells_being_compared() {
    let palette = GridPalette::default();
    let plain = |ch| cell(ch, TerminalColor::Default, TerminalColor::Default);
    let mut first = snapshot(1, 2, 1, vec![plain('a'), plain('b')]);
    first.row_ids = vec![1, 2];
    let mut renderer = GridRenderer::new(CellMetrics::new(8.0, 16.0));
    let full = TerminalDamage {
        full: true,
        lines: Vec::new(),
    };
    renderer.frame(&first, &full, None, &palette);

    // Row 1 now shows what row 0 showed and carries its id; its cells are
    // not read to find that out.
    let mut second = snapshot(2, 2, 1, vec![plain('x'), plain('y')]);
    second.row_ids = vec![2, 1];
    renderer.frame(&second, &full, None, &palette);
    assert_eq!(renderer.last_rebuild_rows(), 0);
    assert_eq!(renderer.rows()[0].runs[0].text, "b");
    assert_eq!(renderer.rows()[1].runs[0].text, "a");

    // A snapshot without ids is matched by its cells again.
    let third = snapshot(3, 2, 1, vec![plain('b'), plain('q')]);
    renderer.frame(&third, &full, None, &palette);
    assert_eq!(renderer.rows(), cold_rows(&third, &palette).as_slice());
}

fn content_screen(rows: usize, cols: usize, lines: usize) -> (TerminalCore, TerminalSnapshot) {
    let mut core = TerminalCore::with_size(TerminalSize { rows, cols }, 100);
    for line in 1..=lines {
        core.feed(format!("line {line:02}\r\n").as_bytes());
    }
    (core, TerminalSnapshot::default())
}

#[test]
fn content_ids_are_nonzero_and_stay_while_the_rows_do() {
    let palette = GridPalette::default();
    let (mut core, mut kept) = content_screen(6, 20, 3);
    let mut renderer = GridRenderer::new(CellMetrics::new(8.0, 16.0));
    frame_incremental(&mut core, &mut kept, &mut renderer, &palette);
    let ids = renderer.content_ids().to_vec();
    assert_eq!(ids.len(), 6);
    assert!(ids.iter().all(|&id| id != 0));

    // No output: nothing is rebuilt and no id changes.
    frame_incremental(&mut core, &mut kept, &mut renderer, &palette);
    assert_eq!(renderer.content_ids(), ids);

    // One changed row has a new id; the others keep theirs.
    core.feed(b"\x1b[2;1Hchanged");
    frame_incremental(&mut core, &mut kept, &mut renderer, &palette);
    let changed: Vec<usize> = (0..6)
        .filter(|&row| renderer.content_ids()[row] != ids[row])
        .collect();
    assert_eq!(changed, [1]);
}

#[test]
fn a_damaged_row_built_to_the_same_runs_keeps_its_id() {
    let palette = GridPalette::default();
    let (mut core, mut kept) = content_screen(6, 20, 3);
    let mut renderer = GridRenderer::new(CellMetrics::new(8.0, 16.0));
    frame_incremental(&mut core, &mut kept, &mut renderer, &palette);
    let ids = renderer.content_ids().to_vec();
    // Moving the cursor damages the rows it leaves and enters.
    core.feed(b"\x1b[1;5H");
    frame_incremental(&mut core, &mut kept, &mut renderer, &palette);
    assert_eq!(
        renderer.last_rebuild_rows(),
        0,
        "the damaged rows have their ids, so nothing is built"
    );
    assert_eq!(renderer.content_ids(), ids);
}

#[test]
fn a_scrolled_row_keeps_its_content_id_and_the_new_row_gets_one() {
    let palette = GridPalette::default();
    let (mut core, mut kept) = content_screen(6, 20, 5);
    let mut renderer = GridRenderer::new(CellMetrics::new(8.0, 16.0));
    frame_incremental(&mut core, &mut kept, &mut renderer, &palette);
    let ids = renderer.content_ids().to_vec();
    core.feed(b"line 06\r\n");
    frame_incremental(&mut core, &mut kept, &mut renderer, &palette);
    let after = renderer.content_ids();
    assert_eq!(&after[..4], &ids[1..5]);
    assert_eq!(after[5], ids[5], "the blank row is the blank row");
    assert!(!ids.contains(&after[4]));
}

#[test]
fn a_scrolled_row_keeps_its_content_id_without_snapshot_ids() {
    let palette = GridPalette::default();
    let plain = |ch| cell(ch, TerminalColor::Default, TerminalColor::Default);
    let full = TerminalDamage {
        full: true,
        lines: Vec::new(),
    };
    let mut renderer = GridRenderer::new(CellMetrics::new(8.0, 16.0));
    let first = snapshot(1, 3, 1, vec![plain('a'), plain('b'), plain('c')]);
    renderer.frame(&first, &full, None, &palette);
    let ids = renderer.content_ids().to_vec();
    let second = snapshot(2, 3, 1, vec![plain('b'), plain('c'), plain('d')]);
    renderer.frame(&second, &full, None, &palette);
    assert_eq!(&renderer.content_ids()[..2], &ids[1..]);
    assert!(!ids.contains(&renderer.content_ids()[2]));
}

#[test]
fn a_selection_gives_the_rows_it_covers_new_ids_and_clearing_it_again() {
    let palette = GridPalette::default();
    let (mut core, mut kept) = content_screen(6, 20, 3);
    let mut renderer = GridRenderer::new(CellMetrics::new(8.0, 16.0));
    frame_incremental(&mut core, &mut kept, &mut renderer, &palette);
    let ids = renderer.content_ids().to_vec();
    let selection = SelectionRange {
        start: CellPoint::new(1, 0),
        end: CellPoint::new(1, 3),
    };
    let damage = core.take_damage();
    renderer.frame(&kept, &damage, Some(selection), &palette);
    let selected = renderer.content_ids().to_vec();
    let changed: Vec<usize> = (0..6).filter(|&row| selected[row] != ids[row]).collect();
    assert_eq!(changed, [1]);
    renderer.frame(&kept, &damage, None, &palette);
    assert_ne!(renderer.content_ids()[1], selected[1]);
}

#[test]
fn a_new_palette_or_size_gives_every_row_a_new_id() {
    let palette = GridPalette::default();
    let (mut core, mut kept) = content_screen(6, 20, 3);
    let mut renderer = GridRenderer::new(CellMetrics::new(8.0, 16.0));
    frame_incremental(&mut core, &mut kept, &mut renderer, &palette);
    let ids = renderer.content_ids().to_vec();
    let other = GridPalette {
        background: [1, 2, 3],
        ..palette
    };
    let damage = core.take_damage();
    renderer.frame(&kept, &damage, None, &other);
    assert!(renderer
        .content_ids()
        .iter()
        .all(|id| !ids.contains(id) && *id != 0));

    let before = renderer.content_ids().to_vec();
    core.resize(7, 20);
    frame_incremental(&mut core, &mut kept, &mut renderer, &other);
    assert_eq!(renderer.content_ids().len(), 7);
    assert!(renderer.content_ids().iter().all(|id| !before.contains(id)));
}

#[test]
fn renewed_rows_get_new_ids() {
    let palette = GridPalette::default();
    let (mut core, mut kept) = content_screen(4, 20, 2);
    let mut renderer = GridRenderer::new(CellMetrics::new(8.0, 16.0));
    frame_incremental(&mut core, &mut kept, &mut renderer, &palette);
    let ids = renderer.content_ids().to_vec();
    renderer.renew_rows([1, 3, 99]);
    let renewed = renderer.content_ids();
    assert_eq!(renewed[0], ids[0]);
    assert_eq!(renewed[2], ids[2]);
    assert!(renewed[1] != ids[1] && renewed[3] != ids[3]);
    renderer.renew_all();
    assert!(renderer
        .content_ids()
        .iter()
        .zip(&ids)
        .all(|(new, old)| new != old));
}

#[test]
fn rows_redrawn_in_place_one_row_higher_keep_their_runs_and_content_ids() {
    let palette = GridPalette::default();
    let (mut core, mut kept) = content_screen(8, 20, 7);
    let mut renderer = GridRenderer::new(CellMetrics::new(8.0, 16.0));
    frame_incremental(&mut core, &mut kept, &mut renderer, &palette);
    let ids = renderer.content_ids().to_vec();

    // A TUI rewrites every row with cursor positioning, so the damage is
    // partial and covers all rows, but the content only moved up by one.
    let mut redraw = String::new();
    for row in 0..7 {
        redraw.push_str(&format!("\x1b[{};1Hline {:02}\x1b[K", row + 1, row + 2));
    }
    redraw.push_str("\x1b[8;1H\x1b[K");
    core.feed(redraw.as_bytes());
    frame_incremental(&mut core, &mut kept, &mut renderer, &palette);
    assert_eq!(renderer.last_rebuild_rows(), 1, "only the new row is built");
    assert!(!renderer.last_rebuild_was_full());
    assert_eq!(&renderer.content_ids()[..6], &ids[1..7]);
    assert!(!ids.contains(&renderer.content_ids()[6]));
    assert_eq!(renderer.rows(), cold_rows(&kept, &palette).as_slice());
    assert_eq!(
        renderer.text().lines().next().map(str::trim_end),
        Some("line 02")
    );
}
