//! Record building and the record store, against runs built from real
//! terminal output.

use eframe::egui::{self, pos2, Context};
use made_terminal::{TerminalCore, TerminalDamage, TerminalSize, TerminalSnapshot};

use super::*;
use crate::cell_glyphs;
use crate::render::{
    install_terminal_font, CellMetrics, CellPoint, GridPalette, GridRenderer, SelectionRange,
    DEFAULT_FONT_SIZE,
};

const SIZE: f32 = DEFAULT_FONT_SIZE;

/// A context with the terminal font, and a driver that runs one pass.
struct Rig {
    ctx: Context,
    palette: GridPalette,
}

impl Rig {
    fn new() -> Self {
        let ctx = Context::default();
        install_terminal_font(&ctx);
        let rig = Self {
            ctx,
            palette: GridPalette::default(),
        };
        rig.pass(1.0, |_| {});
        rig
    }

    fn pass<R>(&self, pixels_per_point: f32, body: impl FnOnce(&Context) -> R) -> R {
        let mut input = egui::RawInput::default();
        if let Some(viewport) = input.viewports.get_mut(&input.viewport_id) {
            viewport.native_pixels_per_point = Some(pixels_per_point);
        }
        let mut result = None;
        let mut body = Some(body);
        let mut output = self.ctx.run_ui(input, |ui| {
            if let Some(body) = body.take() {
                result = Some(body(ui.ctx()));
            }
        });
        output.textures_delta.clear();
        result.expect("the pass ran")
    }

    fn params(&self, pixels_per_point: f32) -> RecordParams {
        let metrics = self.pass(pixels_per_point, |ctx| CellMetrics::from_context(ctx, SIZE));
        RecordParams {
            origin: pos2(8.0, 8.0),
            font_size: SIZE,
            metrics,
            pixels_per_point,
        }
    }

    /// The records of every row of `bytes` fed to a terminal of that size.
    fn records(
        &self,
        size: TerminalSize,
        bytes: &str,
        selection: Option<SelectionRange>,
    ) -> Vec<Vec<CellRecord>> {
        let params = self.params(1.0);
        let mut renderer = GridRenderer::new(params.metrics);
        let snapshot = snapshot(size, bytes);
        renderer.frame(&snapshot, &full_damage(), selection, &self.palette);
        let mut atlas = GlyphAtlas::new(4096);
        self.pass(1.0, |ctx| {
            let rows = renderer
                .rows()
                .iter()
                .map(|row| build_row_records(row, &self.palette, &mut atlas, ctx, &params).records)
                .collect();
            atlas.end_frame(ctx);
            rows
        })
    }
}

fn snapshot(size: TerminalSize, bytes: &str) -> TerminalSnapshot {
    let mut core = TerminalCore::with_size(size, 0);
    core.feed(bytes.as_bytes());
    core.snapshot()
}

fn full_damage() -> TerminalDamage {
    TerminalDamage {
        full: true,
        lines: Vec::new(),
    }
}

const ROW: TerminalSize = TerminalSize { rows: 1, cols: 12 };

fn palette() -> GridPalette {
    GridPalette::default()
}

fn rgba(color: [u8; 3]) -> [u8; 4] {
    [color[0], color[1], color[2], 255]
}

#[test]
fn a_record_is_sixteen_bytes() {
    assert_eq!(std::mem::size_of::<CellRecord>(), 16);
    assert_eq!(std::mem::align_of::<CellRecord>(), 4);
}

#[test]
fn text_cells_get_their_column_glyph_and_colors() {
    let rig = Rig::new();
    let rows = rig.records(ROW, "ab \x1b[31mc\x1b[0m", None);
    let row = &rows[0];
    // The blank cell in the middle draws nothing and has no record.
    assert_eq!(
        row.iter().map(|record| record.column).collect::<Vec<_>>(),
        [0, 1, 3]
    );
    let palette = palette();
    assert_eq!(row[0].fg, rgba(palette.foreground));
    assert_eq!(row[0].bg, rgba(palette.background));
    assert_eq!(row[2].fg, rgba(palette.indexed(1)));
    assert!(row.iter().all(|record| record.slot != NO_SLOT));
    // Different glyphs have different slots; equal glyphs share one.
    assert_ne!(row[0].slot, row[1].slot);
    let rows = rig.records(ROW, "aa", None);
    assert_eq!(rows[0][0].slot, rows[0][1].slot);
}

#[test]
fn dim_is_applied_to_the_foreground() {
    let rig = Rig::new();
    let rows = rig.records(ROW, "\x1b[2mx", None);
    let palette = palette();
    let dimmed = palette
        .foreground
        .map(|channel| (u16::from(channel) * 2 / 3) as u8);
    assert_eq!(rows[0][0].fg, rgba(dimmed));
}

#[test]
fn selection_colors_are_in_the_records() {
    let rig = Rig::new();
    let selection = SelectionRange {
        start: CellPoint::new(0, 1),
        end: CellPoint::new(0, 2),
    };
    let rows = rig.records(ROW, "abcd", Some(selection));
    let palette = palette();
    let row = &rows[0];
    assert_eq!(row[0].bg, rgba(palette.background));
    assert_eq!(row[0].flags & BACKGROUND_DRAWN, 0);
    for record in &row[1..3] {
        assert_eq!(record.fg, rgba(palette.selection_foreground));
        assert_eq!(record.bg, rgba(palette.selection_background));
        assert_ne!(record.flags & BACKGROUND_DRAWN, 0);
    }
    assert_eq!(row[3].flags & BACKGROUND_DRAWN, 0);
}

#[test]
fn a_background_is_flagged_only_where_it_differs_from_the_terminal_background() {
    let rig = Rig::new();
    // Two blue cells, then a blank default cell, then a blank blue one.
    let rows = rig.records(ROW, "\x1b[44mab\x1b[49m \x1b[44m ", None);
    let row = &rows[0];
    // The default blank draws nothing; the blue blank is a background only.
    assert_eq!(
        row.iter().map(|record| record.column).collect::<Vec<_>>(),
        [0, 1, 3]
    );
    for record in row {
        assert_ne!(record.flags & BACKGROUND_DRAWN, 0);
        assert_eq!(record.bg, rgba(palette().indexed(4)));
    }
    assert_eq!(row[2].slot, NO_SLOT, "a blank cell has no glyph");

    // A cell that sets the terminal's own background explicitly is not drawn.
    let rows = rig.records(ROW, "\x1b[48;2;16;18;22ma", None);
    assert_eq!(rows[0][0].flags & BACKGROUND_DRAWN, 0);
}

#[test]
fn inverse_video_flags_the_swapped_background() {
    let rig = Rig::new();
    let rows = rig.records(ROW, "\x1b[7mx", None);
    let palette = palette();
    assert_eq!(rows[0][0].bg, rgba(palette.foreground));
    assert_eq!(rows[0][0].fg, rgba(palette.background));
    assert_ne!(rows[0][0].flags & BACKGROUND_DRAWN, 0);
}

#[test]
fn a_wide_glyph_is_one_record_at_its_lead_column() {
    let rig = Rig::new();
    let rows = rig.records(ROW, "a\u{4e2d}b", None);
    let row = &rows[0];
    assert_eq!(
        row.iter().map(|record| record.column).collect::<Vec<_>>(),
        [0, 1, 3]
    );
    assert_ne!(row[1].flags & WIDE_LEAD, 0);
    assert_eq!(row[0].flags & WIDE_LEAD, 0);
    assert_ne!(row[1].slot, NO_SLOT);
}

#[test]
fn a_wide_background_covers_the_lead_record() {
    let rig = Rig::new();
    let rows = rig.records(ROW, "\x1b[42m\u{4e2d}", None);
    assert_eq!(rows[0].len(), 1);
    assert_ne!(rows[0][0].flags & (WIDE_LEAD | BACKGROUND_DRAWN), 0);
    assert_eq!(rows[0][0].flags & WIDE_LEAD, WIDE_LEAD);
}

#[test]
fn underline_and_strikethrough_are_flagged_on_visible_runs_only() {
    let rig = Rig::new();
    let rows = rig.records(ROW, "\x1b[4mab\x1b[24m\x1b[9mcd\x1b[0m", None);
    let row = &rows[0];
    assert_eq!(row.len(), 4);
    assert_eq!(row[0].flags & (UNDERLINE | STRIKETHROUGH), UNDERLINE);
    assert_eq!(row[2].flags & (UNDERLINE | STRIKETHROUGH), STRIKETHROUGH);

    // A blank underlined run draws no line, as today.
    let rows = rig.records(ROW, "\x1b[4m   \x1b[0mx", None);
    assert_eq!(rows[0].len(), 1);
    assert_eq!(rows[0][0].column, 3);

    // The spaces inside a visible run are underlined with it.
    let rows = rig.records(ROW, "\x1b[4ma b", None);
    assert_eq!(rows[0].len(), 3);
    assert!(rows[0].iter().all(|record| record.flags & UNDERLINE != 0));
}

#[test]
fn hidden_text_draws_its_background_but_no_glyph() {
    let rig = Rig::new();
    let rows = rig.records(ROW, "\x1b[8;44msecret", None);
    assert_eq!(rows[0].len(), 6);
    assert!(rows[0].iter().all(|record| record.slot == NO_SLOT));
    assert!(rows[0]
        .iter()
        .all(|record| record.flags & BACKGROUND_DRAWN != 0));
}

#[test]
fn bold_text_has_its_own_glyph_slot() {
    let rig = Rig::new();
    let plain = rig.records(ROW, "a", None);
    let bold = rig.records(ROW, "\x1b[1ma", None);
    // Separate atlases number slots alike, so compare in one.
    let params = rig.params(1.0);
    let mut renderer = GridRenderer::new(params.metrics);
    renderer.frame(
        &snapshot(ROW, "a\x1b[1ma"),
        &full_damage(),
        None,
        &rig.palette,
    );
    let mut atlas = GlyphAtlas::new(4096);
    let row = rig.pass(1.0, |ctx| {
        let row = build_row_records(&renderer.rows()[0], &rig.palette, &mut atlas, ctx, &params);
        atlas.end_frame(ctx);
        row.records
    });
    assert_ne!(row[0].slot, row[1].slot);
    assert_eq!(plain[0].len(), 1);
    assert_eq!(bold[0].len(), 1);
}

#[test]
fn graphics_are_keyed_at_the_cells_absolute_position() {
    let rig = Rig::new();
    let params = rig.params(1.5);
    let mut renderer = GridRenderer::new(params.metrics);
    let size = TerminalSize { rows: 3, cols: 12 };
    renderer.frame(
        &snapshot(size, "\u{2500}\u{2502}\u{2588}\r\n\r\n\u{2500}"),
        &full_damage(),
        None,
        &rig.palette,
    );
    let mut atlas = GlyphAtlas::new(4096);
    let rows = rig.pass(1.5, |ctx| {
        let rows: Vec<Vec<CellRecord>> = renderer
            .rows()
            .iter()
            .map(|row| build_row_records(row, &rig.palette, &mut atlas, ctx, &params).records)
            .collect();
        // Each graphic's slot is the one its key at that cell resolves to.
        for (row, col, ch) in [
            (0, 0, '\u{2500}'),
            (0, 1, '\u{2502}'),
            (0, 2, '\u{2588}'),
            (2, 0, '\u{2500}'),
        ] {
            let key = GraphicKey::new(
                graphic_of(ch),
                GlyphGrid {
                    origin: params.origin,
                    col,
                    row,
                    cols: 1,
                    width: params.metrics.width,
                    height: params.metrics.height,
                },
                1.5,
            );
            let slot = atlas.slot_for(&key, ctx);
            let record = rows[row]
                .iter()
                .find(|record| usize::from(record.column) == col);
            assert_eq!(
                record.map(|record| record.slot),
                Some(slot.index()),
                "cell {row},{col}"
            );
        }
        atlas.end_frame(ctx);
        rows
    });
    assert_eq!(rows[0].len(), 3);
    // The block graphic is a graphic too: no font glyph is laid out for it.
    assert_eq!(atlas.counters().keys_laid_out, 0);
}

fn graphic_of(ch: char) -> crate::cell_glyphs::Graphic {
    cell_glyphs::layout_spans(0, 1, &ch.to_string(), false)
        .into_iter()
        .find_map(|span| match span {
            Span::Graphic { graphic, .. } => Some(graphic),
            Span::Text { .. } => None,
        })
        .unwrap_or_else(|| panic!("{ch:?} is not a graphic"))
}

#[test]
fn a_provisional_slot_marks_the_row() {
    let rig = Rig::new();
    let params = rig.params(1.0);
    let mut renderer = GridRenderer::new(params.metrics);
    renderer.frame(&snapshot(ROW, "ab"), &full_damage(), None, &rig.palette);
    let mut atlas = GlyphAtlas::new(4096);
    rig.pass(1.0, |ctx| {
        build_row_records(&renderer.rows()[0], &rig.palette, &mut atlas, ctx, &params);
        atlas.end_frame(ctx);
    });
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
    // The text options change in the middle of a pass, as the app's color
    // transfer sync does: a key laid out then is not cached.
    let first = rig.pass(1.0, |ctx| {
        ctx.all_styles_mut(|style| style.visuals.text_options.color_transfer_function = other);
        renderer.invalidate_all();
        renderer.frame(&snapshot(ROW, "xy"), &full_damage(), None, &rig.palette);
        let row = build_row_records(&renderer.rows()[0], &rig.palette, &mut atlas, ctx, &params);
        atlas.end_frame(ctx);
        row
    });
    assert!(first.provisional);
    // The next pass resolves the cells again, now for good.
    let second = rig.pass(1.0, |ctx| {
        let row = build_row_records(&renderer.rows()[0], &rig.palette, &mut atlas, ctx, &params);
        atlas.end_frame(ctx);
        row
    });
    assert!(!second.provisional);
}

/// A store, its renderer and atlas, and the terminal state they follow.
struct Pane {
    rig: Rig,
    params: RecordParams,
    core: TerminalCore,
    snapshot: TerminalSnapshot,
    renderer: GridRenderer,
    atlas: GlyphAtlas,
    store: RecordStore,
}

impl Pane {
    fn new(rows: usize, cols: usize) -> Self {
        let rig = Rig::new();
        let params = rig.params(1.0);
        let renderer = GridRenderer::new(params.metrics);
        Self {
            rig,
            params,
            core: TerminalCore::with_size(TerminalSize { rows, cols }, 100),
            snapshot: TerminalSnapshot::default(),
            renderer,
            atlas: GlyphAtlas::new(4096),
            store: RecordStore::new(),
        }
    }

    /// Feed output, then run one frame the way the pane will: update the
    /// snapshot, take the damage, build the rows, sync the store, end the
    /// atlas frame. Returns the rows the store built.
    fn frame(&mut self, bytes: &str) -> usize {
        self.frame_at(bytes, 1.0)
    }

    fn frame_at(&mut self, bytes: &str, pixels_per_point: f32) -> usize {
        self.core.feed(bytes.as_bytes());
        self.core.update_snapshot(&mut self.snapshot);
        let damage = self.core.take_damage();
        self.renderer
            .frame(&self.snapshot, &damage, None, &self.rig.palette);
        let params = RecordParams {
            pixels_per_point,
            ..self.params
        };
        let (renderer, atlas, store, palette) = (
            &mut self.renderer,
            &mut self.atlas,
            &mut self.store,
            &self.rig.palette,
        );
        self.rig.pass(pixels_per_point, |ctx| {
            let built = store.sync(renderer, palette, atlas, ctx, params);
            atlas.end_frame(ctx);
            built
        })
    }
}

fn numbered(lines: std::ops::RangeInclusive<usize>) -> String {
    lines
        .map(|line| format!("line {line:02}\r\n"))
        .collect::<String>()
}

#[test]
fn the_store_builds_every_row_once_and_then_nothing() {
    let mut pane = Pane::new(6, 20);
    assert_eq!(pane.frame(&numbered(1..=5)), 6);
    assert_eq!(pane.store.rows().len(), 6);
    assert!(pane.store.row_ids().iter().all(|&id| id != 0));
    // A frame with no output builds nothing and keeps the ids.
    let ids = pane.store.row_ids().to_vec();
    assert_eq!(pane.frame(""), 0);
    assert_eq!(pane.store.row_ids(), ids);
}

#[test]
fn one_changed_row_builds_one_row_and_changes_one_id() {
    let mut pane = Pane::new(6, 20);
    pane.frame(&numbered(1..=5));
    let before = pane.store.row_ids().to_vec();
    assert_eq!(pane.frame("\x1b[2;1Hchanged"), 1);
    let after = pane.store.row_ids();
    let changed: Vec<usize> = (0..6).filter(|&row| before[row] != after[row]).collect();
    assert_eq!(changed, [1]);
}

#[test]
fn moving_the_cursor_changes_no_row() {
    let mut pane = Pane::new(6, 20);
    pane.frame(&numbered(1..=3));
    let before = pane.store.row_ids().to_vec();
    // The cursor row and the row it left are damaged but their runs are equal.
    assert_eq!(pane.frame("\x1b[2;3H"), 0);
    assert_eq!(pane.store.row_ids(), before);
}

#[test]
fn scrolled_rows_keep_their_records_and_only_the_new_row_is_built() {
    let mut pane = Pane::new(6, 20);
    pane.frame(&numbered(1..=5));
    let ids = pane.store.row_ids().to_vec();
    let rows: Vec<_> = pane.store.rows().to_vec();
    // The cursor is on the last row: one more line scrolls everything up,
    // and the text typed on it is the only content nobody had.
    assert_eq!(pane.frame("line 06\r\n"), 1);
    let after = pane.store.row_ids().to_vec();
    assert_eq!(&after[..4], &ids[1..5], "ids moved up a row");
    assert_eq!(
        after[5], ids[5],
        "the blank row below is the blank row from before"
    );
    assert!(!ids.contains(&after[4]), "only the new line has a new id");
    for row in 0..4 {
        assert!(
            std::sync::Arc::ptr_eq(&pane.store.rows()[row], &rows[row + 1]),
            "row {row} reuses the records of the row it came from"
        );
    }
}

#[test]
fn scrolled_rows_with_blocks_are_built_again_for_their_new_row_under_new_ids() {
    let mut pane = Pane::new(6, 20);
    // Rows 0, 2 and 4 hold blocks, whose edges snap from the row's position.
    let rows = [
        "\u{2588}\u{2593}\u{2584}",
        "text",
        "\u{2580}\u{2588}",
        "text two",
        "\u{2588}",
        "last",
    ];
    pane.frame(&rows.join("\r\n"));
    let ids = pane.store.row_ids().to_vec();
    let records: Vec<_> = pane.store.rows().to_vec();

    // Everything moves up a row (the first scrolls off) and a new line comes
    // in at the bottom.
    assert_eq!(pane.frame("\r\nnew"), 3, "two block rows and the new line");
    let after = pane.store.row_ids().to_vec();
    // Rows 1 and 3 (text only) moved with their records and ids.
    assert_eq!(after[0], ids[1]);
    assert!(std::sync::Arc::ptr_eq(&pane.store.rows()[0], &records[1]));
    assert_eq!(after[2], ids[3]);
    assert!(std::sync::Arc::ptr_eq(&pane.store.rows()[2], &records[3]));
    // The block rows are built for the row they are on, and are new content
    // for the GPU.
    for (row, from) in [(1, 2), (3, 4)] {
        assert!(!ids.contains(&after[row]), "row {row} has a new id");
        assert!(
            !std::sync::Arc::ptr_eq(&pane.store.rows()[row], &records[from]),
            "row {row} is not the records of row {from}"
        );
    }

    // The new records are valid where they are: nothing is built again.
    let settled = pane.store.row_ids().to_vec();
    assert_eq!(pane.frame(""), 0);
    assert_eq!(pane.store.row_ids(), settled);
}

#[test]
fn a_new_atlas_epoch_builds_every_row_again_with_new_ids() {
    let mut pane = Pane::new(4, 20);
    pane.frame(&numbered(1..=3));
    let ids = pane.store.row_ids().to_vec();
    let epoch = pane.store.epoch();
    // A new pixels-per-point empties the atlas.
    assert_eq!(pane.frame_at("", 2.0), 4);
    assert_ne!(pane.store.epoch(), epoch);
    assert!(pane.store.row_ids().iter().all(|id| !ids.contains(id)));
}

#[test]
fn changed_record_parameters_build_every_row_again() {
    let mut pane = Pane::new(4, 20);
    pane.frame(&numbered(1..=3));
    pane.params.origin = pos2(9.0, 8.0);
    assert_eq!(pane.frame(""), 4);
}

#[test]
fn a_resize_builds_every_row_again() {
    let mut pane = Pane::new(4, 20);
    pane.frame(&numbered(1..=3));
    pane.core.resize(5, 20);
    assert_eq!(pane.frame(""), 5);
    assert_eq!(pane.store.rows().len(), 5);
}

#[test]
fn a_palette_change_builds_every_row_again() {
    let mut pane = Pane::new(4, 20);
    pane.frame(&numbered(1..=3));
    pane.rig.palette.background = [30, 30, 30];
    assert_eq!(pane.frame(""), 4);
}

#[test]
fn the_store_remembers_how_many_slots_its_records_need() {
    let mut pane = Pane::new(4, 20);
    pane.frame("abc");
    assert_eq!(pane.store.slot_count(), pane.atlas.slot_count());
    assert!(pane.store.slot_count() >= 3);
}
