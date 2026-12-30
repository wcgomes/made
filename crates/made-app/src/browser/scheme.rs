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

/// Decides which tab must be told what. A tab that has what Made wants is left
/// alone: an agent may have set another look in it, which nothing reports.
#[derive(Debug, Default)]
pub(crate) struct Scheme {
    choice: SchemeChoice,
    /// What Made told the tabs. The others have what the browser started with.
    given: HashMap<String, SystemTheme>,
    /// The user chose, and no tab was told yet.
    chosen: bool,
}

impl Scheme {
    pub(crate) fn choice(&self) -> SchemeChoice {
        self.choice
    }

    /// The user chose. It holds over what an agent set.
    pub(crate) fn choose(&mut self, choice: SchemeChoice) {
        self.choice = choice;
        self.chosen = true;
        self.given.clear();
    }

    /// What to tell the page of `tab`, on screen now, of a browser that started
    /// with `start`, while the user's system has `system`.
    pub(crate) fn update(
        &mut self,
        tab: &str,
        start: SystemTheme,
        system: Option<SystemTheme>,
    ) -> Option<SystemTheme> {
        let wanted = match self.choice {
            SchemeChoice::Fixed(scheme) => scheme,
            SchemeChoice::System => system.unwrap_or(start),
        };
        let has = self.given.get(tab).copied().unwrap_or(start);
        if has == wanted && !self.chosen {
            return None;
        }
        self.chosen = false;
        self.given.insert(tab.to_owned(), wanted);
        Some(wanted)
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

    #[test]
    fn each_tab_is_told_once_and_an_agents_look_stays() {
        let mut scheme = Scheme::default();
        // It started as the system is.
        assert_eq!(scheme.update("t1", Dark, Some(Dark)), None);
        assert_eq!(scheme.update("t1", Dark, None), None);
        // The system changed.
        assert_eq!(scheme.update("t1", Dark, Some(Light)), Some(Light));
        assert_eq!(scheme.update("t1", Dark, Some(Light)), None);
        assert_eq!(scheme.update("t2", Dark, Some(Light)), Some(Light));
        // A choice holds whatever the system does.
        scheme.choose(SchemeChoice::Fixed(Dark));
        assert_eq!(scheme.update("t2", Dark, Some(Light)), Some(Dark));
        assert_eq!(scheme.update("t2", Dark, Some(Dark)), None);
        assert_eq!(scheme.update("t1", Dark, Some(Light)), None);
        // The same once more, over what an agent set meanwhile.
        scheme.choose(SchemeChoice::Fixed(Dark));
        assert_eq!(scheme.update("t2", Dark, Some(Light)), Some(Dark));
        scheme.choose(SchemeChoice::System);
        assert_eq!(scheme.update("t2", Dark, Some(Light)), Some(Light));
    }
}
