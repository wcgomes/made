//! Playback clock for multi-frame raster images and declaratively animated SVGs.
//!
//! One `TextureHandle` is updated in place as frames advance, avoiding one GPU
//! texture per frame. Repaints are scheduled only while visible and active, and
//! finite repeats stop cleanly on the final frame.

use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions};
use made_explorer::media::decode::{normalize_frame_delay_ms, RepeatCount};

/// Floor for scheduled animation repaints to avoid busy looping.
const MIN_REPAINT_DELAY: Duration = Duration::from_millis(8);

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
}
