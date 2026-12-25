//! When the page takes the size of its panel.

use super::*;

/// How long a changed panel size must hold before the page follows it.
pub(crate) const VIEWPORT_SETTLE: Duration = Duration::from_millis(200);

/// Chrome's window is never narrower than this, in points.
const NARROWEST_WINDOW: f32 = 500.0;

/// Until the stream starts again for a new narrow size.
pub(super) const RESTART_AFTER: Duration = Duration::from_millis(300);

/// The size that the page was given, as the stream tells it. When the page is
/// narrower than Chrome's window, Chrome sends images as wide as its window,
/// with the page at their left, and leaves out the image after a change of the
/// size. Starting the stream again brings the images back. Giving the size
/// again would too, but it ends the phone that an agent may have set.
#[derive(Default)]
pub(super) struct GivenSize(Option<egui::Vec2>);

impl GivenSize {
    /// Take in a stream message. Returns whether the stream must start again.
    pub(super) fn note(&mut self, message: &Value) -> bool {
        let side = |name: &str| message[name].as_f64().map(|side| side as f32);
        let size = side("viewportWidth").zip(side("viewportHeight"));
        let (Some((width, height)), true) = (size, message["type"] == "status") else {
            return false;
        };
        let before = self.0.replace(egui::vec2(width, height));
        // The first one is what the stream started with.
        width < NARROWEST_WINDOW && before.is_some() && before != self.0
    }

    /// Keep only the page of an image of `shown` points. Returns its size.
    pub(super) fn crop(&self, image: &mut egui::ColorImage, shown: egui::Vec2) -> egui::Vec2 {
        let Some(given) = self.0 else { return shown };
        if given.x >= shown.x || shown.x > NARROWEST_WINDOW {
            return shown;
        }
        let kept = given.min(shown);
        let pixels = |points: f32, side: usize, all: f32| {
            ((points / all * side as f32).round() as usize).clamp(1, side)
        };
        let [wide, high] = image.size;
        let page = egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(
                pixels(kept.x, wide, shown.x) as f32,
                pixels(kept.y, high, shown.y) as f32,
            ),
        );
        *image = image.region(&page, None);
        kept
    }
}

/// Decides when the page takes the size of its panel: when the panel settles
/// at a new size, and when a browser starts. A size the agent sets in between
/// is kept, and shown scaled.
#[derive(Debug, Default)]
pub(crate) struct ViewportFit {
    pending: Option<((u32, u32), Instant)>,
    applied: Option<(u32, u32)>,
}

impl ViewportFit {
    /// The size to apply now, or how long to wait for it.
    pub(crate) fn update(
        &mut self,
        panel: egui::Vec2,
        running: bool,
        now: Instant,
    ) -> Result<Option<(u32, u32)>, Duration> {
        if !running {
            *self = Self::default();
            return Ok(None);
        }
        // Whole points inside the panel: a larger page would be drawn scaled.
        let size = (
            (panel.x.floor() as u32).clamp(320, 3840),
            (panel.y.floor() as u32).clamp(240, 2160),
        );
        if self.applied == Some(size) {
            self.pending = None;
            return Ok(None);
        }
        let since = match self.pending {
            Some((pending, since)) if pending == size => since,
            _ => {
                self.pending = Some((size, now));
                now
            }
        };
        let held = now.saturating_duration_since(since);
        if self.applied.is_some() && held < VIEWPORT_SETTLE {
            return Err(VIEWPORT_SETTLE - held);
        }
        self.pending = None;
        self.applied = Some(size);
        Ok(Some(size))
    }
}
