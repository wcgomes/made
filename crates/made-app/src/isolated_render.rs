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
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, ColorImage, Vec2, ViewportId};
use made_explorer::media::decode::{normalize_frame_delay_ms, RepeatCount, DEFAULT_FRAME_DELAY_MS};
use made_explorer::media::{sanitize_font_name, FontFormat, MAX_IMAGE_SIDE, MEDIA_SIZE_LIMIT};
use made_platform::render_child::{Limits, RenderChild, EXIT_FATAL, EXIT_MEMORY, EXIT_TIME};

use crate::rendered_images::{shown_size, Room, DISPLAY_MAX_SIDE};

/// The whole argument list of a drawing process.
pub const CHILD_ARGUMENT: &str = "--render-child";
/// Longest side of the picture of an SVG, in pixels.
pub const SVG_MAX_SIDE: u32 = DISPLAY_MAX_SIDE;
/// Longest side of a multi-frame animated SVG in a file view, in pixels.
pub const SVG_ANIM_VIEW_MAX_SIDE: u32 = 1024;
/// Maximum number of sampled frames accepted for an animated SVG.
pub const SVG_ANIM_MAX_FRAMES: u32 = 90;
/// Maximum total pixel bytes across all frames of an animated SVG (32 MiB).
pub const SVG_ANIM_MAX_BYTES: u64 = 32 * 1024 * 1024;
/// Longest side of the picture of a font sample, in pixels.
pub const FONT_MAX_SIDE: u32 = 4096;
/// Bytes of the picture of a font sample.
pub const FONT_MAX_BYTES: u64 = 32 * 1024 * 1024;

/// Raised with every change of what is sent: development builds share one
/// version.
const PROTOCOL: u32 = 2;
const MAGIC: [u8; 4] = *b"MDRW";
const VERSION_BYTES: usize = 32;
const HELLO_BYTES: usize = MAGIC.len() + 4 + VERSION_BYTES;
/// Longest family or style name, in bytes.
const NAME_BYTES: u16 = 512;

/// Time from the start of a process to its hello.
const START_TIME: Duration = Duration::from_secs(10);
/// Time from the request to the picture.
const DRAW_TIME: Duration = Duration::from_secs(5);
/// How often a drawing looks whether it is still wanted.
const POLL: Duration = Duration::from_millis(5);
/// How long a process that has closed its output may take to end.
const ENDING: Duration = Duration::from_millis(500);
/// How long a file view's drawing goes on without being renewed.
pub(crate) const RENEWED: Duration = Duration::from_millis(500);

/// How long a hidden one goes on while another one waits.
const GIVES_WAY: Duration = Duration::from_millis(150);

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

/// What a drawing process was asked to draw.
struct Request {
    ask: Ask,
    bytes: Vec<u8>,
}

fn write_request(output: &mut dyn Write, ask: &Ask, bytes: &[u8]) -> io::Result<()> {
    let mut head = Vec::with_capacity(64);
    ask.encode(&mut head);
    head.extend((bytes.len() as u64).to_le_bytes());
    output.write_all(&head)?;
    output.write_all(bytes)?;
    output.flush()
}

fn read_request(input: &mut dyn Read) -> io::Result<Request> {
    let ask = Ask::decode(input)?;
    let length = u64::from_le_bytes(array(input)?);
    if length > MEDIA_SIZE_LIMIT {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = vec![0; length as usize];
    input.read_exact(&mut bytes)?;
    Ok(Request { ask, bytes })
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

/// A picture (or bounded frame sequence for an animated SVG), as the drawing
/// process writes it.
struct Answer {
    natural: Vec2,
    size: [u32; 2],
    family: Option<String>,
    style: Option<String>,
    repeat: RepeatCount,
    /// `(delay_ms, premultiplied RGBA)` frames. Always non-empty.
    frames: Vec<(u32, Vec<u8>)>,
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
    head.extend((answer.frames.len() as u32).to_le_bytes());
    output.write_all(&head)?;
    for (delay_ms, pixels) in answer.frames {
        output.write_all(&delay_ms.to_le_bytes())?;
        output.write_all(&pixels)?;
    }
    output.flush()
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

/// A picture (with optional extra frames for a declaratively animated SVG).
pub(crate) struct Picture {
    pub(crate) natural: Vec2,
    pub(crate) image: ColorImage,
    pub(crate) delay_ms: u32,
    pub(crate) extra_frames: Vec<(ColorImage, u32)>,
    pub(crate) repeat: RepeatCount,
    /// The names of a font, sanitized.
    pub(crate) family: Option<String>,
    pub(crate) style: Option<String>,
}

/// Says how many frames of a picture of `(size, frame_count)` are taken,
/// before its pixels are read. `0` refuses the picture; `1..=frame_count`
/// reads and keeps that many frames.
pub(crate) type Accept = Box<dyn FnOnce([u32; 2], u32) -> u32 + Send>;

/// Reads one answer to `ask`. Nothing is allocated for a picture that was not
/// asked for, and no more is read than its size and frame count have.
fn read_answer(input: &mut dyn Read, ask: &Ask, accept: Accept) -> Result<Picture, DrawError> {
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
    let frame_count = number(input).map_err(invalid)?;
    if !ask.accepts(natural, size) {
        return Err(DrawError::Invalid);
    }
    match ask {
        Ask::Font { .. } if frame_count != 1 => return Err(DrawError::Invalid),
        Ask::View { .. } => {
            if frame_count == 0 || frame_count > SVG_ANIM_MAX_FRAMES {
                return Err(DrawError::Invalid);
            }
            if frame_count > 1
                && (size[0] > SVG_ANIM_VIEW_MAX_SIDE || size[1] > SVG_ANIM_VIEW_MAX_SIDE)
            {
                return Err(DrawError::Invalid);
            }
        }
        Ask::Image { .. } if frame_count == 0 || frame_count > SVG_ANIM_MAX_FRAMES => {
            return Err(DrawError::Invalid);
        }
        _ => {}
    }
    if frame_count > 1 {
        let per_frame = u64::from(size[0])
            .checked_mul(u64::from(size[1]))
            .and_then(|px| px.checked_mul(4))
            .ok_or(DrawError::Invalid)?;
        let total = per_frame
            .checked_mul(u64::from(frame_count))
            .ok_or(DrawError::Invalid)?;
        if total > SVG_ANIM_MAX_BYTES {
            return Err(DrawError::Invalid);
        }
        if let Ask::Image { max_anim_bytes, .. } = ask {
            if total > *max_anim_bytes {
                return Err(DrawError::Invalid);
            }
        }
    }
    let accepted = accept(size, frame_count).min(frame_count);
    if accepted == 0 {
        return Err(DrawError::Refused);
    }
    let repeat = if accepted == 1 {
        RepeatCount::Finite(1)
    } else {
        repeat
    };
    let [width, height] = size.map(|side| side as usize);
    let mut read_frame = || -> Result<(u32, ColorImage), DrawError> {
        let raw_delay = number(input).map_err(invalid)?;
        let delay_ms = if accepted > 1 {
            normalize_frame_delay_ms(raw_delay)
        } else {
            DEFAULT_FRAME_DELAY_MS
        };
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
        Ok((delay_ms, ColorImage::new([width, height], pixels)))
    };
    let (delay_ms, image) = read_frame()?;
    let mut extra_frames = Vec::with_capacity(accepted.saturating_sub(1) as usize);
    for _ in 1..accepted {
        let (d, img) = read_frame()?;
        extra_frames.push((img, d));
    }
    Ok(Picture {
        natural,
        image,
        delay_ms,
        extra_frames,
        repeat,
        family,
        style,
    })
}

// ── One drawing ─────────────────────────────────────────────────────────────

/// How far the exchange with a drawing process is.
enum Event {
    /// It is the same build, and is sent the request.
    Hello,
    Done(Result<Picture, DrawError>),
}

/// What a drawing came to.
pub(crate) struct Drawn {
    pub(crate) result: Result<Picture, DrawError>,
    /// The time since its process got the request.
    pub(crate) spent: Duration,
}

/// Draws `bytes` as `ask` says in a process of its own and waits for it. Once
/// `stop` gives a reason the process is ended at once.
pub(crate) fn draw(
    ask: Ask,
    bytes: Arc<Vec<u8>>,
    accept: Accept,
    stop: &dyn Fn() -> Option<DrawError>,
) -> Drawn {
    let nothing = |error| Drawn {
        result: Err(error),
        spent: Duration::ZERO,
    };
    let Some(program) = PROGRAM.get() else {
        return nothing(DrawError::Unavailable);
    };
    draw_with(program, ask, bytes, accept, stop).unwrap_or_else(nothing)
}

fn draw_with(
    program: &Path,
    ask: Ask,
    bytes: Arc<Vec<u8>>,
    accept: Accept,
    stop: &dyn Fn() -> Option<DrawError>,
) -> Result<Drawn, DrawError> {
    let unavailable = |_: io::Error| DrawError::Unavailable;
    // Dropped, and so killed and reaped, on every way out.
    let mut child = RenderChild::start(program, &[CHILD_ARGUMENT]).map_err(unavailable)?;
    let (mut input, mut output) = child.take_pipes().ok_or(DrawError::Unavailable)?;
    let (sender, events) = mpsc::channel();
    std::thread::Builder::new()
        .name("made-draw-exchange".to_owned())
        .spawn(move || {
            let result = (|| {
                let said: [u8; HELLO_BYTES] = array(&mut output).map_err(unavailable)?;
                if said != hello() {
                    return Err(DrawError::Replaced);
                }
                // Nobody waits any more when this fails, here and below.
                let _ = sender.send(Event::Hello);
                write_request(&mut input, &ask, &bytes).map_err(|_| DrawError::Stopped)?;
                read_answer(&mut output, &ask, accept)
            })();
            let _ = sender.send(Event::Done(result));
            // Its input stays open until here: its end would end the process.
            drop(input);
        })
        .map_err(unavailable)?;
    let started = Instant::now();
    let mut asked: Option<Instant> = None;
    let result = loop {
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
    let result = match result {
        Err(DrawError::Stopped) => Err(why_it_ended(&mut child, stop)),
        result => result,
    };
    Ok(Drawn { result, spent })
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
        let (at, pass) = {
            let renewal = locked(&self.renewal);
            (renewal.at, renewal.pass.clone())
        };
        let unpainted = at.elapsed();
        if unpainted < GIVES_WAY {
            return None;
        }
        // A window that painted nothing since has not hidden the view: it is
        // stalled or idle, and its drawing is not done over for that.
        let hidden = pass.is_none_or(|(ctx, pass)| pass_of(&ctx) >= pass + 2);
        let in_the_way = SLOT.waiting.load(Ordering::Relaxed) > 0;
        let over = match (hidden, in_the_way) {
            (true, true) => true,
            (true, false) | (false, true) => unpainted >= RENEWED,
            (false, false) => false,
        };
        over.then_some(DrawError::Lapsed)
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
        let spawned = std::thread::Builder::new()
            .name("made-draw-view".to_owned())
            .spawn(move || {
                let stop = || state.stop();
                let drawn = take_slot(&stop)
                    .and_then(|_held| draw(ask, bytes, Box::new(|_, frames| frames), &stop).result);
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
            max_anim_bytes: SVG_ANIM_MAX_BYTES,
        }
    }

    /// The head of an answer, by its fields, for a single-frame infinite answer.
    fn head(natural: [f32; 2], size: [u32; 2], names: [&[u8]; 2]) -> Vec<u8> {
        head_frames(natural, size, names, 0, None, 1)
    }

    fn head_frames(
        natural: [f32; 2],
        size: [u32; 2],
        names: [&[u8]; 2],
        repeat_tag: u8,
        repeat_count: Option<u32>,
        frame_count: u32,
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
        head.extend(frame_count.to_le_bytes());
        head
    }

    fn read(ask: &Ask, bytes: &[u8]) -> Result<Picture, DrawError> {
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
        bytes.extend(100_u32.to_le_bytes());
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
        whole.extend(100_u32.to_le_bytes());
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
    fn a_partially_accepted_animation_reads_only_accepted_frames() {
        let mut bytes = head_frames([1.0, 1.0], [1, 1], [b"", b""], 0, None, 4);
        // Only frame 0 pixels follow; frames 1..4 are never read.
        bytes.extend(80_u32.to_le_bytes());
        bytes.extend([10, 20, 30, 255]);
        let pic = read_answer(&mut &bytes[..], &VIEW, Box::new(|_, _| 1))
            .expect("partial accept reads only frame 0");
        assert!(pic.extra_frames.is_empty());
        assert_eq!(pic.repeat, RepeatCount::Finite(1));
        assert_eq!(pic.delay_ms, DEFAULT_FRAME_DELAY_MS);
    }

    #[test]
    fn forged_multiframe_and_repeat_answers_are_refused_before_allocating() {
        let reject = |ask: &Ask, header: Vec<u8>| {
            let accept = Box::new(|_, _| panic!("accepted before validation"));
            assert_eq!(
                read_answer(&mut &header[..], ask, accept).err(),
                Some(DrawError::Invalid)
            );
        };
        // frame_count == 0
        reject(
            &VIEW,
            head_frames([10.0, 10.0], [10, 10], [b"", b""], 0, None, 0),
        );
        // frame_count > SVG_ANIM_MAX_FRAMES
        reject(
            &VIEW,
            head_frames(
                [10.0, 10.0],
                [10, 10],
                [b"", b""],
                0,
                None,
                SVG_ANIM_MAX_FRAMES + 1,
            ),
        );
        // Font with frame_count > 1
        reject(
            &FONT,
            head_frames([10.0, 10.0], [10, 10], [b"", b""], 0, None, 2),
        );
        // Multi-frame Ask::View side > SVG_ANIM_VIEW_MAX_SIDE (1024)
        reject(
            &Ask::View { side: SVG_MAX_SIDE },
            head_frames([1025.0, 10.0], [1025, 10], [b"", b""], 0, None, 2),
        );
        // Invalid repeat tag
        reject(
            &VIEW,
            head_frames([10.0, 10.0], [10, 10], [b"", b""], 9, None, 1),
        );
        // Finite(0)
        reject(
            &VIEW,
            head_frames([10.0, 10.0], [10, 10], [b"", b""], 1, Some(0), 1),
        );
        // Over caller max_anim_bytes for Ask::Image when frame_count > 1
        let capped = Ask::Image {
            wanted: Wanted {
                room: Room {
                    width: Some(40.0),
                    height: None,
                    available: 800.0,
                },
                pixels_per_point: 2.0,
                least: [1, 1],
            },
            max_anim_bytes: 1024,
        };
        reject(
            &capped,
            head_frames([20.0, 10.0], [80, 40], [b"", b""], 0, None, 2),
        );
        // Static 1-frame answer succeeds even when max_anim_bytes == 0.
        let zero_cap = Ask::Image {
            wanted: Wanted {
                room: Room {
                    width: Some(1.0),
                    height: Some(1.0),
                    available: 800.0,
                },
                pixels_per_point: 1.0,
                least: [1, 1],
            },
            max_anim_bytes: 0,
        };
        let mut ok_static = head_frames([1.0, 1.0], [1, 1], [b"", b""], 1, Some(1), 1);
        ok_static.extend(0_u32.to_le_bytes());
        ok_static.extend([1, 2, 3, 4]);
        let pic = read(&zero_cap, &ok_static).expect("static 1-frame ignores max_anim_bytes");
        assert!(pic.extra_frames.is_empty());
        assert_eq!(pic.repeat, RepeatCount::Finite(1));
        // Multi-frame answer normalizes sub-20ms delays to 100ms.
        let mut anim = head_frames([1.0, 1.0], [1, 1], [b"", b""], 0, None, 2);
        anim.extend(5_u32.to_le_bytes());
        anim.extend([255, 0, 0, 255]);
        anim.extend(10_u32.to_le_bytes());
        anim.extend([0, 255, 0, 255]);
        let pic = read(&VIEW, &anim).expect("valid animated answer");
        assert_eq!(pic.delay_ms, DEFAULT_FRAME_DELAY_MS);
        assert_eq!(pic.extra_frames.len(), 1);
        assert_eq!(pic.extra_frames[0].1, DEFAULT_FRAME_DELAY_MS);
    }

    #[test]
    fn names_are_bounded_text_and_sanitized_again() {
        let named = |family: &[u8], style: &[u8]| {
            let mut bytes = head([1.0, 1.0], [1, 1], [family, style]);
            bytes.extend(100_u32.to_le_bytes());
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
            let mut sent = Vec::new();
            write_request(&mut sent, &ask, b"bytes").unwrap();
            let request = read_request(&mut &sent[..]).unwrap();
            assert_eq!((request.ask, &request.bytes[..]), (ask, &b"bytes"[..]));
            for cut in 0..sent.len() {
                assert!(read_request(&mut &sent[..cut]).is_err(), "{cut}");
            }
        }
        // No more than a file may have, and nothing is allocated for it.
        let mut sent = Vec::new();
        VIEW.encode(&mut sent);
        sent.extend((MEDIA_SIZE_LIMIT + 1).to_le_bytes());
        assert!(read_request(&mut &sent[..]).is_err());
        assert!(read_request(&mut &[9_u8; 64][..]).is_err());
        let answer = Answer {
            natural: Vec2::new(1.0, 1.0),
            size: [1, 1],
            family: Some("\u{e9}".repeat(400)),
            style: None,
            repeat: RepeatCount::Finite(1),
            frames: vec![(DEFAULT_FRAME_DELAY_MS, vec![1, 2, 3, 4])],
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
}
