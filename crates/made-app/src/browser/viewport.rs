//! When the page takes the size of its panel.

use super::*;

/// How long a changed panel size must hold before the page follows it.
pub(crate) const VIEWPORT_SETTLE: Duration = Duration::from_millis(200);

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
