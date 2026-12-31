//! What each tab was told last, for a setting that the browser command gives
//! only to the tab on screen and to those that it opens later.

use super::*;

/// How long to wait before what could not be given is given again. Each failure
/// doubles it: nothing may be left that changes the answer.
pub(super) const RETRY: Duration = Duration::from_secs(2);

/// Decides which tab must be told what. A tab that has what Made wants is left
/// alone: an agent may have set something else in it, which nothing reports.
#[derive(Debug)]
pub(super) struct ToldTabs<T> {
    /// What the tabs took from Made.
    given: HashMap<String, T>,
    /// Some tab was told something. Before, all have what the browser started
    /// with; later that is not known of a tab, as one that the browser command
    /// opens has what was given last to any.
    told: bool,
    /// What a tab is being told.
    asked: Option<(String, T)>,
    /// When the last one failed, and how many did since one was given.
    failed: Option<(Instant, u32)>,
    /// The tab whose page hangs. A second command without an answer would cost
    /// it the page, so it is left alone until it has another one.
    hangs: Option<String>,
}

impl<T> Default for ToldTabs<T> {
    fn default() -> Self {
        Self {
            given: HashMap::new(),
            told: false,
            asked: None,
            failed: None,
            hangs: None,
        }
    }
}

impl<T: Copy + PartialEq> ToldTabs<T> {
    /// The user chose: every tab is told again, whatever an agent set.
    pub(super) fn forget(&mut self) {
        *self = Self {
            told: true,
            ..Self::default()
        };
    }

    /// What to tell the page of `tab`, on screen now, of a browser that started
    /// with `start`; or how long to wait. [`Self::settle`] takes how it went.
    pub(super) fn update(
        &mut self,
        tab: &str,
        start: T,
        wanted: T,
        now: Instant,
    ) -> Result<Option<T>, Duration> {
        let has = match self.given.get(tab) {
            None if !self.told => Some(start),
            given => given.copied(),
        };
        if has == Some(wanted) || self.asked.is_some() || self.hangs.as_deref() == Some(tab) {
            return Ok(None);
        }
        if let Some((at, times)) = self.failed {
            let wait = RETRY * (1 << (times - 1).min(16));
            let since = now.saturating_duration_since(at);
            if let Some(wait) = wait.checked_sub(since).filter(|wait| !wait.is_zero()) {
                return Err(wait);
            }
        }
        self.told = true;
        self.asked = Some((tab.to_owned(), wanted));
        Ok(Some(wanted))
    }

    /// The page that is being told did not answer in time.
    pub(super) fn hang(&mut self) {
        self.hangs = self.asked.as_ref().map(|(tab, _)| tab.clone());
    }

    /// The tab on screen has another page.
    pub(super) fn arrive(&mut self) {
        self.hangs = None;
    }

    #[cfg(test)]
    pub(super) fn has_failed(&self) -> bool {
        self.failed.is_some()
    }

    /// The page was told `value`, or could not be: a question of the page or a
    /// lost connection stands in the way. `shown` is the tab on screen now: the
    /// value went to that one when the tab changed meanwhile, and the one that
    /// was meant is told when it shows again.
    pub(super) fn settle(&mut self, value: T, done: bool, shown: Option<&str>, now: Instant) {
        // Another browser or choice may have taken its place.
        let Some((tab, value)) = self.asked.take_if(|(_, asked)| *asked == value) else {
            return;
        };
        let times = self.failed.map_or(1, |(_, times)| times.saturating_add(1));
        self.failed = (!done).then_some((now, times));
        if done && shown == Some(tab.as_str()) {
            self.given.insert(tab, value);
        }
    }
}
