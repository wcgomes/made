//! Image, SVG and font media: classification, guarded bounded reads and, behind
//! the `media-decode` cargo feature, off-thread decoding into UI-neutral data.
//!
//! Classification is by case-insensitive extension only; the content is
//! verified when it is decoded, so a text file named `x.jpg` is a safe decode
//! failure, not a crash. Reads go through [`PathGuard`], accept at most
//! [`MEDIA_SIZE_LIMIT`] bytes and never return raw bytes in a message.
//!
//! The decoders live in [`decode`] and compile only with `media-decode`, which
//! `made-app` enables. `made-remote` links this crate without it, so the server
//! companion needs only [`classify`], [`MediaLoader`] and the size cap.
//!
//! Decoded images are bounded to [`MAX_IMAGE_SIDE`] pixels per side and
//! [`MAX_IMAGE_PIXEL_BYTES`] of decoded pixel data, checked from the header
//! before any pixel buffer is allocated. Animated GIF and WebP files show their
//! first frame; an ICO with several images shows its largest. Fonts are parsed
//! only to read their names and to hand back plain sfnt bytes; they are never
//! installed or registered with the operating system by this crate.

use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use crate::paths::{PathError, PathGuard};
use crate::root_switch::{RootGeneration, StaleGeneration};

/// Maximum accepted image or font file size, in bytes (16 MiB).
pub const MEDIA_SIZE_LIMIT: u64 = 16 * 1024 * 1024;

/// Maximum decoded image width or height, in pixels.
pub const MAX_IMAGE_SIDE: u32 = 16384;

/// Maximum decoded pixel data of one image, in bytes (128 MiB).
pub const MAX_IMAGE_PIXEL_BYTES: u64 = 128 * 1024 * 1024;

/// Maximum length of a displayed font family or style name, in characters.
pub const MAX_FONT_NAME_CHARS: usize = 64;

/// A raster image format shown as an image.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ImageFormat {
    /// `png`
    Png,
    /// `jpg` and `jpeg`
    Jpeg,
    /// `gif`
    Gif,
    /// `ico`
    Ico,
    /// `webp`
    Webp,
    /// `bmp`
    Bmp,
}

/// A font container shown as a font sample.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FontFormat {
    /// `ttf`
    Ttf,
    /// `otf`
    Otf,
    /// `woff`
    Woff,
    /// `woff2`
    Woff2,
}

/// What a file is shown as, decided from its extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MediaKind {
    /// A raster image.
    Image(ImageFormat),
    /// An SVG, shown rendered with its source available.
    Svg,
    /// A font, shown as a sample.
    Font(FontFormat),
}

impl MediaKind {
    /// Short display label for the meta line.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Image(ImageFormat::Png) => "PNG",
            Self::Image(ImageFormat::Jpeg) => "JPEG",
            Self::Image(ImageFormat::Gif) => "GIF",
            Self::Image(ImageFormat::Ico) => "ICO",
            Self::Image(ImageFormat::Webp) => "WebP",
            Self::Image(ImageFormat::Bmp) => "BMP",
            Self::Svg => "SVG",
            Self::Font(FontFormat::Ttf) => "TrueType",
            Self::Font(FontFormat::Otf) => "OpenType",
            Self::Font(FontFormat::Woff) => "WOFF",
            Self::Font(FontFormat::Woff2) => "WOFF2",
        }
    }
}

/// Classifies `path` by its last extension, case-insensitively.
///
/// Returns `None` for anything that is not an image, SVG or font; such files
/// stay with the text preview.
#[must_use]
pub fn classify(path: &Path) -> Option<MediaKind> {
    classify_extension(path.extension()?.to_str()?)
}

/// Classifies a file by its extension, without the leading dot,
/// case-insensitively. For a name that is not a path of this machine, such as
/// one on a remote server.
#[must_use]
pub fn classify_extension(extension: &str) -> Option<MediaKind> {
    let extension = extension.to_ascii_lowercase();
    Some(match extension.as_str() {
        "png" => MediaKind::Image(ImageFormat::Png),
        "jpg" | "jpeg" => MediaKind::Image(ImageFormat::Jpeg),
        "gif" => MediaKind::Image(ImageFormat::Gif),
        "ico" => MediaKind::Image(ImageFormat::Ico),
        "webp" => MediaKind::Image(ImageFormat::Webp),
        "bmp" => MediaKind::Image(ImageFormat::Bmp),
        "svg" => MediaKind::Svg,
        "ttf" => MediaKind::Font(FontFormat::Ttf),
        "otf" => MediaKind::Font(FontFormat::Otf),
        "woff" => MediaKind::Font(FontFormat::Woff),
        "woff2" => MediaKind::Font(FontFormat::Woff2),
        _ => return None,
    })
}

/// Makes a font name safe to display: control, bidirectional-formatting and
/// zero-width characters are removed, the result is trimmed and bounded to
/// [`MAX_FONT_NAME_CHARS`]. `None` means nothing displayable is left and the
/// caller falls back to the file name.
#[must_use]
pub fn sanitize_font_name(raw: &str) -> Option<String> {
    let cleaned: String = raw.chars().filter(|c| !is_unsafe_name_char(*c)).collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.chars().count() <= MAX_FONT_NAME_CHARS {
        return Some(trimmed.to_owned());
    }
    let mut bounded: String = trimmed.chars().take(MAX_FONT_NAME_CHARS - 1).collect();
    bounded.push('\u{2026}');
    Some(bounded)
}

fn is_unsafe_name_char(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{061c}'
                | '\u{200b}'..='\u{200f}'
                | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{2069}'
                | '\u{feff}'
        )
}

/// The bytes of one media file, read under the size cap.
#[derive(Clone, PartialEq, Eq)]
pub struct MediaFile {
    /// Canonical file path.
    pub path: PathBuf,
    /// What the extension says the file is.
    pub kind: MediaKind,
    /// File size in bytes.
    pub size: u64,
    /// File content, at most [`MEDIA_SIZE_LIMIT`] bytes.
    pub bytes: Vec<u8>,
}

impl std::fmt::Debug for MediaFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MediaFile")
            .field("path", &self.path)
            .field("kind", &self.kind)
            .field("size", &self.size)
            .finish_non_exhaustive()
    }
}

/// Result of a guarded media read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MediaLoad {
    /// The file was read within the cap.
    Loaded(MediaFile),
    /// The extension is not an image, SVG or font.
    NotMedia {
        /// Requested path.
        path: PathBuf,
    },
    /// The file is over [`MEDIA_SIZE_LIMIT`]; its content was not read.
    TooLarge {
        /// Canonical file path.
        path: PathBuf,
        /// File size in bytes.
        size: u64,
        /// The configured limit in bytes.
        limit: u64,
        /// Safe message containing the size and limit.
        message: String,
    },
    /// The file was removed before it could be read.
    Missing {
        /// Requested or canonical path.
        path: PathBuf,
        /// Safe message for display.
        message: String,
    },
    /// The file exists but could not be read, or is not a regular file.
    Unreadable {
        /// Requested or canonical path.
        path: PathBuf,
        /// Safe message for display.
        message: String,
    },
    /// The path guard rejected the target.
    Forbidden {
        /// Rejected path.
        path: PathBuf,
        /// Safe message for display.
        message: String,
    },
}

/// Guarded media reader bound to one canonical root and generation.
///
/// Cheap to clone and safe to move to a worker thread. It exposes no write
/// path.
#[derive(Debug, Clone)]
pub struct MediaLoader {
    guard: PathGuard,
    generation: RootGeneration,
}

impl MediaLoader {
    /// Creates a loader for `root` at [`RootGeneration::INITIAL`].
    pub fn new(root: impl AsRef<Path>) -> Result<Self, PathError> {
        Self::with_generation(root, RootGeneration::INITIAL)
    }

    /// Creates a loader for `root` at an explicit generation.
    pub fn with_generation(
        root: impl AsRef<Path>,
        generation: RootGeneration,
    ) -> Result<Self, PathError> {
        Ok(Self {
            guard: PathGuard::new(root)?,
            generation,
        })
    }

    /// Creates a loader from an existing guard.
    #[must_use]
    pub fn from_guard(guard: PathGuard, generation: RootGeneration) -> Self {
        Self { guard, generation }
    }

    /// Returns the generation stamped onto loads.
    #[must_use]
    pub const fn generation(&self) -> RootGeneration {
        self.generation
    }

    /// Returns the path guard used for reads.
    #[must_use]
    pub fn path_guard(&self) -> &PathGuard {
        &self.guard
    }

    /// Reads `path` under the guard and the size cap.
    pub fn load(&self, path: impl AsRef<Path>) -> MediaLoad {
        self.load_inner(path.as_ref())
    }

    /// Reads `path` only when `generation` is still current.
    pub fn load_for(
        &self,
        path: impl AsRef<Path>,
        generation: RootGeneration,
    ) -> Result<MediaLoad, StaleGeneration> {
        if !generation.is_current(self.generation) {
            return Err(StaleGeneration::new(self.generation, generation));
        }
        Ok(self.load_inner(path.as_ref()))
    }

    fn load_inner(&self, requested: &Path) -> MediaLoad {
        let Some(kind) = classify(requested) else {
            return MediaLoad::NotMedia {
                path: requested.to_path_buf(),
            };
        };
        let canonical = match self.guard.resolve_read_existing(requested) {
            Ok(target) => target.path,
            Err(error) => return load_from_path_error(error),
        };

        // A FIFO or device is rejected before opening so a worker cannot block
        // on it. As with the text preview, the same-user TOCTOU residual stays.
        let metadata = match fs::metadata(&canonical) {
            Ok(metadata) => metadata,
            Err(error) => return load_from_io_error(&canonical, &error),
        };
        if let Some(refusal) = refuse_metadata(&canonical, &metadata) {
            return refusal;
        }

        let file = match made_platform::open_regular_nonblocking(&canonical) {
            Ok(file) => file,
            Err(error) => return load_from_io_error(&canonical, &error),
        };
        let metadata = match file.metadata() {
            Ok(metadata) => metadata,
            Err(error) => return load_from_io_error(&canonical, &error),
        };
        if let Some(refusal) = refuse_metadata(&canonical, &metadata) {
            return refusal;
        }

        let mut bytes = Vec::with_capacity(metadata.len() as usize);
        if let Err(error) = file.take(MEDIA_SIZE_LIMIT + 1).read_to_end(&mut bytes) {
            return load_from_io_error(&canonical, &error);
        }
        if bytes.len() as u64 > MEDIA_SIZE_LIMIT {
            let size = metadata.len().max(bytes.len() as u64);
            return too_large(canonical, size);
        }
        MediaLoad::Loaded(MediaFile {
            path: canonical,
            kind,
            size: bytes.len() as u64,
            bytes,
        })
    }
}

fn refuse_metadata(path: &Path, metadata: &fs::Metadata) -> Option<MediaLoad> {
    if !metadata.is_file() {
        return Some(MediaLoad::Unreadable {
            path: path.to_path_buf(),
            message: "File is unreadable: not a regular file.".to_owned(),
        });
    }
    (metadata.len() > MEDIA_SIZE_LIMIT).then(|| too_large(path.to_path_buf(), metadata.len()))
}

fn too_large(path: PathBuf, size: u64) -> MediaLoad {
    MediaLoad::TooLarge {
        path,
        size,
        limit: MEDIA_SIZE_LIMIT,
        message: format!(
            "File is {size} bytes; images and fonts are limited to {MEDIA_SIZE_LIMIT} bytes (16 MiB)."
        ),
    }
}

fn load_from_path_error(error: PathError) -> MediaLoad {
    match error {
        PathError::OutsideRoot { path } => MediaLoad::Forbidden {
            path,
            message: "Path is outside the workspace root and cannot be shown.".to_owned(),
        },
        PathError::NotFound { path } => MediaLoad::Missing {
            path,
            message: "File is missing or no longer available.".to_owned(),
        },
        PathError::Unreadable { path, source } | PathError::InvalidRoot { path, source } => {
            MediaLoad::Unreadable {
                path,
                message: format!("File is unreadable: {source}"),
            }
        }
    }
}

fn load_from_io_error(path: &Path, error: &io::Error) -> MediaLoad {
    match error.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => MediaLoad::Missing {
            path: path.to_path_buf(),
            message: "File is missing or no longer available.".to_owned(),
        },
        _ => MediaLoad::Unreadable {
            path: path.to_path_buf(),
            message: format!("File is unreadable: {error}"),
        },
    }
}

/// Bounded decoding of images and fonts into UI-neutral data.
///
/// Only compiled with the `media-decode` feature.
#[cfg(feature = "media-decode")]
pub mod decode {
    use std::io::Cursor;
    use std::sync::mpsc::{self, Receiver, TryRecvError};
    use std::sync::Arc;
    use std::thread;
    use std::time::{Duration, Instant};

    use image::{
        codecs::{gif::GifDecoder, webp::WebPDecoder},
        AnimationDecoder, DynamicImage, ImageDecoder, ImageError, ImageReader, Limits,
    };

    use super::{
        sanitize_font_name, FontFormat, ImageFormat, MediaFile, MediaKind, MediaLoad, MediaLoader,
        MAX_IMAGE_PIXEL_BYTES, MAX_IMAGE_SIDE,
    };
    use crate::preview::PREVIEW_SIZE_LIMIT;
    use crate::root_switch::RootGeneration;
    use std::path::{Path, PathBuf};

    /// Largest WOFF 1 table data accepted before decompressing, in bytes.
    const MAX_WOFF1_SFNT_BYTES: u32 = 64 * 1024 * 1024;

    /// Maximum number of frames retained for one animated image.
    pub const MAX_ANIMATION_FRAMES: usize = 300;

    /// Maximum total decoded pixel data retained across all frames of one animated image.
    pub const MAX_ANIMATION_PIXEL_BYTES: u64 = MAX_IMAGE_PIXEL_BYTES;

    /// Delays strictly below this threshold (in milliseconds) normalize to
    /// [`DEFAULT_FRAME_DELAY_MS`], matching browser behavior.
    pub const MIN_FRAME_DELAY_MS: u32 = 20;

    /// Fallback delay (in milliseconds) for zero or sub-[`MIN_FRAME_DELAY_MS`] frame delays.
    pub const DEFAULT_FRAME_DELAY_MS: u32 = 100;

    /// Upper bound on a single frame delay, in milliseconds.
    pub const MAX_FRAME_DELAY_MS: u32 = 60_000;

    /// Normalizes a frame delay to safe browser-compatible bounds.
    #[must_use]
    pub const fn normalize_frame_delay_ms(delay_ms: u32) -> u32 {
        if delay_ms < MIN_FRAME_DELAY_MS {
            DEFAULT_FRAME_DELAY_MS
        } else if delay_ms > MAX_FRAME_DELAY_MS {
            MAX_FRAME_DELAY_MS
        } else {
            delay_ms
        }
    }

    /// How many times an animation plays.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
    pub enum RepeatCount {
        /// Loop indefinitely while visible.
        #[default]
        Infinite,
        /// Play `n` times total (`n >= 1`) and stop on the final frame.
        Finite(u32),
    }

    /// One additional frame of an animated image, as straight RGBA8 pixels.
    #[derive(Clone, PartialEq, Eq)]
    pub struct DecodedFrame {
        /// `width * height * 4` bytes of straight RGBA8 data.
        pub rgba: Vec<u8>,
        /// Normalized frame duration in milliseconds.
        pub delay_ms: u32,
    }

    impl std::fmt::Debug for DecodedFrame {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("DecodedFrame")
                .field("delay_ms", &self.delay_ms)
                .field("bytes", &self.rgba.len())
                .finish()
        }
    }

    /// A decoded raster image as straight RGBA8 pixels.
    #[derive(Clone, PartialEq, Eq)]
    pub struct DecodedImage {
        /// The format the content was verified to be.
        pub format: ImageFormat,
        /// Width in pixels.
        pub width: u32,
        /// Height in pixels.
        pub height: u32,
        /// `width * height * 4` bytes of RGBA8 data (frame 0).
        pub rgba: Vec<u8>,
        /// Normalized duration of frame 0 in milliseconds (used when animated).
        pub delay_ms: u32,
        /// Frames `1..` of an animated image. Empty for static images.
        pub extra_frames: Vec<DecodedFrame>,
        /// Loop behavior when animated.
        pub repeat: RepeatCount,
        /// `true` when the animation goes on after the frames kept here, which
        /// reached the frame or pixel bounds.
        pub cut: bool,
        /// Reads the frames of an animated image again, one at a time.
        pub source: Option<AnimationSource>,
    }

    /// The file of an animated image, from which its frames are read again.
    #[derive(Clone, PartialEq, Eq)]
    pub struct AnimationSource {
        bytes: Arc<[u8]>,
        format: ImageFormat,
        width: u32,
        height: u32,
    }

    impl AnimationSource {
        /// Bytes held while frames are read: the file and the canvas that the
        /// decoder draws each frame on.
        #[must_use]
        pub fn held_bytes(&self) -> u64 {
            self.bytes.len() as u64 + u64::from(self.width) * u64::from(self.height) * 4
        }

        /// Starts at frame 0. Frames are decoded only as they are taken, with
        /// the bounds of [`decode`]; the first one that is broken ends them.
        pub fn frames(&self) -> impl Iterator<Item = DecodedFrame> {
            let (width, height) = (self.width, self.height);
            animation_frames(
                Cursor::new(Arc::clone(&self.bytes)),
                self.format,
                decode_limits(),
            )
            .into_iter()
            .flatten()
            .map_while(move |frame| decoded_frame(frame.ok()?, width, height))
        }
    }

    impl DecodedImage {
        /// `true` when the decoded image contains at least two frames.
        #[must_use]
        pub fn is_animated(&self) -> bool {
            !self.extra_frames.is_empty()
        }

        /// Total number of decoded frames (at least 1).
        #[must_use]
        pub fn frame_count(&self) -> usize {
            1 + self.extra_frames.len()
        }
    }

    impl std::fmt::Debug for DecodedImage {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("DecodedImage")
                .field("format", &self.format)
                .field("width", &self.width)
                .field("height", &self.height)
                .field("frames", &self.frame_count())
                .field("repeat", &self.repeat)
                .finish_non_exhaustive()
        }
    }

    /// The source of an SVG.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct DecodedSvg {
        /// The SVG source as UTF-8 text.
        pub source: String,
        /// `true` when the source is within the 2 MiB text limit and so can be
        /// edited as a document; a larger SVG renders but has no Source mode.
        pub editable: bool,
    }

    /// A font file as it was read. Nothing in it was looked at: that is for
    /// the process that draws it.
    #[derive(Clone, PartialEq, Eq)]
    pub struct FontFile {
        /// The container its extension names.
        pub format: FontFormat,
        /// The whole file.
        pub bytes: Vec<u8>,
    }

    impl std::fmt::Debug for FontFile {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("FontFile")
                .field("format", &self.format)
                .finish_non_exhaustive()
        }
    }

    /// A parsed font, as plain sfnt bytes plus sanitized names.
    #[derive(Clone, PartialEq, Eq)]
    pub struct DecodedFont {
        /// The container the file was verified to be.
        pub format: FontFormat,
        /// Sanitized, bounded family name, when the font has a displayable one.
        pub family: Option<String>,
        /// Sanitized, bounded style name, when the font has a displayable one.
        pub style: Option<String>,
        /// Plain TrueType or OpenType bytes (WOFF containers are unpacked).
        pub sfnt: Vec<u8>,
    }

    impl std::fmt::Debug for DecodedFont {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("DecodedFont")
                .field("format", &self.format)
                .field("family", &self.family)
                .field("style", &self.style)
                .finish_non_exhaustive()
        }
    }

    /// Decoded content of a media file.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub enum Decoded {
        /// A raster image.
        Image(DecodedImage),
        /// An SVG source.
        Svg(DecodedSvg),
        /// A font.
        Font(DecodedFont),
        /// A font that was not decoded.
        FontFile(FontFile),
    }

    /// A media file that decoded.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct MediaItem {
        /// Canonical file path.
        pub path: PathBuf,
        /// File size in bytes.
        pub size: u64,
        /// What the extension says the file is.
        pub kind: MediaKind,
        /// The decoded content.
        pub content: Decoded,
    }

    /// Why a media file is not shown.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    pub enum FailureKind {
        /// Over the 16 MiB file cap.
        TooLarge,
        /// The header declares more than the pixel bounds allow.
        TooManyPixels,
        /// Corrupt, truncated or otherwise undecodable.
        Corrupt,
        /// The content is another type than the extension claims.
        Mismatch,
        /// A variant the decoder does not support.
        Unsupported,
        /// The extension is not media.
        NotMedia,
        /// The file no longer exists.
        Missing,
        /// The file exists but could not be read.
        Unreadable,
        /// The path guard rejected the path.
        Forbidden,
    }

    /// A safe, displayable reason a media file is not shown. The message never
    /// contains file bytes.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct MediaFailure {
        /// Requested or canonical path.
        pub path: PathBuf,
        /// File size when known.
        pub size: Option<u64>,
        /// Machine-readable reason.
        pub kind: FailureKind,
        /// Safe message for display.
        pub message: String,
    }

    /// Outcome of loading and decoding one media file.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub enum MediaOutcome {
        /// Decoded content.
        Ready(MediaItem),
        /// A safe failure state.
        Failed(MediaFailure),
    }

    /// Reads `path` under the guard and decodes it, on the calling thread.
    pub fn load_and_decode(loader: &MediaLoader, path: impl AsRef<Path>) -> MediaOutcome {
        load_and(loader, path.as_ref(), decode)
    }

    /// Decodes `file`, unless it is a font: a font goes undecoded to the
    /// process that draws it.
    fn decode_for_view(file: MediaFile) -> MediaOutcome {
        match file.kind {
            MediaKind::Font(format) => MediaOutcome::Ready(MediaItem {
                path: file.path,
                size: file.size,
                kind: file.kind,
                content: Decoded::FontFile(FontFile {
                    format,
                    bytes: file.bytes,
                }),
            }),
            MediaKind::Image(_) | MediaKind::Svg => decode(file),
        }
    }

    fn load_and(
        loader: &MediaLoader,
        path: &Path,
        decode: fn(MediaFile) -> MediaOutcome,
    ) -> MediaOutcome {
        match loader.load(path) {
            MediaLoad::Loaded(file) => decode(file),
            MediaLoad::NotMedia { path } => MediaOutcome::Failed(MediaFailure {
                path,
                size: None,
                kind: FailureKind::NotMedia,
                message: "This file is not an image, SVG or font.".to_owned(),
            }),
            MediaLoad::TooLarge {
                path,
                size,
                message,
                ..
            } => MediaOutcome::Failed(MediaFailure {
                path,
                size: Some(size),
                kind: FailureKind::TooLarge,
                message,
            }),
            MediaLoad::Missing { path, message } => failed(path, FailureKind::Missing, message),
            MediaLoad::Unreadable { path, message } => {
                failed(path, FailureKind::Unreadable, message)
            }
            MediaLoad::Forbidden { path, message } => failed(path, FailureKind::Forbidden, message),
        }
    }

    fn failed(path: PathBuf, kind: FailureKind, message: String) -> MediaOutcome {
        MediaOutcome::Failed(MediaFailure {
            path,
            size: None,
            kind,
            message,
        })
    }

    /// Decodes an already loaded file.
    #[must_use]
    pub fn decode(file: MediaFile) -> MediaOutcome {
        let MediaFile {
            path,
            kind,
            size,
            bytes,
        } = file;
        let content = match kind {
            MediaKind::Image(format) => decode_image(&bytes, format, size).map(|mut image| {
                if image.is_animated() {
                    image.source = Some(AnimationSource {
                        bytes: bytes.into(),
                        format,
                        width: image.width,
                        height: image.height,
                    });
                }
                Decoded::Image(image)
            }),
            MediaKind::Svg => decode_svg(bytes, size).map(Decoded::Svg),
            MediaKind::Font(format) => decode_font(&bytes, format, size).map(Decoded::Font),
        };
        match content {
            Ok(content) => MediaOutcome::Ready(MediaItem {
                path,
                size,
                kind,
                content,
            }),
            Err((kind, message)) => MediaOutcome::Failed(MediaFailure {
                path,
                size: Some(size),
                kind,
                message,
            }),
        }
    }

    type DecodeError = (FailureKind, String);

    fn corrupt(label: &str, size: u64) -> DecodeError {
        (
            FailureKind::Corrupt,
            format!("This {label} file ({size} bytes) could not be decoded; it may be corrupt or truncated."),
        )
    }

    fn decode_svg(bytes: Vec<u8>, size: u64) -> Result<DecodedSvg, DecodeError> {
        let source = String::from_utf8(bytes).map_err(|_| {
            (
                FailureKind::Corrupt,
                format!("This SVG file ({size} bytes) is not valid UTF-8 text."),
            )
        })?;
        Ok(DecodedSvg {
            source,
            editable: size <= PREVIEW_SIZE_LIMIT,
        })
    }

    const fn from_image_format(format: image::ImageFormat) -> Option<ImageFormat> {
        Some(match format {
            image::ImageFormat::Png => ImageFormat::Png,
            image::ImageFormat::Jpeg => ImageFormat::Jpeg,
            image::ImageFormat::Gif => ImageFormat::Gif,
            image::ImageFormat::Ico => ImageFormat::Ico,
            image::ImageFormat::WebP => ImageFormat::Webp,
            image::ImageFormat::Bmp => ImageFormat::Bmp,
            _ => return None,
        })
    }

    fn too_many_pixels(width: u32, height: u32, size: u64) -> DecodeError {
        (
            FailureKind::TooManyPixels,
            format!(
                "This image declares {width}\u{d7}{height} pixels ({size} bytes on disk), beyond the display limit of {MAX_IMAGE_SIDE} pixels per side and {} MiB of decoded pixels.",
                MAX_IMAGE_PIXEL_BYTES / (1024 * 1024)
            ),
        )
    }

    fn decode_image(
        bytes: &[u8],
        expected: ImageFormat,
        size: u64,
    ) -> Result<DecodedImage, DecodeError> {
        let label = MediaKind::Image(expected).label();
        let mismatch = || {
            (
                FailureKind::Mismatch,
                format!(
                    "This file ({size} bytes) is not a {label} image, whatever its extension says."
                ),
            )
        };
        let mut reader = ImageReader::new(Cursor::new(bytes))
            .with_guessed_format()
            .map_err(|_| corrupt(label, size))?;
        let guessed = reader
            .format()
            .and_then(from_image_format)
            .ok_or_else(mismatch)?;
        if guessed != expected {
            return Err(mismatch());
        }

        // The allocation limit goes in before the decoder reads the header
        // chunks: a PNG `iCCP` profile inflates there, ahead of any dimension
        // check, and with the default limit a 1 MB file peaked above 500 MB.
        // The side limits stay with the explicit check below, which names the
        // declared size.
        let mut limits = Limits::default();
        limits.max_alloc = Some(MAX_IMAGE_PIXEL_BYTES);
        reader.limits(limits);
        let mut decoder = reader
            .into_decoder()
            .map_err(|error| image_error(&error, label, size))?;
        let (width, height) = decoder.dimensions();
        let rgba_bytes = u64::from(width) * u64::from(height) * 4;
        if width > MAX_IMAGE_SIDE
            || height > MAX_IMAGE_SIDE
            || rgba_bytes > MAX_IMAGE_PIXEL_BYTES
            || decoder.total_bytes() > MAX_IMAGE_PIXEL_BYTES
        {
            return Err(too_many_pixels(width, height, size));
        }

        // The decoded frame can differ from the declared canvas (the largest
        // ICO entry, an animation frame), so the side limits apply to it too.
        decoder
            .set_limits(decode_limits())
            .map_err(|error| image_error(&error, label, size))?;

        // Animated GIF and WebP decode multiple frames within explicit caps.
        if matches!(expected, ImageFormat::Gif | ImageFormat::Webp) {
            if let Some(animated) = decode_animated_image(bytes, expected, width, height) {
                return Ok(animated);
            }
        }

        // The decoders yield the first frame of an animated file and the
        // largest entry of an ICO.
        let image = DynamicImage::from_decoder(decoder)
            .map_err(|error| image_error(&error, label, size))?;
        let (width, height) = (image.width(), image.height());
        Ok(DecodedImage {
            format: expected,
            width,
            height,
            rgba: image.into_rgba8().into_raw(),
            delay_ms: DEFAULT_FRAME_DELAY_MS,
            extra_frames: Vec::new(),
            repeat: RepeatCount::Finite(1),
            cut: false,
            source: None,
        })
    }

    fn decode_limits() -> Limits {
        let mut limits = Limits::default();
        limits.max_image_width = Some(MAX_IMAGE_SIDE);
        limits.max_image_height = Some(MAX_IMAGE_SIDE);
        limits.max_alloc = Some(MAX_IMAGE_PIXEL_BYTES);
        limits
    }

    fn frame_delay_ms(frame: &image::Frame) -> u32 {
        let (numer, denom) = frame.delay().numer_denom_ms();
        if denom == 0 {
            return DEFAULT_FRAME_DELAY_MS;
        }
        normalize_frame_delay_ms(numer / denom)
    }

    /// The pixels of `frame`, unless it does not cover the image.
    fn decoded_frame(frame: image::Frame, width: u32, height: u32) -> Option<DecodedFrame> {
        let delay_ms = frame_delay_ms(&frame);
        let buffer = frame.into_buffer();
        (buffer.dimensions() == (width, height)).then(|| DecodedFrame {
            rgba: buffer.into_raw(),
            delay_ms,
        })
    }

    /// Decodes the first frames of an animated GIF or WebP, within the bounds.
    fn decode_animated_image(
        bytes: &[u8],
        format: ImageFormat,
        width: u32,
        height: u32,
    ) -> Option<DecodedImage> {
        let frame_bytes = u64::from(width) * u64::from(height) * 4;
        if frame_bytes == 0 || frame_bytes > MAX_ANIMATION_PIXEL_BYTES {
            return None;
        }
        let max_by_bytes = (MAX_ANIMATION_PIXEL_BYTES / frame_bytes) as usize;
        let max_frames = MAX_ANIMATION_FRAMES.min(max_by_bytes).max(1);
        let repeat = repeat_count(bytes, format)?;
        // A truncated trailing frame stops cleanly and keeps earlier valid frames.
        let mut frames = animation_frames(Cursor::new(bytes), format, decode_limits())?
            .map_while(|frame| decoded_frame(frame.ok()?, width, height));
        let first = frames.next()?;
        let extra_frames: Vec<_> = frames.by_ref().take(max_frames - 1).collect();
        let cut = 1 + extra_frames.len() == max_frames && frames.next().is_some();
        if extra_frames.is_empty() {
            return None;
        }
        Some(DecodedImage {
            format,
            width,
            height,
            rgba: first.rgba,
            delay_ms: first.delay_ms,
            extra_frames,
            repeat,
            cut,
            source: None,
        })
    }

    /// The frames of an animated GIF or WebP, `None` for any other image.
    fn animation_frames<'a, B: AsRef<[u8]> + 'a>(
        bytes: Cursor<B>,
        format: ImageFormat,
        limits: Limits,
    ) -> Option<image::Frames<'a>> {
        match format {
            ImageFormat::Gif => {
                let mut decoder = GifDecoder::new(bytes).ok()?;
                decoder.set_limits(limits).ok()?;
                Some(decoder.into_frames())
            }
            ImageFormat::Webp => {
                let mut decoder = WebPDecoder::new(bytes).ok()?;
                if !decoder.has_animation() {
                    return None;
                }
                decoder.set_limits(limits).ok()?;
                Some(decoder.into_frames())
            }
            _ => None,
        }
    }

    fn repeat_count(bytes: &[u8], format: ImageFormat) -> Option<RepeatCount> {
        if format == ImageFormat::Gif {
            return Some(parse_gif_repeat_count(bytes));
        }
        let decoder = WebPDecoder::new(Cursor::new(bytes)).ok()?;
        Some(match decoder.loop_count() {
            image::metadata::LoopCount::Infinite => RepeatCount::Infinite,
            image::metadata::LoopCount::Finite(n) => RepeatCount::Finite(n.get()),
        })
    }

    /// Parses the optional NETSCAPE2.0 / ANIMEXTS1.0 loop extension from a GIF.
    /// Returns `Infinite` for loop count 0, `Finite(n + 1)` total plays for
    /// loop count `n > 0`, and `Finite(1)` when no extension block is present.
    fn parse_gif_repeat_count(bytes: &[u8]) -> RepeatCount {
        parse_gif_repeat_count_inner(bytes).unwrap_or(RepeatCount::Finite(1))
    }

    fn parse_gif_repeat_count_inner(bytes: &[u8]) -> Option<RepeatCount> {
        if bytes.len() < 13 || (!bytes.starts_with(b"GIF87a") && !bytes.starts_with(b"GIF89a")) {
            return Some(RepeatCount::Finite(1));
        }
        let packed = bytes[10];
        let mut pos: usize = 13;
        if packed & 0x80 != 0 {
            let gct_len = 3usize << ((packed & 0x07) + 1);
            pos = pos.checked_add(gct_len)?;
        }
        while pos < bytes.len() {
            match bytes[pos] {
                0x3B => break, // Trailer
                0x21 => {
                    // Extension introducer
                    let label = *bytes.get(pos + 1)?;
                    pos += 2;
                    if label == 0xFF {
                        let block_size = *bytes.get(pos)? as usize;
                        let app_id = bytes.get(pos + 1..pos + 1 + block_size);
                        pos = pos.checked_add(1 + block_size)?;
                        if matches!(app_id, Some(b"NETSCAPE2.0" | b"ANIMEXTS1.0")) {
                            let sub_len = *bytes.get(pos)? as usize;
                            if sub_len >= 3 && bytes.get(pos + 1) == Some(&1) {
                                let lo = *bytes.get(pos + 2)?;
                                let hi = *bytes.get(pos + 3)?;
                                let count = u16::from_le_bytes([lo, hi]);
                                return Some(if count == 0 {
                                    RepeatCount::Infinite
                                } else {
                                    RepeatCount::Finite(u32::from(count).saturating_add(1))
                                });
                            }
                        }
                    }
                    // Skip sub-blocks until 0-length terminator.
                    while pos < bytes.len() {
                        let len = bytes[pos] as usize;
                        pos += 1;
                        if len == 0 {
                            break;
                        }
                        pos = pos.checked_add(len)?;
                    }
                }
                0x2C => {
                    // Image descriptor
                    let lct_packed = *bytes.get(pos + 9)?;
                    pos += 10;
                    if lct_packed & 0x80 != 0 {
                        let lct_len = 3usize << ((lct_packed & 0x07) + 1);
                        pos = pos.saturating_add(lct_len);
                    }
                    // LZW minimum code size
                    pos = pos.checked_add(1)?;
                    while pos < bytes.len() {
                        let len = bytes[pos] as usize;
                        pos += 1;
                        if len == 0 {
                            break;
                        }
                        pos = pos.checked_add(len)?;
                    }
                }
                _ => break,
            }
        }
        Some(RepeatCount::Finite(1))
    }

    fn image_error(error: &ImageError, label: &str, size: u64) -> DecodeError {
        match error {
            ImageError::Limits(_) => (
                FailureKind::TooManyPixels,
                format!("This image ({size} bytes) is beyond the display limit of {MAX_IMAGE_SIDE} pixels per side and {} MiB of decoded pixels.", MAX_IMAGE_PIXEL_BYTES / (1024 * 1024)),
            ),
            ImageError::Unsupported(_) => (
                FailureKind::Unsupported,
                format!("This {label} variant ({size} bytes) is not supported."),
            ),
            _ => corrupt(label, size),
        }
    }

    fn decode_font(
        bytes: &[u8],
        format: FontFormat,
        size: u64,
    ) -> Result<DecodedFont, DecodeError> {
        let label = MediaKind::Font(format).label();
        let sfnt = match format {
            FontFormat::Ttf | FontFormat::Otf => bytes.to_vec(),
            FontFormat::Woff => {
                // `totalSfntSize` sits at offset 16 of the WOFF header.
                let declared = bytes
                    .get(16..20)
                    .and_then(|field| field.try_into().ok())
                    .map(u32::from_be_bytes)
                    .ok_or_else(|| corrupt(label, size))?;
                if declared > MAX_WOFF1_SFNT_BYTES {
                    return Err(corrupt(label, size));
                }
                wuff::decompress_woff1(bytes).map_err(|_| corrupt(label, size))?
            }
            FontFormat::Woff2 => wuff::decompress_woff2(bytes).map_err(|_| corrupt(label, size))?,
        };
        let face = ttf_parser::Face::parse(&sfnt, 0).map_err(|_| corrupt(label, size))?;
        if face.number_of_glyphs() == 0 {
            return Err(corrupt(label, size));
        }
        let family = font_name(
            &face,
            ttf_parser::name_id::TYPOGRAPHIC_FAMILY,
            ttf_parser::name_id::FAMILY,
        );
        let style = font_name(
            &face,
            ttf_parser::name_id::TYPOGRAPHIC_SUBFAMILY,
            ttf_parser::name_id::SUBFAMILY,
        );
        Ok(DecodedFont {
            format,
            family,
            style,
            sfnt,
        })
    }

    fn font_name(face: &ttf_parser::Face<'_>, preferred: u16, fallback: u16) -> Option<String> {
        [preferred, fallback]
            .into_iter()
            .find_map(|id| name_for(face, id))
    }

    fn name_for(face: &ttf_parser::Face<'_>, id: u16) -> Option<String> {
        let mut first = None;
        for name in face.names() {
            if name.name_id != id {
                continue;
            }
            let Some(text) = name.to_string().and_then(|text| sanitize_font_name(&text)) else {
                continue;
            };
            if name.language_id == 0x409 {
                return Some(text);
            }
            first.get_or_insert(text);
        }
        first
    }

    /// One background load and decode. A font is loaded only.
    ///
    /// The work runs on its own thread; the UI thread polls for the single
    /// outcome. A decoder that panics yields a safe failure instead of taking
    /// the app down.
    #[derive(Debug)]
    pub struct MediaTask {
        receiver: Receiver<MediaOutcome>,
        path: PathBuf,
        generation: RootGeneration,
        finished: bool,
    }

    impl MediaTask {
        /// Starts loading and decoding `path`.
        #[must_use]
        pub fn spawn(loader: MediaLoader, path: impl Into<PathBuf>) -> Self {
            Self::spawn_inner(loader, path.into(), None)
        }

        /// Like [`MediaTask::spawn`], and calls `wake` right after the outcome
        /// is queued.
        #[must_use]
        pub fn spawn_with_wake(
            loader: MediaLoader,
            path: impl Into<PathBuf>,
            wake: crate::Wake,
        ) -> Self {
            Self::spawn_inner(loader, path.into(), Some(wake))
        }

        fn spawn_inner(loader: MediaLoader, path: PathBuf, wake: Option<crate::Wake>) -> Self {
            let generation = loader.generation();
            let (sender, receiver) = mpsc::channel();
            let worker_path = path.clone();
            // A thread that cannot start drops the sender, which `poll` reports
            // as a safe failure.
            let _ = thread::Builder::new()
                .name("made-media-decode".to_owned())
                .spawn(move || {
                    let _ = sender.send(load_and(&loader, &worker_path, decode_for_view));
                    if let Some(wake) = wake {
                        wake();
                    }
                });
            Self {
                receiver,
                path,
                generation,
                finished: false,
            }
        }

        /// Starts decoding bytes that were read elsewhere, as a remote client
        /// does with the bytes the server sent: no file is opened.
        #[must_use]
        pub fn spawn_decode(file: MediaFile) -> Self {
            Self::spawn_decode_inner(file, None)
        }

        /// Like [`MediaTask::spawn_decode`], and calls `wake` right after the
        /// outcome is queued.
        #[must_use]
        pub fn spawn_decode_with_wake(file: MediaFile, wake: crate::Wake) -> Self {
            Self::spawn_decode_inner(file, Some(wake))
        }

        fn spawn_decode_inner(file: MediaFile, wake: Option<crate::Wake>) -> Self {
            let path = file.path.clone();
            let (sender, receiver) = mpsc::channel();
            let _ = thread::Builder::new()
                .name("made-media-decode".to_owned())
                .spawn(move || {
                    let _ = sender.send(decode_for_view(file));
                    if let Some(wake) = wake {
                        wake();
                    }
                });
            Self {
                receiver,
                path,
                generation: RootGeneration::INITIAL,
                finished: false,
            }
        }

        /// The path being loaded.
        #[must_use]
        pub fn path(&self) -> &Path {
            &self.path
        }

        /// The root generation the task started under.
        #[must_use]
        pub const fn generation(&self) -> RootGeneration {
            self.generation
        }

        /// Returns the outcome once it is ready, and `None` before that and
        /// after it was delivered.
        pub fn poll(&mut self) -> Option<MediaOutcome> {
            if self.finished {
                return None;
            }
            match self.receiver.try_recv() {
                Ok(outcome) => {
                    self.finished = true;
                    Some(outcome)
                }
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => {
                    self.finished = true;
                    Some(self.stopped())
                }
            }
        }

        /// Waits up to `timeout` for the outcome; intended for tests.
        pub fn wait(&mut self, timeout: Duration) -> Option<MediaOutcome> {
            let deadline = Instant::now() + timeout;
            loop {
                if let Some(outcome) = self.poll() {
                    return Some(outcome);
                }
                if self.finished || Instant::now() >= deadline {
                    return None;
                }
                thread::sleep(Duration::from_millis(5));
            }
        }

        fn stopped(&self) -> MediaOutcome {
            failed(
                self.path.clone(),
                FailureKind::Unreadable,
                "The image or font could not be loaded.".to_owned(),
            )
        }
    }
}
