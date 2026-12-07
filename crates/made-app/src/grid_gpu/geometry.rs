//! Where the grid's cells fall on the screen, in device pixels, computed on
//! the CPU so the shader never rounds.
//!
//! Every column and row edge goes through `cell_glyphs::grid_edge`, the snap
//! the old painter used, so a cell's edges, and the quads placed from them,
//! land on the same device pixels as before at any scale.

use eframe::egui::{Color32, Pos2};
use made_terminal::CursorShape;

use crate::cell_glyphs::grid_edge;
use crate::render::{rgb, CellMetrics};

/// Where a grid is and how it is divided, which is everything the edge table
/// depends on. The GPU keeps the table until this changes (resize, scale
/// change, the pane moving).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GridGeometry {
    /// Top-left of cell (0, 0), in points.
    pub origin: Pos2,
    /// Cell size, in points.
    pub metrics: CellMetrics,
    /// Device pixels per point.
    pub pixels_per_point: f32,
    /// Columns.
    pub cols: usize,
    /// Rows.
    pub rows: usize,
}

impl GridGeometry {
    /// Device pixel of the left edge of column `col` (`cols` is the right edge
    /// of the last column).
    pub fn column_edge(&self, col: usize) -> i32 {
        self.device(grid_edge(
            self.origin.x,
            col as f32,
            self.metrics.width,
            self.pixels_per_point,
        ))
    }

    /// Device pixel of the top edge of row `row` (`rows` is the bottom edge of
    /// the last row).
    pub fn row_edge(&self, row: usize) -> i32 {
        self.device(grid_edge(
            self.origin.y,
            row as f32,
            self.metrics.height,
            self.pixels_per_point,
        ))
    }

    /// The edge table the shader reads: the `cols + 1` column edges, then the
    /// `rows + 1` row edges.
    pub fn edge_table(&self) -> Vec<i32> {
        (0..=self.cols)
            .map(|col| self.column_edge(col))
            .chain((0..=self.rows).map(|row| self.row_edge(row)))
            .collect()
    }

    fn device(&self, points: f32) -> i32 {
        (points * self.pixels_per_point).round() as i32
    }

    /// Thickness in device pixels of a one-point line.
    fn line_thickness(&self) -> f32 {
        self.pixels_per_point.round().max(1.0)
    }

    /// The three pieces of a one-point horizontal line whose center is
    /// `center` points below the row's top edge: each is `[top, bottom,
    /// coverage, 0]` in device pixels below the edge, a partly covered pixel
    /// row at either end drawn with its coverage as alpha. A piece with no
    /// coverage is not drawn.
    ///
    /// The center is on the pixel grid as egui puts a horizontal stroke: on a
    /// pixel center when the stroke is about an odd number of pixels wide (or
    /// no wider than one), otherwise on a pixel edge. A line 1.5 pixels wide
    /// covers two rows by three quarters, as egui's feathered stroke does.
    fn horizontal_line(&self, center: f32) -> [[f32; 4]; 3] {
        let ppp = self.pixels_per_point;
        let width = ppp;
        let nearest_odd = width.round() as i64 % 2 == 1;
        let center = center * ppp;
        let center = if width <= 1.0 || nearest_odd {
            center.floor() + 0.5
        } else {
            center.round()
        };
        let (top, bottom) = (center - width / 2.0, center + width / 2.0);
        let first = top.floor();
        let last = bottom.ceil();
        if last - first <= 1.0 {
            return [[first, last, bottom - top, 0.0], [0.0; 4], [0.0; 4]];
        }
        let middle = if last - first > 2.0 {
            [first + 1.0, last - 1.0, 1.0, 0.0]
        } else {
            [0.0; 4]
        };
        [
            [first, first + 1.0, first + 1.0 - top, 0.0],
            middle,
            [last - 1.0, last, bottom - (last - 1.0), 0.0],
        ]
    }

    /// The underline, then the strikethrough: three pieces each, as
    /// [`Self::horizontal_line`]. The underline is 1.5 points above the row's
    /// bottom and the strikethrough at 55% of its height.
    pub fn decoration_lines(&self) -> [[f32; 4]; 6] {
        let [a, b, c] = self.horizontal_line(self.metrics.height - 1.5);
        let [d, e, f] = self.horizontal_line(self.metrics.height * 0.55);
        [a, b, c, d, e, f]
    }
}

/// Number of rectangles the cursor is drawn with: the fill and four edges of a
/// block's outline.
pub const CURSOR_RECTS: usize = 5;

/// The cursor as the caller wants it drawn this frame. A hidden or blinked-off
/// cursor is not passed at all.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CursorPaint {
    /// Column.
    pub col: usize,
    /// Viewport row.
    pub row: usize,
    /// Shape the terminal asked for.
    pub shape: CursorShape,
    /// The pane has keyboard focus. An unfocused pane draws every cursor as a
    /// dim outline.
    pub focused: bool,
    /// Cursor color.
    pub color: [u8; 3],
}

/// One cursor rectangle: where, in device pixels, and its color as
/// premultiplied sRGB-encoded floats.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CursorRect {
    /// Left, top, right, bottom. All zero when unused.
    pub rect: [f32; 4],
    /// Premultiplied color.
    pub color: [f32; 4],
}

/// The rectangles of `cursor`, as `paint_grid` draws it: a block is a
/// translucent fill with a one-point outline inside it, an underline the
/// bottom two points of the cell, a bar its left two points, a hollow block
/// the outline, and an unfocused pane the outline in a dimmer color.
pub fn cursor_rects(
    geometry: &GridGeometry,
    cursor: Option<CursorPaint>,
) -> [CursorRect; CURSOR_RECTS] {
    let mut rects = [CursorRect::default(); CURSOR_RECTS];
    let Some(cursor) = cursor else {
        return rects;
    };
    if cursor.col >= geometry.cols || cursor.row >= geometry.rows {
        return rects;
    }
    let ppp = geometry.pixels_per_point;
    let metrics = geometry.metrics;
    // The cursor cell as the old painter placed it: its left from the
    // unsnapped origin, its top on the snapped row edge, and its far edges a
    // whole cell on, so every edge rounds on its own as egui rounds a rect.
    let x0 = (geometry.origin.x + cursor.col as f32 * metrics.width) * ppp;
    let x1 = x0 + metrics.width * ppp;
    let y0 = geometry.row_edge(cursor.row) as f32;
    let y1 = y0 + metrics.height * ppp;
    let line = geometry.line_thickness();
    let color = rgb(cursor.color);
    let float = |color: Color32| color.to_array().map(|channel| f32::from(channel) / 255.0);
    // egui strokes the outline inside the cell shrunk by half a point, a
    // point wide, so its centers are a point in from the cell's edges, on the
    // pixel grid as for any other stroke.
    let snap = |center: f32| {
        if line % 2.0 == 1.0 {
            center.floor() + 0.5
        } else {
            center.round()
        }
    };
    let [left, right] = [snap(x0 + ppp) - line / 2.0, snap(x1 - ppp) - line / 2.0];
    let [top, bottom] = [snap(y0 + ppp) - line / 2.0, snap(y1 - ppp) - line / 2.0];
    let [x0, x1, y0, y1] = [x0.round(), x1.round(), y0.round(), y1.round()];
    let outline = |rects: &mut [CursorRect; CURSOR_RECTS], color: Color32| {
        let color = float(color);
        let edges = [
            [left, top, right + line, top + line],
            [left, bottom, right + line, bottom + line],
            [left, top + line, left + line, bottom],
            [right, top + line, right + line, bottom],
        ];
        for (slot, rect) in rects[1..].iter_mut().zip(edges) {
            *slot = CursorRect { rect, color };
        }
    };
    if cursor.focused {
        match cursor.shape {
            CursorShape::Block => {
                rects[0] = CursorRect {
                    rect: [x0, y0, x1, y1],
                    color: float(color.gamma_multiply(0.55)),
                };
                outline(&mut rects, color);
            }
            CursorShape::HollowBlock => outline(&mut rects, color),
            CursorShape::Underline => {
                rects[0] = CursorRect {
                    rect: [x0, (y1 - 2.0 * ppp).round().max(y0), x1, y1],
                    color: float(color),
                };
            }
            CursorShape::Bar => {
                rects[0] = CursorRect {
                    rect: [x0, y0, (x0 + 2.0 * ppp).round().min(x1), y1],
                    color: float(color),
                };
            }
            CursorShape::Hidden => {}
        }
    } else if cursor.shape != CursorShape::Hidden {
        outline(&mut rects, color.gamma_multiply(0.6));
    }
    rects
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::pos2;

    fn geometry(ppp: f32) -> GridGeometry {
        GridGeometry {
            origin: pos2(8.3, 8.7),
            metrics: CellMetrics::new(7.4, 15.3),
            pixels_per_point: ppp,
            cols: 10,
            rows: 4,
        }
    }

    #[test]
    fn the_edge_table_is_the_old_painters_snapped_edges() {
        for ppp in [1.0, 1.5, 2.0] {
            let geometry = geometry(ppp);
            let table = geometry.edge_table();
            assert_eq!(table.len(), 11 + 5);
            for (col, &edge) in table[..11].iter().enumerate() {
                let expected = (grid_edge(8.3, col as f32, 7.4, ppp) * ppp).round() as i32;
                assert_eq!(edge, expected, "column {col} at {ppp}");
            }
            for (row, &edge) in table[11..].iter().enumerate() {
                let expected = (grid_edge(8.7, row as f32, 15.3, ppp) * ppp).round() as i32;
                assert_eq!(edge, expected, "row {row} at {ppp}");
            }
            assert!(table[..11].windows(2).all(|pair| pair[0] < pair[1]));
        }
    }

    #[test]
    fn decoration_lines_sit_on_the_pixel_grid() {
        // One pixel wide: the pixel row that holds the center of the line,
        // 15.3 - 1.5 = 13.8 points below the row's top, and no other piece.
        let lines = geometry(1.0).decoration_lines();
        assert_eq!(lines[0], [13.0, 14.0, 1.0, 0.0]);
        assert_eq!(lines[1][2], 0.0);
        assert_eq!(lines[2][2], 0.0);
        // Two pixels wide, centered on an edge: 0.55 * 15.3 * 2 = 16.83.
        let lines = geometry(2.0).decoration_lines();
        assert_eq!(lines[3], [16.0, 17.0, 1.0, 0.0]);
        assert_eq!(lines[4][2], 0.0);
        assert_eq!(lines[5], [17.0, 18.0, 1.0, 0.0]);
    }

    #[test]
    fn a_line_one_and_a_half_pixels_wide_covers_two_rows_by_three_quarters() {
        let lines = geometry(1.5).decoration_lines();
        // 13.8 * 1.5 = 20.7 rounds to the edge at 21: 20.25 to 21.75.
        assert_eq!(lines[0], [20.0, 21.0, 0.75, 0.0]);
        assert_eq!(lines[1][2], 0.0);
        assert_eq!(lines[2], [21.0, 22.0, 0.75, 0.0]);
    }

    #[test]
    fn a_block_cursor_is_a_fill_and_an_outline() {
        let geometry = GridGeometry {
            origin: pos2(10.0, 10.0),
            metrics: CellMetrics::new(8.0, 16.0),
            ..geometry(1.0)
        };
        let cursor = CursorPaint {
            col: 2,
            row: 1,
            shape: CursorShape::Block,
            focused: true,
            color: [200, 100, 50],
        };
        let rects = cursor_rects(&geometry, Some(cursor));
        let (x0, x1) = (
            geometry.column_edge(2) as f32,
            geometry.column_edge(3) as f32,
        );
        let (y0, y1) = (geometry.row_edge(1) as f32, geometry.row_edge(2) as f32);
        assert_eq!(rects[0].rect, [x0, y0, x1, y1]);
        assert!(rects[0].color[3] > 0.5 && rects[0].color[3] < 0.6);
        // The outline is a point in from the edge, as egui strokes it.
        assert_eq!(rects[1].rect, [x0 + 1.0, y0 + 1.0, x1, y0 + 2.0]);
        // At one pixel per point the far strokes touch the cell's far edges.
        assert_eq!(rects[2].rect, [x0 + 1.0, y1 - 1.0, x1, y1]);
        assert_eq!(rects[3].rect, [x0 + 1.0, y0 + 2.0, x0 + 2.0, y1 - 1.0]);
        assert_eq!(rects[1].color[3], 1.0);
    }

    #[test]
    fn cursor_shapes_and_focus_choose_the_rectangles() {
        let geometry = geometry(2.0);
        let paint = |shape, focused| {
            cursor_rects(
                &geometry,
                Some(CursorPaint {
                    col: 0,
                    row: 0,
                    shape,
                    focused,
                    color: [255, 255, 255],
                }),
            )
        };
        let used = |rects: [CursorRect; CURSOR_RECTS]| {
            rects.iter().filter(|rect| rect.color[3] > 0.0).count()
        };
        assert_eq!(used(paint(CursorShape::Block, true)), 5);
        assert_eq!(used(paint(CursorShape::HollowBlock, true)), 4);
        assert_eq!(used(paint(CursorShape::Underline, true)), 1);
        assert_eq!(used(paint(CursorShape::Bar, true)), 1);
        assert_eq!(used(paint(CursorShape::Hidden, true)), 0);
        // Unfocused: a dim outline whatever the shape, none when hidden.
        assert_eq!(used(paint(CursorShape::Block, false)), 4);
        assert_eq!(paint(CursorShape::Block, false)[1].color[3], 0.6);
        assert_eq!(used(paint(CursorShape::Hidden, false)), 0);
        assert_eq!(used(cursor_rects(&geometry, None)), 0);

        let bar = paint(CursorShape::Bar, true)[0].rect;
        assert_eq!(bar[2] - bar[0], 4.0, "two points at two pixels per point");
        let underline = paint(CursorShape::Underline, true)[0].rect;
        assert_eq!(underline[3] - underline[1], 4.0);
    }

    #[test]
    fn a_cursor_outside_the_grid_is_not_drawn() {
        let geometry = geometry(1.0);
        let cursor = CursorPaint {
            col: 10,
            row: 0,
            shape: CursorShape::Block,
            focused: true,
            color: [1, 2, 3],
        };
        assert!(cursor_rects(&geometry, Some(cursor))
            .iter()
            .all(|rect| rect.color == [0.0; 4]));
    }
}
