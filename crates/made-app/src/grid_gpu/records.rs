//! Cell records: what the GPU draws for each cell, built from a row's runs.
//!
//! A record is one 16-byte value per cell that draws something: its column,
//! the atlas slot of its glyph or graphic, its foreground and background
//! colors, and flags. Dim and selection are already in the colors, because
//! the runs hold the colors the cell is drawn with. The viewport row is not
//! in the record: the row map says which viewport row a slot of records is
//! drawn at, which is what lets a scrolled row keep its data on the GPU.
//!
//! [`RecordStore`] keeps the records of one pane's rows and builds them only
//! for rows whose content id is new, or that moved and hold a graphic whose
//! pixels depend on the row it falls on.

use std::{collections::HashMap, sync::Arc};

use bytemuck::{Pod, Zeroable};
use eframe::egui::{Context, Pos2};

use super::atlas::{GlyphAtlas, GlyphKey, GraphicKey, SlotId, SlotKind};
use crate::cell_glyphs::{self, GlyphGrid, Graphic, Span};
use crate::render::{CellMetrics, GridPalette, GridRenderer, RowRuns};

/// The cell is underlined.
pub const UNDERLINE: u16 = 1;
/// The cell is struck through.
pub const STRIKETHROUGH: u16 = 1 << 1;
/// The record is the lead of a double-width glyph and covers two columns.
pub const WIDE_LEAD: u16 = 1 << 2;
/// The slot holds a color glyph, drawn untinted.
pub const COLOR_GLYPH: u16 = 1 << 3;
/// The cell's background differs from the terminal background and is drawn.
pub const BACKGROUND_DRAWN: u16 = 1 << 4;

/// The slot of a record that draws no glyph (a background or a decoration).
pub const NO_SLOT: u32 = u32::MAX;

/// What the GPU draws for one cell, 16 bytes, read as four words by the shader.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
#[repr(C)]
pub struct CellRecord {
    /// Column of the cell, or of the lead of a double-width glyph.
    pub column: u16,
    /// [`UNDERLINE`], [`STRIKETHROUGH`], [`WIDE_LEAD`], [`COLOR_GLYPH`] and
    /// [`BACKGROUND_DRAWN`].
    pub flags: u16,
    /// Atlas slot of the glyph or graphic ([`SlotId::index`]), or [`NO_SLOT`].
    pub slot: u32,
    /// Foreground color, RGBA8. Dim and selection are applied.
    pub fg: [u8; 4],
    /// Background color, RGBA8. Drawn only with [`BACKGROUND_DRAWN`]; the gap
    /// of a double line is always drawn in it.
    pub bg: [u8; 4],
}

/// What the records of a row depend on besides its runs and the palette.
/// Records built under other parameters are not valid.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RecordParams {
    /// Top-left of cell (0, 0), in points: graphics are keyed on where their
    /// cell falls.
    pub origin: Pos2,
    /// Font size, in points.
    pub font_size: f32,
    /// Cell size, in points.
    pub metrics: CellMetrics,
    /// Device pixels per point.
    pub pixels_per_point: f32,
}

/// The records of one row.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BuiltRow {
    /// Records in column order, only for cells that draw something.
    pub records: Vec<CellRecord>,
    /// A slot of the row was laid out in a pass whose text options egui
    /// replaces in the next one: the row has to be built again then.
    pub provisional: bool,
    /// A graphic of the row is a block, shade or square, whose edges snap from
    /// the absolute position of the row: where the row falls decides which
    /// device pixels it covers, so the records are valid only for the row they
    /// were built at.
    pub position_dependent: bool,
}

/// Build the records of `row`, resolving its glyphs and graphics through
/// `atlas`. The caller ends the atlas frame afterwards, once for all rows.
///
/// The runs hold the colors cells are drawn with, so dim and selection are
/// already applied. A cell's background is flagged only where it differs from
/// the terminal background (`palette.background`). A graphic is keyed at the
/// absolute position of its cell, which
/// [`BuiltRow::position_dependent`] reports. A run with no visible text draws its
/// background and nothing else.
pub fn build_row_records(
    row: &RowRuns,
    palette: &GridPalette,
    atlas: &mut GlyphAtlas,
    ctx: &Context,
    params: &RecordParams,
) -> BuiltRow {
    let RecordParams {
        origin,
        font_size,
        metrics,
        pixels_per_point,
    } = *params;
    // The ASCII table does not look at the pass itself.
    atlas.begin_frame(ctx);
    let mut built = BuiltRow::default();
    let mut cells: Vec<CellRecord> = Vec::new();
    for run in &row.runs {
        let visible = !run.style.is_invisible(&run.text);
        let mut flags = 0;
        if run.style.background != palette.background {
            flags |= BACKGROUND_DRAWN;
        }
        if run.wide {
            flags |= WIDE_LEAD;
        }
        if visible && run.style.underline {
            flags |= UNDERLINE;
        }
        if visible && run.style.strikethrough {
            flags |= STRIKETHROUGH;
        }
        let [fg, bg] = [run.style.foreground, run.style.background].map(opaque);
        // A double-width glyph is one record at its lead column.
        let records = if run.wide { 1 } else { run.cells };
        cells.clear();
        cells.extend((0..records).map(|index| CellRecord {
            column: column(run.start_col + index),
            flags,
            slot: NO_SLOT,
            fg,
            bg,
        }));

        if visible {
            let mut place = |col: usize, slot: SlotId, atlas: &GlyphAtlas| {
                let info = atlas.slot(slot);
                built.provisional |= info.provisional;
                if info.is_empty() {
                    return;
                }
                if let Some(cell) = cells.get_mut(col.saturating_sub(run.start_col)) {
                    cell.slot = slot.index();
                    if info.kind == SlotKind::Color {
                        cell.flags |= COLOR_GLYPH;
                    }
                }
            };
            // ASCII text has no graphics and no marks, one glyph per column:
            // its slots come from a table, with no key built per cell.
            let ascii = !run.wide && run.text.is_ascii();
            if ascii {
                for (index, byte) in run.text.bytes().take(run.cells).enumerate() {
                    // A space has no pixels.
                    if byte == b' ' {
                        continue;
                    }
                    let slot =
                        atlas.ascii_slot(byte, run.style.bold, font_size, pixels_per_point, ctx);
                    place(run.start_col + index, slot, atlas);
                }
            }
            let spans = if ascii {
                Vec::new()
            } else {
                cell_glyphs::layout_spans(run.start_col, run.cells, &run.text, run.wide)
            };
            for span in spans {
                match span {
                    Span::Graphic { graphic, col, cols } => {
                        built.position_dependent |= matches!(
                            graphic,
                            Graphic::Fill(_) | Graphic::Shade(_) | Graphic::Square(_)
                        );
                        let key = GraphicKey::new(
                            graphic,
                            GlyphGrid {
                                origin,
                                col,
                                row: row.row,
                                cols,
                                width: metrics.width,
                                height: metrics.height,
                            },
                            pixels_per_point,
                        );
                        let slot = atlas.slot_for(&key, ctx);
                        place(col, slot, atlas);
                    }
                    Span::Text {
                        start, end, col, ..
                    } => {
                        let text = &run.text[start..end];
                        for (glyph, glyph_col) in glyph_clusters(text, col, run.wide) {
                            // A space has no pixels: the atlas would only
                            // lay it out to learn that.
                            if glyph == " " {
                                continue;
                            }
                            let key = GlyphKey::new(
                                glyph,
                                run.style.bold,
                                if run.wide { run.cells } else { 1 },
                                font_size,
                                pixels_per_point,
                                metrics.width,
                            );
                            let slot = atlas.slot_for(&key, ctx);
                            place(glyph_col, slot, atlas);
                        }
                    }
                }
            }
        }
        built.records.extend(
            cells
                .iter()
                .filter(|cell| cell.slot != NO_SLOT || cell.flags & !(WIDE_LEAD) != 0),
        );
    }
    built
}

/// The glyph clusters of a text span and the column of each: a base character
/// with the marks attached to it, one per column, or the whole text at
/// `col` for a double-width glyph.
fn glyph_clusters(text: &str, col: usize, wide: bool) -> Vec<(&str, usize)> {
    if wide {
        return vec![(text, col)];
    }
    let mut clusters = Vec::new();
    let mut chars = text.char_indices().peekable();
    let mut col = col;
    while let Some((index, ch)) = chars.next() {
        let mut end = index + ch.len_utf8();
        while let Some(&(next_index, next)) = chars.peek() {
            if !cell_glyphs::is_attached(next) {
                break;
            }
            chars.next();
            end = next_index + next.len_utf8();
        }
        clusters.push((&text[index..end], col));
        col += 1;
    }
    clusters
}

fn column(col: usize) -> u16 {
    col.min(usize::from(u16::MAX)) as u16
}

fn opaque(color: [u8; 3]) -> [u8; 4] {
    [color[0], color[1], color[2], 255]
}

/// The records of one pane's rows, with the content id they were built for.
///
/// Rows are `Arc` slices swapped in only when a row is built, so cloning the
/// store, which a callback holds for the frame, copies pointers, never records.
///
/// A row that moved keeps its records, unless they are position dependent
/// ([`BuiltRow::position_dependent`]): those are built again for the row they
/// moved to, and the row gets a new content id, so the GPU sees new content
/// and uploads it. Rows with only text, marks and backgrounds move without a
/// build, as do rows that keep their place.
#[derive(Clone, Debug, Default)]
pub struct RecordStore {
    epoch: u64,
    params: Option<RecordParams>,
    slot_count: u32,
    ids: Vec<u64>,
    rows: Vec<Arc<[CellRecord]>>,
    provisional: Vec<bool>,
    position_dependent: Vec<bool>,
    rows_built: u64,
}

impl RecordStore {
    /// An empty store. The first [`Self::sync`] builds every row.
    pub fn new() -> Self {
        Self::default()
    }

    /// Bring the records up to date with the rows of `renderer`: a row whose
    /// content id the store already has keeps (or moves) its records, and
    /// only the others are built. Returns the number of rows built.
    ///
    /// A new atlas epoch or other [`RecordParams`] invalidate every row, and a
    /// row with a provisional slot is built again. A row that moved and holds
    /// position-dependent graphics is built again too, under a new content id
    /// ([`GridRenderer::renew_rows`]). The caller ends the atlas frame once
    /// after syncing all its panes.
    pub fn sync(
        &mut self,
        renderer: &mut GridRenderer,
        palette: &GridPalette,
        atlas: &mut GlyphAtlas,
        ctx: &Context,
        params: RecordParams,
    ) -> usize {
        let mut built = 0;
        // A second pass only when the atlas filled up and was emptied halfway.
        for _ in 0..2 {
            let epoch = atlas.begin_frame(ctx);
            let count = renderer.rows().len();
            if epoch != self.epoch || self.params != Some(params) || self.rows.len() != count {
                renderer.renew_all();
                self.ids.clear();
                self.rows.clear();
                self.provisional.clear();
                self.position_dependent.clear();
            }
            renderer.renew_rows(
                self.provisional
                    .iter()
                    .enumerate()
                    .filter_map(|(row, &provisional)| provisional.then_some(row)),
            );
            let mut sources = self.sources(renderer.content_ids());
            // Moved records of a row at the wrong position are out of date.
            let stale: Vec<usize> = sources
                .iter()
                .enumerate()
                .filter(|&(row, source)| {
                    source.is_some_and(|source| source != row && self.position_dependent[source])
                })
                .map(|(row, _)| row)
                .collect();
            renderer.renew_rows(stale.iter().copied());
            for &row in &stale {
                sources[row] = None;
            }
            let ids = renderer.content_ids();

            let mut rows = Vec::with_capacity(count);
            let mut provisional = Vec::with_capacity(count);
            let mut position_dependent = Vec::with_capacity(count);
            for (row, source) in sources.into_iter().enumerate() {
                if let Some(source) = source {
                    rows.push(Arc::clone(&self.rows[source]));
                    provisional.push(self.provisional[source]);
                    position_dependent.push(self.position_dependent[source]);
                } else {
                    let row =
                        build_row_records(&renderer.rows()[row], palette, atlas, ctx, &params);
                    built += 1;
                    rows.push(Arc::from(row.records));
                    provisional.push(row.provisional);
                    position_dependent.push(row.position_dependent);
                }
            }
            self.ids = ids.to_vec();
            self.rows = rows;
            self.provisional = provisional;
            self.position_dependent = position_dependent;
            self.epoch = epoch;
            self.params = Some(params);
            self.slot_count = atlas.slot_count();
            if atlas.epoch() == epoch {
                break;
            }
        }
        self.rows_built += built as u64;
        built
    }

    /// For each row of content id `ids`, the row of the store whose records it
    /// can take: its own, or another that has its content id. A row with no
    /// id has none.
    fn sources(&self, ids: &[u64]) -> Vec<Option<usize>> {
        let mut by_id: Option<HashMap<u64, usize>> = None;
        ids.iter()
            .enumerate()
            .map(|(row, &id)| {
                if id == 0 {
                    return None;
                }
                if self.ids.get(row) == Some(&id) {
                    return Some(row);
                }
                by_id
                    .get_or_insert_with(|| {
                        let mut by_id = HashMap::with_capacity(self.ids.len());
                        for (index, &id) in self.ids.iter().enumerate() {
                            by_id.entry(id).or_insert(index);
                        }
                        by_id
                    })
                    .get(&id)
                    .copied()
            })
            .collect()
    }

    /// The atlas epoch the records were built in: their slots mean nothing in
    /// another.
    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    /// Slots the atlas had when the records were built. The GPU needs the
    /// slots below this count.
    pub fn slot_count(&self) -> u32 {
        self.slot_count
    }

    /// The content id of each viewport row's records.
    pub fn row_ids(&self) -> &[u64] {
        &self.ids
    }

    /// The records of each viewport row.
    pub fn rows(&self) -> &[Arc<[CellRecord]>] {
        &self.rows
    }

    /// Rows built since the store was created (tests and diagnostics).
    pub fn rows_built(&self) -> u64 {
        self.rows_built
    }
}

#[cfg(test)]
mod tests;
