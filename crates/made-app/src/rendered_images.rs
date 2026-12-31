//! The images of a rendered document: sources, budgets, loading and cache.
//!
//! A document is untrusted, and so is everything it names. [`ImageSource`]
//! decides from the written source alone what may be loaded: a relative path,
//! read under the path guard of the owning root, a `data:` URL of an image
//! type, or an `http` or `https` URL, requested only through the bounded
//! fetcher of `made_platform::image_fetch`. Anything else is refused before it
//! reaches a worker.
//!
//! [`ImageService`] is shared by the whole app. It runs at most [`FETCHES`]
//! fetches and [`DECODERS`] reads and decodes at once, serves the documents in
//! turn, and keeps what it downloaded in a bounded cache that is never written
//! to disk. [`DocumentImages`] belongs to one document: it holds the budgets,
//! asks for the images the view lays out, and owns their textures. Its frame
//! work is moving finished results and uploading at most [`UPLOAD_PER_FRAME`]
//! bytes of pixels; reading, fetching, hashing, decoding and scaling happen on
//! the workers, and a result nobody waits for any more is dropped.
//!
//! An image is recognized by its content. Raster images go through the bounded
//! decoders of the image view and are scaled down to the size they are shown
//! at. An SVG is drawn at that size by a process of its own
//! ([`crate::isolated_render`]), which a decode worker waits for, and a document
//! whose drawings spent [`FAILED_DRAWING_PER_DOCUMENT`] without a picture, or
//! [`DRAWING_PER_DOCUMENT`] in all, draws no more.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Read;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, ColorImage, TextureHandle, TextureId, TextureOptions, Vec2};
use made_explorer::markup::links::{
    byte_target, resolve_file, FileRef, LinkTarget, Resolution, TargetKind,
};
use made_explorer::media::decode::{
    decode, Decoded as DecodedMedia, DecodedFrame, FailureKind, MediaOutcome, RepeatCount,
};
use made_explorer::media::{ImageFormat, MediaFile, MediaKind, MAX_IMAGE_SIDE, MEDIA_SIZE_LIMIT};
use made_explorer::paths::PathGuard;
use made_platform::image_fetch::{self, FetchError, Fetched, MAX_BODY_BYTES};
use sha2::{Digest, Sha256};

use crate::animation::{AnimationFrame, AnimationPlayer, FrameStream, Playback};
use crate::isolated_render::{self, Ask, DrawError, SvgStream, Wanted};

/// Images loaded for one document.
pub const IMAGES_PER_DOCUMENT: usize = 256;
/// Decoded image memory of one document, in bytes.
pub const DECODED_PER_DOCUMENT: u64 = 256 * MIB;
/// Maximum pixel memory of the frames kept for one animated image in a
/// document. An animation with more of them is decoded as it plays.
pub const DOCUMENT_ANIMATION_MAX_BYTES: u64 = 32 * MIB;
/// Bytes downloaded for one document.
pub const DOWNLOADED_PER_DOCUMENT: u64 = 64 * MIB;
/// Longest side of a retained image, in pixels.
pub const DISPLAY_MAX_SIDE: u32 = 2048;
/// Fetches in flight at once, over the whole app.
pub const FETCHES: usize = 4;
/// Images read and decoded at once, over the whole app.
pub const DECODERS: usize = 2;
/// Downloaded bytes the session cache keeps.
pub const CACHE_BYTES: u64 = 128 * MIB;
/// Pixel bytes uploaded to the GPU in one frame: several images that fit
/// together, or one that does not fit alone (at most 16 MiB).
pub const UPLOAD_PER_FRAME: usize = 4 * MIB as usize;

const MIB: u64 = 1024 * 1024;
/// Images the session cache keeps.
const CACHE_ENTRIES: usize = 2048;
/// What a fetch reserves of the download budget when that much is left: the
/// largest body, and room for the handshake, headers and record overhead that
/// count as downloaded too.
const FETCH_SHARE: u64 = MAX_BODY_BYTES as u64 + 128 * 1024;
/// Time a document may spend on SVG drawings.
pub const DRAWING_PER_DOCUMENT: Duration = Duration::from_secs(120);
/// Time a document may spend on SVG drawings that end without a picture.
pub const FAILED_DRAWING_PER_DOCUMENT: Duration = Duration::from_secs(30);

// ── Sources ─────────────────────────────────────────────────────────────────

/// An image source that may be loaded, and what identifies it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ImageSource {
    key: [u8; 32],
    origin: Origin,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Origin {
    Local {
        /// `None` for a name that is not text, which no path of this machine
        /// is resolved from.
        file: Option<FileRef>,
        /// The path as bytes, for a machine whose names are bytes.
        written: Vec<u8>,
    },
    /// An absolute URL without its fragment, which is never sent.
    Web(Arc<str>),
    Data(Arc<str>),
}

impl ImageSource {
    /// What `target` may load, `None` for a source that is never loaded. The
    /// work grows with the length of the source: this runs on the parse worker.
    pub(crate) fn of(target: &LinkTarget) -> Option<Self> {
        let origin = match &target.kind {
            TargetKind::File(file) if !file.directory_hint && !file.path.is_empty() => {
                Origin::Local {
                    file: Some(file.clone()),
                    written: byte_target(&target.raw)?.path,
                }
            }
            TargetKind::Invalid => Origin::Local {
                file: None,
                written: byte_target(&target.raw)?.path,
            },
            TargetKind::Web { url } => {
                // The classifier drops tabs and newlines, as a browser does; a
                // URL written with one is not requested.
                let written = target.raw.trim_matches(|c: char| c <= ' ');
                if written != url || image_fetch::check_url(url).is_err() {
                    return None;
                }
                let sent = url.split_once('#').map_or(url.as_str(), |(sent, _)| sent);
                Origin::Web(sent.into())
            }
            TargetKind::Data { image: true } => Origin::Data(target.raw.as_str().into()),
            TargetKind::File(_)
            | TargetKind::Data { image: false }
            | TargetKind::Fragment(_)
            | TargetKind::Other { .. }
            | TargetKind::Empty => return None,
        };
        Some(Self {
            key: Sha256::digest(target.raw.as_bytes()).into(),
            origin,
        })
    }

    pub(crate) const fn key(&self) -> &[u8; 32] {
        &self.key
    }

    /// What it names, for an owner that shows the image itself.
    pub(crate) fn named(&self) -> Named<'_> {
        match &self.origin {
            Origin::Local { file, .. } => Named::File(file.as_ref()),
            Origin::Web(address) => Named::Web(address),
            Origin::Data(address) => Named::Data(address),
        }
    }
}

/// See [`ImageSource::named`].
pub(crate) enum Named<'a> {
    /// `None` for a name that is no text.
    File(Option<&'a FileRef>),
    /// A path that begins with a drive letter.
    Drive(&'a str),
    Web(&'a str),
    Data(&'a str),
}

/// Why an image is not shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageFailure {
    /// Outside the owning root, directly or through a symlink.
    OutsideRoot,
    /// Nothing is there.
    Missing,
    /// Not a regular file, or it could not be read.
    Unreadable,
    /// More than 16 MiB.
    TooLarge,
    /// Not a `data:` URL that can be decoded.
    InvalidData,
    /// The content is not a supported image.
    NotAnImage,
    /// A supported image that does not decode or is beyond the pixel bounds.
    Broken,
    /// An SVG that takes too long or too much memory to draw.
    TooComplex,
    /// The process that draws SVGs cannot be started.
    Unavailable,
    /// Made was replaced and has to be restarted to draw SVGs.
    Replaced,
    /// Remote images are not loaded by this process.
    RemoteOff,
    /// The server's helper cannot read the images of a document.
    NeedsHelper,
    /// The server that holds the document is not connected or does not answer.
    NotConnected,
    /// The fetch failed.
    Fetch(FetchError),
    /// The worker, or the process that drew it, stopped.
    Stopped,
}

impl ImageFailure {
    /// Whether the bytes are at fault, so that they would fail again.
    const fn is_the_contents(&self) -> bool {
        matches!(
            self,
            Self::TooLarge | Self::InvalidData | Self::NotAnImage | Self::Broken | Self::TooComplex
        )
    }
}

/// Reads a local image on a worker.
pub type LocalReader = Arc<dyn Fn(&FileRef) -> Result<Vec<u8>, ImageFailure> + Send + Sync>;

/// Where the local images of a document come from.
#[derive(Clone)]
enum Reader {
    Worker(LocalReader),
    /// Whoever holds the other end reads them, in its own time: no worker waits
    /// for it.
    Queue(Sender<ImageRequest>),
}

/// A local image that the owner of the document is asked to read, as from a
/// server. Dropped without an answer, the image fails.
pub struct ImageRequest {
    service: Arc<ImageService>,
    job: Job,
    written: Vec<u8>,
}

impl std::fmt::Debug for ImageRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImageRequest").finish_non_exhaustive()
    }
}

impl ImageRequest {
    /// What the document names: the percent-decoded path as written.
    #[must_use]
    pub fn written(&self) -> &[u8] {
        &self.written
    }

    /// Whether nobody waits for the image any more.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.job.cancelled()
    }

    /// Hands over what was read. It is recognized and decoded on a worker.
    pub fn answer(mut self, read: Result<Vec<u8>, ImageFailure>) {
        match read {
            Ok(bytes) => {
                self.job.bytes = Some(Arc::new(bytes));
                self.service.submit(Lane::Decode, self.job);
            }
            Err(failure) => self.job.finish(Err(failure.into())),
        }
    }
}

/// A reader of the images of `document`, a file of this machine, that reads
/// only regular files inside the root of `guard`.
#[must_use]
pub fn root_reader(guard: PathGuard, document: PathBuf) -> LocalReader {
    Arc::new(move |file| match resolve_file(&guard, &document, file) {
        Resolution::File(path) => read_regular(&path),
        Resolution::OutsideRoot => Err(ImageFailure::OutsideRoot),
        Resolution::Missing => Err(ImageFailure::Missing),
        Resolution::Folder(_) | Resolution::Unreadable => Err(ImageFailure::Unreadable),
    })
}

/// Reads a regular file of at most 16 MiB. As in the image view, anything else
/// is refused before it is opened, so a pipe or a device cannot block a worker.
fn read_regular(path: &Path) -> Result<Vec<u8>, ImageFailure> {
    let io = |error: std::io::Error| match error.kind() {
        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory => ImageFailure::Missing,
        _ => ImageFailure::Unreadable,
    };
    let check = |metadata: &std::fs::Metadata| {
        if !metadata.is_file() {
            return Err(ImageFailure::Unreadable);
        }
        if metadata.len() > MEDIA_SIZE_LIMIT {
            return Err(ImageFailure::TooLarge);
        }
        Ok(())
    };
    check(&std::fs::metadata(path).map_err(io)?)?;
    let file = made_platform::open_regular_nonblocking(path).map_err(io)?;
    let metadata = file.metadata().map_err(io)?;
    check(&metadata)?;
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(MEDIA_SIZE_LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(io)?;
    if bytes.len() as u64 > MEDIA_SIZE_LIMIT {
        return Err(ImageFailure::TooLarge);
    }
    Ok(bytes)
}

/// The bytes of a `data:` URL of at most 16 MiB.
fn data_bytes(raw: &str) -> Result<Vec<u8>, ImageFailure> {
    let (head, body) = raw.split_once(',').ok_or(ImageFailure::InvalidData)?;
    let body = body.split_once('#').map_or(body, |(body, _)| body);
    let base64 = head
        .rsplit_once(';')
        .is_some_and(|(_, last)| last.trim().eq_ignore_ascii_case("base64"));
    // An escape is three characters of one; four digits are three bytes.
    let least = body.len() as u64 / if base64 { 4 } else { 3 };
    if least > MEDIA_SIZE_LIMIT {
        return Err(ImageFailure::TooLarge);
    }
    let bytes = percent_bytes(body);
    let bytes = if base64 {
        base64_bytes(&bytes).ok_or(ImageFailure::InvalidData)?
    } else {
        bytes
    };
    if bytes.len() as u64 > MEDIA_SIZE_LIMIT {
        return Err(ImageFailure::TooLarge);
    }
    Ok(bytes)
}

fn percent_bytes(text: &str) -> Vec<u8> {
    let hex = |byte: Option<&u8>| byte.and_then(|byte| (*byte as char).to_digit(16));
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%' {
            if let (Some(high), Some(low)) = (hex(bytes.get(at + 1)), hex(bytes.get(at + 2))) {
                out.push((high * 16 + low) as u8);
                at += 3;
                continue;
            }
        }
        // The classifier already reads a target without these.
        if !matches!(bytes[at], b'\t' | b'\n' | b'\r') {
            out.push(bytes[at]);
        }
        at += 1;
    }
    out
}

/// Decodes base64 as a browser does: whitespace is ignored and the padding may
/// be missing.
fn base64_bytes(text: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3 + 3);
    let (mut value, mut bits, mut padding) = (0_u32, 0_u32, 0);
    for byte in text {
        let digit = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b' ' | b'\t' | b'\n' | b'\r' | 0x0c => continue,
            b'=' if padding < 2 => {
                padding += 1;
                continue;
            }
            _ => return None,
        };
        if padding > 0 {
            return None;
        }
        value = (value << 6 | u32::from(digit)) & 0x00ff_ffff;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((value >> bits) as u8);
        }
    }
    // A single digit at the end is no byte.
    (bits != 6).then_some(out)
}

// ── Content ─────────────────────────────────────────────────────────────────

/// What bytes are, by their content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Content {
    Raster(ImageFormat),
    Svg,
}

fn recognize(bytes: &[u8]) -> Option<Content> {
    let raster = match bytes {
        [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n', ..] => ImageFormat::Png,
        [0xff, 0xd8, 0xff, ..] => ImageFormat::Jpeg,
        [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => ImageFormat::Gif,
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => ImageFormat::Webp,
        [0, 0, 1, 0, ..] => ImageFormat::Ico,
        [b'B', b'M', ..] => ImageFormat::Bmp,
        _ => return is_svg(bytes).then_some(Content::Svg),
    };
    Some(Content::Raster(raster))
}

/// The kind of the image in `bytes`, for a view of its own.
pub(crate) fn image_kind(bytes: &[u8]) -> Option<MediaKind> {
    Some(match recognize(bytes)? {
        Content::Raster(format) => MediaKind::Image(format),
        Content::Svg => MediaKind::Svg,
    })
}

/// Whether `bytes` are XML text whose first element is `svg`.
fn is_svg(bytes: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    let mut rest = text.strip_prefix('\u{feff}').unwrap_or(text).trim_start();
    loop {
        let after = if rest.starts_with("<?") {
            rest.find("?>").map(|at| &rest[at + 2..])
        } else if rest.starts_with("<!--") {
            rest.find("-->").map(|at| &rest[at + 3..])
        } else if rest.starts_with("<!") {
            match rest.find(['[', '>']) {
                Some(at) if rest.as_bytes()[at] == b'[' => rest[at..]
                    .find(']')
                    .and_then(|end| rest[at + end..].find('>').map(|close| at + end + close)),
                found => found,
            }
            .map(|at| &rest[at + 1..])
        } else {
            break;
        };
        let Some(after) = after else { return false };
        rest = after.trim_start();
    }
    let Some(element) = rest.strip_prefix('<') else {
        return false;
    };
    let end = element
        .find(|c: char| c.is_whitespace() || matches!(c, '>' | '/'))
        .unwrap_or(element.len());
    let name = &element[..end];
    name.rsplit(':').next() == Some("svg")
}

// ── Sizes ───────────────────────────────────────────────────────────────────

/// The room the document gives an image, in points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Room {
    /// The declared sides.
    pub(crate) width: Option<f32>,
    pub(crate) height: Option<f32>,
    /// Width of the content around it.
    pub(crate) available: f32,
}

/// Shortest side an image is shown with, in points.
const SHORTEST: f32 = 1.0;

/// The size an image of `natural` size is shown at: its declared sides, with
/// the aspect ratio giving one that is not, scaled down to the content width.
pub(crate) fn shown_size(natural: Vec2, room: Room) -> Vec2 {
    let size = match (room.width, room.height) {
        (Some(width), Some(height)) => Vec2::new(width, height),
        (Some(width), None) => Vec2::new(width, width * natural.y / natural.x),
        (None, Some(height)) => Vec2::new(height * natural.x / natural.y, height),
        (None, None) => natural,
    };
    let limit = MAX_IMAGE_SIDE as f32;
    let mut scale = (limit / size.x).min(limit / size.y).min(1.0);
    if room.available > 0.0 && size.x * scale > room.available {
        scale = room.available / size.x;
    }
    (size * scale).max(Vec2::splat(SHORTEST))
}

// ── Budgets ─────────────────────────────────────────────────────────────────

/// What a document spent.
#[derive(Debug, Default)]
struct Budget {
    downloaded: u64,
    /// Reserved by the fetches in flight.
    reserved: u64,
    fetching: usize,
    decoded: u64,
    /// Time spent on SVG drawings.
    drawing: Duration,
    /// And on those that ended without a picture.
    failed_drawing: Duration,
}

impl Budget {
    /// What the fetches in flight and the ended ones leave to download.
    fn left(&self) -> u64 {
        DOWNLOADED_PER_DOCUMENT
            .saturating_sub(self.downloaded)
            .saturating_sub(self.reserved)
    }

    /// Whether a fetch can start, or be told that nothing is left.
    fn admits(&self) -> bool {
        self.left() >= FETCH_SHARE || self.fetching == 0
    }

    /// Whether another SVG may be drawn.
    fn may_draw(&self) -> bool {
        self.failed_drawing < FAILED_DRAWING_PER_DOCUMENT && self.drawing < DRAWING_PER_DOCUMENT
    }

    /// Reserves a share for a fetch; `None` when there is none. Only a fetch that runs alone gets less
    /// than a whole one, so none fails for bytes another one holds and does
    /// not use.
    fn reserve(&mut self) -> Option<u64> {
        let share = self.left().min(FETCH_SHARE);
        if share == 0 || !self.admits() {
            return None;
        }
        self.reserved += share;
        self.fetching += 1;
        Some(share)
    }

    /// Ends a fetch: its share is given back and what it downloaded, which may
    /// be a little more, is spent.
    fn settle(&mut self, share: u64, downloaded: u64) {
        self.reserved = self.reserved.saturating_sub(share);
        self.fetching = self.fetching.saturating_sub(1);
        self.downloaded = self.downloaded.saturating_add(downloaded);
    }
}

/// What the workers share with a document.
#[derive(Debug)]
struct Owner {
    id: u64,
    budget: Mutex<Budget>,
    /// When a worker last took up one of its images.
    served: AtomicU64,
}

impl Owner {
    fn budget(&self) -> MutexGuard<'_, Budget> {
        locked(&self.budget)
    }
}

/// Decoded bytes taken from the budget of a document, until they are dropped.
struct Reserved {
    owner: Arc<Owner>,
    bytes: u64,
}

impl Reserved {
    /// Reserves the pixels of an image of `size`, unless they are too many.
    #[cfg(test)]
    fn pixels(owner: &Arc<Owner>, size: [u32; 2]) -> Result<Self, Miss> {
        Self::animation_pixels(owner, size, 1)
    }

    /// Reserves the pixels of `frames` frames of `size`, unless they exceed the
    /// document's decoded memory budget.
    fn animation_pixels(owner: &Arc<Owner>, size: [u32; 2], frames: usize) -> Result<Self, Miss> {
        let per_frame = u64::from(size[0])
            .checked_mul(u64::from(size[1]))
            .and_then(|px| px.checked_mul(4))
            .ok_or(Miss::Budget)?;
        let bytes = per_frame
            .checked_mul(frames.max(1) as u64)
            .ok_or(Miss::Budget)?;
        Self::bytes(owner, bytes)
    }

    /// Reserves `bytes`, unless they exceed the document's decoded memory
    /// budget.
    fn bytes(owner: &Arc<Owner>, bytes: u64) -> Result<Self, Miss> {
        let mut budget = owner.budget();
        let total = budget.decoded.saturating_add(bytes);
        if total > DECODED_PER_DOCUMENT {
            return Err(Miss::Budget);
        }
        budget.decoded = total;
        Ok(Self {
            owner: Arc::clone(owner),
            bytes,
        })
    }
}

impl Drop for Reserved {
    fn drop(&mut self) {
        let mut budget = self.owner.budget();
        budget.decoded = budget.decoded.saturating_sub(self.bytes);
    }
}

// ── Jobs ────────────────────────────────────────────────────────────────────

/// Why a job has no image.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Miss {
    Failed(ImageFailure),
    /// A budget of the document is used up.
    Budget,
    /// The bytes of a shown image are not kept any more.
    Gone,
}

impl From<ImageFailure> for Miss {
    fn from(failure: ImageFailure) -> Self {
        Self::Failed(failure)
    }
}

/// An image ready to be uploaded.
struct Decoded {
    image: ColorImage,
    delay_ms: u32,
    extra_frames: Vec<(ColorImage, u32)>,
    /// Plays an animation whose frames are not kept.
    frames: Option<Box<FrameStream>>,
    stream: Option<SvgStream>,
    repeat: RepeatCount,
    natural: Vec2,
    vector: bool,
    reserved: Reserved,
}

struct Done {
    request: u64,
    result: Result<Decoded, Miss>,
}

/// One image a document waits for.
struct Job {
    owner: Arc<Owner>,
    request: u64,
    cancelled: Arc<AtomicBool>,
    /// Its SVG is being drawn.
    drawing: Arc<AtomicBool>,
    /// It was cancelled for another size of the same image.
    resized: Arc<AtomicBool>,
    source: Arc<ImageSource>,
    reader: Reader,
    wanted: Wanted,
    /// A larger picture of an image that is shown: never downloaded again.
    again: bool,
    /// What was downloaded, or read elsewhere, for it.
    bytes: Option<Arc<Vec<u8>>>,
    done: Option<Sender<Done>>,
    ctx: egui::Context,
}

impl Job {
    fn finish(&mut self, result: Result<Decoded, Miss>) {
        let Some(done) = self.done.take() else { return };
        let request = self.request;
        // Nobody waits for the image of a closed document.
        if done.send(Done { request, result }).is_ok() && !self.cancelled() {
            self.ctx.request_repaint();
        }
    }

    fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    fn url(&self) -> Option<&Arc<str>> {
        match &self.source.origin {
            Origin::Web(url) => Some(url),
            Origin::Local { .. } | Origin::Data(_) => None,
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        // A worker that panicked still answers.
        self.finish(Err(ImageFailure::Stopped.into()));
    }
}

// ── Cache ───────────────────────────────────────────────────────────────────

struct Cached {
    bytes: Arc<Vec<u8>>,
    used: u64,
}

/// Downloaded images by URL, for as long as the app runs.
#[derive(Default)]
struct Cache {
    entries: HashMap<Arc<str>, Cached>,
    bytes: u64,
    clock: u64,
}

impl Cache {
    fn get(&mut self, url: &str) -> Option<Arc<Vec<u8>>> {
        self.clock += 1;
        let entry = self.entries.get_mut(url)?;
        entry.used = self.clock;
        Some(Arc::clone(&entry.bytes))
    }

    fn insert(&mut self, url: &Arc<str>, bytes: Arc<Vec<u8>>) {
        self.remove(url);
        self.clock += 1;
        self.bytes += bytes.len() as u64;
        let used = self.clock;
        self.entries.insert(Arc::clone(url), Cached { bytes, used });
        while self.bytes > CACHE_BYTES || self.entries.len() > CACHE_ENTRIES {
            let oldest = self.entries.iter().min_by_key(|(_, cached)| cached.used);
            let Some(oldest) = oldest.map(|(url, _)| Arc::clone(url)) else {
                return;
            };
            self.remove(&oldest);
        }
    }

    fn remove(&mut self, url: &str) {
        if let Some(gone) = self.entries.remove(url) {
            self.bytes -= gone.bytes.len() as u64;
        }
    }
}

// ── The service ─────────────────────────────────────────────────────────────

/// Fetches a remote image. A test supplies its own, so it needs no network.
pub trait Fetch: Send + Sync {
    /// Fetches `url`, downloading at most `budget` bytes.
    fn fetch(&self, url: &str, budget: u64) -> Fetched;
}

struct PlatformFetch;

impl Fetch for PlatformFetch {
    fn fetch(&self, url: &str, budget: u64) -> Fetched {
        image_fetch::fetch(url, budget)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Lane {
    /// Reading, decoding and scaling.
    Decode,
    /// Downloading.
    Fetch,
}

#[derive(Default)]
struct LaneState {
    waiting: VecDeque<Job>,
    threads: usize,
    /// The document each running job belongs to.
    running: Vec<u64>,
    /// URLs being fetched.
    urls: HashSet<Arc<str>>,
}

impl LaneState {
    /// Takes the next job: of the document with the fewest running, and of
    /// those the one served longest ago. `admit` tells which ones can run.
    fn take(&mut self, clock: &AtomicU64, admit: impl Fn(&Self, &Job) -> bool) -> Option<Job> {
        let mut best: Option<((usize, u64), usize)> = None;
        for (index, job) in self.waiting.iter().enumerate() {
            let owner = job.owner.id;
            let busy = self.running.iter().filter(|id| **id == owner).count();
            let rank = (busy, job.owner.served.load(Ordering::Relaxed));
            if best.is_none_or(|(least, _)| rank < least) && admit(self, job) {
                best = Some((rank, index));
            }
        }
        let job = self.waiting.remove(best?.1)?;
        let now = clock.fetch_add(1, Ordering::Relaxed);
        job.owner.served.store(now, Ordering::Relaxed);
        self.running.push(job.owner.id);
        Some(job)
    }

    fn end(&mut self, owner: u64) {
        if let Some(at) = self.running.iter().position(|id| *id == owner) {
            self.running.swap_remove(at);
        }
    }
}

/// Loads the images of every document of the app.
pub struct ImageService {
    fetch: OnceLock<Arc<dyn Fetch>>,
    decoding: Mutex<LaneState>,
    fetching: Mutex<LaneState>,
    cache: Mutex<Cache>,
    clock: AtomicU64,
}

impl std::fmt::Debug for ImageService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImageService").finish_non_exhaustive()
    }
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl ImageService {
    fn empty() -> Self {
        Self {
            fetch: OnceLock::new(),
            decoding: Mutex::default(),
            fetching: Mutex::default(),
            cache: Mutex::default(),
            clock: AtomicU64::new(1),
        }
    }

    /// A service of its own, with its own cache, that fetches with `fetch`.
    #[must_use]
    pub fn new(fetch: Arc<dyn Fetch>) -> Arc<Self> {
        let service = Self::empty();
        // Nothing else has set it.
        let _ = service.fetch.set(fetch);
        Arc::new(service)
    }

    /// The service of the app. It requests nothing until
    /// [`Self::allow_remote`], so a test that builds part of the app never
    /// reaches the network.
    #[must_use]
    pub fn shared() -> Arc<Self> {
        static SHARED: LazyLock<Arc<ImageService>> =
            LazyLock::new(|| Arc::new(ImageService::empty()));
        Arc::clone(&SHARED)
    }

    /// Lets the service of the app load remote images. The running app calls
    /// this once, at its start.
    pub fn allow_remote() {
        // A second call changes nothing.
        let _ = Self::shared().fetch.set(Arc::new(PlatformFetch));
    }

    /// The image at `url` that the user asked for, with the rules and limits of
    /// any other but kept nowhere here. Waits for the network.
    pub(crate) fn load_once(&self, url: &str) -> Option<Vec<u8>> {
        let sent = url.split_once('#').map_or(url, |(sent, _)| sent);
        image_fetch::check_url(sent).ok()?;
        let bytes = self.fetch.get()?.fetch(sent, FETCH_SHARE).result.ok()?;
        (bytes.len() <= MAX_BODY_BYTES && recognize(&bytes).is_some()).then_some(bytes)
    }

    /// Bytes in the session cache.
    #[must_use]
    pub fn cached_bytes(&self) -> u64 {
        locked(&self.cache).bytes
    }

    fn lane(&self, lane: Lane) -> &Mutex<LaneState> {
        match lane {
            Lane::Decode => &self.decoding,
            Lane::Fetch => &self.fetching,
        }
    }

    fn submit(self: &Arc<Self>, lane: Lane, job: Job) {
        locked(self.lane(lane)).waiting.push_back(job);
        self.start_threads(lane);
    }

    /// Starts as many threads as there are jobs for, within the limit.
    fn start_threads(self: &Arc<Self>, lane: Lane) {
        let (limit, name) = match lane {
            Lane::Decode => (DECODERS, "made-image-decode"),
            Lane::Fetch => (FETCHES, "made-image-fetch"),
        };
        loop {
            {
                let mut state = locked(self.lane(lane));
                let idle = state.threads - state.running.len();
                if state.threads >= limit || idle >= state.waiting.len() {
                    return;
                }
                state.threads += 1;
            }
            let service = Arc::clone(self);
            let spawned = std::thread::Builder::new()
                .name(name.to_owned())
                .spawn(move || service.work(lane));
            if spawned.is_err() {
                let abandoned = {
                    let mut state = locked(self.lane(lane));
                    state.threads -= 1;
                    if state.threads > 0 {
                        VecDeque::new()
                    } else {
                        std::mem::take(&mut state.waiting)
                    }
                };
                // Dropped jobs answer that they failed, without the lock.
                drop(abandoned);
                return;
            }
        }
    }

    fn work(self: &Arc<Self>, lane: Lane) {
        loop {
            let taken = {
                let mut state = locked(self.lane(lane));
                let taken = match lane {
                    Lane::Decode => state.take(&self.clock, |_, _| true).map(|job| (job, None)),
                    Lane::Fetch => self.take_fetch(&mut state),
                };
                if taken.is_none() {
                    state.threads -= 1;
                }
                taken
            };
            let Some((job, share)) = taken else { return };
            let owner = Arc::clone(&job.owner);
            let url = share.is_some().then(|| job.url().cloned()).flatten();
            // A job that panics loses its image, not the worker.
            drop(catch_unwind(AssertUnwindSafe(|| match share {
                None => self.decode(job),
                Some(share) => self.download(job, share),
            })));
            {
                let mut state = locked(self.lane(lane));
                state.end(owner.id);
                if let Some(url) = url {
                    state.urls.remove(&url);
                }
            }
            // What waited for this one may run now, also elsewhere.
            self.start_threads(lane);
        }
    }

    /// The next fetch and its share: not one of a URL that is being fetched,
    /// whose bytes will be in the cache, nor one that waits for its document's
    /// other fetches.
    fn take_fetch(&self, state: &mut LaneState) -> Option<(Job, Option<u64>)> {
        let job = state.take(&self.clock, |state, job| {
            let busy = job.url().is_some_and(|url| state.urls.contains(url));
            !busy && job.owner.budget().admits()
        })?;
        if let Some(url) = job.url() {
            state.urls.insert(Arc::clone(url));
        }
        // A share of nothing: the budget is used up.
        let share = job.owner.budget().reserve().unwrap_or(0);
        Some((job, Some(share)))
    }

    fn download(self: &Arc<Self>, mut job: Job, share: u64) {
        /// Gives the share back, whatever ends the fetch.
        struct Settle<'a> {
            owner: &'a Owner,
            share: u64,
            downloaded: u64,
        }
        impl Drop for Settle<'_> {
            fn drop(&mut self) {
                if self.share > 0 {
                    self.owner.budget().settle(self.share, self.downloaded);
                }
            }
        }
        let owner = Arc::clone(&job.owner);
        let mut settle = Settle {
            owner: &owner,
            share,
            downloaded: 0,
        };
        let Some(url) = job.url().cloned() else {
            return;
        };
        if job.cancelled() {
            return;
        }
        // Another document may have loaded it meanwhile.
        let cached = locked(&self.cache).get(&url);
        let result = match (cached, self.fetch.get(), share) {
            (Some(bytes), _, _) => Ok(bytes),
            (None, None, _) => Err(Miss::Failed(ImageFailure::RemoteOff)),
            (None, Some(_), 0) => Err(Miss::Budget),
            (None, Some(fetch), _) => {
                // Until it says otherwise it used its share.
                settle.downloaded = share;
                let fetched = fetch.fetch(&url, share);
                settle.downloaded = fetched.downloaded;
                self.accept(&url, share, fetched.result)
            }
        };
        drop(settle);
        match result {
            Ok(bytes) => {
                job.bytes = Some(bytes);
                self.submit(Lane::Decode, job);
            }
            Err(miss) => job.finish(Err(miss)),
        }
    }

    /// Keeps what was downloaded for `url` when it is an image.
    fn accept(
        &self,
        url: &Arc<str>,
        share: u64,
        result: Result<Vec<u8>, FetchError>,
    ) -> Result<Arc<Vec<u8>>, Miss> {
        let bytes = result.map_err(|error| match error {
            // Not more than the document has left.
            FetchError::BudgetExceeded if share < FETCH_SHARE => Miss::Budget,
            FetchError::BudgetExceeded => ImageFailure::TooLarge.into(),
            error => ImageFailure::Fetch(error).into(),
        })?;
        if bytes.len() > MAX_BODY_BYTES {
            return Err(ImageFailure::TooLarge.into());
        }
        if recognize(&bytes).is_none() {
            return Err(ImageFailure::NotAnImage.into());
        }
        let bytes = Arc::new(bytes);
        locked(&self.cache).insert(url, Arc::clone(&bytes));
        Ok(bytes)
    }

    fn decode(self: &Arc<Self>, mut job: Job) {
        if job.cancelled() {
            return;
        }
        let source = Arc::clone(&job.source);
        let bytes = match &source.origin {
            Origin::Local { file, written } => match (&job.reader, job.bytes.take()) {
                (_, Some(bytes)) => Ok(bytes),
                (Reader::Worker(read), None) => file
                    .as_ref()
                    .ok_or(ImageFailure::Missing)
                    .and_then(|file| read(file))
                    .map(Arc::new),
                (Reader::Queue(queue), None) => {
                    let (queue, ctx) = (queue.clone(), job.ctx.clone());
                    // With nobody to read it, it is dropped and fails.
                    drop(queue.send(ImageRequest {
                        service: Arc::clone(self),
                        written: written.clone(),
                        job,
                    }));
                    ctx.request_repaint();
                    return;
                }
            },
            Origin::Data(raw) => data_bytes(raw).map(Arc::new),
            Origin::Web(url) => {
                let known = job.bytes.take().or_else(|| locked(&self.cache).get(url));
                match known {
                    Some(bytes) => Ok(bytes),
                    // A larger picture of what is shown costs no download.
                    None if job.again => {
                        job.finish(Err(Miss::Gone));
                        return;
                    }
                    None => {
                        self.submit(Lane::Fetch, job);
                        return;
                    }
                }
            }
        };
        let decoded = bytes.map_err(Miss::from).and_then(|bytes| {
            match recognize(&bytes).ok_or(ImageFailure::NotAnImage)? {
                Content::Raster(format) => decode_raster(&job, format, bytes),
                Content::Svg => decode_svg(&job, bytes),
            }
        });
        if let (Err(Miss::Failed(failure)), Origin::Web(url)) = (&decoded, &source.origin) {
            // A retry asks for what cannot be shown again.
            if failure.is_the_contents() {
                locked(&self.cache).remove(url);
            }
        }
        job.finish(decoded);
    }

    /// Drops what waits for `owner`, or only one request of it.
    fn purge(&self, owner: u64, request: Option<u64>) {
        for lane in [Lane::Decode, Lane::Fetch] {
            let mut gone = Vec::new();
            {
                let mut state = locked(self.lane(lane));
                for job in std::mem::take(&mut state.waiting) {
                    let own = job.owner.id == owner;
                    if own && request.is_none_or(|request| job.request == request) {
                        gone.push(job);
                    } else {
                        state.waiting.push_back(job);
                    }
                }
            }
            // Dropped without the lock.
            drop(gone);
        }
    }
}

// ── Decoding ────────────────────────────────────────────────────────────────

/// Reserves up to `frame_count` frames for an animation, degrading down to a
/// single frame when remaining document budget shrinks concurrently.
fn reserve_animation_frames(
    owner: &Arc<Owner>,
    size: [u32; 2],
    frame_count: usize,
) -> Option<(usize, Reserved)> {
    let frame_bytes = u64::from(size[0]) * u64::from(size[1]) * 4;
    let mut count = frame_count.max(1);
    loop {
        match Reserved::animation_pixels(owner, size, count) {
            Ok(res) => return Some((count, res)),
            Err(_) if count > 1 => {
                let remaining = DECODED_PER_DOCUMENT.saturating_sub(owner.budget().decoded);
                let fit = remaining.checked_div(frame_bytes).unwrap_or(1) as usize;
                count = fit.min(count - 1).max(1);
            }
            Err(_) => return None,
        }
    }
}

/// Has an SVG drawn, by a process of its own.
fn decode_svg(job: &Job, bytes: Arc<Vec<u8>>) -> Result<Decoded, Miss> {
    let max_anim_bytes = {
        let budget = job.owner.budget();
        if !budget.may_draw() {
            return Err(Miss::Budget);
        }
        DECODED_PER_DOCUMENT
            .saturating_sub(budget.decoded)
            .min(DOCUMENT_ANIMATION_MAX_BYTES)
    };
    let reserved = Arc::new(Mutex::new(None));
    let accept = {
        let (owner, reserved) = (Arc::clone(&job.owner), Arc::clone(&reserved));
        Box::new(move |size, _frame_count: u32| {
            let Some((count, res)) = reserve_animation_frames(&owner, size, 1) else {
                return 0;
            };
            *locked(&reserved) = Some(res);
            count as u32
        })
    };
    job.drawing.store(true, Ordering::Relaxed);
    let stop = || job.cancelled().then_some(DrawError::Cancelled);
    let begun = Instant::now();
    let drawn = isolated_render::draw_stream(
        Ask::Image {
            wanted: job.wanted,
            max_anim_bytes,
        },
        bytes,
        accept,
        Some(&job.ctx),
        &stop,
    );
    let spent = match &drawn.result {
        // Nothing was drawn, or it ended for what the user did.
        Err(DrawError::Unavailable | DrawError::Replaced) => Duration::ZERO,
        Err(DrawError::Cancelled | DrawError::Lapsed) => {
            if job.resized.load(Ordering::Relaxed) {
                // Its start counts as well: it can be ended before it draws.
                begun.elapsed()
            } else {
                Duration::ZERO
            }
        }
        _ => drawn.spent,
    };
    {
        let mut budget = job.owner.budget();
        budget.drawing += spent;
        if drawn.result.is_err() {
            budget.failed_drawing += spent;
        }
    }
    job.drawing.store(false, Ordering::Relaxed);
    let reserved = locked(&reserved).take();
    match (drawn.result, reserved) {
        (Ok(picture), Some(reserved)) => Ok(Decoded {
            image: picture.image,
            delay_ms: picture.delay_ms,
            extra_frames: Vec::new(),
            frames: None,
            stream: picture.stream,
            repeat: picture.repeat,
            natural: picture.natural,
            vector: true,
            reserved,
        }),
        (Ok(_), None) | (Err(DrawError::Refused), _) => Err(Miss::Budget),
        (Err(error), _) => Err(Miss::Failed(match error {
            DrawError::Replaced => ImageFailure::Replaced,
            DrawError::Unavailable => ImageFailure::Unavailable,
            DrawError::TooComplex => ImageFailure::TooComplex,
            DrawError::Cancelled | DrawError::Lapsed | DrawError::Stopped => ImageFailure::Stopped,
            _ => ImageFailure::Broken,
        })),
    }
}

fn decode_raster(job: &Job, format: ImageFormat, bytes: Arc<Vec<u8>>) -> Result<Decoded, Miss> {
    let file = MediaFile {
        path: PathBuf::new(),
        kind: MediaKind::Image(format),
        size: bytes.len() as u64,
        bytes: Arc::try_unwrap(bytes).unwrap_or_else(|shared| shared.as_ref().clone()),
    };
    let image = match decode(file) {
        MediaOutcome::Ready(item) => match item.content {
            DecodedMedia::Image(image) => image,
            DecodedMedia::Svg(_) | DecodedMedia::Font(_) | DecodedMedia::FontFile(_) => {
                return Err(ImageFailure::NotAnImage.into())
            }
        },
        MediaOutcome::Failed(failure) => {
            return Err(match failure.kind {
                FailureKind::Mismatch => ImageFailure::NotAnImage,
                _ => ImageFailure::Broken,
            }
            .into())
        }
    };
    if image.width == 0 || image.height == 0 {
        return Err(ImageFailure::Broken.into());
    }
    let natural = Vec2::new(image.width as f32, image.height as f32);
    let size = job.wanted.pixels(natural, false);
    let frame_bytes = u64::from(size[0]) * u64::from(size[1]) * 4;
    let max_frames = DOCUMENT_ANIMATION_MAX_BYTES
        .checked_div(frame_bytes)
        .map_or(1, |n| n.max(1) as usize);
    let target_dims = size.map(|side| side as usize);
    let all = image.frame_count();
    let mut kept = None;
    if !image.cut && all <= max_frames {
        kept = Reserved::animation_pixels(&job.owner, size, all).ok();
    }
    if kept.is_none() && image.is_animated() {
        // The frame shown, the next one, and what decoding needs. Without room
        // for them, the first frames play.
        let streamed = image.source.as_ref().and_then(|source| {
            Reserved::bytes(&job.owner, 2 * frame_bytes + source.held_bytes()).ok()
        });
        if let (Some(source), Some(reserved)) = (image.source.clone(), streamed) {
            let from = [image.width, image.height];
            let picture = move |frame: &DecodedFrame| {
                ColorImage::new(target_dims, shrink(&frame.rgba, from, size))
            };
            return Ok(Decoded {
                image: ColorImage::new(target_dims, shrink(&image.rgba, from, size)),
                delay_ms: image.delay_ms,
                extra_frames: Vec::new(),
                frames: Some(Box::new(FrameStream::new(
                    source,
                    image.repeat,
                    image.delay_ms,
                    picture,
                ))),
                stream: None,
                repeat: image.repeat,
                natural,
                vector: false,
                reserved,
            });
        }
        if job.wanted.least != [1, 1] {
            // It is shown already: the picture it has, scaled, plays on.
            return Err(Miss::Budget);
        }
    }
    let (reserved, retained_count) = if let Some(reserved) = kept {
        (reserved, all)
    } else {
        let mut count = all.min(max_frames).max(1);
        loop {
            match Reserved::animation_pixels(&job.owner, size, count) {
                Ok(reserved) => break (reserved, count),
                Err(_) if count > 1 => {
                    // Gracefully degrade to fewer frames (down to frame 0) without
                    // failing or marking the image withheld.
                    let remaining = DECODED_PER_DOCUMENT.saturating_sub(job.owner.budget().decoded);
                    let fit = remaining.checked_div(frame_bytes).unwrap_or(1) as usize;
                    count = fit.min(count - 1).max(1);
                }
                Err(miss) => return Err(miss),
            }
        }
    };
    let pixels = shrink(&image.rgba, [image.width, image.height], size);
    let mut extra_frames = Vec::with_capacity(retained_count.saturating_sub(1));
    for extra in image
        .extra_frames
        .iter()
        .take(retained_count.saturating_sub(1))
    {
        let extra_pixels = shrink(&extra.rgba, [image.width, image.height], size);
        extra_frames.push((ColorImage::new(target_dims, extra_pixels), extra.delay_ms));
    }
    Ok(Decoded {
        image: ColorImage::new(target_dims, pixels),
        delay_ms: image.delay_ms,
        extra_frames,
        frames: None,
        stream: None,
        repeat: image.repeat,
        natural,
        vector: false,
        reserved,
    })
}

/// A site's icon, given as a `data:` address or as its file, at most `side`
/// pixels a side. An SVG is drawn by a process of its own, like any other.
pub(crate) fn site_icon(bytes: Vec<u8>, side: u32) -> Option<ColorImage> {
    match recognize(&bytes)? {
        Content::Raster(format) => {
            let file = MediaFile {
                path: PathBuf::new(),
                kind: MediaKind::Image(format),
                size: bytes.len() as u64,
                bytes,
            };
            let MediaOutcome::Ready(item) = decode(file) else {
                return None;
            };
            let DecodedMedia::Image(image) = item.content else {
                return None;
            };
            let from = [image.width, image.height];
            let longest = image.width.max(image.height);
            if from.contains(&0) {
                return None;
            }
            let size = from.map(|length| {
                (u64::from(length) * u64::from(side.min(longest)) / u64::from(longest)).max(1)
                    as u32
            });
            Some(ColorImage::new(
                size.map(|length| length as usize),
                shrink(&image.rgba, from, size),
            ))
        }
        Content::Svg => {
            let wanted = Wanted {
                room: Room {
                    available: side as f32,
                    width: Some(side as f32),
                    height: None,
                },
                pixels_per_point: 1.0,
                least: [1, 1],
            };
            let ask = Ask::Image {
                wanted,
                max_anim_bytes: 0,
            };
            let accept = Box::new(|_, _| 1);
            isolated_render::draw_stream(ask, Arc::new(bytes), accept, None, &|| None)
                .result
                .ok()
                .map(|picture| picture.image)
        }
    }
}

/// The contents of a `data:` address.
pub(crate) fn data_address_bytes(address: &str) -> Option<Vec<u8>> {
    data_bytes(address).ok()
}

/// Scales straight RGBA8 pixels down to `size`, at most `from` per side: each
/// pixel is the average of the area it covers, alpha counted in, so nothing of
/// what is transparent bleeds into an edge.
pub(crate) fn shrink(rgba: &[u8], from: [u32; 2], size: [u32; 2]) -> Vec<Color32> {
    let [from_w, from_h] = from.map(|side| side as usize);
    let [to_w, to_h] = size.map(|side| side as usize);
    if from == size {
        return rgba
            .as_chunks::<4>()
            .0
            .iter()
            .map(|[r, g, b, a]| Color32::from_rgba_unmultiplied(*r, *g, *b, *a))
            .collect();
    }
    // Per side: the first source pixel and the weight of each one covered.
    let spans = |from: usize, to: usize| -> Vec<(usize, Vec<f32>)> {
        let step = from as f64 / to as f64;
        (0..to)
            .map(|at| {
                let (start, end) = (at as f64 * step, (at + 1) as f64 * step);
                let first = start.floor() as usize;
                let last = (end.ceil() as usize).clamp(first + 1, from);
                let weights = (first..last)
                    .map(|pixel| {
                        let covered = end.min((pixel + 1) as f64) - start.max(pixel as f64);
                        (covered.max(0.0) / step) as f32
                    })
                    .collect();
                (first, weights)
            })
            .collect()
    };
    let columns = spans(from_w, to_w);
    let mut out = Vec::with_capacity(to_w * to_h);
    let mut sums = vec![[0.0_f32; 4]; to_w];
    for (first, weights) in spans(from_h, to_h) {
        sums.fill([0.0; 4]);
        for (row, down) in weights.iter().enumerate() {
            let line = &rgba[(first + row) * from_w * 4..][..from_w * 4];
            for (sum, (first, weights)) in sums.iter_mut().zip(&columns) {
                let (pixels, _) = line[first * 4..].as_chunks::<4>();
                for (pixel, across) in pixels.iter().zip(weights) {
                    let weight = across * down;
                    let alpha = f32::from(pixel[3]) * weight;
                    let color = alpha / 255.0;
                    sum[0] += f32::from(pixel[0]) * color;
                    sum[1] += f32::from(pixel[1]) * color;
                    sum[2] += f32::from(pixel[2]) * color;
                    sum[3] += alpha;
                }
            }
        }
        out.extend(sums.iter().map(|sum| {
            let [r, g, b, a] = sum.map(|value| value.round() as u8);
            Color32::from_rgba_premultiplied(r, g, b, a)
        }));
    }
    out
}

// ── The images of one document ──────────────────────────────────────────────

/// How an image is painted.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Look {
    /// Its place shows the alternative text.
    Waiting,
    /// Its place shows the alternative text and a broken-image mark.
    Broken,
    Ready(TextureId),
}

struct Shown {
    texture: TextureHandle,
    size: [u32; 2],
    animation: Option<Playback>,
    stream: Option<SvgStream>,
    reserved: Reserved,
}

enum State {
    /// Not asked for yet.
    Idle,
    Waiting,
    Ready(Shown),
    Failed(ImageFailure),
    /// A budget of the document is used up.
    Withheld,
}

/// Whether what is shown can be decoded again, larger.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Again {
    /// From the bytes that are kept.
    Kept,
    /// Not any larger.
    No,
    /// Its bytes are not kept: only Refresh may request them.
    Gone,
    /// Refresh did: the next request may download.
    Download,
}

struct Request {
    id: u64,
    cancelled: Arc<AtomicBool>,
    drawing: Arc<AtomicBool>,
    /// It was cancelled for another size of the same image.
    resized: Arc<AtomicBool>,
    wanted: Wanted,
}

/// What the places of an image ask for in a frame.
#[derive(Default)]
struct Wish {
    largest: Option<Wanted>,
    /// The pixels they need together, once it is loaded.
    least: [u32; 2],
    /// One of them asks for the size that is being drawn.
    running: bool,
}

struct Entry {
    source: Arc<ImageSource>,
    state: State,
    request: Option<Request>,
    natural: Vec2,
    vector: bool,
    again: Again,
    wish: Wish,
    /// In the last frame a place asked for the size that is being drawn.
    held: bool,
    /// When its place last changed, see [`DocumentImages::epoch`].
    changed: u64,
}

impl Entry {
    fn bytes(&self) -> u64 {
        match &self.state {
            State::Ready(shown) => shown.reserved.bytes,
            _ => 0,
        }
    }
}

/// Counters of a document's images, for tests and diagnostics.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ImageStats {
    /// Images shown.
    pub ready: usize,
    /// Images being loaded.
    pub waiting: usize,
    /// Images that failed.
    pub failed: usize,
    /// Images a budget kept from being loaded.
    pub withheld: usize,
    /// Bytes of the images shown.
    pub retained_bytes: u64,
    /// Bytes reserved in the budget for decoded images.
    pub decoded_bytes: u64,
    /// Bytes downloaded.
    pub downloaded_bytes: u64,
    /// Time spent on SVG drawings.
    pub drawing: Duration,
    /// And on those that ended without a picture.
    pub failed_drawing: Duration,
    /// Images uploaded in the last frame.
    pub uploads: usize,
    /// Their bytes.
    pub uploaded_bytes: usize,
}

/// The images of one rendered document.
pub struct DocumentImages {
    service: Arc<ImageService>,
    reader: Reader,
    owner: Arc<Owner>,
    entries: Vec<Entry>,
    /// The document names more images than it may load.
    withheld: bool,
    requests: u64,
    epoch: u64,
    sender: Sender<Done>,
    receiver: Receiver<Done>,
    /// Decoded images that wait for their turn to be uploaded.
    uploads: VecDeque<(u64, Decoded)>,
    uploaded: (usize, usize),
}

impl std::fmt::Debug for DocumentImages {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DocumentImages")
            .field("stats", &self.stats())
            .finish_non_exhaustive()
    }
}

impl Drop for DocumentImages {
    fn drop(&mut self) {
        for entry in &mut self.entries {
            cancel(entry);
        }
        self.service.purge(self.owner.id, None);
    }
}

fn cancel(entry: &mut Entry) -> Option<u64> {
    let request = entry.request.take()?;
    request.cancelled.store(true, Ordering::Relaxed);
    Some(request.id)
}

impl DocumentImages {
    /// The images of a document whose local ones `reader` reads.
    #[must_use]
    pub fn new(service: Arc<ImageService>, reader: LocalReader) -> Self {
        Self::with_reader(service, Reader::Worker(reader))
    }

    /// The images of a document whose local ones are read by whoever takes
    /// the requests from `queue`.
    #[must_use]
    pub fn queued(service: Arc<ImageService>, queue: Sender<ImageRequest>) -> Self {
        Self::with_reader(service, Reader::Queue(queue))
    }

    fn with_reader(service: Arc<ImageService>, reader: Reader) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let (sender, receiver) = mpsc::channel();
        Self {
            service,
            reader,
            owner: Arc::new(Owner {
                id: NEXT.fetch_add(1, Ordering::Relaxed),
                budget: Mutex::default(),
                served: AtomicU64::new(0),
            }),
            entries: Vec::new(),
            withheld: false,
            requests: 0,
            epoch: 1,
            sender,
            receiver,
            uploads: VecDeque::new(),
            uploaded: (0, 0),
        }
    }

    /// Counters.
    #[must_use]
    pub fn stats(&self) -> ImageStats {
        let mut stats = ImageStats {
            uploads: self.uploaded.0,
            uploaded_bytes: self.uploaded.1,
            ..ImageStats::default()
        };
        {
            let budget = self.owner.budget();
            stats.decoded_bytes = budget.decoded;
            stats.downloaded_bytes = budget.downloaded;
            stats.drawing = budget.drawing;
            stats.failed_drawing = budget.failed_drawing;
        }
        for entry in &self.entries {
            match &entry.state {
                State::Idle => {}
                State::Waiting => stats.waiting += 1,
                State::Ready(_) => stats.ready += 1,
                State::Failed(_) => stats.failed += 1,
                State::Withheld => stats.withheld += 1,
            }
            stats.retained_bytes += entry.bytes();
        }
        stats
    }

    /// The reason each failed image is not shown, in document order.
    #[must_use]
    pub fn failures(&self) -> Vec<ImageFailure> {
        let failure = |entry: &Entry| match &entry.state {
            State::Failed(failure) => Some(failure.clone()),
            _ => None,
        };
        self.entries.iter().filter_map(failure).collect()
    }

    /// The pixels each shown image is retained at, in document order.
    #[must_use]
    pub fn retained_sizes(&self) -> Vec<[u32; 2]> {
        let size = |entry: &Entry| match &entry.state {
            State::Ready(shown) => Some(shown.size),
            _ => None,
        };
        self.entries.iter().filter_map(size).collect()
    }

    /// `true` while an image is being loaded or waits to be uploaded.
    #[must_use]
    pub fn is_loading(&self) -> bool {
        self.entries.iter().any(|entry| entry.request.is_some())
    }

    /// Whether a budget kept an image of the document from being loaded.
    #[must_use]
    pub fn is_limited(&self) -> bool {
        self.withheld
            || self
                .entries
                .iter()
                .any(|entry| matches!(entry.state, State::Withheld))
    }

    /// Whether a local image was not read for the server's helper.
    #[must_use]
    pub fn needs_helper(&self) -> bool {
        self.entries
            .iter()
            .any(|entry| matches!(entry.state, State::Failed(ImageFailure::NeedsHelper)))
    }

    /// Reads local images with `reader` from now on, as after the document
    /// moved: they are asked for again, and answers of the one before it are
    /// dropped. The others stay as they are.
    pub fn set_reader(&mut self, reader: LocalReader) {
        self.reader = Reader::Worker(reader);
        self.read_again();
    }

    /// Asks for the local images again, as after a document of a server moved:
    /// answers to what was asked for before are dropped.
    pub fn read_again(&mut self) {
        self.epoch += 1;
        for entry in &mut self.entries {
            if !matches!(entry.source.origin, Origin::Local { .. }) {
                continue;
            }
            if let Some(request) = cancel(entry) {
                self.service.purge(self.owner.id, Some(request));
            }
            entry.state = State::Idle;
            entry.again = Again::Kept;
            entry.changed = self.epoch;
        }
    }

    /// Tries the images that are not shown again, within the same budgets.
    /// Returns `true` when there are some.
    pub fn refresh(&mut self) -> bool {
        let epoch = self.epoch + 1;
        let mut any = false;
        for entry in &mut self.entries {
            match entry.again {
                Again::Gone => {
                    entry.again = Again::Download;
                    any = true;
                }
                Again::No => entry.again = Again::Kept,
                Again::Kept | Again::Download => {}
            }
            if matches!(entry.state, State::Failed(_) | State::Withheld) {
                entry.state = State::Idle;
                entry.changed = epoch;
                any = true;
            }
        }
        if any {
            self.epoch = epoch;
        }
        any
    }

    /// The document changed: it names `sources` now, and more than it may
    /// load when `withheld`. An image it still names is kept.
    pub(crate) fn set_sources(&mut self, sources: &[Arc<ImageSource>], withheld: bool) {
        let mut old: HashMap<[u8; 32], Entry> = std::mem::take(&mut self.entries)
            .into_iter()
            .map(|entry| (entry.source.key, entry))
            .collect();
        self.withheld = withheld;
        let epoch = self.epoch;
        self.entries = sources
            .iter()
            .map(|source| {
                old.remove(&source.key).unwrap_or_else(|| Entry {
                    source: Arc::clone(source),
                    state: State::Idle,
                    request: None,
                    natural: Vec2::ZERO,
                    vector: false,
                    again: Again::Kept,
                    wish: Wish::default(),
                    held: false,
                    changed: epoch,
                })
            })
            .collect();
        for mut gone in old.into_values() {
            if let Some(request) = cancel(&mut gone) {
                self.service.purge(self.owner.id, Some(request));
            }
        }
    }

    /// Takes what the workers finished and uploads what the frame has room
    /// for. Returns the images whose place changed.
    pub(crate) fn frame(&mut self, ctx: &egui::Context) -> Vec<u32> {
        let mut changed = Vec::new();
        let epoch = self.epoch + 1;
        while let Ok(done) = self.receiver.try_recv() {
            match done.result {
                Ok(decoded) => self.uploads.push_back((done.request, decoded)),
                Err(miss) => {
                    let Some(index) = self.waiting_for(done.request) else {
                        continue;
                    };
                    let entry = &mut self.entries[index];
                    entry.request = None;
                    if matches!(entry.state, State::Ready(_)) {
                        // The picture stays; what was requested for it and
                        // failed is requested again only by Refresh.
                        entry.again = match miss {
                            Miss::Gone => Again::Gone,
                            _ if entry.again == Again::Download => Again::Gone,
                            _ => Again::No,
                        };
                        continue;
                    }
                    entry.state = match miss {
                        Miss::Failed(failure) => State::Failed(failure),
                        Miss::Gone => State::Failed(ImageFailure::Stopped),
                        Miss::Budget => State::Withheld,
                    };
                    entry.changed = epoch;
                    changed.push(index as u32);
                }
            }
        }
        self.uploaded = (0, 0);
        while let Some((request, decoded)) = self.uploads.pop_front() {
            let Some(index) = self.waiting_for(request) else {
                // Nobody waits for it any more.
                continue;
            };
            let frame0_bytes = decoded.image.size[0]
                .saturating_mul(decoded.image.size[1])
                .saturating_mul(4);
            if self.uploaded.0 > 0 && self.uploaded.1 + frame0_bytes > UPLOAD_PER_FRAME {
                self.uploads.push_front((request, decoded));
                ctx.request_repaint();
                break;
            }
            self.uploaded = (self.uploaded.0 + 1, self.uploaded.1 + frame0_bytes);
            let entry = &mut self.entries[index];
            entry.request = None;
            if !matches!(entry.state, State::Ready(_)) || entry.natural != decoded.natural {
                entry.changed = epoch;
                changed.push(index as u32);
            }
            entry.again = Again::Kept;
            entry.natural = decoded.natural;
            entry.vector = decoded.vector;
            let size = decoded.image.size.map(|side| side as u32);
            let (first_image, animation) = if decoded.extra_frames.is_empty() {
                (
                    Arc::new(decoded.image),
                    decoded.frames.map(Playback::Streamed),
                )
            } else {
                let first = Arc::new(decoded.image);
                let mut frames = Vec::with_capacity(1 + decoded.extra_frames.len());
                frames.push(AnimationFrame::new(Arc::clone(&first), decoded.delay_ms));
                for (img, delay_ms) in decoded.extra_frames {
                    frames.push(AnimationFrame::new(Arc::new(img), delay_ms));
                }
                let player = AnimationPlayer::new(frames, decoded.repeat);
                (first, Some(Playback::Kept(player)))
            };
            entry.state = State::Ready(Shown {
                size,
                texture: ctx.load_texture(
                    "made-document-image",
                    first_image,
                    TextureOptions::LINEAR,
                ),
                animation,
                stream: decoded.stream,
                reserved: decoded.reserved,
            });
        }
        if !changed.is_empty() {
            self.epoch = epoch;
        }
        changed
    }

    fn waiting_for(&self, request: u64) -> Option<usize> {
        self.entries.iter().position(|entry| {
            entry
                .request
                .as_ref()
                .is_some_and(|waiting| waiting.id == request)
        })
    }

    /// Image `index` is laid out in `room`. What its places ask for together
    /// is acted on once per frame, by [`Self::reconcile`].
    pub(crate) fn want(&mut self, ctx: &egui::Context, index: u32, room: Room) {
        let Some(entry) = self.entries.get_mut(index as usize) else {
            return;
        };
        let wanted = Wanted {
            room,
            pixels_per_point: ctx.pixels_per_point(),
            least: [1, 1],
        };
        if let Some(request) = &entry.request {
            entry.wish.running |= request.wanted.asks() == wanted.asks();
        }
        if let State::Ready(_) = entry.state {
            let size = wanted.pixels(entry.natural, entry.vector);
            let least = &mut entry.wish.least;
            *least = [least[0].max(size[0]), least[1].max(size[1])];
        }
        // Before it is loaded its aspect is not known: a square tells.
        let extent = |wanted: &Wanted| {
            let size = wanted.pixels(Vec2::splat(1000.0), true);
            (u64::from(size[0]) * u64::from(size[1]), wanted.asks())
        };
        let larger = |largest: &Wanted| extent(largest) < extent(&wanted);
        if entry.wish.largest.as_ref().is_none_or(larger) {
            entry.wish.largest = Some(wanted);
        }
    }

    /// Loads what the places laid out in this frame ask for: an image that is
    /// not loaded yet at the size of its largest place, and one that is shown
    /// larger than it was decoded again. A drawing goes on while any place
    /// asked for its size in this frame or the one before it.
    pub(crate) fn reconcile(&mut self, ctx: &egui::Context) {
        for index in 0..self.entries.len() {
            let entry = &mut self.entries[index];
            let wish = std::mem::take(&mut entry.wish);
            let held = wish.running || entry.held;
            entry.held = wish.running;
            let Some(mut wanted) = wish.largest else {
                continue;
            };
            if let Some(request) = &entry.request {
                // One that is shown already only gets larger: that is not
                // worth ending, and what follows it is asked for after it.
                let first = matches!(entry.state, State::Waiting);
                if held || !first || !request.drawing.load(Ordering::Relaxed) {
                    continue;
                }
                request.resized.store(true, Ordering::Relaxed);
                cancel(entry);
                entry.state = State::Idle;
            }
            let again = match &entry.state {
                State::Idle => false,
                State::Ready(shown) if matches!(entry.again, Again::Kept | Again::Download) => {
                    let [width, height] = shown.size;
                    if wish.least[0] <= width + 1 && wish.least[1] <= height + 1 {
                        continue;
                    }
                    wanted.least = [wish.least[0].max(width), wish.least[1].max(height)];
                    true
                }
                _ => continue,
            };
            if !again {
                entry.state = State::Waiting;
            }
            self.requests += 1;
            let request = Request {
                id: self.requests,
                cancelled: Arc::default(),
                drawing: Arc::default(),
                resized: Arc::default(),
                wanted,
            };
            let job = Job {
                owner: Arc::clone(&self.owner),
                request: request.id,
                cancelled: Arc::clone(&request.cancelled),
                drawing: Arc::clone(&request.drawing),
                resized: Arc::clone(&request.resized),
                source: Arc::clone(&entry.source),
                reader: self.reader.clone(),
                wanted,
                again: again && entry.again != Again::Download,
                bytes: None,
                done: Some(self.sender.clone()),
                ctx: ctx.clone(),
            };
            entry.request = Some(request);
            entry.held = true;
            self.service.submit(Lane::Decode, job);
        }
    }

    /// The natural size of image `index` once it is loaded.
    pub(crate) fn natural(&self, index: u32) -> Option<Vec2> {
        let entry = self.entries.get(index as usize)?;
        matches!(entry.state, State::Ready(_)).then_some(entry.natural)
    }

    pub(crate) fn look(&self, index: u32) -> Look {
        match self.entries.get(index as usize).map(|entry| &entry.state) {
            Some(State::Ready(shown)) => Look::Ready(shown.texture.id()),
            Some(State::Idle | State::Waiting) => Look::Waiting,
            // No entry: a source that is refused or beyond the limit.
            Some(State::Failed(_) | State::Withheld) | None => Look::Broken,
        }
    }

    /// Returns the painted look of image `index`, advancing its animation when
    /// it is visible. Call only for slots that intersect the clip rect.
    pub(crate) fn paint_look(&mut self, ctx: &egui::Context, index: u32, now: Instant) -> Look {
        match self
            .entries
            .get_mut(index as usize)
            .map(|entry| &mut entry.state)
        {
            Some(State::Ready(shown)) => {
                if let Some(player) = &mut shown.animation {
                    player.advance(ctx, now, &mut shown.texture);
                } else if let Some(stream) = &mut shown.stream {
                    stream.tick(ctx, &mut shown.texture);
                }
                Look::Ready(shown.texture.id())
            }
            Some(State::Idle | State::Waiting) => Look::Waiting,
            Some(State::Failed(_) | State::Withheld) | None => Look::Broken,
        }
    }

    /// `true` when loaded image `index` is animated (multi-frame raster or streaming SVG).
    #[must_use]
    pub fn is_image_animated(&self, index: usize) -> bool {
        matches!(
            self.entries.get(index).map(|entry| &entry.state),
            Some(State::Ready(shown)) if shown.animation.is_some() || shown.stream.is_some()
        )
    }

    /// Current frame index of loaded image `index`, or `None` if not ready.
    #[must_use]
    pub fn image_frame_index(&self, index: usize) -> Option<usize> {
        match self.entries.get(index).map(|entry| &entry.state) {
            Some(State::Ready(shown)) => Some(if let Some(player) = &shown.animation {
                player.current_frame()
            } else if let Some(stream) = &shown.stream {
                stream.current_frame()
            } else {
                0
            }),
            _ => None,
        }
    }

    /// Number of retained frames of loaded image `index`, or `None` if not ready.
    #[must_use]
    pub fn image_frame_count(&self, index: usize) -> Option<usize> {
        match self.entries.get(index).map(|entry| &entry.state) {
            Some(State::Ready(shown)) => Some(if let Some(player) = &shown.animation {
                player.frame_count()
            } else if shown.stream.is_some() {
                2
            } else {
                1
            }),
            _ => None,
        }
    }

    /// Counts the changes of the images' places.
    pub(crate) const fn epoch(&self) -> u64 {
        self.epoch
    }

    /// The epoch the place of image `index` last changed in.
    pub(crate) fn changed(&self, index: u32) -> u64 {
        self.entries
            .get(index as usize)
            .map_or(0, |entry| entry.changed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn owner() -> Arc<Owner> {
        Arc::new(Owner {
            id: 1,
            budget: Mutex::default(),
            served: AtomicU64::new(0),
        })
    }

    #[test]
    fn one_image_loads_with_the_rules_of_the_others_and_is_not_kept() {
        struct Answers(Mutex<Vec<(String, u64)>>);
        impl Fetch for Answers {
            fn fetch(&self, url: &str, budget: u64) -> Fetched {
                locked(&self.0).push((url.to_owned(), budget));
                let result = match url.rsplit('/').next() {
                    Some("a.png") => Ok(b"\x89PNG\r\n\x1a\n".to_vec()),
                    Some("page") => Ok(b"<html></html>".to_vec()),
                    Some("huge.bmp") => Ok([b"BM".as_slice(), &vec![0; MAX_BODY_BYTES]].concat()),
                    _ => Err(FetchError::BudgetExceeded),
                };
                Fetched {
                    downloaded: 0,
                    result,
                }
            }
        }
        let answers = Arc::new(Answers(Mutex::default()));
        let service = ImageService::new(Arc::clone(&answers) as Arc<dyn Fetch>);
        assert!(service
            .load_once("https://example.org/a.png#part")
            .is_some());
        for refused in ["page", "huge.bmp", "other"] {
            let url = format!("https://example.org/{refused}");
            assert_eq!(service.load_once(&url), None, "{refused}");
        }
        assert_eq!(service.load_once("file:///etc/a.png"), None);
        let asked = locked(&answers.0);
        assert_eq!(asked.len(), 4);
        assert_eq!(
            asked[0],
            ("https://example.org/a.png".to_owned(), FETCH_SHARE)
        );
        assert_eq!(service.cached_bytes(), 0);
    }

    #[test]
    fn a_share_is_reserved_before_and_settled_after_each_fetch() {
        let mut budget = Budget::default();
        let shares: Vec<u64> = std::iter::from_fn(|| budget.reserve()).collect();
        // Whole ones only while others are in flight.
        assert_eq!(shares, [FETCH_SHARE; 3]);
        assert!(!budget.admits());
        assert!(budget.reserved <= DOWNLOADED_PER_DOCUMENT);
        budget.settle(FETCH_SHARE, 1000);
        assert!(budget.admits(), "what it did not use is given back");
        assert_eq!(budget.reserve(), Some(FETCH_SHARE));
        for _ in 0..3 {
            budget.settle(FETCH_SHARE, FETCH_SHARE);
        }
        // Alone, a fetch gets what is left, and then nothing.
        let left = DOWNLOADED_PER_DOCUMENT - 1000 - 3 * FETCH_SHARE;
        assert_eq!(budget.reserve(), Some(left));
        assert_eq!(budget.reserve(), None);
        budget.settle(left, left + 128 * 1024);
        assert_eq!((budget.left(), budget.reserved, budget.fetching), (0, 0, 0));
        assert!(budget.admits(), "to be told that nothing is left");
        assert_eq!(budget.reserve(), None);
        budget.settle(u64::MAX, u64::MAX);
        assert_eq!((budget.left(), budget.downloaded), (0, u64::MAX));
    }

    #[test]
    fn drawing_is_bounded_in_all_and_without_a_picture() {
        let budget = |drawing, failed| Budget {
            drawing: Duration::from_millis(drawing),
            failed_drawing: Duration::from_millis(failed),
            ..Budget::default()
        };
        assert!(budget(0, 0).may_draw());
        assert!(budget(119_999, 29_999).may_draw());
        // SVGs that each take almost their time and are drawn.
        assert!(!budget(120_000, 0).may_draw());
        assert!(!budget(30_000, 30_000).may_draw());
    }

    #[test]
    fn places_are_compared_by_the_pixels_they_ask_for() {
        let place = |width: Option<f32>, height: Option<f32>, available: f32| Wanted {
            room: Room {
                width,
                height,
                available,
            },
            pixels_per_point: 2.0,
            least: [1, 1],
        };
        let same = |a: Wanted, b: Wanted| a.asks() == b.asks();
        let (some, none) = (Some(100.0), None);
        // A declared size is the same in a narrower place, if it fits.
        assert!(same(place(some, none, 800.0), place(some, none, 400.0)));
        assert!(same(place(some, some, 800.0), place(some, some, 400.0)));
        assert!(!same(place(some, none, 800.0), place(some, none, 50.0)));
        assert!(!same(
            place(some, none, 800.0),
            place(Some(300.0), none, 800.0)
        ));
        assert!(!same(place(none, none, 800.0), place(none, none, 400.0)));
        assert!(!same(place(none, some, 800.0), place(some, none, 800.0)));
    }

    #[test]
    fn decoded_bytes_are_reserved_up_to_the_budget_and_given_back_when_dropped() {
        let owner = owner();
        let side = DISPLAY_MAX_SIDE;
        let held: Vec<Reserved> =
            std::iter::from_fn(|| Reserved::pixels(&owner, [side, side]).ok()).collect();
        assert_eq!(held.len(), 16);
        assert_eq!(owner.budget().decoded, DECODED_PER_DOCUMENT);
        assert!(Reserved::pixels(&owner, [1, 1]).is_err());
        drop(held);
        assert_eq!(owner.budget().decoded, 0);
    }

    #[test]
    fn the_cache_is_bounded_and_drops_what_was_used_longest_ago() {
        let mut cache = Cache::default();
        let url = |at: usize| -> Arc<str> { format!("https://example.com/{at}").into() };
        for at in 0..8 {
            cache.insert(&url(at), Arc::new(vec![0; 16 * MIB as usize]));
        }
        assert_eq!(cache.bytes, CACHE_BYTES);
        assert!(cache.get(&url(0)).is_some());
        cache.insert(&url(8), Arc::new(vec![0; 16]));
        assert!(cache.get(&url(0)).is_some() && cache.get(&url(1)).is_none());
        assert!(cache.bytes <= CACHE_BYTES);
        // The same image again replaces itself.
        cache.insert(&url(8), Arc::new(vec![0; 32]));
        assert_eq!(cache.bytes, 7 * 16 * MIB + 32);
        let mut many = Cache::default();
        for at in 0..CACHE_ENTRIES + 10 {
            many.insert(&url(at), Arc::new(vec![0; 1]));
        }
        assert_eq!(
            (many.entries.len(), many.bytes),
            (CACHE_ENTRIES, CACHE_ENTRIES as u64)
        );
    }

    #[test]
    fn site_icons_keep_their_shape_and_refuse_what_is_no_image() {
        let bitmap = |width: u32, height: u32| {
            let mut file = b"BM".to_vec();
            file.extend((54 + width * height * 4).to_le_bytes());
            file.extend([0; 4]);
            file.extend(54u32.to_le_bytes());
            file.extend(40u32.to_le_bytes());
            file.extend(width.to_le_bytes());
            file.extend(height.to_le_bytes());
            file.extend([1, 0, 32, 0]);
            file.extend([0; 24]);
            file.resize(file.len() + (width * height * 4) as usize, 0xff);
            file
        };
        let size = |bytes| site_icon(bytes, 32).map(|image| image.size);
        assert_eq!(size(bitmap(64, 32)), Some([32, 16]));
        assert_eq!(size(bitmap(16, 16)), Some([16, 16]));
        assert_eq!(size(bitmap(400, 1)), Some([32, 1]));
        assert_eq!(size(b"<html></html>".to_vec()), None);
        assert_eq!(size(Vec::new()), None);
    }

    #[test]
    fn data_urls_decode_as_in_a_browser_and_stay_within_16_mib() {
        let data = |raw: &str| data_bytes(raw);
        assert_eq!(
            data("data:image/png;base64,aGVsbG8="),
            Ok(b"hello".to_vec())
        );
        assert_eq!(
            data("data:image/png;BASE64 ,aGVs bG8"),
            Ok(b"hello".to_vec())
        );
        assert_eq!(
            data("data:image/png;base64,aGVsbG8%3D#x"),
            Ok(b"hello".to_vec())
        );
        assert_eq!(
            data("data:image/svg+xml;utf8,a%20b%zz"),
            Ok(b"a b%zz".to_vec())
        );
        for bad in ["a", "aGVs=bG8", "aGVsbG8===", "a\u{e9}b="] {
            let raw = format!("data:image/png;base64,{bad}");
            assert_eq!(data(&raw), Err(ImageFailure::InvalidData), "{bad}");
        }
        assert_eq!(
            data("data:image/png;base64"),
            Err(ImageFailure::InvalidData)
        );
        let limit = MEDIA_SIZE_LIMIT as usize;
        let fits = format!("data:image/x;base64,{}", "AAAA".repeat(limit / 3));
        assert!(data(&fits).is_ok());
        let over = format!("data:image/x;base64,{}", "AAAA".repeat(limit / 3 + 1));
        assert_eq!(data(&over), Err(ImageFailure::TooLarge));
        let over = format!("data:image/x,{}", "x".repeat(limit + 1));
        assert_eq!(data(&over), Err(ImageFailure::TooLarge));
    }

    #[test]
    fn content_is_recognized_by_what_it_begins_with() {
        let raster = |format| Some(Content::Raster(format));
        for (bytes, content) in [
            (&b"\x89PNG\r\n\x1a\n..."[..], raster(ImageFormat::Png)),
            (b"\xff\xd8\xff\xe0", raster(ImageFormat::Jpeg)),
            (b"GIF89a", raster(ImageFormat::Gif)),
            (b"RIFF....WEBPVP8 ", raster(ImageFormat::Webp)),
            (b"BM....", raster(ImageFormat::Bmp)),
            (b"\0\0\x01\0\x01\0", raster(ImageFormat::Ico)),
            (b"<svg xmlns='x'>", Some(Content::Svg)),
            (b"<svg>", Some(Content::Svg)),
            (
                b"\xef\xbb\xbf <?xml version='1.0'?><!-- <html> -->\n<!DOCTYPE svg [<!ENTITY a 'x'>]>\n<s:svg/>",
                Some(Content::Svg),
            ),
            (b"<svgx>", None),
            (b"<html><svg></svg></html>", None),
            (b"<!doctype html><html></html>", None),
            (b"<!-- <svg>", None),
            (b"", None),
            (b"plain", None),
            (b"\x1f\x8b\x08gzip", None),
        ] {
            assert_eq!(recognize(bytes), content, "{:?}", String::from_utf8_lossy(bytes));
        }
    }

    #[test]
    fn scaling_down_averages_what_each_pixel_covers_alpha_included() {
        // Opaque red, transparent green: no green bleeds into the edge.
        let rgba = [255, 0, 0, 255, 0, 255, 0, 0].repeat(4);
        assert_eq!(
            shrink(&rgba, [2, 4], [1, 1]),
            [Color32::from_rgba_premultiplied(128, 0, 0, 128)]
        );
        // Three into two: each takes one and a half.
        let rgba: Vec<u8> = [0, 120, 240]
            .iter()
            .flat_map(|v| [*v, *v, *v, 255])
            .collect();
        assert_eq!(
            shrink(&rgba, [3, 1], [2, 1]),
            [Color32::from_gray(40), Color32::from_gray(200)]
        );
        assert_eq!(shrink(&rgba, [3, 1], [3, 1])[1], Color32::from_gray(120));
        // Every size, every weight sums up.
        for from in [1_u32, 2, 7, 64, 1001] {
            for to in (1..=from).step_by(5) {
                let white = vec![255; from as usize * 4];
                assert_eq!(
                    shrink(&white, [from, 1], [to, 1]),
                    vec![Color32::WHITE; to as usize]
                );
                assert_eq!(
                    shrink(&white, [1, from], [1, to]),
                    vec![Color32::WHITE; to as usize]
                );
            }
        }
    }

    #[test]
    fn an_absurd_size_is_bounded_with_its_aspect() {
        let room = |width: Option<f32>, height: Option<f32>| Room {
            width,
            height,
            available: 800.0,
        };
        let size = |natural: (f32, f32), room| shown_size(natural.into(), room);
        assert_eq!(
            size((2000.0, 1000.0), room(None, None)),
            Vec2::new(800.0, 400.0)
        );
        assert_eq!(size((1.0, 16384.0), room(Some(16384.0), None)).y, 16384.0);
        assert_eq!(
            size((16384.0, 1.0), room(None, None)),
            Vec2::new(800.0, 1.0)
        );
        let wanted = |room| Wanted {
            room,
            pixels_per_point: 3.0,
            least: [1, 1],
        };
        let natural = Vec2::new(16384.0, 16.0);
        let pixels = wanted(room(None, None)).pixels(natural, false);
        assert_eq!(pixels, [2048, 3]);
        let pixels = wanted(room(Some(16384.0), Some(16384.0))).pixels(natural, true);
        assert_eq!(pixels, [2048, 2048]);
    }

    #[test]
    fn a_long_animation_plays_its_first_frames_when_streaming_does_not_fit() {
        // 1x1 GIF frames, more than are kept.
        let mut gif = b"GIF89a\x01\0\x01\0\x80\0\0\xff\0\0\0\xff\0".to_vec();
        for _ in 0..301 {
            gif.extend([0x2C, 0, 0, 0, 0, 1, 0, 1, 0, 0, 2, 2, 0x44, 1, 0]);
        }
        gif.push(0x3B);
        let owner = owner();
        let decode_at = |left: u64, least: [u32; 2]| {
            owner.budget().decoded = DECODED_PER_DOCUMENT - left;
            let job = Job {
                owner: Arc::clone(&owner),
                request: 1,
                cancelled: Arc::default(),
                drawing: Arc::default(),
                resized: Arc::default(),
                source: Arc::new(ImageSource {
                    key: [0; 32],
                    origin: Origin::Data("".into()),
                }),
                reader: Reader::Queue(mpsc::channel().0),
                wanted: Wanted {
                    room: Room {
                        width: None,
                        height: None,
                        available: 100.0,
                    },
                    pixels_per_point: 1.0,
                    least,
                },
                again: false,
                bytes: None,
                done: None,
                ctx: egui::Context::default(),
            };
            decode_raster(&job, ImageFormat::Gif, Arc::new(gif.clone()))
        };
        let decode = |left| decode_at(left, [1, 1]);
        // Two frames of 4 bytes, the canvas and the file.
        let needed = 2 * 4 + 4 + gif.len() as u64;
        let streamed = decode(needed).ok().unwrap();
        assert!(streamed.frames.is_some() && streamed.extra_frames.is_empty());
        assert_eq!(streamed.reserved.bytes, needed);
        let kept = decode(needed - 1).ok().unwrap();
        assert!(kept.frames.is_none());
        assert_eq!(kept.extra_frames.len(), 299);
        let kept = decode(2 * 4).ok().unwrap();
        assert_eq!(kept.extra_frames.len(), 1);
        assert_eq!(decode(3).err(), Some(Miss::Budget));
        // One that is shown already is not replaced by fewer frames.
        assert!(decode_at(needed, [2, 2]).is_ok());
        assert_eq!(decode_at(needed - 1, [2, 2]).err(), Some(Miss::Budget));
    }

    #[test]
    fn svg_frame_reservation_degrades_instead_of_refusing_when_budget_shrinks() {
        let owner = owner();
        let size = [100_u32, 100];
        let frame_bytes = 100_u64 * 100 * 4;
        // Leave room for exactly 2 frames.
        owner.budget().decoded = DECODED_PER_DOCUMENT - 2 * frame_bytes;
        let (accepted, res) =
            reserve_animation_frames(&owner, size, 6).expect("degrades to 2 frames");
        assert_eq!(accepted, 2);
        drop(res);
        // Leave room for only 1 frame (static fallback).
        owner.budget().decoded = DECODED_PER_DOCUMENT - frame_bytes;
        let (accepted, res) =
            reserve_animation_frames(&owner, size, 6).expect("degrades to frame 0");
        assert_eq!(accepted, 1);
        drop(res);
        // No room left at all -> returns None.
        owner.budget().decoded = DECODED_PER_DOCUMENT;
        assert!(reserve_animation_frames(&owner, size, 6).is_none());
    }
}
