//! What the browser tells sites that it is. Without a window Chrome calls
//! itself `HeadlessChrome`, for which some sites refuse it, though a user sits
//! in front of it. The user can have it use the name that the same Chrome has
//! with a window. Nothing else that tells an automated browser is changed.

use super::*;

const HEADLESS: &str = "HeadlessChrome/";

#[derive(Debug, Default)]
pub(crate) struct Name {
    ordinary: bool,
    tabs: ToldTabs<bool>,
    /// The tab in which the user chose, whose page is loaded again with it.
    reload: Option<String>,
}

impl Name {
    pub(crate) fn is_ordinary(&self) -> bool {
        self.ordinary
    }

    /// The user chose, for every tab, while `tab` was on screen.
    pub(crate) fn choose(&mut self, ordinary: bool, tab: Option<&str>) {
        self.ordinary = ordinary;
        self.tabs.forget();
        self.reload = tab.map(str::to_owned);
    }

    /// Whether to tell `tab`, on screen now, to use the ordinary name or not to,
    /// or how long to wait.
    pub(super) fn update(&mut self, tab: &str, now: Instant) -> Result<Option<bool>, Duration> {
        self.tabs.update(tab, false, self.ordinary, now)
    }

    pub(super) fn tabs(&mut self) -> &mut ToldTabs<bool> {
        &mut self.tabs
    }

    /// `shown` took the name, or did not.
    pub(super) fn settle(
        &mut self,
        ordinary: bool,
        done: bool,
        shown: Option<&str>,
        now: Instant,
    ) -> Settled {
        self.tabs.settle(ordinary, done, shown, now);
        let chosen = ordinary == self.ordinary
            && self
                .reload
                .take_if(|tab| Some(tab.as_str()) == shown)
                .is_some();
        match (chosen, done) {
            (false, _) => Settled::Quietly,
            (true, true) => Settled::Reload,
            (true, false) => {
                self.ordinary = !ordinary;
                Settled::Refused
            }
        }
    }
}

/// What follows from an attempt to give the name.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Settled {
    Quietly,
    /// The user chose it here: load the page again.
    Reload,
    /// The user chose it here and it did not work: the choice is as before.
    Refused,
}

/// The headers that give the Chrome at `line` its ordinary name, or take it
/// back.
pub(super) fn headers(ordinary: bool, line: std::io::Result<Line>) -> Result<String, String> {
    if !ordinary {
        return Ok("{}".to_owned());
    }
    let answer = line.and_then(|line| chrome_answer(line, "/json/version"));
    let answer = answer.map_err(|error| error.to_string())?;
    let answer: Value = serde_json::from_slice(&answer).map_err(|error| error.to_string())?;
    let own = answer["User-Agent"].as_str().ok_or("Chrome has no name")?;
    Ok(json!({"User-Agent": own.replace(HEADLESS, "Chrome/")}).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_is_loaded_again_once_and_only_where_the_user_chose() {
        let now = Instant::now();
        let mut name = Name::default();
        assert_eq!(name.update("t1", now), Ok(None), "nobody chose");
        name.choose(true, Some("t1"));
        assert_eq!(name.update("t1", now), Ok(Some(true)));
        assert_eq!(name.settle(true, true, Some("t1"), now), Settled::Reload);
        assert_eq!(name.update("t1", now), Ok(None));
        // Another tab keeps what is typed in its page.
        assert_eq!(name.update("t2", now), Ok(Some(true)));
        assert_eq!(name.settle(true, true, Some("t2"), now), Settled::Quietly);
        name.choose(false, Some("t2"));
        assert_eq!(name.update("t2", now), Ok(Some(false)));
        assert_eq!(name.settle(false, true, Some("t2"), now), Settled::Reload);
        assert_eq!(name.update("t1", now), Ok(Some(false)));
        assert_eq!(name.settle(false, true, Some("t1"), now), Settled::Quietly);
    }

    #[test]
    fn a_choice_that_did_not_work_is_taken_back() {
        let now = Instant::now();
        let mut name = Name::default();
        name.choose(true, Some("t1"));
        assert_eq!(name.update("t1", now), Ok(Some(true)));
        name.tabs().hang();
        assert_eq!(name.settle(true, false, Some("t1"), now), Settled::Refused);
        assert!(!name.is_ordinary());
        let later = now + told_tabs::RETRY * 9;
        assert_eq!(name.update("t1", later), Ok(None), "the page hangs");
        // An answer to an earlier choice does not count for this one.
        name.choose(true, Some("t1"));
        assert_eq!(name.update("t1", later), Ok(Some(true)));
        name.choose(false, Some("t1"));
        assert_eq!(
            name.settle(true, false, Some("t1"), later),
            Settled::Quietly
        );
        assert!(!name.is_ordinary());
    }
}
