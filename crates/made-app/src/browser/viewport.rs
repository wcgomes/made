//! Which size the page has, and who chose it.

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

/// The size of the page, in its own points.
pub(crate) type PageSize = (u32, u32);

/// What the stream tells of a browser that nobody gave a size.
const START: PageSize = (1280, 720);

/// What the bars of Chrome's window take from [`START`] at most: its page
/// measures less than the stream tells, and that is what an agent reads and
/// puts back.
const BARS: u32 = 160;

/// What the user chose for the page.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum SizeChoice {
    /// The size of the panel.
    #[default]
    Panel,
    Fixed(PageSize),
}

/// Decides which size the page is to have: the latest that the user or the
/// agent chose, or that of the panel. The stream tells each new size, but not
/// who set it: one that Made did not ask for is the agent's.
#[derive(Debug, Default)]
pub(crate) struct Sizing {
    choice: SizeChoice,
    /// The user chose, and it was not asked for yet.
    chosen: bool,
    /// The sizes asked for, from the one the page took last.
    asked: Vec<PageSize>,
    /// The page took one of them.
    reached: bool,
    /// The last size the stream told.
    told: Option<PageSize>,
    /// The stream is there, so that `told` holds.
    connected: bool,
    by_agent: bool,
    /// The page's tab on screen, and all that this connection listed.
    tab: Option<String>,
    listed: Vec<String>,
    /// The sizes that Made gave the tabs. The others may be the agent's work.
    given: HashMap<Option<String>, PageSize>,
    /// The panel's size that must settle first, and since when.
    pending: Option<(PageSize, Instant)>,
}

/// The size that a stream message tells, if it does.
pub(super) fn told_size(message: &Value) -> Option<PageSize> {
    let side = |name: &str| u32::try_from(message[name].as_u64()?).ok();
    let size = side("viewportWidth").zip(side("viewportHeight"))?;
    (message["type"] == "status").then_some(size)
}

/// Whether a page has this size without anyone's choice. An agent that finds
/// the page's own size puts it back at any time; the one that the stream tells
/// is only that of a browser that Made gave no other.
fn is_start((width, height): PageSize, reached: bool) -> bool {
    let read = (START.1 - BARS..START.1).contains(&height);
    width == START.0 && (read || height == START.1 && !reached)
}

impl Sizing {
    /// The stream told the size of the page. Returns whether that is news.
    pub(crate) fn tell(&mut self, size: PageSize) -> bool {
        let changed = self.told != Some(size);
        if self.connected && !changed {
            return false;
        }
        let seen = std::mem::replace(&mut self.connected, true);
        self.told = Some(size);
        let agents_before = self.by_agent;
        let ours = self.settle(size);
        self.by_agent = false;
        if ours {
            self.reached = true;
        } else if is_start(size, self.reached) {
            // Nobody's: what was chosen before is to be asked for again.
            self.asked.clear();
        } else {
            self.by_agent = !self.chosen;
        }
        if changed && !seen {
            // Nobody saw in which tab.
            self.given.clear();
        } else if !ours {
            self.given.remove(&self.tab);
        } else if agents_before {
            self.given.insert(self.tab.clone(), size);
        }
        true
    }

    /// The page took this size, if it was asked for: earlier ones are over,
    /// also those that no message told.
    pub(super) fn settle(&mut self, size: PageSize) -> bool {
        let at = self.asked.iter().rposition(|asked| *asked == size);
        self.asked.drain(..at.unwrap_or(0));
        at.is_some()
    }

    /// The page's tabs, and the one on screen. Each has a size of its own,
    /// though the stream tells one for all.
    pub(super) fn show_tab(&mut self, tabs: Vec<String>, shown: &str) {
        if !self.listed.is_empty() && !self.by_agent {
            // A new tab starts with the size that was set last.
            if let Some(size) = self.told.filter(|size| self.asked.contains(size)) {
                for tab in tabs.iter().filter(|tab| !self.listed.contains(tab)) {
                    self.given.insert(Some(tab.clone()), size);
                }
            }
        }
        self.listed = tabs;
        self.tab = Some(shown.to_owned());
        // Given before the first list.
        if let Some(size) = self.given.remove(&None) {
            self.given.insert(self.tab.clone(), size);
        }
    }

    /// The stream ended: the size and the tab may change unseen.
    pub(super) fn disconnect(&mut self) {
        self.connected = false;
        self.tab = None;
        self.listed.clear();
        self.pending = None;
    }

    /// The user chose.
    pub(crate) fn choose(&mut self, choice: SizeChoice) {
        self.choice = choice;
        self.chosen = true;
        self.by_agent = false;
    }

    /// The size of the page, once it is known.
    pub(crate) fn size(&self) -> Option<PageSize> {
        self.told
    }

    /// The size that the page has or is about to have.
    pub(crate) fn wanted(&self) -> Option<PageSize> {
        match self.choice {
            SizeChoice::Fixed(size) if !self.by_agent => Some(size),
            _ => self.told,
        }
    }

    /// The size is one that the agent set.
    pub(crate) fn is_agents(&self) -> bool {
        self.by_agent
    }

    /// The page has the size of the panel.
    pub(crate) fn follows_panel(&self) -> bool {
        !self.by_agent && self.choice == SizeChoice::Panel
    }

    /// The page takes the size that was asked for last.
    #[cfg(test)]
    pub(crate) fn obey(&mut self) -> Option<PageSize> {
        let size = *self.asked.last()?;
        self.tell(size);
        Some(size)
    }

    /// The size to ask for now in a panel of this size, or how long to wait
    /// for the panel to keep it.
    pub(crate) fn update(
        &mut self,
        panel: egui::Vec2,
        now: Instant,
    ) -> Result<Option<PageSize>, Duration> {
        let given = self.given.get(&self.tab).copied();
        if !self.connected || self.by_agent && (given.is_none() || given == self.told) {
            self.pending = None;
            return Ok(None);
        }
        let size = match (self.told, self.choice) {
            // A tab that had one of Made's gets it too, or its image would be
            // cut to it. It stays the agent's.
            (Some(told), _) if self.by_agent => told,
            (_, SizeChoice::Fixed(size)) => size,
            // Whole points inside the panel: a larger page would be drawn scaled.
            (_, SizeChoice::Panel) => (
                (panel.x.floor() as u32).clamp(320, 3840),
                (panel.y.floor() as u32).clamp(240, 2160),
            ),
        };
        if !self.chosen {
            if given == Some(size) {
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
            if !self.asked.is_empty() && held < VIEWPORT_SETTLE {
                return Err(VIEWPORT_SETTLE - held);
            }
        }
        self.pending = None;
        self.chosen = false;
        if !self.by_agent {
            self.asked.push(size);
        }
        self.given.insert(self.tab.clone(), size);
        Ok(Some(size))
    }
}
