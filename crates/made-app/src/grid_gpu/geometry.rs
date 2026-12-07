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

    /// Top and thickness, in device pixels from the row's top edge, of a
    /// one-point line whose center is `center` points below it. The line sits
    /// on the pixel grid as egui puts a horizontal stroke: its center on a
    /// pixel center for an odd thickness and on a pixel edge for an even one.
    fn horizontal_line(&self, center: f32) -> [f32; 2] {
        let thickness = self.line_thickness();
        let center = center * self.pixels_per_point;
        let snapped = if thickness % 2.0 == 1.0 {
            center.floor() + 0.5
        } else {
            center.round()
        };
        [snapped - thickness / 2.0, thickness]
    }

    /// The underline: `[top, thickness]` below the row's top edge, in device
    /// pixels. It is drawn 1.5 points above the row's bottom.
    pub fn underline(&self) -> [f32; 2] {
        self.horizontal_line(self.metrics.height - 1.5)
    }

    /// The strikethrough, as [`Self::underline`], at 55% of the row's height.
    pub fn strikethrough(&self) -> [f32; 2] {
        self.horizontal_line(self.metrics.height * 0.55)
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
pub fn cursor_rects(geometry: &GridGeometry, cursor: Option<CursorPaint>) -> [CursorRect; CURSOR_RECTS] {
    let mut rects = [CursorRect::default(); CURSOR_RECTS];
    let Some(cursor) = cursor else {
        return rects;
    };
    if cursor.col >= geometry.cols || cursor.row >= geometry.rows {
        return rects;
    }
    let [x0, x1] = [
        geometry.column_edge(cursor.col) as f32,
        geometry.column_edge(cursor.col + 1) as f32,
    ];
    let [y0, y1] = [
        geometry.row_edge(cursor.row) as f32,
        geometry.row_edge(cursor.row + 1) as f32,
    ];
    let ppp = geometry.pixels_per_point;
    let line = geometry.line_thickness().min((x1 - x0).min(y1 - y0) / 2.0).max(1.0);
    let color = rgb(cursor.color);
    let float = |color: Color32| color.to_array().map(|channel| f32::from(channel) / 255.0);
    let outline = |rects: &mut [CursorRect; CURSOR_RECTS], color: Color32| {
        let color = float(color);
        let edges = [
            [x0, y0, x1, y0 + line],
            [x0, y1 - line, x1, y1],
            [x0, y0 + line, x0 + line, y1 - line],
            [x1 - line, y0 + line, x1, y1 - line],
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
                let height = (2.0 * ppp).round().max(1.0);
                rects[0] = CursorRect {
                    rect: [x0, (y1 - height).max(y0), x1, y1],
                    color: float(color),
                };
            }
            CursorShape::Bar => {
                let width = (2.0 * ppp).round().max(1.0);
                rects[0] = CursorRect {
                    rect: [x0, y0, (x0 + width).min(x1), y1],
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
            for col in 0..=10 {
                let expected = (grid_edge(8.3, col as f32, 7.4, ppp) * ppp).round() as i32;
                assert_eq!(table[col], expected, "column {col} at {ppp}");
            }
            for row in 0..=4 {
                let expected = (grid_edge(8.7, row as f32, 15.3, ppp) * ppp).round() as i32;
                assert_eq!(table[11 + row], expected, "row {row} at {ppp}");
            }
            assert!(table[..11].windows(2).all(|pair| pair[0] < pair[1]));
        }
    }

    #[test]
    fn decoration_lines_sit_on_the_pixel_grid() {
        let [top, thickness] = geometry(1.0).underline();
        assert_eq!(thickness, 1.0);
        // 15.3 - 1.5 = 13.8 points: the pixel that holds the line's center.
        assert_eq!(top, 13.0);
        let [top, thickness] = geometry(2.0).strikethrough();
        assert_eq!(thickness, 2.0);
        // 0.55 * 15.3 * 2 = 16.83: centered on an edge, so rows 16 and 17.
        assert_eq!(top, 16.0);
    }

    #[test]
    fn a_block_cursor_is_a_fill_and_an_outline() {
        let geometry = geometry(1.0);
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
        assert_eq!(rects[1].rect, [x0, y0, x1, y0 + 1.0]);
        assert_eq!(rects[2].rect, [x0, y1 - 1.0, x1, y1]);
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
