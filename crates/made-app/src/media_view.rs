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
//! * A font is shown as a sample drawn with the font registered under a private
//!   egui family name. It is never installed with the operating system and is
//!   not added to any family the rest of the app uses.
//! * An SVG is rendered by this module with an image resolver that refuses every
//!   external reference, so no script runs, no network request is made and no
//!   file other than the SVG itself is read. Data embedded in the SVG may be
//!   used. The unsaved state belongs to the SVG source, not to the view mode.
//!
//! The Source mode of an SVG is an editor owned by the file view; [`MediaView::ui`]
//! reports it through [`MediaUiOutput::source_requested`] instead of drawing it.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use eframe::egui::{self, ColorImage, FontData, FontFamily, FontId, TextureHandle, TextureOptions};
use made_explorer::media::decode::{
    Decoded, FailureKind, MediaFailure, MediaItem, MediaOutcome, MediaTask,
};
use made_explorer::media::{
    FontFormat, ImageFormat, MediaFile, MediaKind, MediaLoader, MEDIA_SIZE_LIMIT,
};
use resvg::{tiny_skia, usvg};
use sha2::{Digest, Sha256};

use crate::theme;

/// Longest side of the bitmap an SVG is rendered to, in pixels.
pub const SVG_RENDER_MAX_SIDE: u32 = 2048;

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

/// A rendered SVG as premultiplied RGBA8 pixels.
#[derive(Clone, PartialEq, Eq)]
pub struct SvgImage {
    /// Width of the bitmap in pixels.
    pub width: u32,
    /// Height of the bitmap in pixels.
    pub height: u32,
    /// The SVG's own width in user units, before any reduction to the render bound.
    pub natural_width: u32,
    /// The SVG's own height in user units, before any reduction to the render bound.
    pub natural_height: u32,
    /// `width * height * 4` bytes, premultiplied.
    pub rgba: Vec<u8>,
}

impl std::fmt::Debug for SvgImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SvgImage")
            .field("width", &self.width)
            .field("height", &self.height)
            .finish_non_exhaustive()
    }
}

/// Parse options that resolve nothing outside the SVG: embedded data may be
/// used, every other `href` (file path, relative path or URL) resolves to
/// nothing, there is no resources directory and no font database.
fn isolated_options() -> usvg::Options<'static> {
    usvg::Options {
        resources_dir: None,
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: usvg::ImageHrefResolver::default_data_resolver(),
            resolve_string: Box::new(|_, _| None),
        },
        ..usvg::Options::default()
    }
}

/// Renders SVG source to pixels without reaching outside the source.
///
/// # Errors
///
/// Returns a short, plain-words reason when the source does not parse or has no
/// drawable size.
pub fn render_svg(source: &str) -> Result<SvgImage, String> {
    let tree = usvg::Tree::from_str(source, &isolated_options())
        .map_err(|error| format!("This SVG could not be rendered: {error}."))?;
    let size = tree.size();
    let (natural_width, natural_height) = (size.width().ceil(), size.height().ceil());
    if !(natural_width >= 1.0 && natural_height >= 1.0) {
        return Err("This SVG could not be rendered: it has no drawable size.".to_owned());
    }
    let longest = natural_width.max(natural_height);
    let scale = (SVG_RENDER_MAX_SIDE as f32 / longest).min(1.0);
    let width = (natural_width * scale).ceil().max(1.0) as u32;
    let height = (natural_height * scale).ceil().max(1.0) as u32;
    let mut pixmap = tiny_skia::Pixmap::new(width, height)
        .ok_or_else(|| "This SVG could not be rendered: it is too large.".to_owned())?;
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    Ok(SvgImage {
        width,
        height,
        natural_width: natural_width as u32,
        natural_height: natural_height as u32,
        rgba: pixmap.take(),
    })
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
    texture: Option<(u64, TextureHandle)>,
    /// The size of the source for `revision`, from a parse that draws nothing.
    size: Option<(u64, Option<(u32, u32)>)>,
    /// How many times the source was rasterized.
    renders: u64,
    /// How many times the source was parsed only to read its size.
    size_parses: u64,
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
            texture: None,
            size: None,
            renders: 0,
            size_parses: 0,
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

    /// Renders the current source, reusing the last rendering while the source
    /// is unchanged.
    pub fn render(&mut self) -> &Result<SvgImage, String> {
        let stale = !matches!(&self.rendered, Some((revision, _)) if *revision == self.revision);
        if stale {
            self.renders += 1;
            self.rendered = Some((self.revision, render_svg(&self.source)));
        }
        &self
            .rendered
            .as_ref()
            .unwrap_or_else(|| unreachable!("rendered was just filled"))
            .1
    }

    /// How many times the source was parsed only to read its size.
    #[must_use]
    pub const fn size_parse_count(&self) -> u64 {
        self.size_parses
    }

    /// How many times the source was rasterized. Showing the source never does.
    #[must_use]
    pub const fn render_count(&self) -> u64 {
        self.renders
    }

    /// The size the source declares, in pixels, without drawing anything: the
    /// rendering when there is one for this revision, otherwise one parse,
    /// kept for the revision. `None` when the source does not parse.
    pub fn natural_size(&mut self) -> Option<(u32, u32)> {
        if let Some((revision, Ok(image))) = &self.rendered {
            if *revision == self.revision {
                return Some((image.natural_width, image.natural_height));
            }
        }
        if !matches!(&self.size, Some((revision, _)) if *revision == self.revision) {
            self.size_parses += 1;
            let size = usvg::Tree::from_str(&self.source, &isolated_options())
                .ok()
                .map(|tree| tree.size())
                .filter(|size| size.width() >= 1.0 && size.height() >= 1.0)
                .map(|size| (size.width().ceil() as u32, size.height().ceil() as u32));
            self.size = Some((self.revision, size));
        }
        self.size.and_then(|(_, size)| size)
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
    texture: Option<TextureHandle>,
}

impl std::fmt::Debug for ImageContent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImageContent")
            .field("format", &self.format)
            .field("width", &self.width)
            .field("height", &self.height)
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

    /// The size to draw at in `available` points.
    #[must_use]
    pub fn display_size(&self, available: (f32, f32)) -> (f32, f32) {
        fit_size((self.width as f32, self.height as f32), available)
    }
}

/// A parsed font shown as a sample.
#[derive(Debug)]
pub struct FontContent {
    format: FontFormat,
    family: Option<String>,
    style: Option<String>,
    file_name: String,
    sfnt: Arc<Vec<u8>>,
    key: String,
}

impl FontContent {
    /// The heading: sanitized family and style names read from the font, or the
    /// file name when the font has none.
    #[must_use]
    pub fn title(&self) -> String {
        match (&self.family, &self.style) {
            (Some(family), Some(style)) => format!("{family} {style}"),
            (Some(family), None) => family.clone(),
            (None, Some(style)) => format!("{} {style}", self.file_name),
            (None, None) => self.file_name.clone(),
        }
    }

    /// The sample lines: each text at each of [`FONT_SAMPLE_SIZES`].
    #[must_use]
    pub fn samples(&self) -> Vec<FontSample> {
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

    /// The private egui family name the sample is drawn with.
    #[must_use]
    pub fn family_key(&self) -> &str {
        &self.key
    }

    /// The container format.
    #[must_use]
    pub const fn format(&self) -> FontFormat {
        self.format
    }

    fn egui_family(&self) -> FontFamily {
        FontFamily::Name(self.key.as_str().into())
    }

    /// Registers the font with egui under its private family. It is added to no
    /// other family and never to the operating system.
    fn register(&self, ctx: &egui::Context) {
        ctx.add_font(egui::epaint::text::FontInsert::new(
            &self.key,
            FontData::from_owned(self.sfnt.as_ref().clone()),
            vec![egui::epaint::text::InsertFontFamily {
                family: self.egui_family(),
                priority: egui::epaint::text::FontPriority::Highest,
            }],
        ));
    }

    fn is_registered(&self, ctx: &egui::Context) -> bool {
        let family = self.egui_family();
        ctx.fonts(|fonts| fonts.definitions().families.contains_key(&family))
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
}

impl MediaView {
    /// Starts loading and decoding `path` on a worker thread.
    #[must_use]
    pub fn open(loader: MediaLoader, path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let task = MediaTask::spawn(loader.clone(), path.clone());
        Self {
            loader: Some(loader),
            path,
            size: None,
            content: Content::Loading,
            task: Some(task),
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
                let task = MediaTask::spawn_decode(MediaFile {
                    path: path.clone(),
                    kind,
                    size,
                    bytes,
                });
                return Self {
                    loader: None,
                    path,
                    size: None,
                    content: Content::Loading,
                    task: Some(task),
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
            self.task = Some(MediaTask::spawn(loader.clone(), self.path.clone()));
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
        let file_name = file_name_of(&path);
        self.content = match content {
            Decoded::Image(image) => Content::Image(ImageContent {
                format: image.format,
                width: image.width,
                height: image.height,
                rgba: image.rgba,
                texture: None,
            }),
            Decoded::Svg(svg) => {
                let previous_mode = match &self.content {
                    Content::Svg(old) => old.mode,
                    _ => SvgMode::Rendered,
                };
                let mut content = SvgContent::new(svg.source, svg.editable);
                content.set_mode(previous_mode);
                Content::Svg(content)
            }
            Decoded::Font(font) => {
                let key = font_key(&font.sfnt);
                Content::Font(FontContent {
                    format: font.format,
                    family: font.family,
                    style: font.style,
                    file_name,
                    sfnt: Arc::new(font.sfnt),
                    key,
                })
            }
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
    pub fn meta_line(&mut self) -> Option<String> {
        let size = theme::format_bytes(self.size?);
        let kind = self.kind()?;
        let dimensions = match &mut self.content {
            Content::Image(image) => Some((image.width, image.height)),
            // The size of a source being typed is not parsed per keystroke: it
            // is shown with the rendering, not beside the editor.
            Content::Svg(svg) if svg.mode == SvgMode::Source => None,
            Content::Svg(svg) => svg.natural_size(),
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
    pub fn ui(&mut self, ui: &mut egui::Ui) -> MediaUiOutput {
        self.poll();
        if self.task.is_some() {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(50));
        }
        let mut output = MediaUiOutput::default();
        let meta = self.meta_line();
        if self.svg().is_some() {
            output.source_requested = self.svg_ui(ui, meta.as_deref());
            return output;
        }
        if let Some(meta) = meta {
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

    fn svg_ui(&mut self, ui: &mut egui::Ui, meta: Option<&str>) -> bool {
        let Content::Svg(svg) = &mut self.content else {
            return false;
        };
        ui.horizontal(|ui| {
            for (mode, label) in [(SvgMode::Rendered, "Rendered"), (SvgMode::Source, "Source")] {
                if mode == SvgMode::Source && !svg.source_available() {
                    continue;
                }
                if theme::ghost_button(ui, label, svg.mode == mode, 24.0).clicked() {
                    svg.set_mode(mode);
                }
            }
            if let Some(meta) = meta {
                ui.label(theme::micro(meta));
            }
        });
        if svg.mode == SvgMode::Source {
            return true;
        }
        let ctx = ui.ctx().clone();
        let revision = svg.revision;
        // Drawn once per revision: the rendering and its texture are kept, and
        // nothing is copied while the source stays as it is.
        svg.render();
        let stale = !matches!(&svg.texture, Some((seen, _)) if *seen == revision);
        let natural = match &svg.rendered {
            Some((_, Err(message))) => {
                failure_ui(ui, message);
                return false;
            }
            Some((_, Ok(image))) => {
                if stale {
                    let color = ColorImage::from_rgba_premultiplied(
                        [image.width as usize, image.height as usize],
                        &image.rgba,
                    );
                    let handle = ctx.load_texture("media-svg", color, TextureOptions::LINEAR);
                    svg.texture = Some((revision, handle));
                }
                (image.natural_width as f32, image.natural_height as f32)
            }
            None => return false,
        };
        if let Some((_, texture)) = &svg.texture {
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

/// A private, content-derived egui family name for a font.
fn font_key(sfnt: &[u8]) -> String {
    let digest = Sha256::digest(sfnt);
    let hex: String = digest[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("made-media-font-{hex}")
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
        let (rgba, width, height) =
            reduce_for_texture(&image.rgba, image.width, image.height, TEXTURE_MAX_SIDE);
        let color = ColorImage::from_rgba_unmultiplied([width as usize, height as usize], &rgba);
        image.texture = Some(
            ui.ctx()
                .load_texture("media-image", color, TextureOptions::LINEAR),
        );
    }
    if let Some(texture) = &image.texture {
        centered_texture(ui, texture, (image.width as f32, image.height as f32));
    }
}

fn font_ui(ui: &mut egui::Ui, font: &FontContent) {
    font.register(ui.ctx());
    ui.add_space(8.0);
    ui.label(theme::body(font.title()).strong());
    if !font.is_registered(ui.ctx()) {
        // The font becomes available at the start of the next pass.
        ui.ctx().request_repaint();
        return;
    }
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for sample in font.samples() {
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(sample.text)
                            .font(FontId::new(sample.size, font.egui_family()))
                            .color(theme::TEXT_PRIMARY),
                    )
                    .wrap(),
                );
            }
        });
}
