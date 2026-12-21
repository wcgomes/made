//! The drawing process: what it does with the one request it gets.
//!
//! This is the only place of Made that parses and draws an SVG or a font a
//! file or a document brought. It runs on one thread with a large stack, under
//! the limits `made_platform::render_child` sets, and it ends with its answer:
//! nothing here has to bound what a file can ask for. What it must not do is
//! reach outside the file: an SVG resolves no reference but data embedded in
//! it, and its text is drawn with the bundled faces only.

use std::collections::BTreeMap;
use std::io::Write;
use std::sync::mpsc::Receiver;
use std::sync::Arc;

use eframe::egui::epaint::text::{FontData, FontDefinitions, Fonts, LayoutJob};
use eframe::egui::{Color32, FontFamily, FontId, Vec2, Visuals};
use made_explorer::media::decode::{
    decode, Decoded, DecodedFont, MediaOutcome, RepeatCount, DEFAULT_FRAME_DELAY_MS,
};
use made_explorer::media::{FontFormat, MediaFile, MediaKind, MAX_IMAGE_SIDE};
use made_platform::render_child::StreamGuard;
use resvg::{tiny_skia, usvg};

use super::{
    hello, read_request, read_stream_command, svg_anim, write_answer, write_stream_frame, Answer,
    Ask, Mode, Request, Status, StreamCommand, FONT_MAX_BYTES, FONT_MAX_SIDE, LIMITS,
    STREAM_CHILD_IDLE,
};
use crate::media_view::font_samples;
use crate::theme;

/// Runs the drawing process and ends it.
pub fn run() -> ! {
    made_platform::render_child::serve_stream(
        &hello(),
        LIMITS,
        STREAM_CHILD_IDLE,
        |input| read_request(input).ok(),
        read_stream_command,
        |request, commands, guard, output| draw_session(request, commands, guard, output),
    )
}

fn draw_session(
    request: Request,
    commands: &Receiver<StreamCommand>,
    guard: &StreamGuard,
    output: &mut dyn Write,
) -> std::io::Result<()> {
    let Request { ask, mode, bytes } = request;
    match ask {
        Ask::Font {
            format,
            width,
            scale,
            side,
        } => write_answer(output, draw_font(bytes, format, width, scale, side)),
        Ask::Image { .. } | Ask::View { .. } => {
            draw_svg_session(&bytes, &ask, mode, commands, guard, output)
        }
    }
}

// ── SVG ─────────────────────────────────────────────────────────────────────

/// Family of the bundled SVG text faces.
const SVG_FONT_FAMILY: &str = "DejaVu Sans";
/// Family of the bundled SVG monospace face (already embedded for the terminal).
const SVG_MONO_FONT_FAMILY: &str = "DejaVu Sans Mono";

/// The font database of SVG text: the embedded DejaVu faces and nothing else.
/// `usvg` is built without `system-fonts` and `memmap-fonts`, so its database
/// can hold only bytes handed to it; no operating-system or workspace font is
/// ever read, and a font reference inside an SVG resolves to nothing.
fn svg_fonts() -> usvg::fontdb::Database {
    let mut database = usvg::fontdb::Database::new();
    for (_, bytes) in crate::render::SVG_FONT_FACES {
        database.load_font_data(bytes.to_vec());
    }
    // Reuse the already-bundled monospace face so `monospace` SVGs align cleanly.
    database.load_font_data(crate::render::TERMINAL_FACES[0].1.to_vec());
    // Generic families draw strictly with the bundled faces.
    database.set_serif_family(SVG_FONT_FAMILY);
    database.set_sans_serif_family(SVG_FONT_FAMILY);
    database.set_cursive_family(SVG_FONT_FAMILY);
    database.set_fantasy_family(SVG_FONT_FAMILY);
    database.set_monospace_family(SVG_MONO_FONT_FAMILY);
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

fn draw_svg_session(
    bytes: &[u8],
    ask: &Ask,
    mode: Mode,
    commands: &Receiver<StreamCommand>,
    guard: &StreamGuard,
    output: &mut dyn Write,
) -> std::io::Result<()> {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return write_answer(output, Err(Status::NotParsed));
    };
    let opts = isolated_options();
    let Ok(tree) = usvg::Tree::from_str(text, &opts) else {
        return write_answer(output, Err(Status::NotParsed));
    };
    let drawn = Vec2::new(tree.size().width(), tree.size().height());
    let natural = drawn.ceil();
    if !(natural.x >= 1.0 && natural.y >= 1.0 && natural.x.is_finite() && natural.y.is_finite()) {
        return write_answer(output, Err(Status::NoSize));
    }
    // Larger than any image is taken to be, it keeps its aspect.
    let limit = MAX_IMAGE_SIDE as f32;
    let natural = natural * (limit / natural.x).min(limit / natural.y).min(1.0);
    let natural = natural.max(Vec2::splat(1.0));
    let size = match ask {
        Ask::Image { wanted, .. } => wanted.pixels(natural, true),
        Ask::View { side } => {
            let max_side = *side as f32;
            let scale = (max_side / natural.x).min(max_side / natural.y).min(1.0);
            [natural.x, natural.y].map(|own| (own * scale).ceil().clamp(1.0, max_side) as u32)
        }
        Ask::Font { .. } => return write_answer(output, Err(Status::Corrupt)),
    };
    let Some(mut pixmap) = tiny_skia::Pixmap::new(size[0], size[1]) else {
        return write_answer(output, Err(Status::NoSize));
    };
    let transform =
        tiny_skia::Transform::from_scale(size[0] as f32 / drawn.x, size[1] as f32 / drawn.y);

    let plan = svg_anim::analyze(text);
    let Some(plan) = plan else {
        resvg::render(&tree, transform, &mut pixmap.as_mut());
        return write_answer(
            output,
            Ok(Answer {
                natural,
                size,
                family: None,
                style: None,
                repeat: RepeatCount::Finite(1),
                duration_s: 0.0,
                animated: false,
                next_delay_ms: DEFAULT_FRAME_DELAY_MS,
                pixels: pixmap.take(),
            }),
        );
    };

    let Some(doc) = svg_anim::parse_svg_doc(text) else {
        resvg::render(&tree, transform, &mut pixmap.as_mut());
        return write_answer(
            output,
            Ok(Answer {
                natural,
                size,
                family: None,
                style: None,
                repeat: RepeatCount::Finite(1),
                duration_s: 0.0,
                animated: false,
                next_delay_ms: DEFAULT_FRAME_DELAY_MS,
                pixels: pixmap.take(),
            }),
        );
    };

    let mut xml_buf = String::with_capacity(text.len() + 256);
    plan.render_at_doc(&doc, 0.0, &mut xml_buf);
    if let Ok(t0) = usvg::Tree::from_str(&xml_buf, &opts) {
        resvg::render(&t0, transform, &mut pixmap.as_mut());
    } else {
        resvg::render(&tree, transform, &mut pixmap.as_mut());
    }
    let next_delay_ms =
        (plan.next_change_delay_s(0.0, svg_anim::STREAM_CONTINUOUS_STEP_S) * 1000.0).round() as u32;
    let stream_open = mode == Mode::Stream;
    write_answer(
        output,
        Ok(Answer {
            natural,
            size,
            family: None,
            style: None,
            repeat: plan.repeat(),
            duration_s: plan.duration_s(),
            animated: stream_open,
            next_delay_ms: next_delay_ms.clamp(16, 1000),
            pixels: pixmap.data().to_vec(),
        }),
    )?;
    if !stream_open {
        return Ok(());
    }

    guard.end_frame();
    while let Ok(cmd) = commands.recv() {
        match cmd {
            StreamCommand::Close => return Ok(()),
            StreamCommand::Frame { time_s } => {
                guard.begin_frame();
                let clamped = time_s.clamp(0.0, plan.duration_s());
                plan.render_at_doc(&doc, clamped, &mut xml_buf);
                pixmap.fill(tiny_skia::Color::TRANSPARENT);
                if let Ok(frame_tree) = usvg::Tree::from_str(&xml_buf, &opts) {
                    resvg::render(&frame_tree, transform, &mut pixmap.as_mut());
                } else {
                    resvg::render(&tree, transform, &mut pixmap.as_mut());
                }
                let next_ms = (plan
                    .next_change_delay_s(clamped, svg_anim::STREAM_CONTINUOUS_STEP_S)
                    * 1000.0)
                    .round() as u32;
                write_stream_frame(output, next_ms.clamp(16, 1000), pixmap.data())?;
                guard.end_frame();
            }
        }
    }
    Ok(())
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
        duration_s: 0.0,
        animated: false,
        next_delay_ms: DEFAULT_FRAME_DELAY_MS,
        pixels: canvas.pixels(height),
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
