//! SVG and font drawing in a process of its own.
//!
//! An SVG or a font a file or a document brings is untrusted, and what parses
//! and draws it recurses, allocates and runs without bound. Made's own process
//! never does it: it starts its own program again as a drawing process
//! ([`child`]), sends it the bytes and the size, and gets a picture. The
//! operating-system side, with the limits on memory, stack, time and what the
//! process holds, is `made_platform::render_child`; this module is the
//! protocol and the parent's side.
//!
//! One picture per process. The process says hello first, a fixed number of
//! bytes with the protocol number and the version: no byte of the file is sent
//! to a program that is not the same build. What it answers is untrusted: the
//! header is checked against what was asked before anything is allocated,
//! exactly the length of the picture is read, names are sanitized again, and
//! every reason shown is a text of Made's own. Whatever happens, the process
//! is killed and reaped when its drawing is over.
//!
//! The decode workers of documents each wait for their own process
//! ([`draw`]). File views share one ([`ViewDrawing`]): the one that is shown
//! holds it, painting renews it, and a drawing that is not renewed is ended.

pub mod child;
mod svg_anim;

use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, TryRecvError};
use std::sync::{Arc, Condvar, LazyLock, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, ColorImage, Vec2, ViewportId};
use made_explorer::media::decode::{RepeatCount, DEFAULT_FRAME_DELAY_MS};
use made_explorer::media::{sanitize_font_name, FontFormat, MAX_IMAGE_SIDE, MEDIA_SIZE_LIMIT};
use made_platform::render_child::{Limits, RenderChild, EXIT_FATAL, EXIT_MEMORY, EXIT_TIME};

use crate::rendered_images::{shown_size, Room, DISPLAY_MAX_SIDE};

/// The whole argument list of a drawing process.
pub const CHILD_ARGUMENT: &str = "--render-child";
/// Longest side of the picture of an SVG, in pixels.
pub const SVG_MAX_SIDE: u32 = DISPLAY_MAX_SIDE;
/// Longest side of the picture of a font sample, in pixels.
pub const FONT_MAX_SIDE: u32 = 4096;
/// Bytes of the picture of a font sample.
pub const FONT_MAX_BYTES: u64 = 32 * 1024 * 1024;

/// Raised with every change of what is sent: development builds share one
/// version.
const PROTOCOL: u32 = 3;
const MAGIC: [u8; 4] = *b"MDRW";
const VERSION_BYTES: usize = 32;
const HELLO_BYTES: usize = MAGIC.len() + 4 + VERSION_BYTES;
/// Longest family or style name, in bytes.
const NAME_BYTES: u16 = 512;

/// Time from the start of a process to its hello.
const START_TIME: Duration = Duration::from_secs(10);
/// Time from the request to the picture (or one streamed animation frame).
const DRAW_TIME: Duration = Duration::from_secs(5);
/// Idle time a streaming child waits between frame commands before exiting.
const STREAM_CHILD_IDLE: Duration = Duration::from_secs(3);
/// Grace period after a scheduled frame delay before an un-ticked streaming
/// animation stops (ensures discrete holds like 400-1000 ms never get killed
/// while visible, while off-screen/hidden streams still stop promptly).
const STREAM_VISIBILITY_GRACE: Duration = Duration::from_millis(350);
/// Maximum number of concurrent drawing processes across the entire app.
const MAX_DRAWING_PROCESSES: usize = 3;
/// Maximum number of concurrent drawing processes serving file views.
const MAX_FILE_VIEW_PROCESSES: usize = 1;
/// How often a drawing looks whether it is still wanted.
const POLL: Duration = Duration::from_millis(5);
/// How long a process that has closed its output may take to end.
const ENDING: Duration = Duration::from_millis(500);
/// How long a file view's drawing goes on without being renewed.
pub(crate) const RENEWED: Duration = Duration::from_millis(500);

/// How long a hidden one goes on while another one waits.
const GIVES_WAY: Duration = Duration::from_millis(150);

/// Stream command sent from parent to child after frame 0.
const CMD_CLOSE: u8 = 0;
const CMD_FRAME: u8 = 1;
/// Reply status byte for a streamed frame.
const FRAME_OK: u8 = 0;

/// What a drawing process may use.
const LIMITS: Limits = Limits {
    memory: 512 * 1024 * 1024,
    request: Duration::from_secs(10),
    draw: Duration::from_secs(10),
    stack: 64 * 1024 * 1024,
};

// ── The program ─────────────────────────────────────────────────────────────

static PROGRAM: OnceLock<PathBuf> = OnceLock::new();

/// Sets the program that is started as a drawing process, once. While none is
/// set nothing is drawn, so a test never starts its own harness.
pub fn set_program(program: PathBuf) {
    // A second call changes nothing.
    let _ = PROGRAM.set(program);
}

/// Whether `arguments`, with the program's own name first, are those of a
/// drawing process.
pub fn is_child(arguments: impl IntoIterator<Item = OsString>) -> bool {
    let mut arguments = arguments.into_iter().skip(1);
    arguments.next().is_some_and(|only| only == CHILD_ARGUMENT) && arguments.next().is_none()
}

fn hello() -> [u8; HELLO_BYTES] {
    let mut hello = [0; HELLO_BYTES];
    hello[..4].copy_from_slice(&MAGIC);
    hello[4..8].copy_from_slice(&PROTOCOL.to_le_bytes());
    let version = env!("CARGO_PKG_VERSION").as_bytes();
    let length = version.len().min(VERSION_BYTES);
    hello[8..8 + length].copy_from_slice(&version[..length]);
    hello
}

// ── What is asked ───────────────────────────────────────────────────────────

/// Where a document shows an SVG, and so the pixels it is drawn at.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Wanted {
    pub(crate) room: Room,
    pub(crate) pixels_per_point: f32,
    /// What it is already retained at for another place.
    pub(crate) least: [u32; 2],
}

impl Wanted {
    /// What decides its pixels whatever its natural size is. Places of which
    /// this is the same ask for the same drawing.
    pub(crate) fn asks(&self) -> [u32; 3] {
        let pixels = |points: f32| (points * self.pixels_per_point).round() as u32;
        let available = pixels(self.room.available);
        match (self.room.width, self.room.height) {
            // Any natural size gives this one.
            (Some(_), Some(_)) => {
                let size = shown_size(Vec2::splat(1.0), self.room);
                [pixels(size.x), pixels(size.y), 0]
            }
            (Some(width), None) => [pixels(width).min(available), 0, 0],
            (None, Some(height)) => [0, pixels(height), available],
            (None, None) => [0, 0, available],
        }
    }

    /// The pixels an image is retained at: at most the ones it is shown with,
    /// at most [`DISPLAY_MAX_SIDE`] per side, and never more than it has
    /// unless it is a drawing (`vector`).
    pub(crate) fn pixels(&self, natural: Vec2, vector: bool) -> [u32; 2] {
        let mut size = shown_size(natural, self.room) * self.pixels_per_point;
        if !vector {
            size = size.min(natural);
        }
        let limit = DISPLAY_MAX_SIDE as f32;
        let scale = (limit / size.x).min(limit / size.y).min(1.0);
        let pixel = |side: f32, least: u32, most: f32| {
            let most = if vector { limit } else { most.min(limit) };
            ((side * scale).round() as u32)
                .max(least)
                .clamp(1, most as u32)
        };
        [
            pixel(size.x, self.least[0], natural.x),
            pixel(size.y, self.least[1], natural.y),
        ]
    }
}

/// What is drawn, and at which size.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Ask {
    /// An SVG image of a document, with the byte cap allowed for animation frames.
    Image { wanted: Wanted, max_anim_bytes: u64 },
    /// An SVG file view, with its longest side in pixels.
    View { side: u32 },
    /// The sample of a font, as wide as `width` pixels at `scale`, with no
    /// side longer than `side`.
    Font {
        format: FontFormat,
        width: u32,
        scale: f32,
        side: u32,
    },
}

impl Ask {
    /// The parameters, at a fixed length.
    fn encode(&self, out: &mut Vec<u8>) {
        let float = |out: &mut Vec<u8>, value: f32| out.extend(value.to_le_bytes());
        let number = |out: &mut Vec<u8>, value: u32| out.extend(value.to_le_bytes());
        match self {
            Self::Image {
                wanted,
                max_anim_bytes,
            } => {
                out.push(1);
                for side in [wanted.room.width, wanted.room.height] {
                    out.push(u8::from(side.is_some()));
                    float(out, side.unwrap_or(0.0));
                }
                float(out, wanted.room.available);
                float(out, wanted.pixels_per_point);
                number(out, wanted.least[0]);
                number(out, wanted.least[1]);
                out.extend(max_anim_bytes.to_le_bytes());
            }
            Self::View { side } => {
                out.push(2);
                number(out, *side);
            }
            Self::Font {
                format,
                width,
                scale,
                side,
            } => {
                out.push(3);
                out.push(match format {
                    FontFormat::Ttf => 0,
                    FontFormat::Otf => 1,
                    FontFormat::Woff => 2,
                    FontFormat::Woff2 => 3,
                });
                number(out, *width);
                float(out, *scale);
                number(out, *side);
            }
        }
    }

    fn decode(input: &mut dyn Read) -> io::Result<Self> {
        Ok(match byte(input)? {
            1 => {
                let mut side = || -> io::Result<Option<f32>> {
                    let declared = byte(input)? != 0;
                    let value = float(input)?;
                    Ok(declared.then_some(value))
                };
                let (width, height) = (side()?, side()?);
                let available = float(input)?;
                Self::Image {
                    wanted: Wanted {
                        room: Room {
                            width,
                            height,
                            available,
                        },
                        pixels_per_point: float(input)?,
                        least: [number(input)?, number(input)?],
                    },
                    max_anim_bytes: u64::from_le_bytes(array(input)?),
                }
            }
            2 => Self::View {
                side: number(input)?,
            },
            3 => Self::Font {
                format: match byte(input)? {
                    0 => FontFormat::Ttf,
                    1 => FontFormat::Otf,
                    2 => FontFormat::Woff,
                    3 => FontFormat::Woff2,
                    _ => return Err(io::ErrorKind::InvalidData.into()),
                },
                width: number(input)?,
                scale: float(input)?,
                side: number(input)?,
            },
            _ => return Err(io::ErrorKind::InvalidData.into()),
        })
    }

    /// Whether a picture of `size`, of something of `natural` size, is one
    /// that was asked for.
    fn accepts(&self, natural: Vec2, size: [u32; 2]) -> bool {
        let limit = MAX_IMAGE_SIDE as f32;
        let sane = |side: f32| side.is_finite() && (1.0..=limit).contains(&side);
        if !(sane(natural.x) && sane(natural.y)) || size.contains(&0) {
            return false;
        }
        let [width, height] = size;
        match self {
            Self::Image { wanted, .. } => size == wanted.pixels(natural, true),
            Self::View { side } => {
                let side = (*side).min(SVG_MAX_SIDE);
                width <= side && height <= side
            }
            Self::Font {
                width: asked, side, ..
            } => {
                let side = (*side).min(FONT_MAX_SIDE);
                let bytes = u64::from(width) * u64::from(height) * 4;
                width <= (*asked).min(side) && height <= side && bytes <= FONT_MAX_BYTES
            }
        }
    }
}

/// Whether the drawing process exits after frame 0 or stays open to stream
/// subsequent animation frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum Mode {
    SingleShot = 0,
    Stream = 1,
}

/// Command sent from parent to child while streaming an animated SVG.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum StreamCommand {
    Close,
    Frame { time_s: f64 },
}

/// What a drawing process was asked to draw.
struct Request {
    ask: Ask,
    mode: Mode,
    bytes: Vec<u8>,
}

fn write_request(output: &mut dyn Write, ask: &Ask, mode: Mode, bytes: &[u8]) -> io::Result<()> {
    let mut head = Vec::with_capacity(64);
    ask.encode(&mut head);
    head.push(mode as u8);
    head.extend((bytes.len() as u64).to_le_bytes());
    output.write_all(&head)?;
    output.write_all(bytes)?;
    output.flush()
}

fn read_request(input: &mut dyn Read) -> io::Result<Request> {
    let ask = Ask::decode(input)?;
    let mode = match byte(input)? {
        0 => Mode::SingleShot,
        1 => Mode::Stream,
        _ => return Err(io::ErrorKind::InvalidData.into()),
    };
    let length = u64::from_le_bytes(array(input)?);
    if length > MEDIA_SIZE_LIMIT {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = vec![0; length as usize];
    input.read_exact(&mut bytes)?;
    Ok(Request { ask, mode, bytes })
}

fn write_stream_command(output: &mut dyn Write, cmd: StreamCommand) -> io::Result<()> {
    match cmd {
        StreamCommand::Close => {
            output.write_all(&[CMD_CLOSE])?;
        }
        StreamCommand::Frame { time_s } => {
            let mut buf = [0_u8; 9];
            buf[0] = CMD_FRAME;
            buf[1..].copy_from_slice(&time_s.to_le_bytes());
            output.write_all(&buf)?;
        }
    }
    output.flush()
}

fn read_stream_command(input: &mut dyn Read) -> Option<StreamCommand> {
    let tag = byte(input).ok()?;
    match tag {
        CMD_CLOSE => Some(StreamCommand::Close),
        CMD_FRAME => {
            let time_s = f64::from_le_bytes(array(input).ok()?);
            time_s.is_finite().then_some(StreamCommand::Frame {
                time_s: time_s.max(0.0),
            })
        }
        _ => None,
    }
}

fn array<const N: usize>(input: &mut dyn Read) -> io::Result<[u8; N]> {
    let mut read = [0; N];
    input.read_exact(&mut read)?;
    Ok(read)
}

fn byte(input: &mut dyn Read) -> io::Result<u8> {
    Ok(array::<1>(input)?[0])
}

fn number(input: &mut dyn Read) -> io::Result<u32> {
    Ok(u32::from_le_bytes(array(input)?))
}

fn float(input: &mut dyn Read) -> io::Result<f32> {
    Ok(f32::from_le_bytes(array(input)?))
}

// ── What is answered ────────────────────────────────────────────────────────

/// How a drawing process ended its drawing, when it says so.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum Status {
    Drawn = 0,
    NotParsed = 1,
    NoSize = 2,
    Corrupt = 3,
}

/// Header and frame 0 of a drawing response (protocol v3).
struct Answer {
    natural: Vec2,
    size: [u32; 2],
    family: Option<String>,
    style: Option<String>,
    repeat: RepeatCount,
    duration_s: f64,
    animated: bool,
    next_delay_ms: u32,
    /// Premultiplied RGBA pixels for frame 0 (`size[0] * size[1] * 4`).
    pixels: Vec<u8>,
}

fn write_answer(output: &mut dyn Write, answer: Result<Answer, Status>) -> io::Result<()> {
    let answer = match answer {
        Ok(answer) => answer,
        Err(status) => {
            output.write_all(&[status as u8])?;
            return output.flush();
        }
    };
    let mut head = vec![Status::Drawn as u8];
    for side in [answer.natural.x, answer.natural.y] {
        head.extend(side.to_le_bytes());
    }
    for side in answer.size {
        head.extend(side.to_le_bytes());
    }
    for name in [&answer.family, &answer.style] {
        let mut name = name.as_deref().unwrap_or_default();
        while name.len() > usize::from(NAME_BYTES) {
            name = &name[..name.len() - name.chars().next_back().map_or(1, char::len_utf8)];
        }
        head.extend((name.len() as u16).to_le_bytes());
        head.extend(name.as_bytes());
    }
    match answer.repeat {
        RepeatCount::Infinite => head.push(0),
        RepeatCount::Finite(n) => {
            head.push(1);
            head.extend(n.max(1).to_le_bytes());
        }
    }
    head.extend(answer.duration_s.to_le_bytes());
    head.push(u8::from(answer.animated));
    head.extend(answer.next_delay_ms.to_le_bytes());
    output.write_all(&head)?;
    output.write_all(&answer.pixels)?;
    output.flush()
}

fn write_stream_frame(output: &mut dyn Write, next_delay_ms: u32, pixels: &[u8]) -> io::Result<()> {
    let mut head = [0_u8; 5];
    head[0] = FRAME_OK;
    head[1..].copy_from_slice(&next_delay_ms.to_le_bytes());
    output.write_all(&head)?;
    output.write_all(pixels)?;
    output.flush()
}

fn read_stream_frame(
    input: &mut dyn Read,
    size: [u32; 2],
    row_scratch: &mut Vec<u8>,
) -> Result<(u32, ColorImage), DrawError> {
    let status = byte(input).map_err(|_| DrawError::Stopped)?;
    if status != FRAME_OK {
        return Err(DrawError::Invalid);
    }
    let invalid = |_: io::Error| DrawError::Invalid;
    let raw_delay = number(input).map_err(invalid)?;
    let next_delay_ms = raw_delay.clamp(16, 1000);
    let [width, height] = size.map(|side| side as usize);
    let mut pixels = Vec::with_capacity(width * height);
    row_scratch.resize(width * 4, 0);
    for _ in 0..height {
        input.read_exact(row_scratch).map_err(invalid)?;
        let (row, _) = row_scratch.as_chunks::<4>();
        pixels.extend(
            row.iter()
                .map(|[r, g, b, a]| Color32::from_rgba_premultiplied(*r, *g, *b, *a)),
        );
    }
    Ok((next_delay_ms, ColorImage::new([width, height], pixels)))
}

/// Why there is no picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DrawError {
    /// The drawing process cannot be started.
    Unavailable,
    /// The program is not the same build any more.
    Replaced,
    /// The content does not parse.
    NotParsed,
    /// It has no drawable size.
    NoSize,
    /// It is corrupt, truncated or not what it claims.
    Corrupt,
    /// It takes too much time, memory or stack.
    TooComplex,
    /// The drawing process ended for another reason: it was killed, or the
    /// renderer gave up on what is not valid.
    Stopped,
    /// What was answered is not a picture that was asked for.
    Invalid,
    /// The picture was refused before it was read.
    Refused,
    /// Nobody waits for it any more.
    Cancelled,
    /// The file view that asked is not shown any more.
    Lapsed,
}

/// A picture (with optional live stream handle for a declaratively animated SVG).
pub(crate) struct Picture {
    pub(crate) natural: Vec2,
    pub(crate) image: ColorImage,
    pub(crate) delay_ms: u32,
    pub(crate) repeat: RepeatCount,
    pub(crate) animated: bool,
    pub(crate) stream: Option<SvgStream>,
    /// The names of a font, sanitized.
    pub(crate) family: Option<String>,
    pub(crate) style: Option<String>,
}

/// Says how many frames of a picture of `(size, frame_count)` are taken,
/// before its pixels are read. `0` refuses the picture; `1` accepts frame 0.
pub(crate) type Accept = Box<dyn FnOnce([u32; 2], u32) -> u32 + Send>;

struct ParsedAnswer {
    natural: Vec2,
    size: [u32; 2],
    family: Option<String>,
    style: Option<String>,
    repeat: RepeatCount,
    duration_s: f64,
    animated: bool,
    next_delay_ms: u32,
    image: ColorImage,
}

/// Reads the initial answer header + frame 0 to `ask`. Nothing is allocated for
/// a picture that was not asked for, and no more is read than its size has.
fn read_answer(input: &mut dyn Read, ask: &Ask, accept: Accept) -> Result<ParsedAnswer, DrawError> {
    let status = match byte(input) {
        Ok(status) => status,
        // It ended without an answer: how it ended tells why.
        Err(_) => return Err(DrawError::Stopped),
    };
    let invalid = |_: io::Error| DrawError::Invalid;
    match status {
        0 => {}
        1 => return Err(DrawError::NotParsed),
        2 => return Err(DrawError::NoSize),
        3 => return Err(DrawError::Corrupt),
        _ => return Err(DrawError::Invalid),
    }
    let natural = Vec2::new(
        float(input).map_err(invalid)?,
        float(input).map_err(invalid)?,
    );
    let size = [
        number(input).map_err(invalid)?,
        number(input).map_err(invalid)?,
    ];
    let mut name = || -> Result<Option<String>, DrawError> {
        let length = u16::from_le_bytes(array(input).map_err(invalid)?);
        if length > NAME_BYTES {
            return Err(DrawError::Invalid);
        }
        let mut name = vec![0; usize::from(length)];
        input.read_exact(&mut name).map_err(invalid)?;
        let name = String::from_utf8(name).map_err(|_| DrawError::Invalid)?;
        Ok(sanitize_font_name(&name))
    };
    let (family, style) = (name()?, name()?);
    let repeat = match byte(input).map_err(invalid)? {
        0 => RepeatCount::Infinite,
        1 => {
            let count = number(input).map_err(invalid)?;
            if count == 0 {
                return Err(DrawError::Invalid);
            }
            RepeatCount::Finite(count)
        }
        _ => return Err(DrawError::Invalid),
    };
    let duration_s = f64::from_le_bytes(array(input).map_err(invalid)?);
    let animated = match byte(input).map_err(invalid)? {
        0 => false,
        1 => true,
        _ => return Err(DrawError::Invalid),
    };
    let raw_delay = number(input).map_err(invalid)?;
    if !ask.accepts(natural, size) {
        return Err(DrawError::Invalid);
    }
    if !duration_s.is_finite() || duration_s < 0.0 || duration_s > 600.0 {
        return Err(DrawError::Invalid);
    }
    match ask {
        Ask::Font { .. } if animated || duration_s != 0.0 => return Err(DrawError::Invalid),
        Ask::View { .. } | Ask::Image { .. } if animated && duration_s <= 0.0 => {
            return Err(DrawError::Invalid);
        }
        _ => {}
    }
    let accepted = accept(size, if animated { 2 } else { 1 });
    if accepted == 0 {
        return Err(DrawError::Refused);
    }
    let next_delay_ms = if animated {
        raw_delay.clamp(16, 1000)
    } else {
        DEFAULT_FRAME_DELAY_MS
    };
    let [width, height] = size.map(|side| side as usize);
    let mut pixels = Vec::with_capacity(width * height);
    let mut row = vec![0; width * 4];
    for _ in 0..height {
        input.read_exact(&mut row).map_err(invalid)?;
        let (row, _) = row.as_chunks::<4>();
        pixels.extend(
            row.iter()
                .map(|[r, g, b, a]| Color32::from_rgba_premultiplied(*r, *g, *b, *a)),
        );
    }
    Ok(ParsedAnswer {
        natural,
        size,
        family,
        style,
        repeat,
        duration_s,
        animated,
        next_delay_ms,
        image: ColorImage::new([width, height], pixels),
    })
}

// ── Shared process pool (at most 3 drawing processes at once) ───────────────

struct StreamPermitEntry {
    yield_flag: Arc<AtomicBool>,
    is_file_view: bool,
}

struct PoolState {
    active: usize,
    active_file_views: usize,
    /// Active streaming sessions that can be asked to yield their child process
    /// if a higher-priority draw needs a slot.
    streams: Vec<StreamPermitEntry>,
}

struct ProcessPool {
    state: Mutex<PoolState>,
    freed: Condvar,
}

static POOL: LazyLock<ProcessPool> = LazyLock::new(|| ProcessPool {
    state: Mutex::new(PoolState {
        active: 0,
        active_file_views: 0,
        streams: Vec::new(),
    }),
    freed: Condvar::new(),
});

struct PoolPermit {
    yield_flag: Option<Arc<AtomicBool>>,
    is_file_view: bool,
}

impl Drop for PoolPermit {
    fn drop(&mut self) {
        let mut state = locked(&POOL.state);
        state.active = state.active.saturating_sub(1);
        if self.is_file_view {
            state.active_file_views = state.active_file_views.saturating_sub(1);
        }
        if let Some(flag) = self.yield_flag.take() {
            state
                .streams
                .retain(|entry| !Arc::ptr_eq(&entry.yield_flag, &flag));
        }
        POOL.freed.notify_all();
    }
}

fn acquire_priority_permit(
    is_file_view: bool,
    stop: &dyn Fn() -> Option<DrawError>,
) -> Result<PoolPermit, DrawError> {
    let waited = Instant::now();
    loop {
        if let Some(reason) = stop() {
            return Err(reason);
        }
        let mut state = locked(&POOL.state);
        let file_view_ok = !is_file_view || state.active_file_views < MAX_FILE_VIEW_PROCESSES;
        if state.active < MAX_DRAWING_PROCESSES && file_view_ok {
            state.active += 1;
            if is_file_view {
                state.active_file_views += 1;
            }
            return Ok(PoolPermit {
                yield_flag: None,
                is_file_view,
            });
        }
        // Always yield existing file-view streams when a new file-view draw arrives.
        if !file_view_ok {
            for entry in &state.streams {
                if entry.is_file_view {
                    entry.yield_flag.store(true, Ordering::Relaxed);
                }
            }
        }
        // When total capacity is full, yield the oldest stream (or all streams
        // if waiting more than a few polls so no single slow stream blocks others).
        if state.active >= MAX_DRAWING_PROCESSES {
            if waited.elapsed() > POLL * 4 {
                for entry in &state.streams {
                    entry.yield_flag.store(true, Ordering::Relaxed);
                }
            } else if let Some(oldest) = state.streams.first() {
                oldest.yield_flag.store(true, Ordering::Relaxed);
            }
        }
        drop(POOL.freed.wait_timeout(state, POLL));
    }
}

fn try_acquire_stream_permit(
    is_file_view: bool,
    yield_flag: Arc<AtomicBool>,
) -> Option<PoolPermit> {
    let mut state = locked(&POOL.state);
    let file_view_ok = !is_file_view || state.active_file_views < MAX_FILE_VIEW_PROCESSES;
    if state.active >= MAX_DRAWING_PROCESSES || !file_view_ok {
        return None;
    }
    state.active += 1;
    if is_file_view {
        state.active_file_views += 1;
    }
    state.streams.push(StreamPermitEntry {
        yield_flag: Arc::clone(&yield_flag),
        is_file_view,
    });
    Some(PoolPermit {
        yield_flag: Some(yield_flag),
        is_file_view,
    })
}

// ── Live streaming animated SVG ─────────────────────────────────────────────

struct StreamState {
    /// Latest unconsumed frame `(seq, image, next_delay_ms)`.
    pending: Mutex<Option<(u64, ColorImage, u32)>>,
    /// Visibility heartbeat and context to wake when a new frame lands.
    visibility: Mutex<(Instant, Option<egui::Context>)>,
    /// Current playback elapsed time in nanoseconds (persists across pause/resume).
    elapsed_ns: std::sync::atomic::AtomicU64,
    /// Current monotonic frame sequence shown/queued.
    seq: AtomicUsize,
    /// Next scheduled delay hint in ms.
    next_delay_ms: AtomicUsize,
    /// Set when a finite animation completed on its final frame.
    finished: AtomicBool,
    /// Set permanently when the stream failed (prevents infinite resume loops).
    failed: AtomicBool,
    /// Set permanently by `Drop` (never cleared by `resume_background`).
    dropped: AtomicBool,
    /// Set temporarily by pool yield or `pause()`; cleared when resuming cleanly.
    yielded: Arc<AtomicBool>,
    /// `true` while the stream thread holds a live child.
    alive: AtomicBool,
    /// Whether the animation has started resuming in the background.
    resuming: AtomicBool,
    /// Whether this stream counts against `MAX_FILE_VIEW_PROCESSES`.
    is_file_view: bool,
}

impl StreamState {
    fn should_stop(&self) -> bool {
        self.dropped.load(Ordering::Relaxed) || self.yielded.load(Ordering::Relaxed)
    }

    fn visibility_expired(&self, next_wait: Duration) -> bool {
        let limit = next_wait.saturating_add(STREAM_VISIBILITY_GRACE);
        locked(&self.visibility).0.elapsed() > limit
    }
}

/// Handle to one live animated SVG playing inside an isolated drawing child.
///
/// Retains only the latest single frame in memory, terminates its child process
/// promptly when hidden/scrolled offscreen/dropped/finished, and resumes from
/// the preserved playback clock when scrolled back into view.
pub(crate) struct SvgStream {
    state: Arc<StreamState>,
    source: Arc<Vec<u8>>,
    ask: Ask,
    size: [u32; 2],
    duration_s: f64,
    repeat: RepeatCount,
    /// Currently displayed frame sequence index.
    current_seq: usize,
}

impl std::fmt::Debug for SvgStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SvgStream")
            .field("size", &self.size)
            .field("duration_s", &self.duration_s)
            .field("repeat", &self.repeat)
            .field("current_seq", &self.current_seq)
            .field("alive", &self.state.alive.load(Ordering::Relaxed))
            .field("finished", &self.state.finished.load(Ordering::Relaxed))
            .field("failed", &self.state.failed.load(Ordering::Relaxed))
            .finish()
    }
}

impl Drop for SvgStream {
    fn drop(&mut self) {
        self.state.dropped.store(true, Ordering::Release);
        self.state.yielded.store(true, Ordering::Release);
    }
}

struct OpenStream {
    child: RenderChild,
    input: std::process::ChildStdin,
    output: std::process::ChildStdout,
    permit: PoolPermit,
}

impl SvgStream {
    fn from_open(
        open: OpenStream,
        yield_flag: Arc<AtomicBool>,
        is_file_view: bool,
        source: Arc<Vec<u8>>,
        ask: Ask,
        parsed: &ParsedAnswer,
        ctx: Option<&egui::Context>,
    ) -> Self {
        let state = Arc::new(StreamState {
            pending: Mutex::new(None),
            visibility: Mutex::new((Instant::now(), ctx.cloned())),
            elapsed_ns: std::sync::atomic::AtomicU64::new(0),
            seq: AtomicUsize::new(0),
            next_delay_ms: AtomicUsize::new(parsed.next_delay_ms.clamp(16, 1000) as usize),
            finished: AtomicBool::new(false),
            failed: AtomicBool::new(false),
            dropped: AtomicBool::new(false),
            yielded: yield_flag,
            alive: AtomicBool::new(true),
            resuming: AtomicBool::new(false),
            is_file_view,
        });
        spawn_stream_loop(
            Arc::clone(&state),
            open,
            parsed.size,
            parsed.duration_s,
            parsed.repeat,
            parsed.next_delay_ms,
            Duration::ZERO,
        );
        Self {
            state,
            source,
            ask,
            size: parsed.size,
            duration_s: parsed.duration_s,
            repeat: parsed.repeat,
            current_seq: 0,
        }
    }

    /// Monotonic frame sequence currently displayed (0 on frame 0).
    pub(crate) const fn current_frame(&self) -> usize {
        self.current_seq
    }

    /// Requests immediate shutdown of the live child without dropping the handle.
    pub(crate) fn pause(&self) {
        self.state.yielded.store(true, Ordering::Release);
    }

    /// Advances the visible animation: uploads the newest ready frame into
    /// `texture`, renews the visibility heartbeat, resumes the isolated child
    /// if it was paused/yielded while still active, and schedules the next
    /// repaint. Returns `true` if `texture` changed.
    pub(crate) fn tick(&mut self, ctx: &egui::Context, texture: &mut egui::TextureHandle) -> bool {
        if self.state.finished.load(Ordering::Relaxed) || self.state.failed.load(Ordering::Relaxed)
        {
            return false;
        }
        *locked(&self.state.visibility) = (Instant::now(), Some(ctx.clone()));

        let mut updated = false;
        if let Some((seq, image, next_delay_ms)) = locked(&self.state.pending).take() {
            texture.set(image, egui::TextureOptions::LINEAR);
            self.current_seq = seq as usize;
            self.state
                .next_delay_ms
                .store(next_delay_ms.clamp(16, 1000) as usize, Ordering::Relaxed);
            updated = true;
        }

        if !self.state.alive.load(Ordering::Relaxed)
            && !self.state.resuming.swap(true, Ordering::AcqRel)
        {
            self.resume_background(ctx);
        }

        let delay_ms = self
            .state
            .next_delay_ms
            .load(Ordering::Relaxed)
            .clamp(16, 1000);
        ctx.request_repaint_after(Duration::from_millis(delay_ms as u64));
        updated
    }

    fn resume_background(&self, ctx: &egui::Context) {
        let Some(program) = PROGRAM.get().cloned() else {
            self.state.failed.store(true, Ordering::Release);
            self.state.resuming.store(false, Ordering::Release);
            return;
        };
        let state = Arc::clone(&self.state);
        let source = Arc::clone(&self.source);
        let ask = self.ask;
        let expected_size = self.size;
        let duration_s = self.duration_s;
        let repeat = self.repeat;
        let start_elapsed = Duration::from_nanos(state.elapsed_ns.load(Ordering::Relaxed));
        let wake_ctx = ctx.clone();
        let spawned = std::thread::Builder::new()
            .name("made-svg-resume".to_owned())
            .spawn(move || {
                if state.dropped.load(Ordering::Acquire) {
                    state.resuming.store(false, Ordering::Release);
                    return;
                }
                // Clear temporary pause/yield flag; `dropped` is never cleared.
                state.yielded.store(false, Ordering::Release);
                let Some(permit) =
                    try_acquire_stream_permit(state.is_file_view, Arc::clone(&state.yielded))
                else {
                    state.resuming.store(false, Ordering::Release);
                    wake_ctx.request_repaint_after(Duration::from_millis(120));
                    return;
                };
                if state.should_stop()
                    || state.visibility_expired(Duration::from_millis(
                        state.next_delay_ms.load(Ordering::Relaxed) as u64,
                    ))
                {
                    drop(permit);
                    state.resuming.store(false, Ordering::Release);
                    return;
                }
                let Ok(child) = RenderChild::start(&program, &[CHILD_ARGUMENT]) else {
                    drop(permit);
                    state.failed.store(true, Ordering::Release);
                    state.resuming.store(false, Ordering::Release);
                    return;
                };
                let child_slot = Arc::new(Mutex::new(Some(child)));
                let Some((mut input, mut output)) = locked(&child_slot)
                    .as_mut()
                    .and_then(RenderChild::take_pipes)
                else {
                    drop(locked(&child_slot).take());
                    drop(permit);
                    state.failed.store(true, Ordering::Release);
                    state.resuming.store(false, Ordering::Release);
                    return;
                };
                let (done_tx, done_rx) = mpsc::sync_channel(1);
                let req_bytes = Arc::clone(&source);
                let exchange = std::thread::Builder::new()
                    .name("made-svg-resume-io".to_owned())
                    .spawn(move || {
                        let res = (|| {
                            let said: [u8; HELLO_BYTES] =
                                array(&mut output).map_err(|_| DrawError::Unavailable)?;
                            if said != hello() {
                                return Err(DrawError::Replaced);
                            }
                            let _ = done_tx.send(Ok(None));
                            write_request(&mut input, &ask, Mode::Stream, &req_bytes)
                                .map_err(|_| DrawError::Stopped)?;
                            let parsed = read_answer(
                                &mut output,
                                &ask,
                                Box::new(move |size, _| u32::from(size == expected_size)),
                            )?;
                            if !parsed.animated {
                                return Err(DrawError::Invalid);
                            }
                            Ok(Some((parsed, input, output)))
                        })();
                        let _ = done_tx.send(res);
                    });
                if exchange.is_err() {
                    drop(locked(&child_slot).take());
                    drop(permit);
                    state.failed.store(true, Ordering::Release);
                    state.resuming.store(false, Ordering::Release);
                    return;
                }
                let started = Instant::now();
                let mut asked: Option<Instant> = None;
                let init = loop {
                    match done_rx.recv_timeout(POLL) {
                        Ok(Ok(None)) => asked = Some(Instant::now()),
                        Ok(Ok(Some(ready))) => break Ok(ready),
                        Ok(Err(err)) => break Err(err),
                        Err(RecvTimeoutError::Disconnected) => break Err(DrawError::Invalid),
                        Err(RecvTimeoutError::Timeout) => {}
                    }
                    if state.should_stop() {
                        break Err(DrawError::Cancelled);
                    }
                    match asked {
                        None if started.elapsed() >= START_TIME => {
                            break Err(DrawError::Unavailable)
                        }
                        Some(asked) if asked.elapsed() >= DRAW_TIME => {
                            break Err(DrawError::TooComplex)
                        }
                        _ => {}
                    }
                };
                match init {
                    Ok((parsed, input, output)) if !state.should_stop() => {
                        let Some(child) = locked(&child_slot).take() else {
                            drop(input);
                            drop(permit);
                            state.resuming.store(false, Ordering::Release);
                            return;
                        };
                        state.alive.store(true, Ordering::Release);
                        state.resuming.store(false, Ordering::Release);
                        spawn_stream_loop(
                            state,
                            OpenStream {
                                child,
                                input,
                                output,
                                permit,
                            },
                            parsed.size,
                            duration_s,
                            repeat,
                            parsed.next_delay_ms,
                            start_elapsed,
                        );
                        wake_ctx.request_repaint_after(Duration::from_millis(1));
                    }
                    Ok((_, input, _)) => {
                        drop(input);
                        drop(locked(&child_slot).take());
                        drop(permit);
                        state.resuming.store(false, Ordering::Release);
                    }
                    Err(DrawError::Cancelled) => {
                        drop(locked(&child_slot).take());
                        drop(permit);
                        state.resuming.store(false, Ordering::Release);
                    }
                    Err(_) => {
                        drop(locked(&child_slot).take());
                        drop(permit);
                        state.failed.store(true, Ordering::Release);
                        state.resuming.store(false, Ordering::Release);
                    }
                }
            });
        if spawned.is_err() {
            self.state.failed.store(true, Ordering::Release);
            self.state.resuming.store(false, Ordering::Release);
        }
    }
}

fn spawn_stream_loop(
    state: Arc<StreamState>,
    open: OpenStream,
    size: [u32; 2],
    duration_s: f64,
    repeat: RepeatCount,
    initial_delay_ms: u32,
    start_elapsed: Duration,
) {
    let OpenStream {
        child,
        mut input,
        mut output,
        permit: permit_guard,
    } = open;
    let thread_state = Arc::clone(&state);
    let spawned = std::thread::Builder::new()
        .name("made-svg-stream".to_owned())
        .spawn(move || {
            let state = thread_state;
            let (frame_tx, frame_rx) =
                mpsc::sync_channel::<Result<(u32, ColorImage), DrawError>>(1);
            // Dedicated reader thread so the control loop can enforce the 5 s
            // per-frame timeout and interrupt immediately on close/yield/hide.
            let reader = std::thread::Builder::new()
                .name("made-svg-stream-read".to_owned())
                .spawn(move || {
                    let mut row_scratch = Vec::new();
                    loop {
                        let res = read_stream_frame(&mut output, size, &mut row_scratch);
                        let stop = res.is_err();
                        if frame_tx.send(res).is_err() || stop {
                            break;
                        }
                    }
                });
            if reader.is_err() {
                drop(input);
                drop(child);
                drop(permit_guard);
                state.failed.store(true, Ordering::Release);
                state.alive.store(false, Ordering::Release);
                return;
            }

            let play_start = Instant::now();
            let save_elapsed = || {
                let total_elapsed = start_elapsed + play_start.elapsed();
                state.elapsed_ns.store(
                    u64::try_from(total_elapsed.as_nanos()).unwrap_or(0),
                    Ordering::Relaxed,
                );
                total_elapsed
            };
            let mut next_wait = Duration::from_millis(u64::from(initial_delay_ms.clamp(16, 1000)));
            let max_total = match repeat {
                RepeatCount::Infinite => f64::INFINITY,
                RepeatCount::Finite(n) => duration_s * f64::from(n.max(1)),
            };
            let mut last_frame_at = Instant::now();
            let mut failed = false;

            'stream: loop {
                // Sleep in short slices so stop/yield/hide exits within milliseconds,
                // while allowing long discrete holds (up to 1 s) plus grace while visible.
                while last_frame_at.elapsed() < next_wait {
                    if state.should_stop() || state.visibility_expired(next_wait) {
                        save_elapsed();
                        break 'stream;
                    }
                    let remain = next_wait.saturating_sub(last_frame_at.elapsed());
                    std::thread::sleep(remain.min(POLL));
                }
                if state.should_stop() || state.visibility_expired(next_wait) {
                    save_elapsed();
                    break 'stream;
                }

                let total_elapsed = save_elapsed();
                let total_s = total_elapsed.as_secs_f64();
                let (sample_s, hit_end) = if total_s >= max_total {
                    (duration_s, true)
                } else {
                    (total_s % duration_s, false)
                };

                let frame_started = Instant::now();
                if write_stream_command(&mut input, StreamCommand::Frame { time_s: sample_s })
                    .is_err()
                {
                    failed = true;
                    break 'stream;
                }

                let received = loop {
                    match frame_rx.recv_timeout(POLL) {
                        Ok(res) => break Some(res),
                        Err(RecvTimeoutError::Disconnected) => break Some(Err(DrawError::Stopped)),
                        Err(RecvTimeoutError::Timeout) => {}
                    }
                    if state.should_stop() || state.visibility_expired(next_wait) {
                        save_elapsed();
                        break None;
                    }
                    if frame_started.elapsed() >= DRAW_TIME {
                        failed = true;
                        break Some(Err(DrawError::TooComplex));
                    }
                };
                let Some(Ok((delay_ms, image))) = received else {
                    if received.is_some() {
                        failed = true;
                    }
                    break 'stream;
                };

                let seq = state.seq.fetch_add(1, Ordering::AcqRel).saturating_add(1) as u64;
                let frame_delay_ms = delay_ms.clamp(16, 1000);
                let elapsed_render_ms = frame_started.elapsed().as_millis() as u32;
                let ui_delay_ms = frame_delay_ms.saturating_sub(elapsed_render_ms).max(16);
                *locked(&state.pending) = Some((seq, image, ui_delay_ms));
                state
                    .next_delay_ms
                    .store(frame_delay_ms as usize, Ordering::Relaxed);
                if let Some(ctx) = locked(&state.visibility).1.clone() {
                    ctx.request_repaint_after(Duration::from_millis(1));
                }
                // Measure cadence from frame start so render time is not double-counted.
                last_frame_at = frame_started;
                next_wait = Duration::from_millis(u64::from(frame_delay_ms));
                if hit_end {
                    state.finished.store(true, Ordering::Release);
                    break 'stream;
                }
            }

            let _ = write_stream_command(&mut input, StreamCommand::Close);
            drop(input);
            drop(child);
            drop(permit_guard);
            if failed {
                state.failed.store(true, Ordering::Release);
            }
            state.alive.store(false, Ordering::Release);
        });
    if spawned.is_err() {
        state.failed.store(true, Ordering::Release);
        state.alive.store(false, Ordering::Release);
    }
}

// ── One drawing ─────────────────────────────────────────────────────────────

/// How far the exchange with a drawing process is.
enum Event {
    /// It is the same build, and is sent the request.
    Hello,
    Done(Result<(ParsedAnswer, Option<OpenStream>), DrawError>),
}

/// What a drawing came to.
pub(crate) struct Drawn {
    pub(crate) result: Result<Picture, DrawError>,
    /// The time since its process got the request.
    pub(crate) spent: Duration,
}

/// Draws `bytes` as `ask` says in a process of its own and waits for it. Once
/// `stop` gives a reason the process is ended at once.
#[cfg(test)]
pub(crate) fn draw(
    ask: Ask,
    bytes: Arc<Vec<u8>>,
    accept: Accept,
    stop: &dyn Fn() -> Option<DrawError>,
) -> Drawn {
    draw_mode(ask, Mode::SingleShot, false, bytes, accept, None, stop)
}

/// Draws `bytes` as `ask` says; if the SVG is declaratively animated, keeps the
/// isolated child open and returns a live [`SvgStream`] in `Picture.stream`.
pub(crate) fn draw_stream(
    ask: Ask,
    bytes: Arc<Vec<u8>>,
    accept: Accept,
    ctx: Option<&egui::Context>,
    stop: &dyn Fn() -> Option<DrawError>,
) -> Drawn {
    draw_mode(ask, Mode::Stream, false, bytes, accept, ctx, stop)
}

/// Same as [`draw_stream`] for file views, enforcing `MAX_FILE_VIEW_PROCESSES`.
pub(crate) fn draw_view_stream(
    ask: Ask,
    bytes: Arc<Vec<u8>>,
    accept: Accept,
    ctx: Option<&egui::Context>,
    stop: &dyn Fn() -> Option<DrawError>,
) -> Drawn {
    draw_mode(ask, Mode::Stream, true, bytes, accept, ctx, stop)
}

fn draw_mode(
    ask: Ask,
    mode: Mode,
    is_file_view: bool,
    bytes: Arc<Vec<u8>>,
    accept: Accept,
    ctx: Option<&egui::Context>,
    stop: &dyn Fn() -> Option<DrawError>,
) -> Drawn {
    let nothing = |error| Drawn {
        result: Err(error),
        spent: Duration::ZERO,
    };
    let Some(program) = PROGRAM.get() else {
        return nothing(DrawError::Unavailable);
    };
    let permit = match acquire_priority_permit(is_file_view, stop) {
        Ok(permit) => permit,
        Err(error) => return nothing(error),
    };
    draw_with(program, ask, mode, bytes, accept, ctx, permit, stop).unwrap_or_else(nothing)
}

#[allow(clippy::too_many_arguments)]
fn draw_with(
    program: &Path,
    ask: Ask,
    mode: Mode,
    bytes: Arc<Vec<u8>>,
    accept: Accept,
    ctx: Option<&egui::Context>,
    permit: PoolPermit,
    stop: &dyn Fn() -> Option<DrawError>,
) -> Result<Drawn, DrawError> {
    let unavailable = |_: io::Error| DrawError::Unavailable;
    // Dropped, and so killed and reaped, on every way out unless handed to a stream.
    let mut child = RenderChild::start(program, &[CHILD_ARGUMENT]).map_err(unavailable)?;
    let (mut input, mut output) = child.take_pipes().ok_or(DrawError::Unavailable)?;
    let (sender, events) = mpsc::channel();
    let req_bytes = Arc::clone(&bytes);
    let child_slot: Arc<Mutex<Option<RenderChild>>> = Arc::new(Mutex::new(Some(child)));
    let thread_child = Arc::clone(&child_slot);
    let killed_permit = Arc::new(Mutex::new(Some(permit)));
    let thread_permit = Arc::clone(&killed_permit);
    let spawn = std::thread::Builder::new()
        .name("made-draw-exchange".to_owned())
        .spawn(move || {
            let result = (|| {
                let said: [u8; HELLO_BYTES] = array(&mut output).map_err(unavailable)?;
                if said != hello() {
                    return Err(DrawError::Replaced);
                }
                let _ = sender.send(Event::Hello);
                write_request(&mut input, &ask, mode, &req_bytes)
                    .map_err(|_| DrawError::Stopped)?;
                match read_answer(&mut output, &ask, accept) {
                    Ok(parsed) => {
                        if mode == Mode::Stream && parsed.animated {
                            let child = locked(&thread_child).take();
                            let permit = locked(&thread_permit).take();
                            if let (Some(child), Some(permit)) = (child, permit) {
                                Ok((
                                    parsed,
                                    Some(OpenStream {
                                        child,
                                        input,
                                        output,
                                        permit,
                                    }),
                                ))
                            } else {
                                drop(input);
                                Err(DrawError::Cancelled)
                            }
                        } else {
                            drop(input);
                            // Reap child BEFORE releasing the pool permit so OS process
                            // count never exceeds MAX_DRAWING_PROCESSES.
                            drop(locked(&thread_child).take());
                            drop(locked(&thread_permit).take());
                            Ok((parsed, None))
                        }
                    }
                    Err(err) => {
                        drop(input);
                        if err != DrawError::Stopped {
                            drop(locked(&thread_child).take());
                            drop(locked(&thread_permit).take());
                        }
                        Err(err)
                    }
                }
            })();
            let _ = sender.send(Event::Done(result));
        });
    if let Err(err) = spawn {
        drop(locked(&child_slot).take());
        drop(locked(&killed_permit).take());
        return Err(unavailable(err));
    }
    let started = Instant::now();
    let mut asked: Option<Instant> = None;
    let outcome = loop {
        match events.recv_timeout(POLL) {
            Ok(Event::Hello) => asked = Some(Instant::now()),
            Ok(Event::Done(result)) => break result,
            Err(RecvTimeoutError::Disconnected) => break Err(DrawError::Invalid),
            Err(RecvTimeoutError::Timeout) => {}
        }
        if let Some(reason) = stop() {
            break Err(reason);
        }
        match asked {
            None if started.elapsed() >= START_TIME => break Err(DrawError::Unavailable),
            Some(asked) if asked.elapsed() >= DRAW_TIME => break Err(DrawError::TooComplex),
            _ => {}
        }
    };
    let spent = asked.map_or(Duration::ZERO, |asked| asked.elapsed());
    match outcome {
        Err(DrawError::Stopped) => {
            let reason = if let Some(mut child) = locked(&child_slot).take() {
                let r = why_it_ended(&mut child, stop);
                drop(child);
                r
            } else {
                DrawError::Stopped
            };
            drop(locked(&killed_permit).take());
            Ok(Drawn {
                result: Err(reason),
                spent,
            })
        }
        Ok((parsed, Some(open))) => {
            let yield_flag = Arc::new(AtomicBool::new(false));
            let is_file_view = open.permit.is_file_view;
            // Register this permit as yieldable by future priority draws.
            {
                let mut state = locked(&POOL.state);
                state.streams.push(StreamPermitEntry {
                    yield_flag: Arc::clone(&yield_flag),
                    is_file_view,
                });
            }
            let stream_permit = PoolPermit {
                yield_flag: Some(Arc::clone(&yield_flag)),
                is_file_view,
            };
            let OpenStream {
                child,
                input,
                output,
                permit,
            } = open;
            // Transfer permit ownership without decrementing active count.
            std::mem::forget(permit);
            let stream = SvgStream::from_open(
                OpenStream {
                    child,
                    input,
                    output,
                    permit: stream_permit,
                },
                yield_flag,
                is_file_view,
                bytes,
                ask,
                &parsed,
                ctx,
            );
            Ok(Drawn {
                result: Ok(Picture {
                    natural: parsed.natural,
                    image: parsed.image,
                    delay_ms: parsed.next_delay_ms,
                    repeat: parsed.repeat,
                    animated: true,
                    stream: Some(stream),
                    family: parsed.family,
                    style: parsed.style,
                }),
                spent,
            })
        }
        Ok((parsed, None)) => {
            drop(locked(&child_slot).take());
            drop(locked(&killed_permit).take());
            Ok(Drawn {
                result: Ok(Picture {
                    natural: parsed.natural,
                    image: parsed.image,
                    delay_ms: parsed.next_delay_ms,
                    repeat: parsed.repeat,
                    animated: parsed.animated,
                    stream: None,
                    family: parsed.family,
                    style: parsed.style,
                }),
                spent,
            })
        }
        Err(error) => {
            // Kill and reap child BEFORE releasing the pool permit so OS process
            // count never exceeds MAX_DRAWING_PROCESSES.
            drop(locked(&child_slot).take());
            drop(locked(&killed_permit).take());
            Ok(Drawn {
                result: Err(error),
                spent,
            })
        }
    }
}

/// Why a drawing process ended without an answer. Nothing but its own limits
/// is the file's fault.
fn why_it_ended(child: &mut RenderChild, stop: &dyn Fn() -> Option<DrawError>) -> DrawError {
    let closed = Instant::now();
    loop {
        match child.try_ended() {
            Some(status) => {
                return match status.code() {
                    Some(EXIT_MEMORY | EXIT_FATAL | EXIT_TIME) => DrawError::TooComplex,
                    _ => DrawError::Stopped,
                };
            }
            None => {
                if let Some(reason) = stop() {
                    return reason;
                }
                // It closed its output and goes on.
                if closed.elapsed() > ENDING {
                    return DrawError::Invalid;
                }
                std::thread::sleep(POLL);
            }
        }
    }
}

// ── The drawings of file views ──────────────────────────────────────────────

/// The one process file views share.
struct Slot {
    taken: Mutex<bool>,
    freed: Condvar,
    waiting: AtomicUsize,
}

static SLOT: Slot = Slot {
    taken: Mutex::new(false),
    freed: Condvar::new(),
    waiting: AtomicUsize::new(0),
};

/// Holds the slot until it is dropped.
struct Held;

impl Drop for Held {
    fn drop(&mut self) {
        *locked(&SLOT.taken) = false;
        SLOT.freed.notify_all();
    }
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Waits for the slot, for as long as `stop` gives no reason not to.
fn take_slot(stop: &dyn Fn() -> Option<DrawError>) -> Result<Held, DrawError> {
    SLOT.waiting.fetch_add(1, Ordering::Relaxed);
    let taken = loop {
        if let Some(reason) = stop() {
            break Err(reason);
        }
        let mut taken = locked(&SLOT.taken);
        if !*taken {
            *taken = true;
            break Ok(Held);
        }
        // Woken or not, it looks again.
        drop(SLOT.freed.wait_timeout(taken, POLL));
    };
    SLOT.waiting.fetch_sub(1, Ordering::Relaxed);
    taken
}

/// When a file view was last painted.
struct Renewal {
    at: Instant,
    /// The window it was painted in, and its pass.
    pass: Option<(egui::Context, u64)>,
}

struct ViewState {
    cancelled: AtomicBool,
    renewal: Mutex<Renewal>,
}

impl ViewState {
    /// Why the drawing has to end, if it has to.
    fn stop(&self) -> Option<DrawError> {
        if self.cancelled.load(Ordering::Relaxed) {
            return Some(DrawError::Cancelled);
        }
        let (unpainted, hidden) = self.unpainted();
        if unpainted < GIVES_WAY {
            return None;
        }
        let in_the_way = SLOT.waiting.load(Ordering::Relaxed) > 0;
        let over = match (hidden, in_the_way) {
            (true, true) => true,
            (true, false) | (false, true) => unpainted >= RENEWED,
            (false, false) => false,
        };
        over.then_some(DrawError::Lapsed)
    }

    /// How long the view was not painted, and whether its window painted
    /// without it since.
    fn unpainted(&self) -> (Duration, bool) {
        // Held until the pass is read: a frame that renews the drawing in
        // between would count as one that left the view out.
        let renewal = locked(&self.renewal);
        let unpainted = renewal.at.elapsed();
        // A window that painted nothing since has not hidden the view: it is
        // stalled or idle, and its drawing is not done over for that.
        let hidden = renewal
            .pass
            .as_ref()
            .is_none_or(|(ctx, pass)| pass_of(ctx) >= pass + 2);
        (unpainted, hidden)
    }
}

fn pass_of(ctx: &egui::Context) -> u64 {
    ctx.cumulative_pass_nr_for(ViewportId::ROOT)
}

/// A drawing a file view asked for. Dropping it ends the drawing at once.
pub(crate) struct ViewDrawing {
    state: Arc<ViewState>,
    result: Receiver<Result<Picture, DrawError>>,
}

impl Drop for ViewDrawing {
    fn drop(&mut self) {
        self.state.cancelled.store(true, Ordering::Relaxed);
    }
}

impl ViewDrawing {
    /// Draws `bytes` as `ask` says, when it is this view's turn.
    pub(crate) fn start(ask: Ask, bytes: Arc<Vec<u8>>, ctx: Option<&egui::Context>) -> Self {
        let state = Arc::new(ViewState {
            cancelled: AtomicBool::new(false),
            renewal: Mutex::new(Renewal {
                at: Instant::now(),
                pass: None,
            }),
        });
        let (sender, result) = mpsc::sync_channel(1);
        let drawing = Self { state, result };
        drawing.renew(ctx);
        let state = Arc::clone(&drawing.state);
        let ctx_for_view = ctx.cloned();
        let spawned = std::thread::Builder::new()
            .name("made-draw-view".to_owned())
            .spawn(move || {
                let stop = || state.stop();
                let drawn = take_slot(&stop).and_then(|_held| {
                    draw_view_stream(ask, bytes, Box::new(|_, _| 1), ctx_for_view.as_ref(), &stop)
                        .result
                });
                // The view may be gone.
                drop(sender.send(drawn));
                // The window it was painted in shows the picture.
                let painted_in = locked(&state.renewal).pass.clone();
                if let Some((ctx, _)) = painted_in {
                    ctx.request_repaint();
                }
            });
        // Without a thread the sender is gone, which `poll` reports.
        drop(spawned);
        drawing
    }

    /// The view is painted: its drawing goes on.
    pub(crate) fn renew(&self, ctx: Option<&egui::Context>) {
        *locked(&self.state.renewal) = Renewal {
            at: Instant::now(),
            pass: ctx.map(|ctx| (ctx.clone(), pass_of(ctx))),
        };
    }

    /// What it came to, once.
    pub(crate) fn poll(&self) -> Option<Result<Picture, DrawError>> {
        match self.result.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err(DrawError::Unavailable)),
        }
    }

    /// Waits for what it comes to, renewing it meanwhile.
    pub(crate) fn wait(&self) -> Result<Picture, DrawError> {
        loop {
            self.renew(None);
            match self.result.recv_timeout(RENEWED / 10) {
                Ok(result) => return result,
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Err(DrawError::Unavailable),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VIEW: Ask = Ask::View { side: 100 };
    const FONT: Ask = Ask::Font {
        format: FontFormat::Ttf,
        width: 100,
        scale: 1.0,
        side: 4096,
    };

    fn image() -> Ask {
        Ask::Image {
            wanted: Wanted {
                room: Room {
                    width: Some(40.0),
                    height: None,
                    available: 800.0,
                },
                pixels_per_point: 2.0,
                least: [1, 1],
            },
            max_anim_bytes: 32 * 1024 * 1024,
        }
    }

    /// The head of an answer, by its fields, for a single-frame infinite answer.
    fn head(natural: [f32; 2], size: [u32; 2], names: [&[u8]; 2]) -> Vec<u8> {
        head_stream(natural, size, names, 0, None, 0.0, false, 100)
    }

    #[allow(clippy::too_many_arguments)]
    fn head_stream(
        natural: [f32; 2],
        size: [u32; 2],
        names: [&[u8]; 2],
        repeat_tag: u8,
        repeat_count: Option<u32>,
        duration_s: f64,
        animated: bool,
        next_delay_ms: u32,
    ) -> Vec<u8> {
        let mut head = vec![0];
        for side in natural {
            head.extend(side.to_le_bytes());
        }
        for side in size {
            head.extend(side.to_le_bytes());
        }
        for name in names {
            head.extend((name.len() as u16).to_le_bytes());
            head.extend(name);
        }
        head.push(repeat_tag);
        if let Some(n) = repeat_count {
            head.extend(n.to_le_bytes());
        }
        head.extend(duration_s.to_le_bytes());
        head.push(u8::from(animated));
        head.extend(next_delay_ms.to_le_bytes());
        head
    }

    fn read(ask: &Ask, bytes: &[u8]) -> Result<ParsedAnswer, DrawError> {
        read_answer(&mut &bytes[..], ask, Box::new(|_, frames| frames))
    }

    /// An answer whose pixels never come and that must not be accepted.
    fn refused(ask: &Ask, natural: [f32; 2], size: [u32; 2]) -> bool {
        let head = head(natural, size, [b"", b""]);
        let accept = Box::new(|_, _| panic!("accepted before it was checked"));
        matches!(
            read_answer(&mut &head[..], ask, accept),
            Err(DrawError::Invalid)
        )
    }

    #[test]
    fn only_a_picture_within_what_was_asked_is_accepted() {
        let nan = f32::NAN;
        for size in [[0, 1], [1, 0], [101, 1], [1, 101], [u32::MAX, u32::MAX]] {
            assert!(refused(&VIEW, [10.0, 10.0], size), "{size:?}");
        }
        for natural in [
            [nan, 1.0],
            [1.0, f32::INFINITY],
            [0.0, 1.0],
            [-5.0, 1.0],
            [1.0, 16_385.0],
            [0.5, 1.0],
        ] {
            assert!(refused(&VIEW, natural, [1, 1]), "{natural:?}");
        }
        // For a document exactly the size its own rule gives.
        for size in [[80, 81], [81, 40], [40, 20]] {
            assert!(refused(&image(), [20.0, 10.0], size), "{size:?}");
        }
        for size in [[101, 10], [100, 4097], [0, 0]] {
            assert!(refused(&FONT, [10.0, 10.0], size), "{size:?}");
        }
        // Within the sides, beyond the bytes.
        let wide = Ask::Font {
            format: FontFormat::Ttf,
            width: 4096,
            scale: 1.0,
            side: 9999,
        };
        assert!(refused(&wide, [10.0, 10.0], [4096, 2049]));
        let huge = Ask::View { side: 9999 };
        assert!(refused(&huge, [10.0, 10.0], [2049, 1]));
    }

    #[test]
    fn a_whole_picture_is_read_and_nothing_after_it() {
        let mut bytes = head([20.0, 10.0], [80, 40], [b"", b""]);
        bytes.extend([9; 80 * 40 * 4]);
        bytes.extend([1; 100]);
        let mut rest = &bytes[..];
        let picture = read_answer(&mut rest, &image(), Box::new(|_, frames| frames)).unwrap();
        assert_eq!(picture.image.size, [80, 40]);
        assert_eq!(picture.natural, Vec2::new(20.0, 10.0));
        assert_eq!(rest.len(), 100);
    }

    #[test]
    fn a_cut_or_empty_answer_and_any_other_status_is_a_failure() {
        let mut whole = head([1.0, 1.0], [2, 2], [b"Family", b"Style"]);
        whole.extend([7; 16]);
        assert!(read(&VIEW, &whole).is_ok());
        assert_eq!(read(&VIEW, &[]).err(), Some(DrawError::Stopped));
        for cut in 1..whole.len() {
            assert_eq!(
                read(&VIEW, &whole[..cut]).err(),
                Some(DrawError::Invalid),
                "{cut}"
            );
        }
        for (status, error) in [
            (1, DrawError::NotParsed),
            (2, DrawError::NoSize),
            (3, DrawError::Corrupt),
            (4, DrawError::Invalid),
            (255, DrawError::Invalid),
        ] {
            assert_eq!(read(&VIEW, &[status, 1, 2]).err(), Some(error));
        }
    }

    #[test]
    fn a_refused_picture_is_not_read() {
        let bytes = head([1.0, 1.0], [2, 2], [b"", b""]);
        let answer = read_answer(
            &mut &bytes[..],
            &VIEW,
            Box::new(|size, frames| if size == [3, 3] { frames } else { 0 }),
        );
        assert_eq!(answer.err(), Some(DrawError::Refused));
    }

    #[test]
    fn forged_stream_headers_are_refused_before_allocating() {
        let reject = |ask: &Ask, header: Vec<u8>| {
            let accept = Box::new(|_, _| panic!("accepted before validation"));
            assert_eq!(
                read_answer(&mut &header[..], ask, accept).err(),
                Some(DrawError::Invalid)
            );
        };
        // Font marked animated
        reject(
            &FONT,
            head_stream([10.0, 10.0], [10, 10], [b"", b""], 0, None, 1.0, true, 33),
        );
        // Font with non-zero duration
        reject(
            &FONT,
            head_stream([10.0, 10.0], [10, 10], [b"", b""], 0, None, 0.5, false, 33),
        );
        // Animated SVG with zero duration
        reject(
            &VIEW,
            head_stream([10.0, 10.0], [10, 10], [b"", b""], 0, None, 0.0, true, 33),
        );
        // Negative / huge / NaN duration
        reject(
            &VIEW,
            head_stream([10.0, 10.0], [10, 10], [b"", b""], 0, None, -1.0, true, 33),
        );
        reject(
            &VIEW,
            head_stream([10.0, 10.0], [10, 10], [b"", b""], 0, None, 999.0, true, 33),
        );
        reject(
            &VIEW,
            head_stream(
                [10.0, 10.0],
                [10, 10],
                [b"", b""],
                0,
                None,
                f64::NAN,
                true,
                33,
            ),
        );
        // Invalid repeat tag
        reject(
            &VIEW,
            head_stream([10.0, 10.0], [10, 10], [b"", b""], 9, None, 0.0, false, 100),
        );
        // Finite(0)
        reject(
            &VIEW,
            head_stream(
                [10.0, 10.0],
                [10, 10],
                [b"", b""],
                1,
                Some(0),
                0.0,
                false,
                100,
            ),
        );
        // Invalid animated flag byte
        let mut bad_flag = head_stream([1.0, 1.0], [1, 1], [b"", b""], 0, None, 1.0, false, 33);
        let flag_idx = bad_flag.len() - 5;
        bad_flag[flag_idx] = 2;
        reject(&VIEW, bad_flag);
    }

    #[test]
    fn names_are_bounded_text_and_sanitized_again() {
        let named = |family: &[u8], style: &[u8]| {
            let mut bytes = head([1.0, 1.0], [1, 1], [family, style]);
            bytes.extend([0; 4]);
            read(&FONT, &bytes)
        };
        let picture = named("Evil\u{202e}\u{7}Name".as_bytes(), b"\x1b \n").unwrap();
        assert_eq!(picture.family.as_deref(), Some("EvilName"));
        assert_eq!(picture.style, None);
        let long = "x".repeat(512);
        let shown = named(long.as_bytes(), b"").unwrap().family.unwrap();
        assert!(shown.chars().count() <= 64);
        assert!(named("x".repeat(513).as_bytes(), b"").is_err());
        assert!(named(&[0xff, 0xfe], b"").is_err());
    }

    #[test]
    fn what_is_written_is_what_is_read() {
        for ask in [VIEW, FONT, image()] {
            for mode in [Mode::SingleShot, Mode::Stream] {
                let mut sent = Vec::new();
                write_request(&mut sent, &ask, mode, b"bytes").unwrap();
                let request = read_request(&mut &sent[..]).unwrap();
                assert_eq!(
                    (request.ask, request.mode, &request.bytes[..]),
                    (ask, mode, &b"bytes"[..])
                );
                for cut in 0..sent.len() {
                    assert!(read_request(&mut &sent[..cut]).is_err(), "{cut}");
                }
            }
        }
        // Stream commands round-trip cleanly.
        for cmd in [
            StreamCommand::Close,
            StreamCommand::Frame { time_s: 12.345 },
        ] {
            let mut buf = Vec::new();
            write_stream_command(&mut buf, cmd).unwrap();
            assert_eq!(read_stream_command(&mut &buf[..]), Some(cmd));
        }
        // No more than a file may have, and nothing is allocated for it.
        let mut sent = Vec::new();
        VIEW.encode(&mut sent);
        sent.push(0);
        sent.extend((MEDIA_SIZE_LIMIT + 1).to_le_bytes());
        assert!(read_request(&mut &sent[..]).is_err());
        assert!(read_request(&mut &[9_u8; 64][..]).is_err());
        let answer = Answer {
            natural: Vec2::new(1.0, 1.0),
            size: [1, 1],
            family: Some("\u{e9}".repeat(400)),
            style: None,
            repeat: RepeatCount::Finite(1),
            duration_s: 0.0,
            animated: false,
            next_delay_ms: DEFAULT_FRAME_DELAY_MS,
            pixels: vec![1, 2, 3, 4],
        };
        let mut sent = Vec::new();
        write_answer(&mut sent, Ok(answer)).unwrap();
        assert!(read(&FONT, &sent).is_ok());
        for status in [Status::NotParsed, Status::NoSize, Status::Corrupt] {
            let mut sent = Vec::new();
            write_answer(&mut sent, Err(status)).unwrap();
            assert!(read(&FONT, &sent).is_err());
        }
    }

    #[test]
    fn a_drawing_process_is_the_whole_argument_list() {
        let is = |arguments: &[&str]| is_child(arguments.iter().map(OsString::from));
        assert!(is(&["made", CHILD_ARGUMENT]));
        for other in [
            &[][..],
            &["made"],
            &[CHILD_ARGUMENT],
            &["made", CHILD_ARGUMENT, "x"],
            &["made", "x", CHILD_ARGUMENT],
            &["made", "--render-child=1"],
        ] {
            assert!(!is(other), "{other:?}");
        }
    }

    #[test]
    fn the_hello_names_the_protocol_and_the_version() {
        let hello = hello();
        assert_eq!(hello[..4], MAGIC);
        assert_eq!(hello[4..8], PROTOCOL.to_le_bytes());
        assert!(hello[8..].starts_with(env!("CARGO_PKG_VERSION").as_bytes()));
        assert!(env!("CARGO_PKG_VERSION").len() <= VERSION_BYTES);
    }

    /// Dropping the child kills it.
    #[cfg(unix)]
    #[test]
    fn a_process_that_goes_on_is_not_waited_for_once_stopped() {
        let start = || RenderChild::start(Path::new("/bin/sleep"), &["30"]).unwrap();
        let asked = std::cell::Cell::new(false);
        let stop = || {
            asked.set(true);
            Some(DrawError::Replaced)
        };
        assert_eq!(why_it_ended(&mut start(), &stop), DrawError::Replaced);
        assert!(asked.get());
        // Nobody stops it: its end is waited for, and not forever.
        assert_eq!(why_it_ended(&mut start(), &|| None), DrawError::Invalid);
    }

    #[test]
    fn without_a_program_nothing_is_drawn() {
        let drawn = draw(
            VIEW,
            Arc::new(b"<svg/>".to_vec()),
            Box::new(|_, frames| frames),
            &|| None,
        );
        assert_eq!(drawn.result.err(), Some(DrawError::Unavailable));
        assert_eq!(drawn.spent, Duration::ZERO);
    }

    /// A frame that renews the drawing while its thread looks at it must not
    /// pass for one that left the view out.
    #[test]
    fn a_view_painted_in_every_frame_is_never_taken_for_hidden() {
        let ctx = egui::Context::default();
        let (_sender, result) = mpsc::sync_channel(1);
        let drawing = ViewDrawing {
            state: Arc::new(ViewState {
                cancelled: AtomicBool::new(false),
                renewal: Mutex::new(Renewal {
                    at: Instant::now(),
                    pass: Some((ctx.clone(), pass_of(&ctx))),
                }),
            }),
            result,
        };
        let state = Arc::clone(&drawing.state);
        let looks = std::thread::spawn(move || {
            while !state.cancelled.load(Ordering::Relaxed) {
                if state.unpainted().1 {
                    return false;
                }
            }
            true
        });
        for _ in 0..5000 {
            let mut output = ctx.run_ui(egui::RawInput::default(), |_| drawing.renew(Some(&ctx)));
            output.textures_delta.clear();
        }
        drop(drawing);
        assert!(looks.join().unwrap(), "taken for hidden");
    }
}
