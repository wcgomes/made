//! Playback clock for multi-frame raster images and declaratively animated SVGs.
//!
//! One `TextureHandle` is updated in place as frames advance, avoiding one GPU
//! texture per frame. Repaints are scheduled only while visible and active, and
//! finite repeats stop cleanly on the final frame.
//!
//! [`AnimationPlayer`] keeps every frame. [`FrameStream`] plays an animation
//! whose frames are too many to keep: a thread decodes the next one while the
//! current one is shown.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions};
use made_explorer::media::decode::{
    normalize_frame_delay_ms, AnimationSource, DecodedFrame, RepeatCount,
};

/// Floor for scheduled animation repaints to avoid busy looping.
const MIN_REPAINT_DELAY: Duration = Duration::from_millis(8);

/// How long the thread of a [`FrameStream`] waits to be asked for a frame, as
/// when its image is out of view, before it ends and frees its decoder. Longer
/// than the longest frame delay.
const STREAM_IDLE: Duration = Duration::from_secs(90);

/// One pre-decoded frame ready to upload to a shared texture.
#[derive(Clone)]
pub(crate) struct AnimationFrame {
    pub(crate) image: Arc<ColorImage>,
    pub(crate) delay: Duration,
}

impl AnimationFrame {
    pub(crate) fn new(image: Arc<ColorImage>, delay_ms: u32) -> Self {
        Self {
            image,
            delay: Duration::from_millis(u64::from(normalize_frame_delay_ms(delay_ms))),
        }
    }
}

/// Stateful frame player for one animated image.
pub(crate) struct AnimationPlayer {
    frames: Vec<AnimationFrame>,
    repeat: RepeatCount,
    current: usize,
    loops_done: u32,
    frame_started: Option<Instant>,
    finished: bool,
    last_pass: Option<u64>,
}

impl std::fmt::Debug for AnimationPlayer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AnimationPlayer")
            .field("frames", &self.frames.len())
            .field("repeat", &self.repeat)
            .field("current", &self.current)
            .field("finished", &self.finished)
            .finish()
    }
}

impl AnimationPlayer {
    pub(crate) fn new(frames: Vec<AnimationFrame>, repeat: RepeatCount) -> Self {
        debug_assert!(!frames.is_empty());
        Self {
            frames,
            repeat,
            current: 0,
            loops_done: 0,
            frame_started: None,
            finished: false,
            last_pass: None,
        }
    }

    pub(crate) fn frame_count(&self) -> usize {
        self.frames.len()
    }

    pub(crate) const fn current_frame(&self) -> usize {
        self.current
    }

    pub(crate) const fn is_finished(&self) -> bool {
        self.finished
    }

    pub(crate) fn first_image(&self) -> Arc<ColorImage> {
        Arc::clone(&self.frames[0].image)
    }

    /// Advances playback to `now`, updates `texture` if the frame changed, and
    /// schedules the next repaint while running. Returns `true` when the texture
    /// was updated.
    pub(crate) fn advance(
        &mut self,
        ctx: &egui::Context,
        now: Instant,
        texture: &mut TextureHandle,
    ) -> bool {
        if self.frames.len() <= 1 || self.finished {
            return false;
        }
        let pass = ctx.cumulative_pass_nr();
        if self.last_pass == Some(pass) {
            let remaining = self.remaining(now);
            ctx.request_repaint_after(remaining.max(MIN_REPAINT_DELAY));
            return false;
        }
        self.last_pass = Some(pass);

        let started = *self.frame_started.get_or_insert(now);
        let mut elapsed = now.saturating_duration_since(started);
        let cycle = self.cycle_duration();
        let initial = self.current;

        // Fast-forward whole cycles when resuming after a long hidden gap.
        if !cycle.is_zero() && elapsed >= cycle {
            // Drain the remainder of the current loop first so whole-cycle math
            // works regardless of which frame we paused on.
            let mut rem_in_loop = Duration::ZERO;
            if self.current > 0 {
                for frame in &self.frames[self.current..] {
                    rem_in_loop += frame.delay;
                }
                if elapsed >= rem_in_loop {
                    elapsed -= rem_in_loop;
                    match self.repeat {
                        RepeatCount::Infinite => {
                            self.current = 0;
                        }
                        RepeatCount::Finite(limit) => {
                            self.loops_done = self.loops_done.saturating_add(1);
                            if self.loops_done >= limit {
                                self.current = self.frames.len() - 1;
                                self.finished = true;
                                self.frame_started = Some(now);
                                if self.current != initial {
                                    texture.set(
                                        Arc::clone(&self.frames[self.current].image),
                                        TextureOptions::LINEAR,
                                    );
                                    return true;
                                }
                                return false;
                            }
                            self.current = 0;
                        }
                    }
                }
            }
            if self.current == 0 && elapsed >= cycle {
                let whole = (elapsed.as_nanos() / cycle.as_nanos()) as u64;
                match self.repeat {
                    RepeatCount::Infinite => {
                        let rem = elapsed.as_nanos() % cycle.as_nanos();
                        elapsed = Duration::from_nanos(rem as u64);
                    }
                    RepeatCount::Finite(limit) => {
                        let left = u64::from(limit.saturating_sub(self.loops_done));
                        if whole >= left {
                            self.current = self.frames.len() - 1;
                            self.loops_done = limit;
                            self.finished = true;
                            self.frame_started = Some(now);
                            if self.current != initial {
                                texture.set(
                                    Arc::clone(&self.frames[self.current].image),
                                    TextureOptions::LINEAR,
                                );
                                return true;
                            }
                            return false;
                        }
                        self.loops_done = self.loops_done.saturating_add(whole as u32);
                        let rem = elapsed.as_nanos() % cycle.as_nanos();
                        elapsed = Duration::from_nanos(rem as u64);
                    }
                }
            }
        }

        // Advance step by step across remaining elapsed time.
        let mut guard = 0usize;
        let max_steps = self.frames.len() * 2 + 2;
        while guard < max_steps {
            guard += 1;
            let delay = self.frames[self.current].delay;
            if elapsed < delay {
                break;
            }
            elapsed -= delay;
            if self.current + 1 < self.frames.len() {
                self.current += 1;
            } else {
                match self.repeat {
                    RepeatCount::Infinite => {
                        self.current = 0;
                    }
                    RepeatCount::Finite(limit) => {
                        self.loops_done = self.loops_done.saturating_add(1);
                        if self.loops_done >= limit {
                            self.finished = true;
                            elapsed = Duration::ZERO;
                            break;
                        }
                        self.current = 0;
                    }
                }
            }
        }
        self.frame_started = Some(now - elapsed);

        if !self.finished {
            let remaining = self.frames[self.current].delay.saturating_sub(elapsed);
            ctx.request_repaint_after(remaining.max(MIN_REPAINT_DELAY));
        }

        if self.current != initial {
            texture.set(
                Arc::clone(&self.frames[self.current].image),
                TextureOptions::LINEAR,
            );
            true
        } else {
            false
        }
    }

    fn cycle_duration(&self) -> Duration {
        self.frames
            .iter()
            .fold(Duration::ZERO, |acc, frame| acc + frame.delay)
    }

    fn remaining(&self, now: Instant) -> Duration {
        let Some(started) = self.frame_started else {
            return self.frames[self.current].delay;
        };
        let elapsed = now.saturating_duration_since(started);
        self.frames[self.current].delay.saturating_sub(elapsed)
    }
}

/// Turns a decoded frame into the picture that is shown.
type Picture = Arc<dyn Fn(&DecodedFrame) -> ColorImage + Send + Sync>;

struct StreamedFrame {
    /// Its place in the animation: 0 again when the animation starts over.
    index: usize,
    image: ColorImage,
    delay: Duration,
}

/// The thread that decodes the frames of a [`FrameStream`], one per request.
struct FrameThread {
    requests: Sender<()>,
    frames: Receiver<StreamedFrame>,
    /// The next frame is due: its arrival must wake the window.
    awaited: Arc<AtomicBool>,
    /// It has decoded at least one frame.
    delivered: bool,
}

/// Wakes the window when the thread ends while a frame is awaited.
struct WakeAtEnd {
    awaited: Arc<AtomicBool>,
    ctx: egui::Context,
}

impl WakeAtEnd {
    fn wake(&self) {
        if self.awaited.swap(false, Ordering::AcqRel) {
            self.ctx.request_repaint();
        }
    }
}

impl Drop for WakeAtEnd {
    fn drop(&mut self) {
        self.wake();
    }
}

impl FrameThread {
    /// Starts decoding the frame after `shown`.
    fn start(
        source: AnimationSource,
        picture: Picture,
        shown: usize,
        ctx: egui::Context,
    ) -> Option<Self> {
        let (requests, asked) = mpsc::channel();
        let (sender, frames) = mpsc::channel();
        let awaited = Arc::new(AtomicBool::new(false));
        let window = WakeAtEnd {
            awaited: Arc::clone(&awaited),
            ctx,
        };
        std::thread::Builder::new()
            .name("made-animation".to_owned())
            .spawn(move || {
                // Dropped in reverse: the channel closes, then the window wakes.
                let window = window;
                let sender = sender;
                let mut decoded = source.frames().enumerate();
                for _ in 0..=shown {
                    if Arc::strong_count(&window.awaited) == 1 {
                        // The image is gone.
                        return;
                    }
                    decoded.next();
                }
                while asked.recv_timeout(STREAM_IDLE).is_ok() {
                    let next = decoded.next().or_else(|| {
                        decoded = source.frames().enumerate();
                        decoded.next()
                    });
                    let Some((index, frame)) = next else { return };
                    let frame = StreamedFrame {
                        index,
                        image: picture(&frame),
                        delay: Duration::from_millis(u64::from(frame.delay_ms)),
                    };
                    if sender.send(frame).is_err() {
                        return;
                    }
                    window.wake();
                }
            })
            .ok()?;
        requests.send(()).ok()?;
        Some(Self {
            requests,
            frames,
            awaited,
            delivered: false,
        })
    }

    fn take(&mut self) -> Result<StreamedFrame, TryRecvError> {
        let frame = self.frames.try_recv().or_else(|error| {
            if error == TryRecvError::Empty {
                self.awaited.store(true, Ordering::Release);
                // It may have arrived just before that.
                self.frames.try_recv()
            } else {
                Err(error)
            }
        })?;
        self.awaited.store(false, Ordering::Release);
        self.delivered = true;
        // If the thread ended, the next `take` tells.
        let _ = self.requests.send(());
        Ok(frame)
    }
}

/// Plays an animated image by decoding its frames as they are shown. Out of
/// view it pauses, and goes on from the frame it shows.
pub(crate) struct FrameStream {
    source: AnimationSource,
    picture: Picture,
    repeat: RepeatCount,
    thread: Option<FrameThread>,
    current: usize,
    delay: Duration,
    loops_done: u32,
    frame_started: Option<Instant>,
    finished: bool,
}

impl FrameStream {
    /// `delay_ms` is the one of frame 0, which is shown already.
    pub(crate) fn new(
        source: AnimationSource,
        repeat: RepeatCount,
        delay_ms: u32,
        picture: impl Fn(&DecodedFrame) -> ColorImage + Send + Sync + 'static,
    ) -> Self {
        Self {
            source,
            picture: Arc::new(picture),
            repeat,
            thread: None,
            current: 0,
            delay: Duration::from_millis(u64::from(normalize_frame_delay_ms(delay_ms))),
            loops_done: 0,
            frame_started: None,
            finished: false,
        }
    }

    /// Shows the next frame in `texture` once it is due, and schedules the
    /// repaint for the one after it. Returns `true` when `texture` changed.
    fn advance(&mut self, ctx: &egui::Context, now: Instant, texture: &mut TextureHandle) -> bool {
        if self.finished {
            return false;
        }
        if self.thread.is_none() {
            self.thread = FrameThread::start(
                self.source.clone(),
                Arc::clone(&self.picture),
                self.current,
                ctx.clone(),
            );
        }
        let Some(thread) = &mut self.thread else {
            // No thread could start: the frame that is shown stays.
            self.finished = true;
            return false;
        };
        let due = *self.frame_started.get_or_insert(now) + self.delay;
        if now < due {
            ctx.request_repaint_after((due - now).max(MIN_REPAINT_DELAY));
            return false;
        }
        let frame = match thread.take() {
            Ok(frame) => frame,
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) => {
                // It ended for want of requests, or has no frame to give.
                self.finished = !thread.delivered;
                self.thread = None;
                if !self.finished {
                    ctx.request_repaint();
                }
                return false;
            }
        };
        if frame.index == 0 {
            self.loops_done = self.loops_done.saturating_add(1);
            if matches!(self.repeat, RepeatCount::Finite(limit) if self.loops_done >= limit) {
                self.finished = true;
                self.thread = None;
                return false;
            }
        }
        self.current = frame.index;
        self.delay = frame.delay;
        // Keeps the pace after a late frame, but never rushes to catch up.
        let started = if now - due < frame.delay { due } else { now };
        self.frame_started = Some(started);
        texture.set(frame.image, TextureOptions::LINEAR);
        ctx.request_repaint_after((started + frame.delay - now).max(MIN_REPAINT_DELAY));
        true
    }
}

/// How an animated raster image plays.
pub(crate) enum Playback {
    Kept(AnimationPlayer),
    Streamed(Box<FrameStream>),
}

impl Playback {
    pub(crate) fn advance(
        &mut self,
        ctx: &egui::Context,
        now: Instant,
        texture: &mut TextureHandle,
    ) -> bool {
        match self {
            Self::Kept(player) => player.advance(ctx, now, texture),
            Self::Streamed(stream) => stream.advance(ctx, now, texture),
        }
    }

    /// Frames kept in memory: a stream has the one shown and the next.
    pub(crate) fn frame_count(&self) -> usize {
        match self {
            Self::Kept(player) => player.frame_count(),
            Self::Streamed(_) => 2,
        }
    }

    pub(crate) const fn current_frame(&self) -> usize {
        match self {
            Self::Kept(player) => player.current_frame(),
            Self::Streamed(stream) => stream.current,
        }
    }

    pub(crate) const fn is_finished(&self) -> bool {
        match self {
            Self::Kept(player) => player.is_finished(),
            Self::Streamed(stream) => stream.finished,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::Color32;

    fn frame(color: Color32, delay_ms: u32) -> AnimationFrame {
        AnimationFrame::new(Arc::new(ColorImage::filled([2, 2], color)), delay_ms)
    }

    fn run_step(
        ctx: &egui::Context,
        player: &mut AnimationPlayer,
        texture: &mut TextureHandle,
        now: Instant,
    ) -> (bool, Duration) {
        let mut changed = false;
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            changed = player.advance(ui.ctx(), now, texture);
        });
        output.textures_delta.clear();
        let delay = output
            .viewport_output
            .values()
            .map(|vp| vp.repaint_delay)
            .min()
            .unwrap_or(Duration::MAX);
        (changed, delay)
    }

    #[test]
    fn infinite_animation_loops_and_fast_forwards_large_gaps() {
        let ctx = egui::Context::default();
        let mut texture = ctx.load_texture(
            "anim-test",
            ColorImage::filled([2, 2], Color32::RED),
            TextureOptions::LINEAR,
        );
        let mut player = AnimationPlayer::new(
            vec![
                frame(Color32::RED, 100),
                frame(Color32::GREEN, 100),
                frame(Color32::BLUE, 100),
            ],
            RepeatCount::Infinite,
        );
        let t0 = Instant::now();
        let (changed, delay) = run_step(&ctx, &mut player, &mut texture, t0);
        assert!(!changed);
        assert_eq!(player.current_frame(), 0);
        assert!(delay <= Duration::from_millis(100));

        let (changed, _) = run_step(
            &ctx,
            &mut player,
            &mut texture,
            t0 + Duration::from_millis(120),
        );
        assert!(changed);
        assert_eq!(player.current_frame(), 1);

        // Large gap: 33 * 300ms = 9900ms, +250ms lands on frame 2 (frame 0 started at t0).
        let (changed, delay) = run_step(
            &ctx,
            &mut player,
            &mut texture,
            t0 + Duration::from_millis(9_900 + 250),
        );
        assert!(changed);
        assert_eq!(player.current_frame(), 2);
        assert!(delay <= Duration::from_millis(100));
    }

    #[test]
    fn finite_repeat_stops_on_last_frame_without_repaint() {
        let ctx = egui::Context::default();
        let mut texture = ctx.load_texture(
            "anim-finite",
            ColorImage::filled([2, 2], Color32::RED),
            TextureOptions::LINEAR,
        );
        let mut player = AnimationPlayer::new(
            vec![
                frame(Color32::RED, 100),
                frame(Color32::GREEN, 100),
                frame(Color32::BLUE, 100),
            ],
            RepeatCount::Finite(2),
        );
        let t0 = Instant::now();
        // Warm up fresh egui context (first two passes request 0ns).
        let _ = run_step(&ctx, &mut player, &mut texture, t0);
        let _ = run_step(&ctx, &mut player, &mut texture, t0);
        // After 10 seconds, finite repeat(2) must be finished on frame 2 with no repaint.
        let (changed, _) = run_step(
            &ctx,
            &mut player,
            &mut texture,
            t0 + Duration::from_secs(10),
        );
        assert!(changed);
        assert_eq!(player.current_frame(), 2);
        assert!(player.is_finished());

        let (changed_again, delay_again) = run_step(
            &ctx,
            &mut player,
            &mut texture,
            t0 + Duration::from_secs(11),
        );
        assert!(!changed_again);
        assert_eq!(delay_again, Duration::MAX);
    }

    #[test]
    fn advance_deduplicates_within_one_egui_pass() {
        let ctx = egui::Context::default();
        let mut texture = ctx.load_texture(
            "anim-dedup",
            ColorImage::filled([2, 2], Color32::RED),
            TextureOptions::LINEAR,
        );
        let mut player = AnimationPlayer::new(
            vec![frame(Color32::RED, 50), frame(Color32::GREEN, 50)],
            RepeatCount::Infinite,
        );
        let t0 = Instant::now();
        let mut changes = 0;
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            if player.advance(ui.ctx(), t0, &mut texture) {
                changes += 1;
            }
            if player.advance(ui.ctx(), t0 + Duration::from_millis(200), &mut texture) {
                changes += 1;
            }
        });
        output.textures_delta.clear();
        assert_eq!(changes, 0);
        assert_eq!(player.current_frame(), 0);
    }

    /// Plays a 1x1 GIF of `frames` frames of 100 ms with `loops` in its loop
    /// extension.
    fn stream(frames: usize, loops: Option<u8>) -> FrameStream {
        let mut bytes = b"GIF89a\x01\0\x01\0\x80\0\0\xff\0\0\0\xff\0".to_vec();
        if let Some(loops) = loops {
            bytes.extend(b"\x21\xff\x0bNETSCAPE2.0\x03\x01");
            bytes.extend([loops, 0, 0]);
        }
        for index in 0..frames {
            bytes.extend([0x21, 0xF9, 4, 0, 10, 0, 0, 0]);
            bytes.extend([0x2C, 0, 0, 0, 0, 1, 0, 1, 0, 0, 2, 2]);
            bytes.extend([if index % 2 == 0 { 0x44 } else { 0x4C }, 1, 0]);
        }
        bytes.push(0x3B);
        let outcome = made_explorer::media::decode::decode(made_explorer::media::MediaFile {
            path: "a.gif".into(),
            kind: made_explorer::media::MediaKind::Image(made_explorer::media::ImageFormat::Gif),
            size: bytes.len() as u64,
            bytes,
        });
        let made_explorer::media::decode::MediaOutcome::Ready(item) = outcome else {
            panic!("{outcome:?}");
        };
        let made_explorer::media::decode::Decoded::Image(image) = item.content else {
            panic!("an image");
        };
        FrameStream::new(image.source.unwrap(), image.repeat, image.delay_ms, |f| {
            ColorImage::from_rgba_unmultiplied([1, 1], &f.rgba)
        })
    }

    /// Advances at `now` until the thread had time to give the frame.
    fn step(ctx: &egui::Context, stream: &mut FrameStream, now: Instant) -> bool {
        let mut texture = ctx.load_texture("t", ColorImage::default(), TextureOptions::LINEAR);
        let limit = Instant::now() + Duration::from_secs(10);
        while !stream.finished && Instant::now() < limit {
            if stream.advance(ctx, now, &mut texture) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        false
    }

    #[test]
    fn a_stream_shows_every_frame_in_order_and_starts_over() {
        let ctx = egui::Context::default();
        let mut stream = stream(5, Some(0));
        let mut texture = ctx.load_texture("t", ColorImage::default(), TextureOptions::LINEAR);
        let mut now = Instant::now();
        assert!(!stream.advance(&ctx, now, &mut texture));
        assert!(!stream.advance(&ctx, now + Duration::from_millis(99), &mut texture));
        let mut shown = Vec::new();
        for _ in 0..12 {
            now += Duration::from_millis(100);
            assert!(step(&ctx, &mut stream, now));
            shown.push(stream.current);
        }
        assert_eq!(shown, [1, 2, 3, 4, 0, 1, 2, 3, 4, 0, 1, 2]);
        // Hidden for long, it goes on from the frame it shows, at its pace.
        now += Duration::from_secs(60);
        assert!(step(&ctx, &mut stream, now));
        assert_eq!(stream.current, 3);
        assert!(!stream.advance(&ctx, now + Duration::from_millis(99), &mut texture));
    }

    #[test]
    fn a_stream_goes_on_after_its_thread_ended() {
        let ctx = egui::Context::default();
        let mut stream = stream(5, Some(0));
        let mut now = Instant::now();
        let mut texture = ctx.load_texture("t", ColorImage::default(), TextureOptions::LINEAR);
        stream.advance(&ctx, now, &mut texture);
        let mut shown = Vec::new();
        for turn in 0..7 {
            if turn == 2 {
                // As when it is not asked for a frame in a long time.
                stream.thread.as_mut().unwrap().requests = mpsc::channel().0;
            }
            now += Duration::from_millis(100);
            assert!(step(&ctx, &mut stream, now));
            shown.push(stream.current);
        }
        assert_eq!(shown, [1, 2, 3, 4, 0, 1, 2]);
    }

    #[test]
    fn a_stream_stops_on_the_last_frame_of_its_last_loop() {
        let ctx = egui::Context::default();
        for (loops, plays) in [(None, 1), (Some(1), 2)] {
            let mut stream = stream(3, loops);
            let mut now = Instant::now();
            let mut texture = ctx.load_texture("t", ColorImage::default(), TextureOptions::LINEAR);
            stream.advance(&ctx, now, &mut texture);
            for _ in 0..3 * plays - 1 {
                now += Duration::from_millis(100);
                assert!(step(&ctx, &mut stream, now));
            }
            now += Duration::from_millis(100);
            assert!(!step(&ctx, &mut stream, now));
            assert!(stream.finished && stream.thread.is_none());
            assert_eq!(stream.current, 2);
        }
    }

    /// Runs `stream` as a window does, a pass only when one is asked for, until
    /// it shows `frames` frames or finishes. Returns how many it showed.
    fn run_on_demand(stream: &mut FrameStream, frames: usize) -> usize {
        let ctx = egui::Context::default();
        let (wake, woken) = mpsc::channel();
        ctx.set_request_repaint_callback(move |info| {
            let _ = wake.send(Instant::now() + info.delay);
        });
        let mut texture = ctx.load_texture("t", ColorImage::default(), TextureOptions::LINEAR);
        let mut shown = 0;
        let mut next = Some(Instant::now());
        while shown < frames && !stream.finished {
            // Without a request in this time, the animation is stuck.
            let wait = next.map_or(Duration::from_secs(5), |at| {
                at.saturating_duration_since(Instant::now())
            });
            match woken.recv_timeout(wait) {
                Ok(at) => {
                    next = Some(next.map_or(at, |next| next.min(at)));
                    continue;
                }
                Err(_) if next.is_none() => break,
                Err(_) => next = None,
            }
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                shown += usize::from(stream.advance(ui.ctx(), Instant::now(), &mut texture));
            });
            output.textures_delta.clear();
            // What a pass asks for comes with its output.
            for viewport in output.viewport_output.values() {
                if let Some(at) = Instant::now().checked_add(viewport.repaint_delay) {
                    next = Some(next.map_or(at, |next| next.min(at)));
                }
            }
        }
        shown
    }

    #[test]
    fn a_late_frame_or_the_end_of_the_thread_wakes_the_window() {
        let mut late = stream(5, Some(0));
        late.picture = Arc::new(|_| {
            std::thread::sleep(Duration::from_millis(130));
            ColorImage::default()
        });
        assert_eq!(run_on_demand(&mut late, 4), 4);
        let mut broken = stream(5, Some(0));
        broken.picture = Arc::new(|_| {
            std::thread::sleep(Duration::from_millis(130));
            // Exercise the unwind without waiting for the panic hook's backtrace.
            std::panic::resume_unwind(Box::new("a broken frame"))
        });
        assert_eq!(run_on_demand(&mut broken, 1), 0);
        assert!(broken.finished);
    }

    #[test]
    fn a_stream_whose_thread_gives_no_frame_stops() {
        let ctx = egui::Context::default();
        let mut stream = stream(3, Some(0));
        stream.picture = Arc::new(|_| std::panic::resume_unwind(Box::new("a broken frame")));
        let mut texture = ctx.load_texture("t", ColorImage::default(), TextureOptions::LINEAR);
        let now = Instant::now();
        stream.advance(&ctx, now, &mut texture);
        assert!(!step(&ctx, &mut stream, now + Duration::from_millis(100)));
        assert!(stream.finished);
        assert_eq!(stream.current, 0);
    }
}
