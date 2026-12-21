//! Image, SVG and font view: the view model and its egui painting.
//!
//! [`MediaView`] owns one media file shown in the file view. Decoding runs on a
//! worker thread through `made_explorer::media`; the UI thread polls the result.
//! The view model is plain data (sizes, meta line, font samples, SVG mode and
//! unsaved state) so every rule is testable without a window; [`MediaView::ui`]
//! only paints that state.
//!
//! * Raster images are shown at their natural size when they fit and scaled
//!   down to fit otherwise, aspect ratio kept, and are never scaled up.
//! * A font is shown as the picture of a sample, drawn at the width and scale of
//!   the view. Its file is read and laid out only by a process of its own
//!   ([`crate::isolated_render`]): it is never installed with the operating
//!   system and never added to a font of the app.
//! * An SVG is drawn by a process of its own too, which resolves no external
//!   reference: no script runs, no network request is made and no file other
//!   than the SVG itself is read. Data embedded in the SVG may be used. The
//!   unsaved state belongs to the SVG source, not to the view mode.
//!
//! The Source mode of an SVG is an editor owned by the file view; [`MediaView::ui`]
//! reports it through [`MediaUiOutput::source_requested`] instead of drawing it.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions, Vec2};
use made_explorer::media::decode::{
    Decoded, FailureKind, FontFile, MediaFailure, MediaItem, MediaOutcome, MediaTask, RepeatCount,
};
use made_explorer::media::{
    FontFormat, ImageFormat, MediaFile, MediaKind, MediaLoader, MEDIA_SIZE_LIMIT,
};

use crate::animation::{AnimationFrame, AnimationPlayer};
use crate::isolated_render::{Ask, DrawError, Picture, ViewDrawing, FONT_MAX_SIDE, SVG_MAX_SIDE};
use crate::theme;

/// Longest side of the bitmap an SVG is rendered to, in pixels.
pub const SVG_RENDER_MAX_SIDE: u32 = SVG_MAX_SIDE;

/// Longest side of a texture uploaded to the GPU, in pixels. Larger images are
/// reduced before upload; the wgpu default limit is 8192.
pub const TEXTURE_MAX_SIDE: u32 = 4096;

/// Sizes, in points, at which each font sample text is shown.
pub const FONT_SAMPLE_SIZES: [f32; 3] = [14.0, 24.0, 36.0];

/// Uppercase Latin alphabet sample.
pub const SAMPLE_UPPERCASE: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZ";
/// Lowercase Latin alphabet sample.
pub const SAMPLE_LOWERCASE: &str = "abcdefghijklmnopqrstuvwxyz";
/// Digits with common punctuation sample.
pub const SAMPLE_DIGITS: &str = "0123456789 .,;:!?'\"()[]{}-_/@#&%";
/// Pangram sample.
pub const SAMPLE_PANGRAM: &str = "The quick brown fox jumps over the lazy dog.";

const META_SEPARATOR: &str = " \u{b7} ";

/// One line of a font sample.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FontSample {
    /// The text drawn in the font.
    pub text: &'static str,
    /// The font size in points.
    pub size: f32,
}

/// Returns the size an image is drawn at: its natural size when it fits in
/// `available`, otherwise scaled down to fit with the aspect ratio kept. An
/// image is never scaled up.
#[must_use]
pub fn fit_size(natural: (f32, f32), available: (f32, f32)) -> (f32, f32) {
    let (width, height) = natural;
    let available = (available.0.max(1.0), available.1.max(1.0));
    if width <= available.0 && height <= available.1 {
        return natural;
    }
    let scale = (available.0 / width).min(available.1 / height);
    (width * scale, height * scale)
}

/// Reduces straight RGBA8 pixels by an integer box filter so neither side
/// exceeds `max_side`. Images already within the bound are returned unchanged.
#[must_use]
pub fn reduce_for_texture(
    rgba: &[u8],
    width: u32,
    height: u32,
    max_side: u32,
) -> (Vec<u8>, u32, u32) {
    let factor = width.max(height).div_ceil(max_side.max(1)).max(1);
    if factor == 1 {
        return (rgba.to_vec(), width, height);
    }
    let (out_width, out_height) = (width.div_ceil(factor), height.div_ceil(factor));
    let mut out = Vec::with_capacity(out_width as usize * out_height as usize * 4);
    for out_y in 0..out_height {
        for out_x in 0..out_width {
            let mut sum = [0_u32; 4];
            let mut count = 0_u32;
            for y in out_y * factor..((out_y + 1) * factor).min(height) {
                for x in out_x * factor..((out_x + 1) * factor).min(width) {
                    let at = (y as usize * width as usize + x as usize) * 4;
                    for (total, value) in sum.iter_mut().zip(&rgba[at..at + 4]) {
                        *total += u32::from(*value);
                    }
                    count += 1;
                }
            }
            out.extend(sum.map(|total| (total / count) as u8));
        }
    }
    (out, out_width, out_height)
}

/// A rendered SVG as premultiplied RGBA8 pixels (with optional animation frames).
#[derive(Clone, PartialEq)]
pub struct SvgImage {
    /// Width of the bitmap in pixels.
    pub width: u32,
    /// Height of the bitmap in pixels.
    pub height: u32,
    /// The SVG's own width in user units, before any reduction to the render bound.
    pub natural_width: u32,
    /// The SVG's own height in user units, before any reduction to the render bound.
    pub natural_height: u32,
    pixels: Arc<ColorImage>,
    delay_ms: u32,
    extra_frames: Vec<(Arc<ColorImage>, u32)>,
    repeat: RepeatCount,
}

impl SvgImage {
    /// `width * height * 4` bytes, premultiplied.
    #[must_use]
    pub fn rgba(&self) -> &[u8] {
        self.pixels.as_raw()
    }

    /// `true` when the SVG produced more than one animation frame.
    #[must_use]
    pub fn is_animated(&self) -> bool {
        !self.extra_frames.is_empty()
    }

    /// Number of rendered frames (at least 1).
    #[must_use]
    pub fn frame_count(&self) -> usize {
        1 + self.extra_frames.len()
    }
}

impl std::fmt::Debug for SvgImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SvgImage")
            .field("width", &self.width)
            .field("height", &self.height)
            .finish_non_exhaustive()
    }
}

/// Renders SVG source to pixels without reaching outside the source. It is
/// drawn by a process of its own, which this one waits for.
///
/// # Errors
///
/// Returns a short, plain-words reason when the source does not parse, has no
/// drawable size, takes too much to draw, or cannot be drawn.
pub fn render_svg(source: &str) -> Result<SvgImage, String> {
    SvgContent::new(source.to_owned(), false).render().clone()
}

/// What an SVG shows in place of its drawing.
fn svg_message(error: DrawError) -> String {
    let reason = match error {
        DrawError::NotParsed | DrawError::Corrupt => "its markup is not valid",
        DrawError::NoSize => "it has no drawable size",
        DrawError::TooComplex => "it is nested too deeply or takes too much to draw",
        other => not_drawn(other),
    };
    format!("This SVG could not be rendered: {reason}.")
}

/// Why nothing was drawn, when that is not the file's fault.
const fn not_drawn(error: DrawError) -> &'static str {
    match error {
        DrawError::Replaced => "Made was replaced and has to be restarted to show it",
        DrawError::Unavailable => "the process that draws it cannot be started",
        DrawError::Stopped => "the process that draws it ended",
        _ => "the drawing cannot be used",
    }
}

/// Which face of an SVG is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SvgMode {
    /// The rendered image, the default.
    #[default]
    Rendered,
    /// The source text as a document.
    Source,
}

/// An SVG: its source, saved state, mode and cached rendering.
pub struct SvgContent {
    source: String,
    saved: String,
    editable: bool,
    mode: SvgMode,
    revision: u64,
    rendered: Option<(u64, Result<SvgImage, String>)>,
    /// The drawing of one revision, until it is done.
    drawing: Option<(u64, ViewDrawing)>,
    animation: Option<AnimationPlayer>,
    texture: Option<(u64, TextureHandle)>,
    /// How many times the source was rasterized.
    renders: u64,
}

impl std::fmt::Debug for SvgContent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SvgContent")
            .field("mode", &self.mode)
            .field("dirty", &self.is_dirty())
            .field("editable", &self.editable)
            .finish_non_exhaustive()
    }
}

impl SvgContent {
    fn new(source: String, editable: bool) -> Self {
        Self {
            saved: source.clone(),
            source,
            editable,
            mode: SvgMode::Rendered,
            revision: 0,
            rendered: None,
            drawing: None,
            animation: None,
            texture: None,
            renders: 0,
        }
    }

    /// The face currently shown.
    #[must_use]
    pub const fn mode(&self) -> SvgMode {
        self.mode
    }

    /// Switches face. Source is ignored for an SVG above the text size limit,
    /// which has no document to edit.
    pub fn set_mode(&mut self, mode: SvgMode) {
        if mode == SvgMode::Source && !self.editable {
            return;
        }
        self.mode = mode;
    }

    /// `true` when the source can be shown and edited as a document.
    #[must_use]
    pub const fn source_available(&self) -> bool {
        self.editable
    }

    /// The current source, including unsaved edits.
    #[must_use]
    pub fn source(&self) -> &str {
        &self.source
    }

    /// Replaces the source with an edit. The rendering follows it; the file on
    /// disk is untouched until the document is saved.
    pub fn set_source(&mut self, source: impl Into<String>) {
        let source = source.into();
        if source != self.source {
            self.source = source;
            self.revision += 1;
        }
    }

    /// `true` while the source differs from what was last loaded or saved.
    #[must_use]
    pub fn is_dirty(&self) -> bool {
        self.source != self.saved
    }

    /// Records the current source as saved.
    pub fn mark_saved(&mut self) {
        self.saved.clone_from(&self.source);
    }

    /// Whether the current source is drawn, or refused.
    fn is_current(&self) -> bool {
        matches!(&self.rendered, Some((revision, _)) if *revision == self.revision)
    }

    /// Has the current source drawn, and takes what was drawn. A drawing of an
    /// older source is ended, and one that was ended while the view was hidden
    /// is done again.
    fn draw(&mut self, ctx: Option<&egui::Context>) {
        if self.is_current() {
            return;
        }
        let revision = self.revision;
        if let Some(result) = self
            .drawing
            .as_ref()
            .filter(|(drawn, _)| *drawn == revision)
            .and_then(|(_, drawing)| drawing.poll())
        {
            self.accept(result);
            if self.is_current() {
                return;
            }
        }
        match &self.drawing {
            Some((drawn, drawing)) if *drawn == revision => drawing.renew(ctx),
            _ => {
                let bytes = Arc::new(self.source.clone().into_bytes());
                let ask = Ask::View { side: SVG_MAX_SIDE };
                // The one it replaces ends first.
                self.drawing = None;
                self.drawing = Some((revision, ViewDrawing::start(ask, bytes, ctx)));
                self.renders += 1;
            }
        }
    }

    fn accept(&mut self, result: Result<Picture, DrawError>) {
        self.drawing = None;
        let (drawn, animation) = match result {
            Err(DrawError::Lapsed | DrawError::Cancelled) => return,
            Err(error) => (Err(svg_message(error)), None),
            Ok(picture) => {
                let [width, height] = picture.image.size.map(|side| side as u32);
                let first = Arc::new(picture.image);
                let extra_frames: Vec<(Arc<ColorImage>, u32)> = picture
                    .extra_frames
                    .into_iter()
                    .map(|(img, d)| (Arc::new(img), d))
                    .collect();
                let animation = if extra_frames.is_empty() {
                    None
                } else {
                    let mut frames = Vec::with_capacity(1 + extra_frames.len());
                    frames.push(AnimationFrame::new(Arc::clone(&first), picture.delay_ms));
                    for (img, delay_ms) in &extra_frames {
                        frames.push(AnimationFrame::new(Arc::clone(img), *delay_ms));
                    }
                    Some(AnimationPlayer::new(frames, picture.repeat))
                };
                (
                    Ok(SvgImage {
                        width,
                        height,
                        natural_width: picture.natural.x as u32,
                        natural_height: picture.natural.y as u32,
                        // Shared with the texture: nothing is copied here.
                        pixels: first,
                        delay_ms: picture.delay_ms,
                        extra_frames,
                        repeat: picture.repeat,
                    }),
                    animation,
                )
            }
        };
        self.rendered = Some((self.revision, drawn));
        self.animation = animation;
        self.texture = None;
    }

    /// `true` when the rendered SVG has multiple animation frames.
    #[must_use]
    pub const fn is_animated(&self) -> bool {
        self.animation.is_some()
    }

    /// Number of rendered frames for the current revision, or `None` if not drawn.
    #[must_use]
    pub fn frame_count(&self) -> Option<usize> {
        match &self.rendered {
            Some((revision, Ok(image))) if *revision == self.revision => Some(image.frame_count()),
            _ => None,
        }
    }

    /// Current displayed frame index for the rendered SVG, or `None` if not drawn.
    #[must_use]
    pub fn current_frame(&self) -> Option<usize> {
        match &self.rendered {
            Some((revision, Ok(_))) if *revision == self.revision => Some(
                self.animation
                    .as_ref()
                    .map_or(0, AnimationPlayer::current_frame),
            ),
            _ => None,
        }
    }

    /// Renders the current source, reusing the last rendering while the source
    /// is unchanged. This waits for the drawing; the view does not.
    pub fn render(&mut self) -> &Result<SvgImage, String> {
        while !self.is_current() {
            self.draw(None);
            if let Some(result) = self.drawing.as_ref().map(|(_, drawing)| drawing.wait()) {
                self.accept(result);
            }
        }
        &self
            .rendered
            .as_ref()
            .unwrap_or_else(|| unreachable!("rendered was just filled"))
            .1
    }

    /// How many times the source was rasterized. Showing the source never does.
    #[must_use]
    pub const fn render_count(&self) -> u64 {
        self.renders
    }

    /// The size the source declares, in pixels, once it is drawn.
    fn drawn_size(&self) -> Option<(u32, u32)> {
        match &self.rendered {
            Some((revision, Ok(image))) if *revision == self.revision => {
                Some((image.natural_width, image.natural_height))
            }
            _ => None,
        }
    }

    /// The size the source declares, in pixels. `None` when it does not
    /// render. This waits for the drawing; the view does not.
    pub fn natural_size(&mut self) -> Option<(u32, u32)> {
        self.render();
        self.drawn_size()
    }

    /// The reason the current source does not render, when it does not.
    pub fn render_error(&mut self) -> Option<&str> {
        self.render().as_ref().err().map(String::as_str)
    }
}

/// A decoded raster image.
pub struct ImageContent {
    format: ImageFormat,
    width: u32,
    height: u32,
    rgba: Vec<u8>,
    animation: Option<AnimationPlayer>,
    texture: Option<TextureHandle>,
}

impl std::fmt::Debug for ImageContent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImageContent")
            .field("format", &self.format)
            .field("width", &self.width)
            .field("height", &self.height)
            .field("frames", &self.frame_count())
            .finish_non_exhaustive()
    }
}

impl ImageContent {
    /// The format the content was verified to be.
    #[must_use]
    pub const fn format(&self) -> ImageFormat {
        self.format
    }

    /// Width in pixels.
    #[must_use]
    pub const fn width(&self) -> u32 {
        self.width
    }

    /// Height in pixels.
    #[must_use]
    pub const fn height(&self) -> u32 {
        self.height
    }

    /// `true` when the image has more than one frame.
    #[must_use]
    pub const fn is_animated(&self) -> bool {
        self.animation.is_some()
    }

    /// Total number of retained frames (at least 1).
    #[must_use]
    pub fn frame_count(&self) -> usize {
        self.animation
            .as_ref()
            .map_or(1, AnimationPlayer::frame_count)
    }

    /// Zero-based index of the currently displayed frame.
    #[must_use]
    pub fn current_frame(&self) -> usize {
        self.animation
            .as_ref()
            .map_or(0, AnimationPlayer::current_frame)
    }

    /// `true` when an animated image finished its finite repeat count.
    #[must_use]
    pub fn is_animation_finished(&self) -> bool {
        self.animation
            .as_ref()
            .is_some_and(AnimationPlayer::is_finished)
    }

    /// The size to draw at in `available` points.
    #[must_use]
    pub fn display_size(&self, available: (f32, f32)) -> (f32, f32) {
        fit_size((self.width as f32, self.height as f32), available)
    }
}

/// The sample lines of a font: each text at each of [`FONT_SAMPLE_SIZES`].
#[must_use]
pub fn font_samples() -> Vec<FontSample> {
    [
        SAMPLE_UPPERCASE,
        SAMPLE_LOWERCASE,
        SAMPLE_DIGITS,
        SAMPLE_PANGRAM,
    ]
    .into_iter()
    .flat_map(|text| {
        FONT_SAMPLE_SIZES
            .into_iter()
            .map(move |size| FontSample { text, size })
    })
    .collect()
}

/// How long a change of the width or the scale waits before the sample of a
/// font is drawn again.
const FONT_REDRAW_DELAY: Duration = Duration::from_millis(150);

/// The size a font sample is drawn at.
#[derive(Debug, Clone, Copy, PartialEq)]
struct SampleSize {
    /// Its width, in pixels.
    width: u32,
    /// Pixels per point.
    scale: f32,
    /// Its longest side, in pixels.
    side: u32,
}

impl SampleSize {
    /// The size of a sample in a view `width` points wide. A view wider than
    /// the bound is drawn at the bound.
    fn of(ctx: &egui::Context, width: f32) -> Self {
        let width = width.max(1.0);
        let most = ctx.input(|input| input.max_texture_side) as u32;
        let side = FONT_MAX_SIDE.min(most.max(1));
        let scale = ctx.pixels_per_point().min(side as f32 / width);
        Self {
            width: ((width * scale).floor() as u32).clamp(1, side),
            scale,
            side,
        }
    }
}

/// The drawn sample of a font.
struct Sample {
    drawn: SampleSize,
    /// Its size in pixels.
    size: [u32; 2],
    /// Its pixels until they are uploaded.
    upload: Option<ColorImage>,
    texture: Option<TextureHandle>,
}

/// A font file shown as a sample, which a process of its own draws: nothing of
/// the file is read here.
pub struct FontContent {
    format: FontFormat,
    family: Option<String>,
    style: Option<String>,
    path: PathBuf,
    bytes: Arc<Vec<u8>>,
    sample: Option<Sample>,
    drawing: Option<(SampleSize, ViewDrawing)>,
    /// The size asked for last, and since when, unless it is for new bytes.
    asked: Option<(SampleSize, Option<Instant>)>,
    /// It could not be drawn: not tried again for these bytes.
    failed: Option<MediaFailure>,
    /// How many drawings were started.
    draws: u64,
}

impl std::fmt::Debug for FontContent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FontContent")
            .field("format", &self.format)
            .field("family", &self.family)
            .field("style", &self.style)
            .finish_non_exhaustive()
    }
}

impl FontContent {
    fn new(path: PathBuf, file: FontFile) -> Self {
        Self {
            format: file.format,
            family: None,
            style: None,
            path,
            bytes: Arc::new(file.bytes),
            sample: None,
            drawing: None,
            asked: None,
            failed: None,
            draws: 0,
        }
    }

    /// The heading: sanitized family and style names read from the font, or the
    /// file name when the font has none or was not drawn yet.
    #[must_use]
    pub fn title(&self) -> String {
        match (&self.family, &self.style) {
            (Some(family), Some(style)) => format!("{family} {style}"),
            (Some(family), None) => family.clone(),
            (None, Some(style)) => format!("{} {style}", file_name_of(&self.path)),
            (None, None) => file_name_of(&self.path),
        }
    }

    /// The sample lines: each text at each of [`FONT_SAMPLE_SIZES`].
    #[must_use]
    pub fn samples(&self) -> Vec<FontSample> {
        font_samples()
    }

    /// The container format.
    #[must_use]
    pub const fn format(&self) -> FontFormat {
        self.format
    }

    /// The pixels of the sample that is shown, and the width and scale it was
    /// drawn for. `None` until one is drawn.
    #[must_use]
    pub fn sample_size(&self) -> Option<([u32; 2], u32, f32)> {
        let sample = self.sample.as_ref()?;
        Some((sample.size, sample.drawn.width, sample.drawn.scale))
    }

    /// How many drawings were started.
    #[must_use]
    pub const fn draw_count(&self) -> u64 {
        self.draws
    }

    /// Has the sample drawn at `size`, and takes what was drawn: at once for a
    /// new file, and a moment after the last change of the size.
    fn draw(&mut self, ctx: &egui::Context, size: SampleSize) {
        if self.failed.is_some() {
            return;
        }
        if !matches!(&self.asked, Some((asked, _)) if *asked == size) {
            let first = self.asked.is_none();
            self.asked = Some((size, (!first).then(Instant::now)));
            // What is drawn for another size is not waited for.
            if self
                .drawing
                .as_ref()
                .is_some_and(|(drawn, _)| *drawn != size)
            {
                self.drawing = None;
            }
        }
        if self
            .sample
            .as_ref()
            .is_some_and(|sample| sample.drawn == size)
        {
            return;
        }
        if let Some((drawn, result)) = self
            .drawing
            .as_ref()
            .and_then(|(drawn, drawing)| Some((*drawn, drawing.poll()?)))
        {
            self.drawing = None;
            self.accept(drawn, result);
            if self
                .sample
                .as_ref()
                .is_some_and(|sample| sample.drawn == size)
                || self.failed.is_some()
            {
                ctx.request_repaint();
                return;
            }
        }
        match &self.drawing {
            Some((_, drawing)) => {
                drawing.renew(Some(ctx));
                // A drawing lapses unless a frame renews it: keep frames
                // coming while it is under way (pending work, not idle).
                ctx.request_repaint_after(crate::isolated_render::RENEWED / 2);
            }
            None => {
                let since = self.asked.and_then(|(_, since)| since);
                let waited = since.map_or(FONT_REDRAW_DELAY, |since| since.elapsed());
                if waited < FONT_REDRAW_DELAY {
                    ctx.request_repaint_after(FONT_REDRAW_DELAY - waited);
                    return;
                }
                let ask = Ask::Font {
                    format: self.format,
                    width: size.width,
                    scale: size.scale,
                    side: size.side,
                };
                let drawing = ViewDrawing::start(ask, Arc::clone(&self.bytes), Some(ctx));
                self.drawing = Some((size, drawing));
                self.draws += 1;
            }
        }
    }

    fn accept(&mut self, drawn: SampleSize, result: Result<Picture, DrawError>) {
        match result {
            // It was hidden meanwhile: drawn when it is shown again.
            Err(DrawError::Lapsed | DrawError::Cancelled) => {}
            Err(error) => {
                self.sample = None;
                self.failed = Some(self.failure(error));
            }
            Ok(picture) => {
                self.family = picture.family;
                self.style = picture.style;
                self.sample = Some(Sample {
                    drawn,
                    size: picture.image.size.map(|side| side as u32),
                    upload: Some(picture.image),
                    texture: None,
                });
            }
        }
    }

    fn failure(&self, error: DrawError) -> MediaFailure {
        let label = MediaKind::Font(self.format).label();
        let size = self.bytes.len() as u64;
        let (kind, message) = match error {
            DrawError::TooComplex => (
                FailureKind::Unsupported,
                format!("This {label} file ({size} bytes) could not be shown: it takes too much to draw."),
            ),
            DrawError::Unavailable | DrawError::Replaced | DrawError::Stopped => (
                FailureKind::Unreadable,
                format!(
                    "This {label} file ({size} bytes) could not be shown: {}.{}",
                    not_drawn(error),
                    // A restart is what helps a replaced one.
                    if error == DrawError::Replaced {
                        ""
                    } else {
                        " Try Refresh."
                    }
                ),
            ),
            _ => (
                FailureKind::Corrupt,
                format!("This {label} file ({size} bytes) could not be decoded; it may be corrupt or truncated."),
            ),
        };
        MediaFailure {
            path: self.path.clone(),
            size: Some(size),
            kind,
            message,
        }
    }
}

#[derive(Debug)]
enum Content {
    Loading,
    Image(ImageContent),
    Font(FontContent),
    Svg(SvgContent),
    Failed(MediaFailure),
}

/// What [`MediaView::ui`] needs the caller to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MediaUiOutput {
    /// An SVG is in Source mode: the caller draws the document editor.
    pub source_requested: bool,
}

/// One media file shown in the file view.
#[derive(Debug)]
pub struct MediaView {
    /// The loader of a local file; a view of bytes a remote server sent has none.
    loader: Option<MediaLoader>,
    path: PathBuf,
    size: Option<u64>,
    content: Content,
    task: Option<MediaTask>,
    /// The egui pass in which [`MediaView::prepare`] last ran.
    prepared: Option<u64>,
}

impl MediaView {
    /// Starts loading and decoding `path` on a worker thread.
    #[must_use]
    pub fn open(loader: MediaLoader, path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let task = MediaTask::spawn_with_wake(
            loader.clone(),
            path.clone(),
            crate::wake::ambient().callback(),
        );
        Self {
            loader: Some(loader),
            path,
            size: None,
            content: Content::Loading,
            task: Some(task),
            prepared: None,
        }
    }

    /// A media file whose bytes a remote server read: it is decoded here on a
    /// worker thread and no host file is opened. `state` is what the server
    /// classified; anything but `Loaded` shows the matching message.
    #[must_use]
    pub fn from_remote(
        path: impl Into<PathBuf>,
        kind: MediaKind,
        state: made_remote::protocol::MediaState,
        size: u64,
        bytes: Vec<u8>,
    ) -> Self {
        use made_remote::protocol::MediaState;
        let path = path.into();
        let (failure, message) = match state {
            MediaState::Loaded => {
                let task = MediaTask::spawn_decode_with_wake(
                    MediaFile {
                        path: path.clone(),
                        kind,
                        size,
                        bytes,
                    },
                    crate::wake::ambient().callback(),
                );
                return Self {
                    loader: None,
                    path,
                    size: None,
                    content: Content::Loading,
                    task: Some(task),
                    prepared: None,
                };
            }
            MediaState::TooLarge => (
                FailureKind::TooLarge,
                format!(
                    "File is {size} bytes; images and fonts are limited to {MEDIA_SIZE_LIMIT} bytes (16 MiB)."
                ),
            ),
            MediaState::NotMedia => (
                FailureKind::NotMedia,
                "This file is not an image, SVG or font.".to_owned(),
            ),
            MediaState::Missing => (
                FailureKind::Missing,
                "File is missing or no longer available.".to_owned(),
            ),
            MediaState::Unreadable => (
                FailureKind::Unreadable,
                "File is unreadable.".to_owned(),
            ),
            MediaState::NotRegular => (
                FailureKind::Unreadable,
                "File is unreadable: not a regular file.".to_owned(),
            ),
        };
        let failure = MediaFailure {
            path: path.clone(),
            size: matches!(state, MediaState::TooLarge).then_some(size),
            kind: failure,
            message,
        };
        Self {
            loader: None,
            path,
            size: failure.size,
            content: Content::Failed(failure),
            task: None,
            prepared: None,
        }
    }

    /// The path being shown.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The file name, for the header and as the font-name fallback.
    #[must_use]
    pub fn file_name(&self) -> String {
        file_name_of(&self.path)
    }

    /// `true` until the first load finishes.
    #[must_use]
    pub const fn is_loading(&self) -> bool {
        matches!(self.content, Content::Loading)
    }

    /// `true` while a reload runs and the previous content is still shown.
    #[must_use]
    pub const fn is_refreshing(&self) -> bool {
        self.task.is_some() && !self.is_loading()
    }

    /// Applies a finished load. Returns `true` when what is shown changed.
    pub fn poll(&mut self) -> bool {
        let Some(task) = self.task.as_mut() else {
            return false;
        };
        let Some(outcome) = task.poll() else {
            return false;
        };
        self.task = None;
        self.apply(outcome);
        true
    }

    /// Reloads the file from disk. The current content stays shown until the new
    /// one is ready. An SVG with unsaved edits is left alone: reconciling it
    /// with the file on disk belongs to the document's conflict handling.
    pub fn refresh(&mut self) {
        if self.has_unsaved_edits() {
            return;
        }
        // A view of remote bytes is refreshed by reading the server again.
        if let Some(loader) = self.loader.as_ref() {
            self.task = Some(MediaTask::spawn_with_wake(
                loader.clone(),
                self.path.clone(),
                crate::wake::ambient().callback(),
            ));
        }
    }

    fn apply(&mut self, outcome: MediaOutcome) {
        match outcome {
            MediaOutcome::Ready(item) => self.apply_item(item),
            MediaOutcome::Failed(failure) => {
                self.size = failure.size;
                self.content = Content::Failed(failure);
            }
        }
    }

    fn apply_item(&mut self, item: MediaItem) {
        let MediaItem {
            path,
            size,
            kind: _,
            content,
        } = item;
        self.size = Some(size);
        self.content = match content {
            Decoded::Image(image) => {
                let animation = if image.is_animated() {
                    let mut frames = Vec::with_capacity(image.frame_count());
                    let (rgba0, w0, h0) = reduce_for_texture(
                        &image.rgba,
                        image.width,
                        image.height,
                        TEXTURE_MAX_SIDE,
                    );
                    let color0 = Arc::new(ColorImage::from_rgba_unmultiplied(
                        [w0 as usize, h0 as usize],
                        &rgba0,
                    ));
                    frames.push(AnimationFrame::new(color0, image.delay_ms));
                    for extra in &image.extra_frames {
                        let (rgba, w, h) = reduce_for_texture(
                            &extra.rgba,
                            image.width,
                            image.height,
                            TEXTURE_MAX_SIDE,
                        );
                        let color = Arc::new(ColorImage::from_rgba_unmultiplied(
                            [w as usize, h as usize],
                            &rgba,
                        ));
                        frames.push(AnimationFrame::new(color, extra.delay_ms));
                    }
                    Some(AnimationPlayer::new(frames, image.repeat))
                } else {
                    None
                };
                Content::Image(ImageContent {
                    format: image.format,
                    width: image.width,
                    height: image.height,
                    rgba: image.rgba,
                    animation,
                    texture: None,
                })
            }
            Decoded::Svg(svg) => {
                let previous_mode = match &self.content {
                    Content::Svg(old) => old.mode,
                    _ => SvgMode::Rendered,
                };
                let mut content = SvgContent::new(svg.source, svg.editable);
                content.set_mode(previous_mode);
                Content::Svg(content)
            }
            Decoded::FontFile(file) => {
                let mut font = FontContent::new(path, file);
                // What is drawn of the same file stays shown.
                if let Content::Font(old) = &mut self.content {
                    if old.failed.is_none() && old.bytes == font.bytes {
                        font.sample = old.sample.take();
                        font.family = old.family.take();
                        font.style = old.style.take();
                    }
                }
                Content::Font(font)
            }
            // A task hands fonts over undecoded.
            Decoded::Font(_) => Content::Failed(MediaFailure {
                path,
                size: Some(size),
                kind: FailureKind::Unreadable,
                message: "The font could not be loaded.".to_owned(),
            }),
        };
    }

    /// Follows the document editor that owns an SVG's source: the rendering
    /// shows `text`, and the unsaved state is the editor's, so `clean` marks
    /// the source as saved. `file_size` is the size of the file on disk, kept
    /// for the meta line. Nothing changes for anything but an SVG.
    pub fn sync_svg_source(&mut self, text: &str, clean: bool, file_size: Option<u64>) {
        let Content::Svg(svg) = &mut self.content else {
            return;
        };
        // Called every frame: compare before allocating or copying.
        if svg.source() != text {
            svg.set_source(text);
        }
        if clean && svg.is_dirty() {
            svg.mark_saved();
        }
        if file_size.is_some() {
            self.size = file_size;
        }
    }

    /// Follows the file to a new path after the explorer renamed or moved it.
    pub fn retarget(&mut self, path: impl Into<PathBuf>) {
        self.path = path.into();
    }

    /// The media kind, once known.
    #[must_use]
    pub fn kind(&self) -> Option<MediaKind> {
        match &self.content {
            Content::Image(image) => Some(MediaKind::Image(image.format)),
            Content::Svg(_) => Some(MediaKind::Svg),
            Content::Font(font) => Some(MediaKind::Font(font.format)),
            Content::Loading | Content::Failed(_) => None,
        }
    }

    /// The meta line: format, pixel dimensions where there are any, and file size.
    /// For an SVG this waits for the drawing; the view does not.
    pub fn meta_line(&mut self) -> Option<String> {
        if let Content::Svg(svg) = &mut self.content {
            if svg.mode == SvgMode::Rendered {
                svg.render();
            }
        }
        self.meta_so_far()
    }

    /// Polls the loader and starts or takes the drawing of an SVG in `Rendered`
    /// mode, so that [`MediaView::info_line`] has the size of what is shown.
    ///
    /// A drawing is taken once per egui pass: [`MediaView::ui`] takes it itself
    /// unless this ran in the same pass, so that what the caller built from
    /// [`MediaView::info_line`] and the picture `ui` shows are one state. A
    /// drawing that lands in between is taken in the next pass, which `ui` asks
    /// for while it is pending.
    pub fn prepare(&mut self, ctx: &egui::Context) {
        self.prepared = Some(ctx.cumulative_pass_nr());
        self.poll();
        if let Content::Svg(svg) = &mut self.content {
            if svg.mode == SvgMode::Rendered {
                svg.draw(Some(ctx));
            }
        }
    }

    /// The meta line as far as it is known: the dimensions of an SVG show once
    /// it is drawn, and never beside its source. Unlike [`MediaView::meta_line`]
    /// it does not wait for a drawing.
    pub fn info_line(&self) -> Option<String> {
        self.meta_so_far()
    }

    /// The meta line, with the dimensions of an SVG once it is drawn.
    fn meta_so_far(&self) -> Option<String> {
        let size = theme::format_bytes(self.size?);
        let kind = self.kind()?;
        let dimensions = match &self.content {
            Content::Image(image) => Some((image.width, image.height)),
            // The size of a source being typed is not parsed per keystroke: it
            // is shown with the rendering, not beside the editor.
            Content::Svg(svg) if svg.mode == SvgMode::Source => None,
            Content::Svg(svg) => svg.drawn_size(),
            _ => None,
        };
        let mut parts = vec![kind.label().to_owned()];
        if let Some((width, height)) = dimensions {
            parts.push(format!("{width}\u{d7}{height}"));
        }
        parts.push(size);
        Some(parts.join(META_SEPARATOR))
    }

    /// The safe failure state, when the file cannot be shown.
    #[must_use]
    pub const fn failure(&self) -> Option<&MediaFailure> {
        match &self.content {
            Content::Failed(failure) => Some(failure),
            Content::Font(font) => font.failed.as_ref(),
            _ => None,
        }
    }

    /// The decoded image, for a raster image.
    #[must_use]
    pub const fn image(&self) -> Option<&ImageContent> {
        match &self.content {
            Content::Image(image) => Some(image),
            _ => None,
        }
    }

    /// The font, for a font file.
    #[must_use]
    pub const fn font(&self) -> Option<&FontContent> {
        match &self.content {
            Content::Font(font) => Some(font),
            _ => None,
        }
    }

    /// The SVG, for an SVG file.
    #[must_use]
    pub const fn svg(&self) -> Option<&SvgContent> {
        match &self.content {
            Content::Svg(svg) => Some(svg),
            _ => None,
        }
    }

    /// The SVG, mutably.
    pub fn svg_mut(&mut self) -> Option<&mut SvgContent> {
        match &mut self.content {
            Content::Svg(svg) => Some(svg),
            _ => None,
        }
    }

    /// `true` while an SVG's source has unsaved edits, in either mode. This is
    /// what the unsaved-changes indicator and every unsaved-edits prompt follow.
    #[must_use]
    pub fn has_unsaved_edits(&self) -> bool {
        self.svg().is_some_and(SvgContent::is_dirty)
    }

    /// `true` when the Save control and Cmd/Ctrl+S act, in Rendered and Source
    /// mode alike.
    #[must_use]
    pub fn save_available(&self) -> bool {
        self.has_unsaved_edits()
    }

    /// `true` when the header shows a Save control at all: an editable SVG only.
    /// Raster images, fonts and failure states are read-only.
    #[must_use]
    pub fn shows_save_control(&self) -> bool {
        self.svg().is_some_and(SvgContent::source_available)
    }

    /// Paints the view in `ui` and returns what the caller must do.
    ///
    /// An SVG shows no toggle and no meta line here: the file view card paints
    /// both in its one thin row, from [`MediaView::info_line`].
    pub fn ui(&mut self, ui: &mut egui::Ui) -> MediaUiOutput {
        if self.prepared != Some(ui.ctx().cumulative_pass_nr()) {
            self.prepare(ui.ctx());
        }
        let mut output = MediaUiOutput::default();
        if self.svg().is_some() {
            output.source_requested = self.svg_ui(ui);
            return output;
        }
        if let Some(meta) = self.meta_so_far() {
            ui.label(theme::micro(meta));
        }
        match &mut self.content {
            Content::Loading => {
                ui.label(theme::micro("Loading\u{2026}"));
            }
            Content::Failed(failure) => failure_ui(ui, &failure.message),
            Content::Image(image) => image_ui(ui, image),
            Content::Font(font) => font_ui(ui, font),
            Content::Svg(_) => {}
        }
        output
    }

    fn svg_ui(&mut self, ui: &mut egui::Ui) -> bool {
        let Content::Svg(svg) = &mut self.content else {
            return false;
        };
        if svg.mode == SvgMode::Source {
            return true;
        }
        let ctx = ui.ctx().clone();
        let revision = svg.revision;
        // Drawn once per revision, away from this thread: the rendering and its
        // texture are kept, and nothing is copied while the source stays as it
        // is. Until then no older drawing is shown for it.
        if !svg.is_current() {
            // Switched to just now, or still being drawn.
            ui.label(theme::micro("Rendering\u{2026}"));
            // The drawing lapses unless a frame renews it.
            ctx.request_repaint_after(crate::isolated_render::RENEWED / 2);
            return false;
        }
        let natural = match &svg.rendered {
            Some((_, Err(message))) => {
                failure_ui(ui, message);
                return false;
            }
            Some((_, Ok(image))) => {
                if svg.texture.is_none() {
                    let pixels = Arc::clone(&image.pixels);
                    let handle = ctx.load_texture("media-svg", pixels, TextureOptions::LINEAR);
                    svg.texture = Some((revision, handle));
                }
                (image.natural_width as f32, image.natural_height as f32)
            }
            None => return false,
        };
        if let Some((_, texture)) = &mut svg.texture {
            if let Some(player) = &mut svg.animation {
                player.advance(&ctx, Instant::now(), texture);
            }
            centered_texture(ui, texture, natural);
        }
        false
    }
}

fn file_name_of(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

fn failure_ui(ui: &mut egui::Ui, message: &str) {
    ui.add_space(8.0);
    ui.add(egui::Label::new(theme::body(message)).wrap());
}

fn centered_texture(ui: &mut egui::Ui, texture: &TextureHandle, natural: (f32, f32)) {
    let available = ui.available_size();
    let (width, height) = fit_size(natural, (available.x, available.y));
    ui.centered_and_justified(|ui| {
        ui.add(egui::Image::new(egui::load::SizedTexture::new(
            texture.id(),
            egui::vec2(width, height),
        )));
    });
}

fn image_ui(ui: &mut egui::Ui, image: &mut ImageContent) {
    if image.texture.is_none() {
        let color = if let Some(player) = &image.animation {
            player.first_image()
        } else {
            let (rgba, width, height) =
                reduce_for_texture(&image.rgba, image.width, image.height, TEXTURE_MAX_SIDE);
            Arc::new(ColorImage::from_rgba_unmultiplied(
                [width as usize, height as usize],
                &rgba,
            ))
        };
        image.texture = Some(
            ui.ctx()
                .load_texture("media-image", color, TextureOptions::LINEAR),
        );
    }
    if let Some(texture) = &mut image.texture {
        if let Some(player) = &mut image.animation {
            player.advance(ui.ctx(), Instant::now(), texture);
        }
        centered_texture(ui, texture, (image.width as f32, image.height as f32));
    }
}

fn font_ui(ui: &mut egui::Ui, font: &mut FontContent) {
    if let Some(failure) = &font.failed {
        failure_ui(ui, &failure.message);
        return;
    }
    ui.add_space(8.0);
    ui.label(theme::body(font.title()).strong());
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let width = ui.available_width();
            font.draw(ui.ctx(), SampleSize::of(ui.ctx(), width));
            let Some(sample) = &mut font.sample else {
                ui.label(theme::micro("Rendering\u{2026}"));
                return;
            };
            if let Some(pixels) = sample.upload.take() {
                let texture = ui
                    .ctx()
                    .load_texture("media-font", pixels, TextureOptions::LINEAR);
                sample.texture = Some(texture);
            }
            let Some(texture) = &sample.texture else {
                return;
            };
            // Drawn for the view as it is, one pixel is one pixel. Drawn for
            // another width, or narrower than a very wide view, it is scaled.
            let drawn = Vec2::new(sample.size[0] as f32, sample.size[1] as f32);
            let current = sample.drawn == SampleSize::of(ui.ctx(), width);
            let scale = if current && sample.drawn.scale == ui.ctx().pixels_per_point() {
                1.0 / sample.drawn.scale
            } else {
                width / drawn.x
            };
            ui.add(egui::Image::new(egui::load::SizedTexture::new(
                texture.id(),
                drawn * scale,
            )));
        });
}
