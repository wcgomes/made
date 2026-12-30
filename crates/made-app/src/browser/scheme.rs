//! Whether the page is shown dark or light, and who chose it.
//!
//! Chrome runs without a window and is told nothing by the desktop. It starts
//! with the look of the user's system, and `set media` changes it: for the tab
//! on screen and those that the browser command opens later, but not for the
//! other tabs nor for those that a page opens.

use std::sync::atomic::AtomicU8;

use made_platform::system_theme::{system_theme, SystemTheme};

use super::*;

/// What the user chose for the page.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum SchemeChoice {
    /// The look of the user's system.
    #[default]
    System,
    Fixed(SystemTheme),
}

pub(super) const fn word(scheme: SystemTheme) -> &'static str {
    match scheme {
        SystemTheme::Dark => "dark",
        SystemTheme::Light => "light",
    }
}

/// How long to wait before a look that could not be given is given again. Each
/// failure doubles it: nothing may be left that changes the answer.
const RETRY: Duration = Duration::from_secs(2);

/// Decides which tab must be told what. A tab that has what Made wants is left
/// alone: an agent may have set another look in it, which nothing reports.
#[derive(Debug, Default)]
pub(crate) struct Scheme {
    choice: SchemeChoice,
    /// What the tabs took from Made.
    given: HashMap<String, SystemTheme>,
    /// Some tab was told something. Before, all have what the browser started
    /// with; later that is not known of a tab, as one that the browser command
    /// opens has the last look given to any.
    told: bool,
    /// What a tab is being told.
    asked: Option<(String, SystemTheme)>,
    /// When the last one failed, and how many did since one was given.
    failed: Option<(Instant, u32)>,
}

impl Scheme {
    pub(crate) fn choice(&self) -> SchemeChoice {
        self.choice
    }

    /// The user chose. It holds over what an agent set, in every tab.
    pub(crate) fn choose(&mut self, choice: SchemeChoice) {
        *self = Self {
            choice,
            told: true,
            ..Self::default()
        };
    }

    /// What to tell the page of `tab`, on screen now, of a browser that started
    /// with `start`, while the user's system has `system`; or how long to wait.
    /// [`Self::settle`] takes how it went.
    pub(crate) fn update(
        &mut self,
        tab: &str,
        start: SystemTheme,
        system: Option<SystemTheme>,
        now: Instant,
    ) -> Result<Option<SystemTheme>, Duration> {
        let wanted = match self.choice {
            SchemeChoice::Fixed(scheme) => scheme,
            SchemeChoice::System => system.unwrap_or(start),
        };
        let has = match self.given.get(tab) {
            None if !self.told => Some(start),
            given => given.copied(),
        };
        if has == Some(wanted) || self.asked.is_some() {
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

    #[cfg(test)]
    pub(super) fn has_failed(&self) -> bool {
        self.failed.is_some()
    }

    /// The page was told `look`, or could not be: a question of the page or a
    /// lost connection stands in the way. `shown` is the tab on screen now: the
    /// look went to that one when the tab changed meanwhile, and the one that
    /// was meant is told when it shows again.
    pub(super) fn settle(
        &mut self,
        look: SystemTheme,
        done: bool,
        shown: Option<&str>,
        now: Instant,
    ) {
        // Another browser or choice may have taken its place.
        let Some((tab, look)) = self.asked.take_if(|(_, asked)| *asked == look) else {
            return;
        };
        let times = self.failed.map_or(1, |(_, times)| times.saturating_add(1));
        self.failed = (!done).then_some((now, times));
        if done && shown == Some(tab.as_str()) {
            self.given.insert(tab, look);
        }
    }
}

/// The look of the user's system when it was last asked: 0 while unknown.
static SYSTEM: AtomicU8 = AtomicU8::new(0);
/// Made's window had the focus in the last frame.
static FOCUSED: AtomicBool = AtomicBool::new(false);

/// The look of the user's system, as far as it is known.
pub(super) fn system() -> Option<SystemTheme> {
    match SYSTEM.load(Ordering::Relaxed) {
        1 => Some(SystemTheme::Dark),
        2 => Some(SystemTheme::Light),
        _ => None,
    }
}

/// Ask the system for its look at the start and each time Made's window gets
/// the focus: whoever changed it was in another window.
pub(crate) fn follow_system(ctx: &egui::Context, wake: &AppWake) {
    let focused = ctx.input(|input| input.viewport().focused != Some(false));
    if FOCUSED.swap(focused, Ordering::Relaxed) || !focused {
        return;
    }
    let wake = wake.clone();
    let _ = std::thread::Builder::new()
        .name("made-system-theme".to_owned())
        .spawn(move || {
            let told = match system_theme() {
                Some(SystemTheme::Dark) => 1,
                Some(SystemTheme::Light) => 2,
                None => return,
            };
            if SYSTEM.swap(told, Ordering::Relaxed) != told {
                wake.wake();
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use SystemTheme::{Dark, Light};

    /// What the tab is told, which it takes.
    fn told(scheme: &mut Scheme, tab: &str, system: Option<SystemTheme>) -> Option<SystemTheme> {
        let now = Instant::now();
        let look = scheme.update(tab, Dark, system, now).unwrap();
        if let Some(look) = look {
            scheme.settle(look, true, Some(tab), now);
        }
        look
    }

    #[test]
    fn each_tab_is_told_once_and_an_agents_look_stays() {
        let mut scheme = Scheme::default();
        // It started as the system is.
        assert_eq!(told(&mut scheme, "t1", Some(Dark)), None);
        assert_eq!(told(&mut scheme, "t1", None), None);
        // The system changed.
        assert_eq!(told(&mut scheme, "t1", Some(Light)), Some(Light));
        assert_eq!(told(&mut scheme, "t1", Some(Light)), None);
        assert_eq!(told(&mut scheme, "t2", Some(Light)), Some(Light));
        // And back, with a tab that has the look given last.
        assert_eq!(told(&mut scheme, "t3", Some(Dark)), Some(Dark));
        // A choice holds whatever the system does, also where another was given.
        scheme.choose(SchemeChoice::Fixed(Dark));
        assert_eq!(told(&mut scheme, "t2", Some(Light)), Some(Dark));
        assert_eq!(told(&mut scheme, "t2", Some(Dark)), None);
        assert_eq!(told(&mut scheme, "t1", Some(Light)), Some(Dark));
        // The same once more, over what an agent set meanwhile.
        scheme.choose(SchemeChoice::Fixed(Dark));
        assert_eq!(told(&mut scheme, "t2", Some(Light)), Some(Dark));
        scheme.choose(SchemeChoice::System);
        assert_eq!(told(&mut scheme, "t2", Some(Light)), Some(Light));
    }

    #[test]
    fn a_look_that_could_not_be_given_is_given_again() {
        let now = Instant::now();
        let mut scheme = Scheme::default();
        scheme.choose(SchemeChoice::Fixed(Light));
        assert_eq!(scheme.update("t1", Dark, None, now), Ok(Some(Light)));
        assert_eq!(
            scheme.update("t1", Dark, None, now),
            Ok(None),
            "asked twice"
        );
        scheme.settle(Light, false, Some("t1"), now);
        assert_eq!(scheme.update("t1", Dark, None, now), Err(RETRY));
        let later = now + RETRY;
        assert_eq!(scheme.update("t1", Dark, None, later), Ok(Some(Light)));
        // Less and less often while nothing helps.
        scheme.settle(Light, false, Some("t1"), later);
        assert_eq!(scheme.update("t1", Dark, None, later), Err(RETRY * 2));
        let later = later + RETRY * 2;
        assert_eq!(scheme.update("t1", Dark, None, later), Ok(Some(Light)));
        // The answer to an earlier choice does not count for this one.
        scheme.choose(SchemeChoice::Fixed(Dark));
        scheme.settle(Light, true, Some("t1"), later);
        assert_eq!(scheme.update("t1", Dark, None, later), Ok(Some(Dark)));
        scheme.settle(Dark, true, Some("t1"), later);
        assert_eq!(scheme.update("t1", Dark, None, later), Ok(None));
    }

    #[test]
    fn a_look_that_went_to_another_tab_does_not_count() {
        let now = Instant::now();
        let mut scheme = Scheme::default();
        scheme.choose(SchemeChoice::Fixed(Light));
        assert_eq!(scheme.update("t1", Dark, None, now), Ok(Some(Light)));
        scheme.settle(Light, true, Some("t2"), now);
        assert_eq!(scheme.update("t1", Dark, None, now), Ok(Some(Light)));
    }
}
