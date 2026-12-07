//! The atlas against the path it replaces: what egui tessellates for a glyph
//! and what `cell_glyphs` paints for a graphic, rasterized by a small
//! software rasterizer so the texels can be compared.

use std::sync::Arc;

use eframe::egui::{
    self,
    epaint::{ClippedPrimitive, Mesh, Primitive, TessellationOptions, Tessellator, TextShape},
    pos2, vec2, Color32, ColorImage, Context, FontData, FontDefinitions, FontFamily, LayerId,
    Painter, Pos2, Rect,
};

use super::*;
use crate::render::{install_terminal_font, CellMetrics, DEFAULT_FONT_SIZE, TERMINAL_FONT_FAMILY};

const SIZE: f32 = DEFAULT_FONT_SIZE;

/// A context with the terminal font, and a driver that runs one pass.
struct Rig {
    ctx: Context,
}

impl Rig {
    fn new() -> Self {
        let ctx = Context::default();
        install_terminal_font(&ctx);
        // Fonts take effect at the start of the next pass.
        let rig = Self { ctx };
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

    fn cell_width(&self, pixels_per_point: f32) -> f32 {
        self.pass(pixels_per_point, |ctx| {
            CellMetrics::from_context(ctx, SIZE).width
        })
    }
}

/// Premultiplied RGBA pixels of a canvas of device pixels.
struct Canvas {
    width: usize,
    height: usize,
    pixels: Vec<[f32; 4]>,
}

impl Canvas {
    fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            pixels: vec![[0.0; 4]; width * height],
        }
    }

    fn filled(width: usize, height: usize, color: Color32) -> Self {
        let mut canvas = Self::new(width, height);
        canvas.pixels.fill(premultiplied(color));
        canvas
    }

    fn blend(&mut self, x: i32, y: i32, source: [f32; 4]) {
        if x < 0 || y < 0 || x as usize >= self.width || y as usize >= self.height {
            return;
        }
        let pixel = &mut self.pixels[y as usize * self.width + x as usize];
        for (dst, src) in pixel.iter_mut().zip(source) {
            *dst = src + *dst * (1.0 - source[3]);
        }
    }

    fn bytes(&self) -> Vec<[u8; 4]> {
        self.pixels
            .iter()
            .map(|pixel| pixel.map(|value| (value * 255.0).round().clamp(0.0, 255.0) as u8))
            .collect()
    }

    /// Draw a slot's texels tinted by `tint`, at its offset from the cell
    /// origin `origin`.
    fn draw_slot(&mut self, atlas: &GlyphAtlas, slot: SlotId, tint: Color32, origin: [i32; 2]) {
        let info = *atlas.slot(slot);
        let pixels = atlas.region_pixels(info.rect);
        let tint = premultiplied(tint);
        for y in 0..info.rect.h as usize {
            for x in 0..info.rect.w as usize {
                let texel = &pixels[(y * info.rect.w as usize + x) * 4..][..4];
                let source = match info.kind {
                    SlotKind::Mask => {
                        let coverage = f32::from(texel[3]) / 255.0;
                        tint.map(|channel| channel * coverage)
                    }
                    SlotKind::Color => {
                        let texel: [f32; 4] = std::array::from_fn(|i| f32::from(texel[i]) / 255.0);
                        // Untinted, as the tessellator draws color glyphs.
                        texel
                    }
                };
                self.blend(
                    origin[0] + info.offset[0] + x as i32,
                    origin[1] + info.offset[1] + y as i32,
                    source,
                );
            }
        }
    }
}

fn premultiplied(color: Color32) -> [f32; 4] {
    color.to_array().map(|channel| f32::from(channel) / 255.0)
}

/// Rasterize a tessellated mesh as the GPU would: pixel centers inside a
/// triangle, vertex colors interpolated, multiplied by the font image sampled
/// with linear filtering, blended over, and scissored to the clip rect rounded to
/// whole device pixels as egui-wgpu does.
fn raster(
    primitive: &ClippedPrimitive,
    image: &ColorImage,
    pixels_per_point: f32,
    canvas_origin: [i32; 2],
    canvas: &mut Canvas,
) {
    let Primitive::Mesh(mesh) = &primitive.primitive else {
        return;
    };
    let px = |value: f32| (value * pixels_per_point).round() as i32;
    let clip = [
        px(primitive.clip_rect.min.x),
        px(primitive.clip_rect.min.y),
        px(primitive.clip_rect.max.x),
        px(primitive.clip_rect.max.y),
    ];
    raster_mesh(mesh, image, pixels_per_point, canvas_origin, clip, canvas);
}

fn raster_mesh(
    mesh: &Mesh,
    image: &ColorImage,
    pixels_per_point: f32,
    canvas_origin: [i32; 2],
    clip: [i32; 4],
    canvas: &mut Canvas,
) {
    // Vertex positions are snapped to 1/256 pixel so a pixel center that lies
    // exactly on a triangle edge is an exact tie.
    let device = |pos: Pos2| {
        [
            (f64::from(pos.x) * f64::from(pixels_per_point) * 256.0).round() / 256.0
                - f64::from(canvas_origin[0]),
            (f64::from(pos.y) * f64::from(pixels_per_point) * 256.0).round() / 256.0
                - f64::from(canvas_origin[1]),
        ]
    };
    let edge = |a: [f64; 2], b: [f64; 2], p: [f64; 2]| {
        (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0])
    };
    let owns = |a: [f64; 2], b: [f64; 2]| {
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        dy > 0.0 || (dy == 0.0 && dx < 0.0)
    };
    let [atlas_w, atlas_h] = image.size;
    for triangle in mesh.indices.as_chunks::<3>().0 {
        let mut vertices = [
            mesh.vertices[triangle[0] as usize],
            mesh.vertices[triangle[1] as usize],
            mesh.vertices[triangle[2] as usize],
        ];
        let mut points = vertices.map(|vertex| device(vertex.pos));
        let mut area = edge(points[0], points[1], points[2]);
        if area == 0.0 {
            continue;
        }
        if area < 0.0 {
            vertices.swap(1, 2);
            points.swap(1, 2);
            area = -area;
        }
        let low = |axis: usize| points.iter().map(|p| p[axis]).fold(f64::MAX, f64::min);
        let high = |axis: usize| points.iter().map(|p| p[axis]).fold(f64::MIN, f64::max);
        let x_range = (low(0).floor() as i32).max(clip[0] - canvas_origin[0])
            ..(high(0).ceil() as i32).min(clip[2] - canvas_origin[0]);
        let y_range = (low(1).floor() as i32).max(clip[1] - canvas_origin[1])
            ..(high(1).ceil() as i32).min(clip[3] - canvas_origin[1]);
        for y in y_range {
            for x in x_range.clone() {
                let center = [f64::from(x) + 0.5, f64::from(y) + 0.5];
                let weights = [
                    edge(points[1], points[2], center),
                    edge(points[2], points[0], center),
                    edge(points[0], points[1], center),
                ];
                let owned = [
                    owns(points[1], points[2]),
                    owns(points[2], points[0]),
                    owns(points[0], points[1]),
                ];
                if weights
                    .iter()
                    .zip(owned)
                    .any(|(weight, owned)| *weight < 0.0 || (*weight == 0.0 && !owned))
                {
                    continue;
                }
                let lambda = weights.map(|weight| (weight / area) as f32);
                let mix = |value: &dyn Fn(usize) -> f32| -> f32 {
                    (0..3).map(|i| lambda[i] * value(i)).sum()
                };
                let u = mix(&|i| vertices[i].uv.x) * atlas_w as f32 - 0.5;
                let v = mix(&|i| vertices[i].uv.y) * atlas_h as f32 - 0.5;
                let texel = bilinear(image, u, v);
                let color: [f32; 4] =
                    std::array::from_fn(|c| mix(&|i| premultiplied(vertices[i].color)[c]));
                let source: [f32; 4] = std::array::from_fn(|c| color[c] * texel[c]);
                canvas.blend(x, y, source);
            }
        }
    }
}

/// Sample `image` at texel coordinates `(u, v)` with linear filtering and
/// clamped edges, as the GPU samples egui's font texture.
fn bilinear(image: &ColorImage, u: f32, v: f32) -> [f32; 4] {
    let [width, height] = image.size;
    let at = |x: f32, y: f32| {
        let x = (x.max(0.0) as usize).min(width - 1);
        let y = (y.max(0.0) as usize).min(height - 1);
        premultiplied(image.pixels[y * width + x])
    };
    let (x0, y0) = (u.floor(), v.floor());
    let (fx, fy) = (u - x0, v - y0);
    let corners = [
        (at(x0, y0), (1.0 - fx) * (1.0 - fy)),
        (at(x0 + 1.0, y0), fx * (1.0 - fy)),
        (at(x0, y0 + 1.0), (1.0 - fx) * fy),
        (at(x0 + 1.0, y0 + 1.0), fx * fy),
    ];
    std::array::from_fn(|c| {
        corners
            .iter()
            .map(|(texel, weight)| texel[c] * weight)
            .sum()
    })
}

/// Largest difference of any channel, and how many pixels differ by more
/// than `tolerance`.
fn compare(actual: &Canvas, expected: &Canvas, tolerance: u8) -> (u8, usize) {
    let (actual, expected) = (actual.bytes(), expected.bytes());
    let mut worst = 0;
    let mut over = 0;
    for (a, e) in actual.iter().zip(&expected) {
        let diff = a
            .iter()
            .zip(e)
            .map(|(a, e)| a.abs_diff(*e))
            .max()
            .unwrap_or(0);
        worst = worst.max(diff);
        over += usize::from(diff > tolerance);
    }
    (worst, over)
}

/// The old path's text for one glyph, as `layout_row` lays it out and
/// `tessellate_row` tessellates it, placed with its cell origin at `origin`.
fn old_text(
    ctx: &Context,
    glyph: &str,
    cells: usize,
    bold: bool,
    cell_width: f32,
    origin: Pos2,
) -> Vec<ClippedPrimitive> {
    let ppp = ctx.pixels_per_point();
    let painter = Painter::new(ctx.clone(), LayerId::background(), Rect::EVERYTHING);
    let font = terminal_font(SIZE);
    let color = Color32::WHITE;
    let (galley, fit) = if glyph.is_ascii() {
        (painter.layout_no_wrap(glyph.to_owned(), font, color), None)
    } else {
        let reference =
            galley_baseline(&painter.layout_no_wrap("M".to_owned(), font.clone(), color));
        let (galley, offset) = fit_glyph(
            &painter,
            glyph,
            &font,
            color,
            cells as f32 * cell_width,
            reference,
        );
        (galley, Some(offset))
    };
    let span = Span::Text {
        col: 0,
        cols: cells,
        start: 0,
        end: glyph.len(),
    };
    let bold = synthetic_bold_offset(&span, bold);
    let mut draws = vec![None];
    if bold.is_some() {
        draws.push(bold);
    }
    let size = ctx.fonts(|fonts| fonts.font_image_size());
    let options: TessellationOptions = ctx.tessellation_options(|options| *options);
    let mut mesh = Mesh::default();
    let mut tessellator = Tessellator::new(ppp, options, size, Vec::new());
    for bold in draws {
        let mut pos = origin;
        if let Some(fit) = fit {
            pos += fit;
        }
        if let Some(bold) = bold {
            pos += bold;
        }
        tessellator.tessellate_text(&TextShape::new(pos, Arc::clone(&galley), color), &mut mesh);
    }
    vec![ClippedPrimitive {
        clip_rect: Rect::EVERYTHING,
        primitive: Primitive::Mesh(mesh),
    }]
}

const CANVAS: usize = 96;
/// The cell origin on the canvas, in device pixels.
const CELL: [i32; 2] = [24, 24];

/// Compare a glyph slot with the old path's tessellated text.
fn glyph_matches_old_path(
    glyph: &str,
    cells: usize,
    bold: bool,
    pixels_per_point: f32,
) -> (u8, usize) {
    let rig = Rig::new();
    let cell_width = rig.cell_width(pixels_per_point);
    glyph_matches_old_path_in(&rig, glyph, cells, bold, pixels_per_point, cell_width)
}

/// [`glyph_matches_old_path`] for a given cell width, in a given rig.
fn glyph_matches_old_path_in(
    rig: &Rig,
    glyph: &str,
    cells: usize,
    bold: bool,
    pixels_per_point: f32,
    cell_width: f32,
) -> (u8, usize) {
    rig.pass(pixels_per_point, |ctx| {
        let mut atlas = GlyphAtlas::new(4096);
        let key = GlyphKey::new(glyph, bold, cells, SIZE, pixels_per_point, cell_width);
        let slot = atlas.slot_for(&key, ctx);
        atlas.end_frame(ctx);
        let image = ctx.fonts(|fonts| fonts.image());
        let origin = pos2(
            CELL[0] as f32 / pixels_per_point,
            CELL[1] as f32 / pixels_per_point,
        );
        let mut expected = Canvas::new(CANVAS, CANVAS);
        for primitive in old_text(ctx, glyph, cells, bold, cell_width, origin) {
            raster(&primitive, &image, pixels_per_point, [0, 0], &mut expected);
        }
        let mut actual = Canvas::new(CANVAS, CANVAS);
        actual.draw_slot(&atlas, slot, Color32::WHITE, CELL);
        compare(&actual, &expected, 1)
    })
}

#[test]
fn a_glyph_slot_holds_the_texels_egui_tessellates_for_the_glyph() {
    for pixels_per_point in [1.0, 1.5, 2.0] {
        for glyph in ["A", "g", "@", "ff", "\u{e9}", "e\u{301}"] {
            let (worst, over) = glyph_matches_old_path(glyph, 1, false, pixels_per_point);
            assert_eq!(
                over, 0,
                "{glyph:?} at {pixels_per_point}: differs by up to {worst}"
            );
        }
    }
}

#[test]
fn a_glyph_the_primary_face_lacks_is_centered_on_the_reference_baseline() {
    // Greek and arrows come from the fallback faces and are fitted to the cell.
    for pixels_per_point in [1.0, 1.5, 2.0] {
        for glyph in ["\u{3b1}", "\u{2192}", "\u{25b6}", "\u{2713}"] {
            let (worst, over) = glyph_matches_old_path(glyph, 1, false, pixels_per_point);
            assert_eq!(
                over, 0,
                "{glyph:?} at {pixels_per_point}: differs by up to {worst}"
            );
        }
    }
}

#[test]
fn a_wide_glyph_is_centered_over_its_two_cells() {
    for pixels_per_point in [1.0, 1.5, 2.0] {
        for glyph in ["\u{4e16}", "\u{754c}", "\u{3042}"] {
            let (worst, over) = glyph_matches_old_path(glyph, 2, false, pixels_per_point);
            assert_eq!(
                over, 0,
                "{glyph:?} at {pixels_per_point}: differs by up to {worst}"
            );
        }
    }
}

#[test]
fn a_glyph_wider_than_its_cells_is_shrunk_like_fit_glyph() {
    // A cell narrower than the glyph's advance: it is laid out again at a
    // smaller font size, so the slot is smaller than the unshrunk glyph's.
    let rig = Rig::new();
    let pixels_per_point = 1.5;
    let cell_width = rig.cell_width(pixels_per_point);
    let narrow = cell_width * 0.5;
    let (shrunk, natural) = rig.pass(pixels_per_point, |ctx| {
        let mut atlas = GlyphAtlas::new(4096);
        let fitted = GlyphKey::new("\u{3b1}", false, 1, SIZE, pixels_per_point, narrow);
        let free = GlyphKey::new("\u{3b1}", false, 1, SIZE, pixels_per_point, cell_width);
        let fitted = atlas.slot_for(&fitted, ctx);
        let free = atlas.slot_for(&free, ctx);
        atlas.end_frame(ctx);
        (atlas.slot(fitted).rect, atlas.slot(free).rect)
    });
    assert!(
        shrunk.w < natural.w && shrunk.h < natural.h,
        "{shrunk:?} vs {natural:?}"
    );
    for pixels_per_point in [1.0, 1.5, 2.0] {
        let cell_width = rig.cell_width(pixels_per_point);
        for glyph in ["\u{3b1}", "\u{2192}", "\u{4e16}"] {
            let (worst, over) = glyph_matches_old_path_in(
                &rig,
                glyph,
                1,
                false,
                pixels_per_point,
                cell_width * 0.5,
            );
            assert_eq!(
                over, 0,
                "shrunk {glyph:?} at {pixels_per_point} differs by up to {worst}"
            );
        }
    }
}

#[test]
fn synthetic_bold_is_the_over_composite_of_two_draws() {
    for pixels_per_point in [1.0, 1.5, 2.0, 3.0] {
        for glyph in ["A", "m", "\u{3b1}", "\u{4e16}"] {
            let cells = if glyph == "\u{4e16}" { 2 } else { 1 };
            let (worst, over) = glyph_matches_old_path(glyph, cells, true, pixels_per_point);
            assert_eq!(
                over, 0,
                "bold {glyph:?} at {pixels_per_point}: differs by up to {worst}"
            );
        }
    }
    // The bold slot is wider than the plain one by the offset of the second draw.
    let rig = Rig::new();
    let cell_width = rig.cell_width(2.0);
    rig.pass(2.0, |ctx| {
        let mut atlas = GlyphAtlas::new(4096);
        let plain = atlas.slot_for(&GlyphKey::new("m", false, 1, SIZE, 2.0, cell_width), ctx);
        let bold = atlas.slot_for(&GlyphKey::new("m", true, 1, SIZE, 2.0, cell_width), ctx);
        atlas.end_frame(ctx);
        assert_eq!(atlas.slot(bold).rect.w, atlas.slot(plain).rect.w + 1);
        assert_eq!(atlas.slot(bold).rect.h, atlas.slot(plain).rect.h);
    });
}

#[test]
fn combining_marks_and_bold_are_part_of_the_key() {
    let key = |text, bold| GlyphKey::new(text, bold, 1, SIZE, 1.0, 8.0);
    assert_ne!(key("e", false), key("e\u{301}", false));
    assert_ne!(key("e", false), key("e", true));
    assert_ne!(
        GlyphKey::new("e", false, 1, 13.0, 1.0, 8.0),
        GlyphKey::new("e", false, 1, 14.0, 1.0, 8.0)
    );
    assert_ne!(
        GlyphKey::new("e", false, 1, 13.0, 1.0, 8.0),
        GlyphKey::new("e", false, 1, 13.0, 1.5, 8.0)
    );
    // Only a fitted glyph depends on the cell width and span.
    assert_eq!(
        GlyphKey::new("e", false, 2, 13.0, 1.0, 8.0),
        GlyphKey::new("e", false, 1, 13.0, 1.0, 9.0)
    );
    assert_ne!(
        GlyphKey::new("\u{3b1}", false, 1, 13.0, 1.0, 8.0),
        GlyphKey::new("\u{3b1}", false, 2, 13.0, 1.0, 8.0)
    );
}

#[test]
fn a_glyph_with_no_pixels_gets_an_empty_slot() {
    let rig = Rig::new();
    rig.pass(1.0, |ctx| {
        let mut atlas = GlyphAtlas::new(4096);
        let slot = atlas.slot_for(&GlyphKey::new(" ", false, 1, SIZE, 1.0, 8.0), ctx);
        atlas.end_frame(ctx);
        assert!(atlas.slot(slot).is_empty());
        assert_eq!(
            atlas.counters().image_clones,
            0,
            "nothing to copy, nothing cloned"
        );
    });
}

/// The path to the system's color emoji face on macOS.
const COLOR_EMOJI: &str = "/System/Library/Fonts/Apple Color Emoji.ttc";

#[test]
fn a_color_glyph_is_flagged_and_kept_in_color() {
    let Ok(bytes) = std::fs::read(COLOR_EMOJI) else {
        eprintln!("skipped: no system color emoji face at {COLOR_EMOJI} (macOS only)");
        return;
    };
    let rig = Rig::new();
    let mut fonts = FontDefinitions::default();
    fonts.font_data.insert(
        "color-emoji".to_owned(),
        Arc::new(FontData::from_owned(bytes)),
    );
    let mut family = Vec::new();
    for (name, face) in crate::render::TERMINAL_FACES {
        fonts
            .font_data
            .insert(name.to_owned(), Arc::new(FontData::from_static(face)));
        family.push(name.to_owned());
    }
    family.push("color-emoji".to_owned());
    fonts
        .families
        .insert(FontFamily::Name(TERMINAL_FONT_FAMILY.into()), family);
    rig.ctx.set_fonts(fonts);
    rig.pass(2.0, |_| {});
    let cell_width = rig.cell_width(2.0);
    rig.pass(2.0, |ctx| {
        let mut atlas = GlyphAtlas::new(4096);
        let key = GlyphKey::new("\u{1f600}", false, 2, SIZE, 2.0, cell_width);
        let slot = atlas.slot_for(&key, ctx);
        let plain = atlas.slot_for(&GlyphKey::new("A", false, 1, SIZE, 2.0, cell_width), ctx);
        atlas.end_frame(ctx);
        let info = atlas.slot(slot);
        assert_eq!(info.kind, SlotKind::Color, "{info:?}");
        assert_eq!(atlas.slot(plain).kind, SlotKind::Mask);
        let pixels = atlas.region_pixels(info.rect);
        let colored = pixels
            .as_chunks::<4>()
            .0
            .iter()
            .any(|texel| texel[3] > 0 && !(texel[0] == texel[1] && texel[1] == texel[2]));
        assert!(colored, "the emoji keeps its own colors");

        let image = ctx.fonts(|fonts| fonts.image());
        let origin = pos2(CELL[0] as f32 / 2.0, CELL[1] as f32 / 2.0);
        let mut expected = Canvas::new(CANVAS, CANVAS);
        for primitive in old_text(ctx, "\u{1f600}", 2, false, cell_width, origin) {
            raster(&primitive, &image, 2.0, [0, 0], &mut expected);
        }
        let mut actual = Canvas::new(CANVAS, CANVAS);
        actual.draw_slot(&atlas, slot, Color32::from_rgb(10, 200, 30), CELL);
        let (worst, over) = compare(&actual, &expected, 1);
        assert_eq!(over, 0, "differs by up to {worst}");
    });
}

#[test]
fn a_cached_key_is_not_laid_out_or_cloned_again() {
    let rig = Rig::new();
    let cell_width = rig.cell_width(1.0);
    let mut atlas = GlyphAtlas::new(4096);
    let keys: Vec<GlyphKey> = "abcdefghij"
        .chars()
        .map(|c| GlyphKey::new(&c.to_string(), false, 1, SIZE, 1.0, cell_width))
        .collect();
    let first: Vec<SlotId> = rig.pass(1.0, |ctx| {
        let slots = keys.iter().map(|key| atlas.slot_for(key, ctx)).collect();
        // The same keys again in the same frame.
        for key in &keys {
            atlas.slot_for(key, ctx);
        }
        atlas.end_frame(ctx);
        slots
    });
    let counters = atlas.counters();
    assert_eq!(counters.keys_laid_out, 10);
    assert_eq!(
        counters.image_clones, 1,
        "one clone for the frame's new keys"
    );
    assert!(counters.texels_copied > 0);

    let second: Vec<SlotId> = rig.pass(1.0, |ctx| {
        let slots = keys.iter().map(|key| atlas.slot_for(key, ctx)).collect();
        atlas.end_frame(ctx);
        slots
    });
    assert_eq!(first, second);
    assert_eq!(
        atlas.counters(),
        counters,
        "a frame of cached keys does nothing"
    );
    assert_eq!(atlas.epoch(), 0);
}

#[test]
fn many_new_keys_in_one_frame_clone_the_font_image_once() {
    let rig = Rig::new();
    let cell_width = rig.cell_width(1.0);
    let mut atlas = GlyphAtlas::new(4096);
    rig.pass(1.0, |ctx| {
        for c in ('!'..='~').chain('\u{3b1}'..='\u{3c9}') {
            atlas.slot_for(
                &GlyphKey::new(&c.to_string(), c == 'm', 1, SIZE, 1.0, cell_width),
                ctx,
            );
        }
        atlas.end_frame(ctx);
    });
    assert_eq!(atlas.counters().image_clones, 1);
    assert_eq!(atlas.counters().keys_laid_out, 94 + 25);
}

#[test]
fn a_new_pixels_per_point_empties_the_atlas() {
    let rig = Rig::new();
    let mut atlas = GlyphAtlas::new(4096);
    let key = |ppp| GlyphKey::new("a", false, 1, SIZE, ppp, 8.0);
    rig.pass(1.0, |ctx| {
        atlas.slot_for(&key(1.0), ctx);
        atlas.end_frame(ctx);
    });
    assert_eq!(atlas.epoch(), 0);
    rig.pass(1.5, |ctx| {
        atlas.slot_for(&key(1.5), ctx);
        atlas.end_frame(ctx);
    });
    assert_eq!(atlas.epoch(), 1);
    assert_eq!(
        atlas.counters().keys_laid_out,
        2,
        "laid out again at the new scale"
    );
    assert_eq!(atlas.slot_count(), 1, "only the new slot remains");
}

#[test]
fn a_new_text_option_empties_the_atlas_and_a_key_laid_out_in_that_pass_is_not_cached() {
    let rig = Rig::new();
    let cell_width = rig.cell_width(1.0);
    let mut atlas = GlyphAtlas::new(4096);
    let key = |c: &str| GlyphKey::new(c, false, 1, SIZE, 1.0, cell_width);
    rig.pass(1.0, |ctx| {
        atlas.slot_for(&key("a"), ctx);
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

    // The style changes in the middle of a pass, as `sync_text_color_transfer`
    // does: egui's atlas still has the old options until the next pass.
    let provisional = rig.pass(1.0, |ctx| {
        assert_eq!(
            atlas.slot_for(&key("a"), ctx),
            SlotId(0),
            "cached under the old options"
        );
        ctx.all_styles_mut(|style| style.visuals.text_options.color_transfer_function = other);
        let slot = atlas.slot_for(&key("b"), ctx);
        assert!(atlas.slot(slot).provisional);
        assert_eq!(atlas.slot_for(&key("b"), ctx), slot, "one slot per pass");
        atlas.end_frame(ctx);
        slot
    });
    assert_eq!(provisional, SlotId(1));
    assert_eq!(atlas.counters().keys_laid_out, 2);
    assert_eq!(atlas.epoch(), 0);

    rig.pass(1.0, |ctx| {
        let slot = atlas.slot_for(&key("b"), ctx);
        assert!(
            !atlas.slot(slot).provisional,
            "laid out again under the new options"
        );
        atlas.end_frame(ctx);
    });
    assert_eq!(atlas.epoch(), 1, "the options changed");
    assert_eq!(atlas.counters().keys_laid_out, 3);
    assert_eq!(atlas.slot_count(), 1);
}

#[test]
fn a_replaced_font_atlas_empties_the_atlas() {
    let rig = Rig::new();
    let mut atlas = GlyphAtlas::new(4096);
    rig.pass(1.0, |ctx| {
        atlas.slot_for(&GlyphKey::new("a", false, 1, SIZE, 1.0, 8.0), ctx);
        atlas.end_frame(ctx);
        // Large glyphs grow egui's atlas well past what a new one holds, so
        // `font_atlas_generation` tells the new one from it.
        let painter = Painter::new(ctx.clone(), LayerId::background(), Rect::EVERYTHING);
        for c in 'A'..='Z' {
            let _ = painter.layout_no_wrap(
                c.to_string(),
                egui::FontId::proportional(120.0),
                Color32::WHITE,
            );
        }
    });
    // The pass that notes egui's grown atlas (growing it is a new generation).
    let epoch = rig.pass(1.0, |ctx| atlas.begin_frame(ctx));
    rig.pass(1.0, |ctx| {
        atlas.slot_for(&GlyphKey::new("a", false, 1, SIZE, 1.0, 8.0), ctx);
        atlas.end_frame(ctx);
    });
    assert_eq!(atlas.epoch(), epoch);
    // New fonts rebuild egui's atlas.
    let mut fonts = FontDefinitions::default();
    fonts.font_data.insert(
        "extra".to_owned(),
        Arc::new(FontData::from_static(crate::render::TERMINAL_FACES[0].1)),
    );
    rig.ctx.set_fonts(fonts);
    rig.pass(1.0, |ctx| {
        assert_eq!(atlas.begin_frame(ctx), epoch + 1);
    });
    assert_eq!(atlas.slot_count(), 0);
}

/// The `index`th of thousands of distinct, nearly 64 x 64 texel graphic keys.
fn distinct(index: usize) -> GraphicKey {
    GraphicKey(GraphicShape::Pieces {
        rects: [
            PxRect {
                x0: 0,
                y0: 0,
                x1: 60 + (index % 4) as i32,
                y1: 60 + (index / 4 % 4) as i32,
            },
            PxRect::default(),
            PxRect::default(),
        ],
        len: 1,
        coverage: 1 + (index / 16 % 255) as u8,
    })
}

#[test]
fn the_atlas_grows_keeping_slots_in_place_and_empties_at_the_cap() {
    let rig = Rig::new();
    let mut atlas = GlyphAtlas::new(2048);
    assert_eq!(atlas.dimension(), 1024);
    rig.pass(1.0, |ctx| {
        let first = atlas.slot_for(&distinct(0), ctx);
        let first_rect = atlas.slot(first).rect;
        let first_texels = atlas.region_pixels(first_rect);
        let epoch = atlas.epoch();
        // About 250 slots of 61 x 61 texels fill 1024 x 1024.
        let mut index = 0;
        while atlas.dimension() == 1024 {
            index += 1;
            atlas.slot_for(&distinct(index), ctx);
        }
        assert!(index > 200, "{index} slots fit before growth");
        assert_eq!(atlas.dimension(), 2048);
        assert_eq!(atlas.counters().growths, 1);
        assert_eq!(atlas.epoch(), epoch, "growth keeps every slot");
        assert_eq!(atlas.slot(first).rect, first_rect);
        assert_eq!(
            atlas.region_pixels(first_rect),
            first_texels,
            "texels moved to the new image"
        );
        assert_eq!(atlas.pixels().len(), 2048 * 2048 * 4);

        // Fill the cap: the atlas empties, once, and keeps working.
        let mut before = atlas.slot_count();
        while atlas.epoch() == epoch {
            index += 1;
            before = atlas.slot_count();
            atlas.slot_for(&distinct(index), ctx);
            assert!(index < 4000, "the atlas never filled");
        }
        assert!(before > 800, "{before} slots held before the clear");
        assert_eq!(atlas.epoch(), epoch + 1);
        assert_eq!(
            atlas.slot_count(),
            1,
            "the key that did not fit starts the new atlas"
        );
        assert_eq!(atlas.dimension(), 2048, "the size stays at the cap");
        let report = atlas.end_frame(ctx);
        assert!(report.cleared);
        assert_eq!(report.epoch, epoch + 1);
        // The old keys resolve again into the new atlas.
        let again = atlas.slot_for(&distinct(0), ctx);
        assert_eq!(atlas.region_pixels(atlas.slot(again).rect), first_texels);
    });
    assert_eq!(atlas.counters().clears, 1);
}

#[test]
fn a_frame_reports_whether_the_atlas_was_emptied_in_it() {
    let rig = Rig::new();
    let mut atlas = GlyphAtlas::new(1024);
    rig.pass(1.0, |ctx| {
        atlas.slot_for(&distinct(0), ctx);
        assert!(!atlas.end_frame(ctx).cleared);
    });
    rig.pass(1.0, |ctx| {
        for index in 0..400 {
            atlas.slot_for(&distinct(index), ctx);
        }
        assert!(atlas.end_frame(ctx).cleared);
    });
    rig.pass(1.0, |ctx| {
        atlas.slot_for(&distinct(0), ctx);
        assert!(!atlas.end_frame(ctx).cleared, "the next frame starts clean");
    });
}

#[test]
fn slots_never_overlap_and_stay_inside_the_image() {
    let rig = Rig::new();
    let mut atlas = GlyphAtlas::new(2048);
    let mut rects = Vec::new();
    rig.pass(1.0, |ctx| {
        for index in 0..300i32 {
            let key = GraphicKey(GraphicShape::Pieces {
                rects: [
                    PxRect {
                        x0: 0,
                        y0: 0,
                        x1: 5 + (index * 7) % 61,
                        y1: 4 + (index * 13) % 47,
                    },
                    PxRect::default(),
                    PxRect::default(),
                ],
                len: 1,
                coverage: 255 - (index / 20) as u8,
            });
            let slot = atlas.slot_for(&key, ctx);
            rects.push(atlas.slot(slot).rect);
        }
    });
    let dimension = atlas.dimension();
    for (i, a) in rects.iter().enumerate() {
        assert!(a.x + a.w <= dimension && a.y + a.h <= dimension, "{a:?}");
        for b in &rects[i + 1..] {
            let apart =
                a.x + a.w <= b.x || b.x + b.w <= a.x || a.y + a.h <= b.y || b.y + b.h <= a.y;
            assert!(apart, "{a:?} overlaps {b:?}");
        }
    }
}

#[test]
fn uploads_list_only_the_regions_above_the_gpu_slot_count() {
    let rig = Rig::new();
    let cell_width = rig.cell_width(1.0);
    let mut atlas = GlyphAtlas::new(4096);
    let resolve = |atlas: &mut GlyphAtlas, text: &str| {
        rig.pass(1.0, |ctx| {
            let slot = atlas.slot_for(&GlyphKey::new(text, false, 1, SIZE, 1.0, cell_width), ctx);
            atlas.end_frame(ctx);
            (slot, atlas.slot_count())
        })
    };
    let (a, count_a) = resolve(&mut atlas, "a");
    assert_eq!(atlas.pending_uploads(0), vec![atlas.slot(a).rect]);
    assert!(atlas.pending_uploads(count_a).is_empty());
    let (b, count_b) = resolve(&mut atlas, "b");
    assert_eq!(atlas.pending_uploads(count_a), vec![atlas.slot(b).rect]);
    assert!(atlas.pending_uploads(count_b).is_empty());
    let bytes = atlas.region_pixels(atlas.slot(b).rect);
    let rect = atlas.slot(b).rect;
    assert_eq!(bytes.len(), (rect.w * rect.h * 4) as usize);
    assert!(bytes.iter().any(|byte| *byte != 0), "the glyph has ink");
}

// -- Cell graphics -----------------------------------------------------------

/// Where one graphic is drawn, as the pane places it.
struct Placement {
    origin: Pos2,
    col: usize,
    row: usize,
    cols: usize,
    width: f32,
    height: f32,
}

impl Placement {
    fn grid(&self) -> GlyphGrid {
        GlyphGrid {
            origin: self.origin,
            col: self.col,
            row: self.row,
            cols: self.cols,
            width: self.width,
            height: self.height,
        }
    }

    /// The span rectangle `paint_grid` hands to `paint_graphic`.
    fn rect(&self, pixels_per_point: f32) -> Rect {
        let top = cell_glyphs::grid_edge(
            self.origin.y,
            self.row as f32,
            self.height,
            pixels_per_point,
        );
        Rect::from_min_size(
            pos2(self.origin.x + self.col as f32 * self.width, top),
            vec2(self.cols as f32 * self.width, self.height),
        )
    }

    /// The device pixel of the cell origin.
    fn cell_px(&self, pixels_per_point: f32) -> [i32; 2] {
        let px = |value: f32| (value * pixels_per_point).round() as i32;
        [
            px(cell_glyphs::grid_edge(
                self.origin.x,
                self.col as f32,
                self.width,
                pixels_per_point,
            )),
            px(cell_glyphs::grid_edge(
                self.origin.y,
                self.row as f32,
                self.height,
                pixels_per_point,
            )),
        ]
    }
}

const FG: Color32 = Color32::from_rgb(220, 140, 60);
const BG: Color32 = Color32::from_rgb(20, 40, 90);
const TERMINAL_BG: Color32 = Color32::from_rgb(8, 8, 8);

/// The old painter's output for `graphic` rasterized on a canvas whose top
/// left is the device pixel `canvas_origin`, over `base`.
fn old_graphic(
    rig: &Rig,
    placement: &Placement,
    graphic: Graphic,
    pixels_per_point: f32,
    canvas_origin: [i32; 2],
    base: Color32,
) -> Canvas {
    let shapes = {
        let mut input = egui::RawInput::default();
        if let Some(viewport) = input.viewports.get_mut(&input.viewport_id) {
            viewport.native_pixels_per_point = Some(pixels_per_point);
        }
        let rect = placement.rect(pixels_per_point);
        let grid = placement.grid();
        let mut output = rig.ctx.run_ui(input, |ui| {
            cell_glyphs::paint_graphic(ui.painter(), rect, grid, graphic, FG, BG);
        });
        output.textures_delta.clear();
        output.shapes
    };
    let primitives = rig.ctx.tessellate(shapes, pixels_per_point);
    let image = rig.ctx.fonts(|fonts| fonts.image());
    let mut canvas = Canvas::filled(CANVAS, CANVAS, base);
    for primitive in &primitives {
        raster(
            primitive,
            &image,
            pixels_per_point,
            canvas_origin,
            &mut canvas,
        );
    }
    canvas
}

/// The slot(s) of `graphic` composited as the shader will: ink in the cell's
/// color, then the double line's gap in its background.
fn new_graphic(
    atlas: &GlyphAtlas,
    slot: SlotId,
    cell_px: [i32; 2],
    canvas_origin: [i32; 2],
    base: Color32,
) -> Canvas {
    let mut canvas = Canvas::filled(CANVAS, CANVAS, base);
    let origin = [cell_px[0] - canvas_origin[0], cell_px[1] - canvas_origin[1]];
    canvas.draw_slot(atlas, slot, FG, origin);
    if let Some(gap) = atlas.slot(slot).gap {
        canvas.draw_slot(atlas, gap, BG, origin);
    }
    canvas
}

/// Resolve `graphic` at `placement` and compare it with the old painter.
fn graphic_matches_old_painter(
    graphic: Graphic,
    placement: &Placement,
    pixels_per_point: f32,
    base: Color32,
) -> (u8, usize, usize) {
    let rig = Rig::new();
    let cell_px = placement.cell_px(pixels_per_point);
    let canvas_origin = [cell_px[0] - 30, cell_px[1] - 30];
    let expected = old_graphic(
        &rig,
        placement,
        graphic,
        pixels_per_point,
        canvas_origin,
        base,
    );
    let mut atlas = GlyphAtlas::new(4096);
    let slot = rig.pass(pixels_per_point, |ctx| {
        let key = GraphicKey::new(graphic, placement.grid(), pixels_per_point);
        let slot = atlas.slot_for(&key, ctx);
        atlas.end_frame(ctx);
        slot
    });
    let actual = new_graphic(&atlas, slot, cell_px, canvas_origin, base);
    let (worst, over) = compare(&actual, &expected, 8);
    let (_, differing) = compare(&actual, &expected, 0);
    (worst, over, differing)
}

fn graphic_of(ch: char) -> Graphic {
    cell_glyphs::layout_spans(0, 1, &ch.to_string(), false)
        .into_iter()
        .find_map(|span| match span {
            Span::Graphic { graphic, .. } => Some(graphic),
            Span::Text { .. } => None,
        })
        .unwrap_or_else(|| panic!("{ch:?} is not a graphic"))
}

fn placement(col: usize, row: usize, width: f32, height: f32) -> Placement {
    Placement {
        origin: pos2(10.3, 6.7),
        col,
        row,
        cols: 1,
        width,
        height,
    }
}

#[test]
fn blocks_shades_and_squares_match_the_old_painter_to_the_texel() {
    for pixels_per_point in [1.0, 1.5, 2.0] {
        for col in [0, 1, 2, 5, 11] {
            for ch in [
                '\u{2588}', '\u{258c}', '\u{2590}', '\u{2580}', '\u{2584}', '\u{2596}', '\u{259a}',
                '\u{2591}', '\u{2592}', '\u{2593}', '\u{25a0}', '\u{2b1d}',
            ] {
                let at = placement(col, 3, 7.8, 16.4);
                let (worst, over, _) =
                    graphic_matches_old_painter(graphic_of(ch), &at, pixels_per_point, TERMINAL_BG);
                assert_eq!(
                    over, 0,
                    "{ch:?} col {col} at {pixels_per_point}: differs by up to {worst}"
                );
                assert!(
                    worst <= 1,
                    "{ch:?} col {col} at {pixels_per_point}: differs by {worst}"
                );
            }
        }
    }
}

/// Light, heavy, double and dashed lines: everything box drawing draws
/// except arcs and diagonals.
const STRAIGHT_LINES: [char; 24] = [
    '\u{2500}', '\u{2502}', '\u{250c}', '\u{2510}', '\u{2514}', '\u{2518}', '\u{251c}', '\u{2524}',
    '\u{252c}', '\u{2534}', '\u{253c}', '\u{2501}', '\u{2503}', '\u{254b}', '\u{2550}', '\u{2551}',
    '\u{2554}', '\u{2557}', '\u{255a}', '\u{255d}', '\u{256c}', '\u{2504}', '\u{2506}', '\u{254c}',
];

#[test]
fn straight_box_lines_match_the_old_painter_to_the_texel() {
    // A fractional cell width puts every column on a different phase.
    for pixels_per_point in [1.0, 1.5, 2.0] {
        for ch in STRAIGHT_LINES {
            for col in 0..6 {
                let at = placement(col, 2, 7.8, 16.4);
                let (worst, _, _) =
                    graphic_matches_old_painter(graphic_of(ch), &at, pixels_per_point, TERMINAL_BG);
                assert!(
                    worst <= 1,
                    "{ch:?} col {col} at {pixels_per_point}: differs by {worst}"
                );
            }
        }
    }
}

#[test]
fn box_drawing_on_a_whole_pixel_phase_matches_the_old_painter_to_the_texel() {
    for pixels_per_point in [1.0, 1.5, 2.0] {
        for ch in ['\u{2500}', '\u{2502}', '\u{253c}', '\u{2554}', '\u{2550}'] {
            let at = Placement {
                origin: pos2(8.0, 8.0),
                col: 3,
                row: 2,
                cols: 1,
                width: 12.0 / pixels_per_point,
                height: 24.0 / pixels_per_point,
            };
            let (worst, _, _) =
                graphic_matches_old_painter(graphic_of(ch), &at, pixels_per_point, TERMINAL_BG);
            assert!(
                worst <= 1,
                "{ch:?} at {pixels_per_point}: differs by {worst}"
            );
        }
    }
}

/// A grid of graphics drawn by the old painter and from the atlas, each over
/// the terminal background, compared as one picture.
fn frame_matches_old_painter(lines: &[&str], pixels_per_point: f32) -> (u8, usize) {
    const SIDE: usize = 256;
    let rig = Rig::new();
    let at = |col, row| placement(col, row, 7.8, 16.4);
    let cells: Vec<(Placement, Graphic)> = lines
        .iter()
        .enumerate()
        .flat_map(|(row, line)| {
            line.chars()
                .enumerate()
                .map(move |(col, ch)| (at(col, row), graphic_of(ch)))
        })
        .collect();
    let canvas_origin = {
        let [x, y] = at(0, 0).cell_px(pixels_per_point);
        [x - 8, y - 8]
    };
    let shapes = {
        let mut input = egui::RawInput::default();
        if let Some(viewport) = input.viewports.get_mut(&input.viewport_id) {
            viewport.native_pixels_per_point = Some(pixels_per_point);
        }
        let mut output = rig.ctx.run_ui(input, |ui| {
            for (placement, graphic) in &cells {
                let rect = placement.rect(pixels_per_point);
                cell_glyphs::paint_graphic(ui.painter(), rect, placement.grid(), *graphic, FG, BG);
            }
        });
        output.textures_delta.clear();
        output.shapes
    };
    let image = rig.ctx.fonts(|fonts| fonts.image());
    let mut expected = Canvas::filled(SIDE, SIDE, TERMINAL_BG);
    for primitive in &rig.ctx.tessellate(shapes, pixels_per_point) {
        raster(
            primitive,
            &image,
            pixels_per_point,
            canvas_origin,
            &mut expected,
        );
    }
    let mut actual = Canvas::filled(SIDE, SIDE, TERMINAL_BG);
    let mut atlas = GlyphAtlas::new(4096);
    rig.pass(pixels_per_point, |ctx| {
        let slots: Vec<SlotId> = cells
            .iter()
            .map(|(placement, graphic)| {
                atlas.slot_for(
                    &GraphicKey::new(*graphic, placement.grid(), pixels_per_point),
                    ctx,
                )
            })
            .collect();
        atlas.end_frame(ctx);
        for ((placement, _), slot) in cells.iter().zip(slots) {
            let [x, y] = placement.cell_px(pixels_per_point);
            let origin = [x - canvas_origin[0], y - canvas_origin[1]];
            actual.draw_slot(&atlas, slot, FG, origin);
            if let Some(gap) = atlas.slot(slot).gap {
                actual.draw_slot(&atlas, gap, BG, origin);
            }
        }
    });
    let (_, inked) = compare(&expected, &Canvas::filled(SIDE, SIDE, TERMINAL_BG), 0);
    assert!(
        inked > 500,
        "the old painter drew the frame ({inked} texels)"
    );
    let (worst, _) = compare(&actual, &expected, 0);
    let (_, over) = compare(&actual, &expected, 1);
    (worst, over)
}

#[test]
fn a_box_drawing_join_at_pixels_per_point_1_5_matches_the_old_painter() {
    // A TUI frame: neighbors' arms meet across cell edges that snap to
    // different pixel phases column by column.
    let frame = [
        "\u{250c}\u{2500}\u{2500}\u{252c}\u{2500}\u{2510}\u{2554}\u{2550}\u{2557}",
        "\u{2502}\u{2504}\u{2504}\u{253c}\u{2500}\u{2524}\u{2551}\u{2550}\u{2551}",
        "\u{251c}\u{2501}\u{2501}\u{254b}\u{2501}\u{2524}\u{2560}\u{2550}\u{2563}",
        "\u{2514}\u{2500}\u{2500}\u{2534}\u{2500}\u{2518}\u{255a}\u{2550}\u{255d}",
    ];
    for pixels_per_point in [1.5, 1.0, 2.0] {
        let (worst, over) = frame_matches_old_painter(&frame, pixels_per_point);
        assert!(
            worst <= 1,
            "at {pixels_per_point}: {over} texels differ, by up to {worst}"
        );
    }
}

/// Largest per-channel difference, out of 255, between the atlas and the old
/// painter for arcs, diagonals, braille and crosses, measured at pixels per
/// point 1, 1.5 and 2 over six column phases. The old painter's mesh fades a
/// stroke's edges over one pixel sampled at the pixel center; the atlas
/// rasterizes the same strokes by area coverage with `vello_cpu`, which
/// differs along slanted and curved edges. Dots reproduce egui's
/// pre-rasterized discs and differ by the eighth of a pixel their position is
/// quantized to. Measured: arcs 51, crosses 53, diagonals 19, braille 16.
const RESIDUALS: [(&str, &[char], u8); 4] = [
    (
        "arcs",
        &['\u{256d}', '\u{256e}', '\u{256f}', '\u{2570}'],
        56,
    ),
    ("crosses", &['\u{2715}', '\u{2716}'], 56),
    ("diagonals", &['\u{2571}', '\u{2572}', '\u{2573}'], 24),
    (
        "braille",
        &['\u{28ff}', '\u{2801}', '\u{28ed}', '\u{2847}'],
        20,
    ),
];

#[test]
fn arcs_diagonals_braille_and_crosses_stay_within_their_measured_residual() {
    for (name, chars, bound) in RESIDUALS {
        for pixels_per_point in [1.0, 1.5, 2.0] {
            for ch in chars {
                for col in 0..6 {
                    let at = placement(col, 2, 7.8, 16.4);
                    let (worst, _, _) = graphic_matches_old_painter(
                        graphic_of(*ch),
                        &at,
                        pixels_per_point,
                        TERMINAL_BG,
                    );
                    assert!(
                        worst <= bound,
                        "{name} {ch:?} col {col} at {pixels_per_point}: differs by {worst}"
                    );
                }
            }
        }
    }
}

#[test]
fn a_double_line_gap_is_a_second_slot_drawn_in_the_background_color() {
    let at = placement(2, 2, 7.8, 16.4);
    let rig = Rig::new();
    let mut atlas = GlyphAtlas::new(4096);
    rig.pass(1.5, |ctx| {
        let double = atlas.slot_for(
            &GraphicKey::new(graphic_of('\u{2550}'), at.grid(), 1.5),
            ctx,
        );
        let single = atlas.slot_for(
            &GraphicKey::new(graphic_of('\u{2500}'), at.grid(), 1.5),
            ctx,
        );
        atlas.end_frame(ctx);
        let info = atlas.slot(double);
        let gap = atlas.slot(info.gap.expect("a double line has a gap"));
        assert_eq!(
            (gap.rect.w, gap.rect.h, gap.offset),
            (info.rect.w, info.rect.h, info.offset)
        );
        assert_eq!(atlas.slot(single).gap, None);
        assert!(atlas.region_pixels(gap.rect).iter().any(|byte| *byte != 0));
    });
    // Composited over a background different from the terminal's, the gap
    // shows the cell's background as the old opaque stroke did.
    for ch in ['\u{2550}', '\u{2551}', '\u{256c}', '\u{2554}'] {
        let (worst, over, _) =
            graphic_matches_old_painter(graphic_of(ch), &at, 1.5, Color32::from_rgb(90, 20, 20));
        assert_eq!(over, 0, "{ch:?}: differs by up to {worst}");
    }
}

#[test]
fn a_graphic_key_depends_on_the_snapping_of_its_column() {
    // 11.7 px cells: columns snap to 11 or 12 px wide pieces.
    let pixels_per_point = 1.5;
    let keys: std::collections::HashSet<GraphicKey> = (0..12)
        .map(|col| {
            GraphicKey::new(
                graphic_of('\u{2588}'),
                placement(col, 0, 7.8, 16.4).grid(),
                pixels_per_point,
            )
        })
        .collect();
    assert!(keys.len() >= 2, "{keys:?}");
    assert!(keys.len() <= 3, "blocks take few sizes: {keys:?}");
    // Columns on the same phase are one key, whatever the column and row.
    let at = |col, row| Placement {
        origin: pos2(10.0, 6.0),
        ..placement(col, row, 8.0, 16.0)
    };
    let a = GraphicKey::new(graphic_of('\u{2502}'), at(1, 0).grid(), 1.0);
    let b = GraphicKey::new(graphic_of('\u{2502}'), at(7, 5).grid(), 1.0);
    assert_eq!(a, b);
}

#[test]
fn marks_whose_phases_round_alike_share_a_slot() {
    // A light vertical line: egui puts it on one of two pixel columns however
    // the cell's edge falls, so 200 columns of 11.7 px cells need two slots.
    let rig = Rig::new();
    let mut atlas = GlyphAtlas::new(4096);
    let pixels_per_point = 1.5;
    let slots: std::collections::BTreeSet<SlotId> = rig.pass(pixels_per_point, |ctx| {
        (0..200)
            .map(|col| {
                let key = GraphicKey::new(
                    graphic_of('\u{2502}'),
                    placement(col, 0, 7.8, 16.4).grid(),
                    pixels_per_point,
                );
                atlas.slot_for(&key, ctx)
            })
            .collect()
    });
    assert!(
        slots.len() <= 3,
        "{} slots for one line: {slots:?}",
        slots.len()
    );
    assert!(slots.len() >= 2, "the line lands on more than one column");
}

#[test]
fn graphic_slots_are_cached_per_key_and_rasterized_once() {
    let rig = Rig::new();
    let mut atlas = GlyphAtlas::new(4096);
    let at = placement(2, 1, 8.0, 16.0);
    rig.pass(1.0, |ctx| {
        let key = GraphicKey::new(graphic_of('\u{253c}'), at.grid(), 1.0);
        let slot = atlas.slot_for(&key, ctx);
        assert_eq!(atlas.slot_for(&key, ctx), slot);
        let other = GraphicKey::new(
            graphic_of('\u{253c}'),
            placement(9, 4, 8.0, 16.0).grid(),
            1.0,
        );
        assert_eq!(atlas.slot_for(&other, ctx), slot, "same size and phase");
        atlas.end_frame(ctx);
    });
    assert_eq!(atlas.counters().graphics_rasterized, 1);
    assert_eq!(
        atlas.counters().image_clones,
        0,
        "graphics read nothing from egui"
    );
}

#[test]
fn an_ascii_glyph_resolves_to_the_slot_of_its_key_without_building_one_again() {
    let rig = Rig::new();
    let cell_width = rig.cell_width(1.0);
    let mut atlas = GlyphAtlas::new(4096);
    let ascii = rig.pass(1.0, |ctx| {
        atlas.begin_frame(ctx);
        let slots: Vec<SlotId> = "aB%"
            .bytes()
            .flat_map(|byte| [false, true].map(|bold| (byte, bold)))
            .map(|(byte, bold)| atlas.ascii_slot(byte, bold, SIZE, 1.0, ctx))
            .collect();
        atlas.end_frame(ctx);
        slots
    });
    let laid_out = atlas.counters().keys_laid_out;
    assert_eq!(laid_out, 6);

    // The same slots as the keys give, and nothing is laid out for them.
    rig.pass(1.0, |ctx| {
        atlas.begin_frame(ctx);
        let keyed: Vec<SlotId> = "aB%"
            .chars()
            .flat_map(|c| [false, true].map(|bold| (c, bold)))
            .map(|(c, bold)| {
                atlas.slot_for(
                    &GlyphKey::new(&c.to_string(), bold, 1, SIZE, 1.0, cell_width),
                    ctx,
                )
            })
            .collect();
        assert_eq!(keyed, ascii);
        for (byte, slot) in "aB%".bytes().zip(ascii.chunks(2)) {
            assert_eq!(atlas.ascii_slot(byte, false, SIZE, 1.0, ctx), slot[0]);
            assert_eq!(atlas.ascii_slot(byte, true, SIZE, 1.0, ctx), slot[1]);
        }
        atlas.end_frame(ctx);
    });
    assert_eq!(atlas.counters().keys_laid_out, laid_out);

    // Another scale is another glyph, and the old slots are gone with the
    // atlas epoch.
    let epoch = atlas.epoch();
    rig.pass(2.0, |ctx| {
        atlas.begin_frame(ctx);
        atlas.ascii_slot(b'a', false, SIZE, 2.0, ctx);
        atlas.end_frame(ctx);
    });
    assert_ne!(atlas.epoch(), epoch);
    assert_eq!(atlas.counters().keys_laid_out, laid_out + 1);
}
