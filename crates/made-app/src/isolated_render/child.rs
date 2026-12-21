//! The drawing process: what it does with the one request it gets.
//!
//! This is the only place of Made that parses and draws an SVG or a font a
//! file or a document brought. It runs on one thread with a large stack, under
//! the limits `made_platform::render_child` sets, and it ends with its answer:
//! nothing here has to bound what a file can ask for. What it must not do is
//! reach outside the file: an SVG resolves no reference but data embedded in
//! it, and its text is drawn with the bundled faces only.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::epaint::text::{FontData, FontDefinitions, Fonts, LayoutJob};
use eframe::egui::{Color32, FontFamily, FontId, Vec2, Visuals};
use made_explorer::media::decode::{
    decode, Decoded, DecodedFont, MediaOutcome, RepeatCount, DEFAULT_FRAME_DELAY_MS,
};
use made_explorer::media::{FontFormat, MediaFile, MediaKind, MAX_IMAGE_SIDE};
use resvg::{tiny_skia, usvg};

use super::{
    hello, read_request, svg_anim, write_answer, Answer, Ask, Request, Status, FONT_MAX_BYTES,
    FONT_MAX_SIDE, LIMITS, SVG_ANIM_MAX_BYTES, SVG_ANIM_MAX_FRAMES, SVG_ANIM_VIEW_MAX_SIDE,
};
use crate::media_view::font_samples;
use crate::theme;

/// Wall-clock budget for rendering multiple frames of a declaratively animated SVG.
const SVG_ANIM_TIME_BUDGET: Duration = Duration::from_millis(2500);

/// Runs the drawing process and ends it.
pub fn run() -> ! {
    made_platform::render_child::serve(
        &hello(),
        LIMITS,
        |input| read_request(input).ok(),
        |request, output| write_answer(output, draw(request)),
    )
}

fn draw(request: Request) -> Result<Answer, Status> {
    let Request { ask, bytes } = request;
    match ask {
        Ask::Font {
            format,
            width,
            scale,
            side,
        } => draw_font(bytes, format, width, scale, side),
        Ask::Image { .. } | Ask::View { .. } => draw_svg(&bytes, &ask),
    }
}

// ── SVG ─────────────────────────────────────────────────────────────────────

/// Family of the bundled SVG text faces.
const SVG_FONT_FAMILY: &str = "DejaVu Sans";

/// The font database of SVG text: the embedded DejaVu faces and nothing else.
/// `usvg` is built without `system-fonts` and `memmap-fonts`, so its database
/// can hold only bytes handed to it; no operating-system or workspace font is
/// ever read, and a font reference inside an SVG resolves to nothing.
fn svg_fonts() -> usvg::fontdb::Database {
    let mut database = usvg::fontdb::Database::new();
    for (_, bytes) in crate::render::SVG_FONT_FACES {
        database.load_font_data(bytes.to_vec());
    }
    // Every generic family the SVG can name draws with the bundled face.
    database.set_serif_family(SVG_FONT_FAMILY);
    database.set_sans_serif_family(SVG_FONT_FAMILY);
    database.set_cursive_family(SVG_FONT_FAMILY);
    database.set_fantasy_family(SVG_FONT_FAMILY);
    database.set_monospace_family(SVG_FONT_FAMILY);
    database
}

/// The faces SVG text can use, as (family, bold). Exactly the bundled ones.
#[must_use]
pub fn svg_text_faces() -> Vec<(String, bool)> {
    svg_fonts()
        .faces()
        .map(|face| {
            (
                face.families
                    .first()
                    .map(|(name, _)| name.clone())
                    .unwrap_or_default(),
                face.weight.0 >= 600,
            )
        })
        .collect()
}

/// Parse options that resolve nothing outside the SVG: embedded data may be
/// used, every other `href` (file path, relative path or URL) resolves to
/// nothing, there is no resources directory, and text uses only the fonts of
/// [`svg_fonts`].
fn isolated_options() -> usvg::Options<'static> {
    usvg::Options {
        resources_dir: None,
        font_family: SVG_FONT_FAMILY.to_owned(),
        fontdb: Arc::new(svg_fonts()),
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: usvg::ImageHrefResolver::default_data_resolver(),
            resolve_string: Box::new(|_, _| None),
        },
        ..usvg::Options::default()
    }
}

fn draw_svg(bytes: &[u8], ask: &Ask) -> Result<Answer, Status> {
    let text = std::str::from_utf8(bytes).map_err(|_| Status::NotParsed)?;
    let opts = isolated_options();
    let tree = usvg::Tree::from_str(text, &opts).map_err(|_| Status::NotParsed)?;
    let drawn = Vec2::new(tree.size().width(), tree.size().height());
    let natural = drawn.ceil();
    if !(natural.x >= 1.0 && natural.y >= 1.0 && natural.x.is_finite() && natural.y.is_finite()) {
        return Err(Status::NoSize);
    }
    // Larger than any image is taken to be, it keeps its aspect.
    let limit = MAX_IMAGE_SIDE as f32;
    let natural = natural * (limit / natural.x).min(limit / natural.y).min(1.0);
    let natural = natural.max(Vec2::splat(1.0));
    let plan = svg_anim::analyze(text);

    let (size, max_anim_bytes) = match ask {
        Ask::Image {
            wanted,
            max_anim_bytes,
        } => (
            wanted.pixels(natural, true),
            (*max_anim_bytes).min(SVG_ANIM_MAX_BYTES),
        ),
        Ask::View { side } => {
            let max_side = if plan.is_some() {
                (*side).min(SVG_ANIM_VIEW_MAX_SIDE)
            } else {
                *side
            } as f32;
            let scale = (max_side / natural.x).min(max_side / natural.y).min(1.0);
            (
                [natural.x, natural.y].map(|own| (own * scale).ceil().clamp(1.0, max_side) as u32),
                SVG_ANIM_MAX_BYTES,
            )
        }
        Ask::Font { .. } => return Err(Status::Corrupt),
    };

    let render_tree = |t: &usvg::Tree| -> Result<Vec<u8>, Status> {
        let mut pixmap = tiny_skia::Pixmap::new(size[0], size[1]).ok_or(Status::NoSize)?;
        resvg::render(
            t,
            tiny_skia::Transform::from_scale(size[0] as f32 / drawn.x, size[1] as f32 / drawn.y),
            &mut pixmap.as_mut(),
        );
        Ok(pixmap.take())
    };

    let Some(plan) = plan else {
        let pixels = render_tree(&tree)?;
        return Ok(Answer {
            natural,
            size,
            family: None,
            style: None,
            repeat: RepeatCount::Finite(1),
            frames: vec![(DEFAULT_FRAME_DELAY_MS, pixels)],
        });
    };

    let frame_bytes = u64::from(size[0])
        .saturating_mul(u64::from(size[1]))
        .saturating_mul(4);
    let max_frames = max_anim_bytes
        .checked_div(frame_bytes)
        .map_or(1, |n| n.min(u64::from(SVG_ANIM_MAX_FRAMES)) as usize);
    if max_frames < 2 {
        let pixels = render_tree(&tree)?;
        return Ok(Answer {
            natural,
            size,
            family: None,
            style: None,
            repeat: RepeatCount::Finite(1),
            frames: vec![(DEFAULT_FRAME_DELAY_MS, pixels)],
        });
    }

    let started = Instant::now();
    let frame0_xml = plan.render_at(0.0);
    let frame0_pixels = match frame0_xml
        .as_deref()
        .and_then(|xml| usvg::Tree::from_str(xml, &opts).ok())
    {
        Some(t0) => render_tree(&t0)?,
        None => render_tree(&tree)?,
    };
    let frame0_cost = started.elapsed().max(Duration::from_millis(1));
    let time_cap_frames =
        (SVG_ANIM_TIME_BUDGET.as_nanos() / frame0_cost.as_nanos()).max(1) as usize;
    let target_frames = max_frames.min(time_cap_frames);
    if target_frames < 2 {
        return Ok(Answer {
            natural,
            size,
            family: None,
            style: None,
            repeat: RepeatCount::Finite(1),
            frames: vec![(DEFAULT_FRAME_DELAY_MS, frame0_pixels)],
        });
    }

    let samples = plan.sample_times(target_frames);
    let mut frames = Vec::with_capacity(samples.len());
    frames.push((samples[0].1, frame0_pixels));
    for &(time_s, delay_ms) in &samples[1..] {
        if started.elapsed() >= SVG_ANIM_TIME_BUDGET {
            break;
        }
        let Some(xml) = plan.render_at(time_s) else {
            break;
        };
        let Ok(ftree) = usvg::Tree::from_str(&xml, &opts) else {
            break;
        };
        let Ok(pixels) = render_tree(&ftree) else {
            break;
        };
        frames.push((delay_ms, pixels));
    }

    let repeat = if frames.len() <= 1 {
        RepeatCount::Finite(1)
    } else {
        plan.repeat()
    };
    Ok(Answer {
        natural,
        size,
        family: None,
        style: None,
        repeat,
        frames,
    })
}

// ── Fonts ───────────────────────────────────────────────────────────────────

/// Space between the lines of the sample, in points.
const SAMPLE_GAP: f32 = 6.0;

/// Draws the sample lines of a font, wrapped, one below the other.
fn draw_font(
    bytes: Vec<u8>,
    format: FontFormat,
    width: u32,
    scale: f32,
    side: u32,
) -> Result<Answer, Status> {
    let font = unpack(bytes, format)?;
    let side = side.clamp(1, FONT_MAX_SIDE);
    let width = width.clamp(1, side);
    let tallest = (FONT_MAX_BYTES / 4 / u64::from(width)) as u32;
    let tallest = tallest.min(side);
    let mut canvas = Canvas::new(width);

    let mut options = Visuals::dark().text_options;
    options.max_texture_side = 2048;
    let definitions = FontDefinitions {
        font_data: BTreeMap::from([(
            "sample".to_owned(),
            Arc::new(FontData::from_owned(font.sfnt)),
        )]),
        families: BTreeMap::from([
            (FontFamily::Proportional, vec!["sample".to_owned()]),
            (FontFamily::Monospace, vec!["sample".to_owned()]),
        ]),
    };
    let mut fonts = Fonts::new(options, definitions);
    let mut top = 0.0_f32;
    for sample in font_samples() {
        // Nothing below the bound is laid out.
        if top * scale >= tallest as f32 {
            break;
        }
        let job = LayoutJob::simple(
            sample.text.to_owned(),
            FontId::new(sample.size, FontFamily::Proportional),
            theme::TEXT_PRIMARY,
            width as f32 / scale,
        );
        let galley = fonts.with_pixels_per_point(scale).layout_job(job);
        let atlas = fonts.texture_atlas().image();
        let pixel = |points: f32| (points * scale).round() as i64;
        for row in &galley.rows {
            for glyph in &row.row.glyphs {
                if glyph.uv_rect.is_nothing() {
                    continue;
                }
                let at = row.pos.to_vec2() + glyph.pos.to_vec2() + glyph.uv_rect.offset;
                canvas.glyph(
                    (pixel(at.x), pixel(top) + pixel(at.y)),
                    atlas,
                    glyph.uv_rect.min,
                    glyph.uv_rect.max,
                    (!glyph.is_color).then_some(theme::TEXT_PRIMARY),
                    tallest,
                );
            }
        }
        top += galley.size().y.max(0.0) + SAMPLE_GAP;
    }
    let height = ((top - SAMPLE_GAP) * scale)
        .ceil()
        .clamp(1.0, tallest as f32) as u32;
    Ok(Answer {
        natural: Vec2::new(width as f32, height as f32),
        size: [width, height],
        family: font.family,
        style: font.style,
        repeat: RepeatCount::Finite(1),
        frames: vec![(DEFAULT_FRAME_DELAY_MS, canvas.pixels(height))],
    })
}

/// Checks and unpacks a font and reads its names.
fn unpack(bytes: Vec<u8>, format: FontFormat) -> Result<DecodedFont, Status> {
    let file = MediaFile {
        path: std::path::PathBuf::new(),
        kind: MediaKind::Font(format),
        size: bytes.len() as u64,
        bytes,
    };
    match decode(file) {
        MediaOutcome::Ready(item) => match item.content {
            Decoded::Font(font) => Ok(font),
            _ => Err(Status::Corrupt),
        },
        MediaOutcome::Failed(_) => Err(Status::Corrupt),
    }
}

/// A picture that grows downward as glyphs are put on it.
struct Canvas {
    width: u32,
    rows: Vec<[u8; 4]>,
}

impl Canvas {
    const fn new(width: u32) -> Self {
        Self {
            width,
            rows: Vec::new(),
        }
    }

    /// Puts the glyph between `min` and `max` of the atlas at `at`, in `tint`
    /// or its own colors, above `tallest`.
    fn glyph(
        &mut self,
        at: (i64, i64),
        atlas: &eframe::egui::ColorImage,
        min: [u16; 2],
        max: [u16; 2],
        tint: Option<Color32>,
        tallest: u32,
    ) {
        for (down, y) in (min[1]..max[1]).enumerate() {
            let to_y = at.1 + down as i64;
            if to_y < 0 || to_y >= i64::from(tallest) {
                continue;
            }
            let end = (to_y as usize + 1) * self.width as usize;
            if self.rows.len() < end {
                self.rows.resize(end, [0; 4]);
            }
            for (across, x) in (min[0]..max[0]).enumerate() {
                let to_x = at.0 + across as i64;
                if to_x < 0 || to_x >= i64::from(self.width) {
                    continue;
                }
                let covered = atlas[(usize::from(x), usize::from(y))];
                let color = tint.map_or(covered, |tint| {
                    let channel =
                        |own: u8, tint: u8| ((u16::from(own) * u16::from(tint) + 127) / 255) as u8;
                    let (own, tint) = (covered.to_array(), tint.to_array());
                    Color32::from_rgba_premultiplied(
                        channel(own[0], tint[0]),
                        channel(own[1], tint[1]),
                        channel(own[2], tint[2]),
                        channel(own[3], tint[3]),
                    )
                });
                let pixel = &mut self.rows[to_y as usize * self.width as usize + to_x as usize];
                let over = color.to_array();
                for (below, above) in pixel.iter_mut().zip(over) {
                    let left = u16::from(*below) * (255 - u16::from(over[3])) + 127;
                    *below = above.saturating_add((left / 255) as u8);
                }
            }
        }
    }

    /// The picture, `height` rows of it.
    fn pixels(mut self, height: u32) -> Vec<u8> {
        self.rows
            .resize(height as usize * self.width as usize, [0; 4]);
        self.rows.into_flattened()
    }
}
