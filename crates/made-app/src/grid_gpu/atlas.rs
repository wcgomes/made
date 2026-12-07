//! The glyph atlas the instanced terminal renderer draws from, CPU side.
//!
//! One RGBA8 premultiplied image holds every glyph and cell graphic the grids
//! on screen use, and every cell record points into it by [`SlotId`]. The GPU
//! side uploads only the regions it lacks ([`GlyphAtlas::pending_uploads`]).
//!
//! # Glyph pixels come from egui, the atlas is ours
//!
//! The old renderer laid out one galley per glyph and let egui tessellate it.
//! Re-implementing font fallback, shaping, hinting and sub-pixel bins here
//! would risk every pixel RE-10 protects, so a new glyph is laid out through
//! egui's fonts exactly as `layout_row` lays it out (same faces, fallback,
//! `fit_glyph` centering and shrinking, synthetic bold), and its texels are
//! copied out of egui's font image at the glyph's `uv_rect`. egui 0.37 apps
//! only reach that image through `FontsView::image`, which clones it whole, so
//! a frame resolves all its keys first ([`GlyphAtlas::slot_for`]) and
//! [`GlyphAtlas::end_frame`] clones once and copies every new glyph.
//!
//! A slot stores what the old path drew for the glyph, as texels: egui's own
//! (already color-transfered) coverage for ordinary glyphs, tinted by the cell
//! color at draw time; the glyph's own premultiplied color for color glyphs
//! (drawn untinted); and for synthetic bold the over-composite of the two
//! draws 0.6 pt apart. Placement is stored as an offset in device pixels from
//! the cell origin (the cell's snapped left edge and row top), with the same
//! pixel rounding as egui's text quads.
//!
//! # Cell graphics are rasterized once into the same atlas
//!
//! Box drawing, braille, crosses and blocks are painted by `cell_glyphs` as
//! geometry. Here the same geometry is rasterized once per [`GraphicKey`]:
//! rectangles are written directly, lines go through `vello_cpu`, and the slot
//! is the coverage under the same clip the painter used. A double line also
//! fills a second coverage slot (`SlotInfo::gap`) for the background-colored
//! gap that is drawn over the ink.
//!
//! Today's geometry depends on where the cell falls: blocks snap their edges
//! from the absolute grid position, box arms, braille and crosses are placed
//! from the cell's unsnapped left edge, egui puts every horizontal and
//! vertical line on the pixel grid, and egui-wgpu rounds the clip to whole
//! pixels. A key of the graphic and its sub-pixel phase quantized in advance
//! would put some of those snaps a pixel from where they fall today and break
//! the joins between cells. So [`GraphicKey::new`] computes the geometry at
//! the cell's absolute position, with every snap and rounding as today, and
//! the key is that geometry relative to the cell origin, positions quantized
//! to an eighth of a device pixel. Snapped lines sit on half pixels and are
//! kept exactly; the slot count stays bounded because the other positions
//! take at most eight values per pixel.
//!
//! Rectangles and horizontal and vertical lines match the old painter to the
//! texel. Small dots reproduce how egui draws them: a quad textured with a
//! pre-rasterized disc from its font atlas, sampled bilinearly. Slanted and
//! curved strokes (diagonals, crosses, arcs) differ along their edges, where
//! egui's mesh fades over one pixel sampled at the pixel center and
//! `vello_cpu` covers by area; the tests bound that residual.
//!
//! # Frames
//!
//! `slot_for` for every key of a frame, then [`GlyphAtlas::end_frame`]. The
//! first `slot_for` of an egui pass starts the frame. A slot's texels exist
//! only after `end_frame`; its metadata is available at once.
//!
//! # Invalidation and limits
//!
//! The atlas is valid for one *generation*: `font_atlas_generation`, egui's
//! `TextOptions` (including the color transfer function that follows
//! pixels-per-point) and pixels-per-point. A new generation clears the atlas
//! and every cached key, and bumps [`GlyphAtlas::epoch`]. A key first laid out
//! in a pass whose desired text options differ from the options of egui's
//! atlas reads texels the next pass replaces, so it gets a provisional slot
//! that is not cached. `font_atlas_generation` notices a replaced egui atlas
//! by its size or a drop in its fill, so new fonts whose atlas happens to
//! match both go unnoticed; the app installs its fonts once, at start-up.
//!
//! The image starts at 1024x1024 and doubles up to the smaller of 4096 and
//! the `max_dimension` the device allows. Growth keeps every slot where it is.
//! A full atlas at the cap is cleared (epoch bump, `FrameReport::cleared`) and
//! the caller resolves the rows on screen again.

use std::collections::HashMap;

use eframe::egui::{
    self, emath::GuiRounding, pos2, vec2, Color32, Context, LayerId, Painter, Pos2, Rect, Vec2,
};
use eframe::epaint::FontColorTransferFunction;
use vello_cpu::{
    color::palette::css::WHITE,
    kurbo::{BezPath, Cap, Circle, Join, Shape as _, Stroke},
    Pixmap, RenderContext, Resources,
};

use crate::cell_glyphs::{self, GlyphGrid, Graphic, Mark, MarkGlyph, Span};
use crate::render::{
    fit_glyph, font_atlas_generation, galley_baseline, synthetic_bold_offset, terminal_font,
};

/// Side of a new atlas, in texels.
const START_DIMENSION: u32 = 1024;
/// Largest side the atlas grows to, before the device's limit applies.
const MAX_DIMENSION: u32 = 4096;
/// Empty texels kept around every slot so a filtered sample never reads a
/// neighbor.
const PADDING: u32 = 1;
/// Shelf heights are rounded up to a multiple of this, so glyphs of similar
/// heights share shelves.
const SHELF_STEP: u32 = 4;
/// Color graphic marks are drawn in; a mark in [`GAP`] is a double line's gap.
const INK: Color32 = Color32::WHITE;
/// Color of the background-colored gap marks.
const GAP: Color32 = Color32::from_rgb(1, 2, 3);
/// Steps per device pixel that graphic positions are quantized to, which
/// bounds the slots a graphic takes across the columns of a grid.
const SUBPIXEL: f32 = 8.0;

/// Index of a slot in the atlas. Valid for the epoch it was issued in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SlotId(u32);

impl SlotId {
    /// Position in slot order, which is also the order slots were added in.
    pub fn index(self) -> u32 {
        self.0
    }
}

/// A rectangle of the atlas image, in texels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AtlasRect {
    /// Left edge.
    pub x: u32,
    /// Top edge.
    pub y: u32,
    /// Width.
    pub w: u32,
    /// Height.
    pub h: u32,
}

/// How a slot's texels are drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlotKind {
    /// White coverage (`r = g = b = a`), multiplied by the cell color.
    Mask,
    /// The glyph's own premultiplied color, drawn untinted.
    Color,
}

/// Where a slot is in the atlas and where it goes relative to its cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SlotInfo {
    /// The slot's texels. The quad drawn is exactly this size, one texel per
    /// device pixel. Empty (zero size) when nothing is drawn.
    pub rect: AtlasRect,
    /// Device pixels from the cell origin (its snapped left edge and row top)
    /// to the top-left of the quad.
    pub offset: [i32; 2],
    /// How the texels are drawn.
    pub kind: SlotKind,
    /// A double line's gap: another slot of the same size and offset whose
    /// coverage is drawn in the cell's background color over this slot.
    pub gap: Option<SlotId>,
    /// The slot was laid out in a pass whose text options egui replaces in the
    /// next one. It is not cached: resolve the cell again in the next pass.
    pub provisional: bool,
}

impl SlotInfo {
    /// Nothing is drawn for this slot.
    pub fn is_empty(&self) -> bool {
        self.rect.w == 0 || self.rect.h == 0
    }
}

/// One glyph cluster as the renderer draws it.
///
/// Italic is not part of the key: italic is not drawn today.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct GlyphKey {
    text: Box<str>,
    bold: bool,
    cells: u16,
    font_size: u32,
    pixels_per_point: u32,
    cell_width: u32,
}

impl GlyphKey {
    /// The key of `text` (one cluster, combining marks included) drawn over
    /// `cells` columns of `cell_width` points at `font_size` points and
    /// `pixels_per_point`.
    ///
    /// `cells` is the run's width for a double-width glyph and one otherwise.
    /// An ASCII glyph is never fitted to its cells, so its key does not hold
    /// the cell width or the span.
    pub fn new(
        text: &str,
        bold: bool,
        cells: usize,
        font_size: f32,
        pixels_per_point: f32,
        cell_width: f32,
    ) -> Self {
        let ascii = text.is_ascii();
        Self {
            text: text.into(),
            bold,
            cells: if ascii {
                1
            } else {
                cells.min(usize::from(u16::MAX)) as u16
            },
            font_size: font_size.to_bits(),
            pixels_per_point: pixels_per_point.to_bits(),
            cell_width: if ascii { 0 } else { cell_width.to_bits() },
        }
    }

    fn font_size(&self) -> f32 {
        f32::from_bits(self.font_size)
    }

    fn span_width(&self) -> f32 {
        f32::from(self.cells) * f32::from_bits(self.cell_width)
    }
}

/// A rectangle in device pixels, relative to the cell origin.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
struct PxRect {
    x0: i32,
    y0: i32,
    /// Exclusive.
    x1: i32,
    /// Exclusive.
    y1: i32,
}

impl PxRect {
    fn is_empty(&self) -> bool {
        self.x1 <= self.x0 || self.y1 <= self.y0
    }

    fn intersect(self, other: Self) -> Self {
        Self {
            x0: self.x0.max(other.x0),
            y0: self.y0.max(other.y0),
            x1: self.x1.min(other.x1),
            y1: self.y1.min(other.y1),
        }
    }
}

/// One cell graphic as the renderer draws it at one cell: what it covers,
/// relative to the cell origin, in device pixels.
///
/// Two cells whose graphics cover the same pixels share a key, whatever their
/// column, row or glyph. See the module documentation for why the key is the
/// resolved geometry rather than the graphic and its sub-pixel phase.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct GraphicKey(GraphicShape);

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum GraphicShape {
    /// Blocks, shades and the square: rectangles whose edges snap to device
    /// pixels from the absolute grid position, already clipped.
    Pieces {
        rects: [PxRect; 3],
        len: u8,
        /// Opacity of the fill, 0-255.
        coverage: u8,
    },
    /// Braille, box drawing and crosses: strokes and dots, and the clip they
    /// are drawn under as egui-wgpu's scissor rounds it.
    Marks { clip: PxRect, marks: Box<[PxMark]> },
}

/// One stroke or dot of a graphic. Positions are in [`SUBPIXEL`]ths of a
/// device pixel from the cell origin; widths and radii are device pixels
/// (`f32` bits), which do not change from one cell of a grid to the next.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct PxMark {
    shape: PxShape,
    /// Drawn in the cell's background color: a double line's gap.
    gap: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum PxShape {
    Rect([i32; 4]),
    /// A stroke with egui's ends, already snapped as egui snaps it.
    Line {
        from: [i32; 2],
        to: [i32; 2],
        width: u32,
    },
    Circle {
        center: [i32; 2],
        radius: u32,
    },
    Path {
        points: Box<[[i32; 2]]>,
        width: u32,
    },
}

impl GraphicKey {
    /// The key of `graphic` at the grid position `grid`, at `pixels_per_point`.
    ///
    /// The geometry is computed at the absolute position, as `paint_grid`
    /// hands it to `cell_glyphs::paint_graphic`, so every snap and every
    /// rounding of the clip falls where it falls today. The cell origin the
    /// slot's offset is relative to is the snapped left edge of `grid.col` and
    /// the snapped top of `grid.row`.
    pub fn new(graphic: Graphic, grid: GlyphGrid, pixels_per_point: f32) -> Self {
        let ppp = pixels_per_point;
        let top = cell_glyphs::grid_edge(grid.origin.y, grid.row as f32, grid.height, ppp);
        let left = grid.origin.x + grid.col as f32 * grid.width;
        let rect = Rect::from_min_size(
            pos2(left, top),
            vec2(grid.cols as f32 * grid.width, grid.height),
        );
        let cell_x = cell_glyphs::grid_edge(grid.origin.x, grid.col as f32, grid.width, ppp);
        let device = |value: f32| (value * ppp).round() as i32;
        let origin = [device(cell_x), device(top)];
        let to_cell = |rect: Rect| PxRect {
            x0: device(rect.min.x) - origin[0],
            y0: device(rect.min.y) - origin[1],
            x1: device(rect.max.x) - origin[0],
            y1: device(rect.max.y) - origin[1],
        };
        if let Some(glyph) = MarkGlyph::of(graphic) {
            let (clip, marks) = cell_glyphs::graphic_marks(glyph, rect, ppp, INK, GAP);
            let sub = |p: Pos2| {
                [
                    ((p.x * ppp - origin[0] as f32) * SUBPIXEL).round() as i32,
                    ((p.y * ppp - origin[1] as f32) * SUBPIXEL).round() as i32,
                ]
            };
            let size = |value: f32| (value * ppp).to_bits();
            let marks = marks
                .into_iter()
                .map(|mark| match mark {
                    Mark::Rect { rect, color } => PxMark {
                        shape: PxShape::Rect({
                            let [x0, y0] = sub(rect.min);
                            let [x1, y1] = sub(rect.max);
                            [x0, y0, x1, y1]
                        }),
                        gap: color == GAP,
                    },
                    Mark::Line {
                        from,
                        to,
                        width,
                        color,
                    } => {
                        let [from, to] = snap_line([from, to], width, ppp);
                        PxMark {
                            shape: PxShape::Line {
                                from: sub(from),
                                to: sub(to),
                                width: size(width),
                            },
                            gap: color == GAP,
                        }
                    }
                    Mark::Circle {
                        center,
                        radius,
                        color,
                    } => PxMark {
                        shape: PxShape::Circle {
                            center: sub(center),
                            radius: size(radius),
                        },
                        gap: color == GAP,
                    },
                    Mark::Path {
                        points,
                        width,
                        color,
                    } => PxMark {
                        shape: PxShape::Path {
                            points: points.into_iter().map(sub).collect(),
                            width: size(width),
                        },
                        gap: color == GAP,
                    },
                })
                .collect();
            return Self(GraphicShape::Marks {
                clip: to_cell(clip),
                marks,
            });
        }
        let pieces = cell_glyphs::graphic_pieces(grid, rect, graphic, ppp)
            .expect("a graphic that is not marks is made of pieces");
        let clip = cell_glyphs::graphic_clip(graphic, rect, ppp).map(to_cell);
        let mut rects = [PxRect::default(); 3];
        let mut len = 0;
        for piece in pieces.rects {
            let piece = to_cell(piece);
            let piece = clip.map_or(piece, |clip| piece.intersect(clip));
            if !piece.is_empty() && len < rects.len() {
                rects[len] = piece;
                len += 1;
            }
        }
        Self(GraphicShape::Pieces {
            rects,
            len: len as u8,
            coverage: Color32::WHITE.gamma_multiply(pieces.alpha).a(),
        })
    }
}

mod sealed {
    pub trait Sealed {}
    impl Sealed for super::GlyphKey {}
    impl Sealed for super::GraphicKey {}
}

/// A key [`GlyphAtlas::slot_for`] resolves: a [`GlyphKey`] or a [`GraphicKey`].
pub trait AtlasKey: sealed::Sealed {
    #[doc(hidden)]
    fn resolve(&self, atlas: &mut GlyphAtlas, ctx: &Context) -> SlotId;
}

impl AtlasKey for GlyphKey {
    fn resolve(&self, atlas: &mut GlyphAtlas, ctx: &Context) -> SlotId {
        atlas.glyph_slot(self, ctx)
    }
}

impl AtlasKey for GraphicKey {
    fn resolve(&self, atlas: &mut GlyphAtlas, ctx: &Context) -> SlotId {
        atlas.graphic_slot(self, ctx)
    }
}

/// What the atlas has done, for the headless tests and diagnostics.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AtlasCounters {
    /// Glyph keys laid out through egui's fonts.
    pub keys_laid_out: u64,
    /// Graphic keys rasterized.
    pub graphics_rasterized: u64,
    /// Texels copied out of egui's font image.
    pub texels_copied: u64,
    /// Clones of egui's font image.
    pub image_clones: u64,
    /// Times the image doubled.
    pub growths: u64,
    /// Times the atlas was emptied (new generation or full at the cap).
    pub clears: u64,
}

/// What a frame did to the atlas, from [`GlyphAtlas::end_frame`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameReport {
    /// The atlas filled up at its cap and was emptied during the frame: slots
    /// resolved before that point are gone and the rows on screen must be
    /// resolved again.
    pub cleared: bool,
    /// The epoch the frame ended in.
    pub epoch: u64,
}

/// Everything that makes the atlas's texels stale when it changes.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Generation {
    font_atlas: u64,
    options: egui::epaint::TextOptions,
    pixels_per_point: u32,
}

/// One quad of a laid-out glyph: where it goes and where its texels are in
/// egui's font image.
#[derive(Clone, Copy, Debug)]
struct Draw {
    dst: [i32; 2],
    src: AtlasRect,
}

/// A laid-out slot whose texels still have to be copied out of egui's image.
#[derive(Debug)]
struct Pending {
    slot: SlotId,
    draws: Vec<Draw>,
}

#[derive(Clone, Copy, Debug)]
struct Shelf {
    y: u32,
    height: u32,
    x: u32,
}

/// Shelf packing: slots go left to right on the shortest shelf they fit.
#[derive(Clone, Debug, Default)]
struct Packer {
    shelves: Vec<Shelf>,
    next_y: u32,
}

impl Packer {
    fn place(&mut self, dimension: u32, width: u32, height: u32) -> Option<AtlasRect> {
        let (padded_w, padded_h) = (width + PADDING, height + PADDING);
        if padded_w > dimension || padded_h > dimension {
            return None;
        }
        let best = self
            .shelves
            .iter_mut()
            .filter(|shelf| shelf.height >= padded_h && shelf.x + padded_w <= dimension)
            .min_by_key(|shelf| shelf.height);
        if let Some(shelf) = best {
            let rect = AtlasRect {
                x: shelf.x,
                y: shelf.y,
                w: width,
                h: height,
            };
            shelf.x += padded_w;
            return Some(rect);
        }
        let shelf_height = padded_h
            .next_multiple_of(SHELF_STEP)
            .min(dimension.saturating_sub(self.next_y));
        if shelf_height < padded_h {
            return None;
        }
        let rect = AtlasRect {
            x: 0,
            y: self.next_y,
            w: width,
            h: height,
        };
        self.shelves.push(Shelf {
            y: self.next_y,
            height: shelf_height,
            x: padded_w,
        });
        self.next_y += shelf_height;
        Some(rect)
    }
}

/// Coverage of a rasterized graphic, cropped to what is drawn.
struct Bitmap {
    offset: [i32; 2],
    size: [u32; 2],
    ink: Vec<u8>,
    gap: Option<Vec<u8>>,
}

/// The slots of the ASCII glyphs at one font size and pixels per point, by
/// byte: an ASCII glyph's key holds neither the span nor the cell width, so
/// these are what a glyph key resolves to, found without building the key.
struct AsciiSlots {
    font_size: u32,
    pixels_per_point: u32,
    /// Regular and bold, indexed by byte.
    slots: [[Option<SlotId>; 128]; 2],
}

impl AsciiSlots {
    fn new(font_size: u32, pixels_per_point: u32) -> Self {
        Self {
            font_size,
            pixels_per_point,
            slots: [[None; 128]; 2],
        }
    }
}

/// The shared CPU glyph atlas. See the module documentation.
pub struct GlyphAtlas {
    dimension: u32,
    cap: u32,
    pixels: Vec<u8>,
    packer: Packer,
    slots: Vec<SlotInfo>,
    glyphs: HashMap<GlyphKey, SlotId>,
    graphics: HashMap<GraphicKey, SlotId>,
    /// Keys laid out in this pass under text options egui replaces in the next.
    provisional: HashMap<GlyphKey, SlotId>,
    /// The ASCII slots of `glyphs`, not the provisional ones.
    ascii: AsciiSlots,
    empty: Option<SlotId>,
    pending: Vec<Pending>,
    /// Baseline of "M" per font size (`f32` bits): where fitted glyphs sit.
    reference_baselines: HashMap<u32, f32>,
    generation: Option<Generation>,
    pass: Option<u64>,
    epoch: u64,
    cleared_in_frame: bool,
    counters: AtlasCounters,
}

impl std::fmt::Debug for GlyphAtlas {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GlyphAtlas")
            .field("dimension", &self.dimension)
            .field("cap", &self.cap)
            .field("slots", &self.slots.len())
            .field("epoch", &self.epoch)
            .field("counters", &self.counters)
            .finish_non_exhaustive()
    }
}

impl GlyphAtlas {
    /// An empty atlas that grows to the smaller of 4096 and `max_dimension`
    /// (the device's largest 2D texture side).
    pub fn new(max_dimension: u32) -> Self {
        let cap = max_dimension.clamp(PADDING + 1, MAX_DIMENSION);
        let dimension = START_DIMENSION.min(cap);
        Self {
            dimension,
            cap,
            pixels: vec![0; (dimension * dimension * 4) as usize],
            packer: Packer::default(),
            slots: Vec::new(),
            glyphs: HashMap::new(),
            graphics: HashMap::new(),
            provisional: HashMap::new(),
            ascii: AsciiSlots::new(0, 0),
            empty: None,
            pending: Vec::new(),
            reference_baselines: HashMap::new(),
            generation: None,
            pass: None,
            epoch: 0,
            cleared_in_frame: false,
            counters: AtlasCounters::default(),
        }
    }

    /// Start the frame of the current pass: a new generation empties the atlas.
    /// Returns the epoch; slots held from another epoch are invalid. Called by
    /// [`Self::slot_for`] when the pass has not started yet, so calling it is
    /// only needed to learn the epoch before the first key.
    pub fn begin_frame(&mut self, ctx: &Context) -> u64 {
        self.sync(ctx);
        self.epoch
    }

    /// The slot of `key`, laying it out or rasterizing it if it is new.
    ///
    /// A slot is valid until [`Self::epoch`] changes. Its texels are complete
    /// after [`Self::end_frame`].
    pub fn slot_for<K: AtlasKey>(&mut self, key: &K, ctx: &Context) -> SlotId {
        key.resolve(self, ctx)
    }

    /// The slot of the ASCII glyph `byte`, the same as [`Self::slot_for`] of
    /// its [`GlyphKey`], without building the key for a glyph resolved before.
    /// The frame must have begun in this pass ([`Self::begin_frame`]): a glyph
    /// found here does not look at the pass.
    pub fn ascii_slot(
        &mut self,
        byte: u8,
        bold: bool,
        font_size: f32,
        pixels_per_point: f32,
        ctx: &Context,
    ) -> SlotId {
        debug_assert!(byte.is_ascii(), "not an ASCII glyph: {byte}");
        let (size_bits, ppp_bits) = (font_size.to_bits(), pixels_per_point.to_bits());
        if self.ascii.font_size != size_bits || self.ascii.pixels_per_point != ppp_bits {
            self.ascii = AsciiSlots::new(size_bits, ppp_bits);
        }
        let index = usize::from(byte & 0x7f);
        if let Some(slot) = self.ascii.slots[usize::from(bold)][index] {
            return slot;
        }
        let text = [byte];
        let text = std::str::from_utf8(&text).unwrap_or(" ");
        let key = GlyphKey::new(text, bold, 1, font_size, pixels_per_point, 0.0);
        let slot = self.glyph_slot(&key, ctx);
        if !self.slots[slot.0 as usize].provisional {
            // Resolving may have cleared the atlas, which reset this table;
            // the slot is of the new epoch then, like the table.
            self.ascii.font_size = size_bits;
            self.ascii.pixels_per_point = ppp_bits;
            self.ascii.slots[usize::from(bold)][index] = Some(slot);
        }
        slot
    }

    /// Finish the frame: clone egui's font image once if any key was laid out
    /// and copy the new glyphs' texels into their slots.
    pub fn end_frame(&mut self, ctx: &Context) -> FrameReport {
        if !self.pending.is_empty() {
            if self.pass != Some(ctx.cumulative_pass_nr()) {
                // The frame's pass is over: egui's atlas may have been replaced
                // since the keys were laid out.
                self.clear();
                self.cleared_in_frame = true;
            } else {
                let image = ctx.fonts(|fonts| fonts.image());
                self.counters.image_clones += 1;
                for pending in std::mem::take(&mut self.pending) {
                    self.copy_texels(&pending, &image);
                }
            }
        }
        FrameReport {
            cleared: self.cleared_in_frame,
            epoch: self.epoch,
        }
    }

    /// Incremented every time the atlas is emptied. Records that hold slots of
    /// an older epoch must be resolved again.
    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    /// Slots added so far in this epoch. The GPU keeps the count it has
    /// uploaded and asks for the regions above it.
    pub fn slot_count(&self) -> u32 {
        self.slots.len() as u32
    }

    /// The metadata of `slot`.
    pub fn slot(&self, slot: SlotId) -> &SlotInfo {
        &self.slots[slot.0 as usize]
    }

    /// The metadata of every slot, in slot order: the entry at `i` belongs to
    /// the slot with [`SlotId::index`] `i`.
    pub fn slots(&self) -> &[SlotInfo] {
        &self.slots
    }

    /// Side of the square image, in texels. When it grows the GPU copies its
    /// texture into a larger one before uploading regions.
    pub fn dimension(&self) -> u32 {
        self.dimension
    }

    /// The image: `dimension()` rows of `dimension()` RGBA8 premultiplied
    /// texels.
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    /// The regions of slots with an index of `gpu_slot_count` or more, which
    /// the GPU does not hold yet. Call after [`Self::end_frame`].
    pub fn pending_uploads(&self, gpu_slot_count: u32) -> Vec<AtlasRect> {
        debug_assert!(self.pending.is_empty(), "end_frame has not run");
        self.slots
            .iter()
            .skip(gpu_slot_count as usize)
            .filter(|slot| !slot.is_empty())
            .map(|slot| slot.rect)
            .collect()
    }

    /// The texels of `rect` as tightly packed RGBA8 rows.
    pub fn region_pixels(&self, rect: AtlasRect) -> Vec<u8> {
        let stride = self.dimension as usize * 4;
        let row_bytes = rect.w as usize * 4;
        let mut out = Vec::with_capacity(row_bytes * rect.h as usize);
        for y in rect.y..rect.y + rect.h {
            let start = y as usize * stride + rect.x as usize * 4;
            out.extend_from_slice(&self.pixels[start..start + row_bytes]);
        }
        out
    }

    /// What the atlas has done so far.
    pub fn counters(&self) -> AtlasCounters {
        self.counters
    }

    fn sync(&mut self, ctx: &Context) {
        let pass = ctx.cumulative_pass_nr();
        if self.pass == Some(pass) {
            return;
        }
        if !self.pending.is_empty() {
            // A frame that never ended: its texels are lost.
            self.clear();
        }
        self.pass = Some(pass);
        self.provisional.clear();
        self.cleared_in_frame = false;
        let generation = Generation {
            font_atlas: font_atlas_generation(ctx),
            options: ctx.fonts(|fonts| *fonts.options()),
            pixels_per_point: ctx.pixels_per_point().to_bits(),
        };
        if self.generation.is_some_and(|last| last != generation) {
            self.clear();
        }
        self.generation = Some(generation);
    }

    /// Empty the atlas, keeping its size.
    fn clear(&mut self) {
        self.glyphs.clear();
        self.graphics.clear();
        self.provisional.clear();
        self.ascii = AsciiSlots::new(0, 0);
        self.slots.clear();
        self.pending.clear();
        self.empty = None;
        self.reference_baselines.clear();
        self.packer = Packer::default();
        self.pixels.fill(0);
        self.epoch += 1;
        self.counters.clears += 1;
    }

    fn glyph_slot(&mut self, key: &GlyphKey, ctx: &Context) -> SlotId {
        self.sync(ctx);
        if let Some(slot) = self.glyphs.get(key).or_else(|| self.provisional.get(key)) {
            return *slot;
        }
        debug_assert_eq!(
            f32::from_bits(key.pixels_per_point),
            ctx.pixels_per_point(),
            "a glyph key is laid out at the context's pixels per point"
        );
        // egui replaces its atlas, and so the texels these keys read, when the
        // next pass begins with different text options.
        let provisional = {
            let mut wanted = ctx.global_style().visuals.text_options;
            let current = ctx.fonts(|fonts| *fonts.options());
            wanted.max_texture_side = current.max_texture_side;
            wanted != current
        };
        self.counters.keys_laid_out += 1;
        let laid = self.layout_glyph(key, ctx);
        let slot = match laid {
            Some(laid) => self.add_glyph_slot(laid, provisional),
            None => self.empty_slot(),
        };
        if provisional {
            self.provisional.insert(key.clone(), slot);
        } else {
            self.glyphs.insert(key.clone(), slot);
        }
        slot
    }

    fn graphic_slot(&mut self, key: &GraphicKey, ctx: &Context) -> SlotId {
        self.sync(ctx);
        if let Some(slot) = self.graphics.get(key) {
            return *slot;
        }
        self.counters.graphics_rasterized += 1;
        let bitmap = match &key.0 {
            GraphicShape::Pieces {
                rects,
                len,
                coverage,
            } => rasterize_pieces(&rects[..usize::from(*len)], *coverage),
            GraphicShape::Marks { clip, marks } => {
                let transfer = ctx.fonts(|fonts| fonts.options().color_transfer_function);
                rasterize_marks(*clip, marks, transfer)
            }
        };
        let slot = match bitmap {
            Some(bitmap) => self.add_graphic_slot(&bitmap),
            None => self.empty_slot(),
        };
        self.graphics.insert(key.clone(), slot);
        slot
    }

    /// Lay out a glyph the way `layout_row` does and find its quads.
    fn layout_glyph(&mut self, key: &GlyphKey, ctx: &Context) -> Option<LaidOut> {
        let pixels_per_point = ctx.pixels_per_point();
        let painter = Painter::new(ctx.clone(), LayerId::background(), Rect::EVERYTHING);
        let font = terminal_font(key.font_size());
        let color = Color32::WHITE;
        let text: &str = &key.text;
        let (galley, fit) = if text.is_ascii() {
            (
                painter.layout_no_wrap(text.to_owned(), font, color),
                Vec2::ZERO,
            )
        } else {
            let reference = *self
                .reference_baselines
                .entry(key.font_size)
                .or_insert_with(|| {
                    galley_baseline(&painter.layout_no_wrap("M".to_owned(), font.clone(), color))
                });
            fit_glyph(&painter, text, &font, color, key.span_width(), reference)
        };
        let span = Span::Text {
            col: 0,
            cols: usize::from(key.cells),
            start: 0,
            end: text.len(),
        };
        let mut offsets = vec![fit];
        if let Some(bold) = synthetic_bold_offset(&span, key.bold) {
            offsets.push(fit + bold);
        }

        let to_px = |points: f32| (points * pixels_per_point).round() as i32;
        let mut draws = Vec::new();
        let mut is_color = false;
        for offset in offsets {
            // The tessellator puts the galley on a whole device pixel.
            let galley_pos = offset.to_pos2().round_to_pixels(pixels_per_point);
            for row in &galley.rows {
                for glyph in &row.glyphs {
                    let uv = glyph.uv_rect;
                    if uv.is_nothing() {
                        continue;
                    }
                    let first = glyph.first_vertex as usize;
                    let quad = row.visuals.mesh.vertices.get(first..first + 4)?;
                    let min = quad.iter().fold(pos2(f32::MAX, f32::MAX), |min, vertex| {
                        pos2(min.x.min(vertex.pos.x), min.y.min(vertex.pos.y))
                    });
                    let at = galley_pos + row.pos.to_vec2() + min.to_vec2();
                    is_color |= glyph.is_color;
                    draws.push(Draw {
                        dst: [to_px(at.x), to_px(at.y)],
                        src: AtlasRect {
                            x: u32::from(uv.min[0]),
                            y: u32::from(uv.min[1]),
                            w: u32::from(uv.max[0] - uv.min[0]),
                            h: u32::from(uv.max[1] - uv.min[1]),
                        },
                    });
                }
            }
        }
        if draws.is_empty() {
            return None;
        }
        Some(LaidOut { draws, is_color })
    }

    fn add_glyph_slot(&mut self, laid: LaidOut, provisional: bool) -> SlotId {
        let min = [
            laid.draws.iter().map(|draw| draw.dst[0]).min().unwrap_or(0),
            laid.draws.iter().map(|draw| draw.dst[1]).min().unwrap_or(0),
        ];
        let max = [
            laid.draws
                .iter()
                .map(|draw| draw.dst[0] + draw.src.w as i32)
                .max()
                .unwrap_or(0),
            laid.draws
                .iter()
                .map(|draw| draw.dst[1] + draw.src.h as i32)
                .max()
                .unwrap_or(0),
        ];
        let size = [(max[0] - min[0]) as u32, (max[1] - min[1]) as u32];
        let Some(rects) = self.allocate(&[size]) else {
            return self.empty_slot();
        };
        let slot = SlotId(self.slots.len() as u32);
        self.slots.push(SlotInfo {
            rect: rects[0],
            offset: min,
            kind: if laid.is_color {
                SlotKind::Color
            } else {
                SlotKind::Mask
            },
            gap: None,
            provisional,
        });
        let draws = laid
            .draws
            .into_iter()
            .map(|draw| Draw {
                dst: [draw.dst[0] - min[0], draw.dst[1] - min[1]],
                src: draw.src,
            })
            .collect();
        self.pending.push(Pending { slot, draws });
        slot
    }

    fn add_graphic_slot(&mut self, bitmap: &Bitmap) -> SlotId {
        let sizes = if bitmap.gap.is_some() {
            vec![bitmap.size, bitmap.size]
        } else {
            vec![bitmap.size]
        };
        let Some(rects) = self.allocate(&sizes) else {
            return self.empty_slot();
        };
        let slot = SlotId(self.slots.len() as u32);
        let gap = bitmap.gap.as_ref().map(|_| SlotId(slot.0 + 1));
        self.slots.push(SlotInfo {
            rect: rects[0],
            offset: bitmap.offset,
            kind: SlotKind::Mask,
            gap,
            provisional: false,
        });
        self.write_coverage(rects[0], &bitmap.ink);
        if let Some(coverage) = &bitmap.gap {
            self.slots.push(SlotInfo {
                rect: rects[1],
                offset: bitmap.offset,
                kind: SlotKind::Mask,
                gap: None,
                provisional: false,
            });
            self.write_coverage(rects[1], coverage);
        }
        slot
    }

    /// The slot of a glyph that draws nothing.
    fn empty_slot(&mut self) -> SlotId {
        if let Some(slot) = self.empty {
            return slot;
        }
        let slot = SlotId(self.slots.len() as u32);
        self.slots.push(SlotInfo {
            rect: AtlasRect::default(),
            offset: [0, 0],
            kind: SlotKind::Mask,
            gap: None,
            provisional: false,
        });
        self.empty = Some(slot);
        slot
    }

    /// Reserve rectangles of `sizes` together. Grows the image when they do
    /// not fit and, at the cap, empties the atlas once.
    fn allocate(&mut self, sizes: &[[u32; 2]]) -> Option<Vec<AtlasRect>> {
        if sizes
            .iter()
            .any(|[w, h]| w + PADDING > self.cap || h + PADDING > self.cap)
        {
            return None;
        }
        let mut cleared = false;
        loop {
            let saved = self.packer.clone();
            let placed: Option<Vec<AtlasRect>> = sizes
                .iter()
                .map(|[w, h]| self.packer.place(self.dimension, *w, *h))
                .collect();
            if placed.is_some() {
                return placed;
            }
            self.packer = saved;
            if self.dimension < self.cap {
                self.grow();
            } else if cleared || self.slots.iter().all(SlotInfo::is_empty) {
                return None;
            } else {
                self.clear();
                self.cleared_in_frame = true;
                cleared = true;
            }
        }
    }

    /// Double the image, keeping every slot where it is.
    fn grow(&mut self) {
        let old = self.dimension as usize;
        let new = (self.dimension * 2).min(self.cap) as usize;
        let mut pixels = vec![0; new * new * 4];
        for y in 0..old {
            pixels[y * new * 4..y * new * 4 + old * 4]
                .copy_from_slice(&self.pixels[y * old * 4..(y + 1) * old * 4]);
        }
        self.pixels = pixels;
        self.dimension = new as u32;
        self.counters.growths += 1;
    }

    fn write_coverage(&mut self, rect: AtlasRect, coverage: &[u8]) {
        let stride = self.dimension as usize * 4;
        for row in 0..rect.h as usize {
            let start = (rect.y as usize + row) * stride + rect.x as usize * 4;
            for column in 0..rect.w as usize {
                let value = coverage[row * rect.w as usize + column];
                self.pixels[start + column * 4..start + column * 4 + 4].fill(value);
            }
        }
    }

    /// Composite the draws of a pending slot, in order, out of egui's image.
    fn copy_texels(&mut self, pending: &Pending, image: &egui::ColorImage) {
        let rect = self.slots[pending.slot.0 as usize].rect;
        let stride = self.dimension as usize * 4;
        for draw in &pending.draws {
            for row in 0..draw.src.h {
                let y = (draw.dst[1] + row as i32) as usize;
                for column in 0..draw.src.w {
                    let x = (draw.dst[0] + column as i32) as usize;
                    let (sx, sy) = ((draw.src.x + column) as usize, (draw.src.y + row) as usize);
                    let Some(src) = image.pixels.get(sy * image.size[0] + sx) else {
                        continue;
                    };
                    let at = (rect.y as usize + y) * stride + (rect.x as usize + x) * 4;
                    let dst = &mut self.pixels[at..at + 4];
                    over(dst, src.to_array());
                }
            }
            self.counters.texels_copied += u64::from(draw.src.w) * u64::from(draw.src.h);
        }
    }
}

/// A glyph laid out: its quads in cell device pixels.
struct LaidOut {
    draws: Vec<Draw>,
    is_color: bool,
}

/// `dst = src over dst` on premultiplied RGBA8.
fn over(dst: &mut [u8], src: [u8; 4]) {
    let inverse = 255 - u32::from(src[3]);
    for (dst, src) in dst.iter_mut().zip(src) {
        *dst = (u32::from(src) + (u32::from(*dst) * inverse + 127) / 255).min(255) as u8;
    }
}

/// Write blocks, shades and the square directly.
fn rasterize_pieces(rects: &[PxRect], coverage: u8) -> Option<Bitmap> {
    let bounds = rects.iter().copied().reduce(|a, b| PxRect {
        x0: a.x0.min(b.x0),
        y0: a.y0.min(b.y0),
        x1: a.x1.max(b.x1),
        y1: a.y1.max(b.y1),
    })?;
    if coverage == 0 {
        return None;
    }
    let size = [
        (bounds.x1 - bounds.x0) as u32,
        (bounds.y1 - bounds.y0) as u32,
    ];
    let mut ink = vec![0u8; (size[0] * size[1]) as usize];
    for rect in rects {
        for y in rect.y0..rect.y1 {
            for x in rect.x0..rect.x1 {
                let at = ((y - bounds.y0) as u32 * size[0] + (x - bounds.x0) as u32) as usize;
                let mut texel = [ink[at]; 4];
                over(&mut texel, [coverage; 4]);
                ink[at] = texel[0];
            }
        }
    }
    Some(Bitmap {
        offset: [bounds.x0, bounds.y0],
        size,
        ink,
        gap: None,
    })
}

/// A position in [`SUBPIXEL`]ths of a device pixel, in device pixels.
fn px(point: [i32; 2]) -> [f64; 2] {
    point.map(|value| f64::from(value) / f64::from(SUBPIXEL))
}

/// `point` moved `distance` device pixels away from `toward`.
fn beyond(point: [f64; 2], toward: [f64; 2], distance: f64) -> [f64; 2] {
    let (dx, dy) = (point[0] - toward[0], point[1] - toward[1]);
    let length = dx.hypot(dy);
    if length == 0.0 {
        return point;
    }
    [
        point[0] + dx / length * distance,
        point[1] + dy / length * distance,
    ]
}

/// How far egui's stroke ends reach past the end points, as butt caps.
///
/// egui ends an open stroke with a one-pixel feather that fades from the end
/// point outwards, which covers as much of every pixel as a butt cap half a
/// pixel past the end point.
const END_CAP: f64 = 0.5;

/// One coverage layer drawn with `vello_cpu`, in device pixels from the top
/// left of the canvas.
struct Layer {
    context: RenderContext,
    origin: [f64; 2],
    used: bool,
}

impl Layer {
    fn new(width: u16, height: u16, origin: [f64; 2]) -> Self {
        let mut context = RenderContext::new(width, height);
        context.set_paint(WHITE);
        Self {
            context,
            origin,
            used: false,
        }
    }

    fn point(&self, point: [f64; 2]) -> (f64, f64) {
        (point[0] - self.origin[0], point[1] - self.origin[1])
    }

    fn stroke(&mut self, points: &[[f64; 2]], width: u32) {
        let (Some(first), Some(last)) = (points.first(), points.last()) else {
            return;
        };
        let (Some(second), Some(before_last)) = (points.get(1), points.iter().nth_back(1)) else {
            return;
        };
        let mut path = BezPath::new();
        path.move_to(self.point(beyond(*first, *second, END_CAP)));
        for point in &points[1..points.len() - 1] {
            path.line_to(self.point(*point));
        }
        path.line_to(self.point(beyond(*last, *before_last, END_CAP)));
        self.context.set_stroke(
            Stroke::new(f64::from(f32::from_bits(width)))
                .with_caps(Cap::Butt)
                .with_join(Join::Miter),
        );
        self.context.stroke_path(&path);
        self.used = true;
    }

    /// Draw `shape`. Dots egui draws from its pre-rasterized discs are not
    /// drawn here but by [`draw_disc`].
    fn draw(&mut self, shape: &PxShape) {
        match shape {
            PxShape::Rect([x0, y0, x1, y1]) => {
                let (min, max) = (self.point(px([*x0, *y0])), self.point(px([*x1, *y1])));
                self.context
                    .fill_rect(&vello_cpu::kurbo::Rect::new(min.0, min.1, max.0, max.1));
                self.used = true;
            }
            PxShape::Line { from, to, width } => self.stroke(&[px(*from), px(*to)], *width),
            PxShape::Path { points, width } => {
                let points: Vec<[f64; 2]> = points.iter().copied().map(px).collect();
                self.stroke(&points, *width);
            }
            PxShape::Circle { center, radius } => {
                let circle =
                    Circle::new(self.point(px(*center)), f64::from(f32::from_bits(*radius)));
                self.context.fill_path(&circle.to_path(0.05));
                self.used = true;
            }
        }
    }

    /// The alpha of every pixel, or none if nothing was drawn.
    fn coverage(mut self, width: u16, height: u16) -> Option<Vec<u8>> {
        if !self.used {
            return None;
        }
        let mut pixmap = Pixmap::new(width, height);
        let mut resources = Resources::new();
        self.context.flush();
        self.context.render(&mut pixmap, &mut resources);
        Some(
            pixmap
                .data_as_u8_slice()
                .as_chunks::<4>()
                .0
                .iter()
                .map(|pixel| pixel[3])
                .collect(),
        )
    }
}

/// Where egui draws a line segment, in points.
///
/// With its default options the tessellator puts a horizontal or vertical
/// segment on the device-pixel grid: the stroke's center on a pixel center or
/// a pixel edge, depending on its width, and the ends on pixel centers. Other
/// segments are drawn where they are.
fn snap_line(mut points: [Pos2; 2], width: f32, pixels_per_point: f32) -> [Pos2; 2] {
    // `TessellationOptions::feathering_size_in_pixels` is one pixel.
    let feathering = 1.0 / pixels_per_point;
    let quarter_pixel = 0.25 * feathering;
    let stroke = egui::Stroke::new(width, Color32::WHITE);
    let [a, b] = &mut points;
    if a.x == b.x {
        stroke.round_center_to_pixel(pixels_per_point, &mut a.x);
        b.x = a.x;
        let direction = if a.y < b.y { 1.0 } else { -1.0 };
        a.y = (a.y + direction * quarter_pixel).round_to_pixel_center(pixels_per_point);
        b.y = (b.y - direction * quarter_pixel).round_to_pixel_center(pixels_per_point);
    }
    if a.y == b.y {
        stroke.round_center_to_pixel(pixels_per_point, &mut a.y);
        b.y = a.y;
        let direction = if a.x < b.x { 1.0 } else { -1.0 };
        a.x = (a.x + direction * quarter_pixel).round_to_pixel_center(pixels_per_point);
        b.x = (b.x - direction * quarter_pixel).round_to_pixel_center(pixels_per_point);
    }
    points
}

/// The radius of the disc egui pre-rasterizes into its font atlas and draws
/// a dot of `radius` device pixels with: the smallest whose radius exceeds
/// the dot's by a quarter octave, among `2^(i / 2 - 1)` up to 8
/// (`epaint::TextureAtlas::new`, `Tessellator::tessellate_circle`). None when
/// the dot is too large, and egui tessellates it as a circle.
fn prepared_disc(radius: f32) -> Option<f32> {
    let cutoff = radius * 2.0_f32.powf(0.25);
    (0..)
        .map(|i: i32| 2.0_f32.powf(i as f32 * 0.5 - 1.0))
        .take_while(|disc| *disc <= 8.0)
        .find(|disc| cutoff <= *disc)
}

/// Draw a filled dot of `radius` device pixels the way egui draws a small
/// one: a quad textured with the pre-rasterized disc of radius `disc`, scaled
/// to the dot and sampled bilinearly, as the GPU samples egui's font texture.
/// The disc's texels go through the font color transfer function, as egui
/// writes them.
fn draw_disc(
    coverage: &mut [u8],
    canvas: PxRect,
    center: [f64; 2],
    radius: f32,
    disc: f32,
    transfer: FontColorTransferFunction,
) {
    let half = (disc + 0.5).ceil() as i32;
    let texels = 2 * half + 1;
    let texel = |x: i32, y: i32| -> f32 {
        if !(0..texels).contains(&x) || !(0..texels).contains(&y) {
            // The atlas pads every image with transparent texels.
            return 0.0;
        }
        let distance = (((x - half).pow(2) + (y - half).pow(2)) as f32).sqrt();
        let disc_coverage = (disc + 0.5 - distance).clamp(0.0, 1.0);
        f32::from(transfer.color_from_coverage(disc_coverage).a())
    };
    let side = f64::from(radius * texels as f32 / disc);
    let min = [center[0] - side * 0.5, center[1] - side * 0.5];
    let max = [center[0] + side * 0.5, center[1] + side * 0.5];
    let width = (canvas.x1 - canvas.x0) as usize;
    for y in canvas.y0..canvas.y1 {
        let cy = f64::from(y) + 0.5;
        // The quad's top and left edges are inside it, the others are not.
        if cy < min[1] || cy >= max[1] {
            continue;
        }
        let v = ((cy - min[1]) / side * f64::from(texels) - 0.5) as f32;
        for x in canvas.x0..canvas.x1 {
            let cx = f64::from(x) + 0.5;
            if cx < min[0] || cx >= max[0] {
                continue;
            }
            let u = ((cx - min[0]) / side * f64::from(texels) - 0.5) as f32;
            let (x0, y0) = (u.floor(), v.floor());
            let (fx, fy) = (u - x0, v - y0);
            let (tx, ty) = (x0 as i32, y0 as i32);
            let alpha = (texel(tx, ty) * (1.0 - fx) + texel(tx + 1, ty) * fx) * (1.0 - fy)
                + (texel(tx, ty + 1) * (1.0 - fx) + texel(tx + 1, ty + 1) * fx) * fy;
            let at = (y - canvas.y0) as usize * width + (x - canvas.x0) as usize;
            let mut dst = [coverage[at]; 4];
            over(&mut dst, [alpha.round().clamp(0.0, 255.0) as u8; 4]);
            coverage[at] = dst[0];
        }
    }
}

/// Rasterize the strokes and dots of a graphic on a canvas the size of its
/// clip, cropped to what is drawn.
fn rasterize_marks(
    clip: PxRect,
    marks: &[PxMark],
    transfer: FontColorTransferFunction,
) -> Option<Bitmap> {
    if clip.is_empty() {
        return None;
    }
    let size = [clip.x1 - clip.x0, clip.y1 - clip.y0];
    if size.iter().any(|side| *side > i32::from(u16::MAX)) {
        return None;
    }
    let (canvas_w, canvas_h) = (size[0] as u16, size[1] as u16);
    let canvas = [size[0] as usize, size[1] as usize];
    let origin = [f64::from(clip.x0), f64::from(clip.y0)];
    let mut ink = Layer::new(canvas_w, canvas_h, origin);
    let mut gap = Layer::new(canvas_w, canvas_h, origin);
    let mut dots = Vec::new();
    for mark in marks {
        if let PxShape::Circle { center, radius } = &mark.shape {
            let radius = f32::from_bits(*radius);
            if let Some(disc) = prepared_disc(radius).filter(|_| !mark.gap) {
                dots.push((px(*center), radius, disc));
                continue;
            }
        }
        if mark.gap {
            gap.draw(&mark.shape);
        } else {
            ink.draw(&mark.shape);
        }
    }
    let mut ink = ink.coverage(canvas_w, canvas_h);
    let gap = gap.coverage(canvas_w, canvas_h);
    if !dots.is_empty() {
        let coverage = ink.get_or_insert_with(|| vec![0; canvas[0] * canvas[1]]);
        for (center, radius, disc) in dots {
            draw_disc(coverage, clip, center, radius, disc, transfer);
        }
    }
    // Crop to the pixels either layer touches.
    let mut bounds: Option<[usize; 4]> = None;
    for coverage in ink.iter().chain(gap.iter()) {
        for (at, value) in coverage.iter().enumerate() {
            if *value != 0 {
                let (x, y) = (at % canvas[0], at / canvas[0]);
                bounds = Some(bounds.map_or([x, y, x + 1, y + 1], |b| {
                    [b[0].min(x), b[1].min(y), b[2].max(x + 1), b[3].max(y + 1)]
                }));
            }
        }
    }
    let [x0, y0, x1, y1] = bounds?;
    let crop = |coverage: &[u8]| -> Vec<u8> {
        (y0..y1)
            .flat_map(|y| {
                coverage[y * canvas[0] + x0..y * canvas[0] + x1]
                    .iter()
                    .copied()
            })
            .collect()
    };
    let blank = vec![0; canvas[0] * canvas[1]];
    Some(Bitmap {
        offset: [clip.x0 + x0 as i32, clip.y0 + y0 as i32],
        size: [(x1 - x0) as u32, (y1 - y0) as u32],
        ink: crop(ink.as_deref().unwrap_or(&blank)),
        gap: gap.as_deref().map(crop),
    })
}

#[cfg(test)]
mod tests;
