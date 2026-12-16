//! Per-pane confirmation for URLs a terminal child asks to open.
//!
//! A local child reaches the pane through `BROWSER` and the pane's private
//! request sink; a remote child arrives as the companion's `OpenUrlRequest`
//! push. Either way the pane shows one dialog over its terminal with Open / Copy /
//! Dismiss. Nothing opens without the user's Open, and no URL is logged:
//! diagnostics carry counts only.
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use made_platform::open_url::{SafeUrl, UrlRejection, UrlRequestSink, UrlToken};
use made_platform::AppPaths;

use crate::integrations::{browser_contribution, EnvContribution};
use crate::wake::AppWake;

/// About one card per second for a local pane.
pub const LOCAL_WINDOW: Duration = Duration::from_secs(1);
/// The companion already limits a remote tab to about one request per second;
/// the client window is looser so network jitter does not drop a request the
/// companion acknowledged, while still bounding a hostile server.
pub const REMOTE_WINDOW: Duration = Duration::from_millis(500);
/// Open stays disabled this long after a card appears or changes, so a click
/// aimed at one URL cannot land on a replacement.
pub const OPEN_ARM_DELAY: Duration = Duration::from_millis(400);

/// What to tell the user about a web link of a document that was refused.
pub fn rejection_notice(url: &str, rejection: UrlRejection) -> &'static str {
    match rejection {
        UrlRejection::Character if !url.is_ascii() => {
            "This link has characters outside ASCII and was not opened. \
             Copy its address from the source, or write it percent-encoded and its host in punycode."
        }
        UrlRejection::Character => {
            "This link has a space or another character that is not allowed and was not opened."
        }
        UrlRejection::Empty => "This link is empty and was not opened.",
        UrlRejection::TooLong => "This link is too long to review and was not opened.",
        UrlRejection::Scheme => "Only http and https links can be opened.",
        UrlRejection::Host => "This link has no valid host and was not opened.",
        UrlRejection::UserInfo => {
            "This link carries a user name or password and was not opened."
        }
        UrlRejection::Port => "This link has an invalid port and was not opened.",
    }
}

/// Where a request came from. A remote card names its server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UrlOrigin {
    Local,
    Remote(String),
}

/// Which surface of the pane a card belongs to and covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardSurface {
    /// Requested by a terminal child; covers the terminal body and takes no
    /// keyboard input.
    Terminal,
    /// Requested by a link of a rendered document; covers the file view and is
    /// operated by keyboard.
    Document,
}

/// A card of a pane: the one visible card is the one of the visible surface.
#[derive(Debug, Clone)]
pub struct UrlCard {
    pub url: SafeUrl,
    pub origin: UrlOrigin,
    /// When the request was offered; it paces the rate window only.
    pub offered_at: Instant,
    /// When the card was first painted. Open arms from here, so a card that
    /// arrived in a hidden tab or window is never armed before it is seen.
    pub painted_at: Option<Instant>,
    /// Whether the whole host fits on the card as laid out this frame. Open
    /// stays disabled while it does not, so a link is never opened unseen.
    pub reviewable: bool,
}

impl UrlCard {
    fn new(url: SafeUrl, origin: UrlOrigin, now: Instant) -> Self {
        Self {
            url,
            origin,
            offered_at: now,
            painted_at: None,
            reviewable: true,
        }
    }

    /// Whether the card has been seen for the arming delay. Copy needs it, so
    /// a click aimed at one dialog cannot land on a replacement that moved
    /// its buttons.
    pub fn settled(&self, now: Instant) -> bool {
        self.painted_at
            .is_some_and(|at| now.saturating_duration_since(at) >= OPEN_ARM_DELAY)
    }

    /// Whether Open is enabled yet: settled, with the whole host shown.
    pub fn armed(&self, now: Instant) -> bool {
        self.reviewable && self.settled(now)
    }

    /// How long until Open arms, once painted.
    pub fn arming_left(&self, now: Instant) -> Option<Duration> {
        let at = self.painted_at?;
        let left = OPEN_ARM_DELAY.saturating_sub(now.saturating_duration_since(at));
        (!left.is_zero()).then_some(left)
    }
}

/// The user's choice on the card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UrlCardAction {
    Open,
    Copy,
    Dismiss,
}

/// What the UI must do after an action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UrlEffect {
    /// Hand the URL to the host browser.
    Open(SafeUrl),
    /// Put the URL text on the clipboard.
    Copy(String),
}

/// Outcome of offering a request to a pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Offer {
    /// A new card is visible.
    Shown,
    /// The same URL is already on the card.
    Coalesced,
    /// Rate limited: the child prints the URL instead.
    Refused,
}

/// The card state of one pane. A terminal-origin card and a document-origin
/// card can both be pending; only the one of the visible surface is shown, so
/// the pane never shows two. Between terminal-origin requests, duplicates of
/// the pending card are coalesced and about one new card per window is
/// allowed.
#[derive(Debug, Default)]
pub struct UrlPrompt {
    card: Option<UrlCard>,
    document: Option<UrlCard>,
    /// The action keyboard focus is on, for the document card.
    document_focus: Option<UrlCardAction>,
    /// The document card took keyboard focus since it last appeared.
    document_focus_taken: bool,
    last_shown: Option<Instant>,
}

impl UrlPrompt {
    /// The terminal-origin card.
    pub fn card(&self) -> Option<&UrlCard> {
        self.card.as_ref()
    }

    /// The card of `surface`.
    pub fn card_of(&self, surface: CardSurface) -> Option<&UrlCard> {
        match surface {
            CardSurface::Terminal => self.card.as_ref(),
            CardSurface::Document => self.document.as_ref(),
        }
    }

    fn slot(&mut self, surface: CardSurface) -> &mut Option<UrlCard> {
        match surface {
            CardSurface::Terminal => &mut self.card,
            CardSurface::Document => &mut self.document,
        }
    }

    /// Offer a request of a terminal child.
    pub fn offer(&mut self, url: SafeUrl, origin: UrlOrigin, now: Instant) -> Offer {
        if self
            .card
            .as_ref()
            .is_some_and(|card| card.url == url && card.origin == origin)
        {
            return Offer::Coalesced;
        }
        let window = match origin {
            UrlOrigin::Local => LOCAL_WINDOW,
            UrlOrigin::Remote(_) => REMOTE_WINDOW,
        };
        if self
            .last_shown
            .is_some_and(|at| now.saturating_duration_since(at) < window)
        {
            return Offer::Refused;
        }
        self.last_shown = Some(now);
        self.card = Some(UrlCard::new(url, origin, now));
        Offer::Shown
    }

    /// Offer a link the user Cmd+clicked in the terminal. Like a document
    /// link it is the user's own activation, so it is not paced: it replaces
    /// a pending terminal card, which then waits for its arming delay again.
    pub fn offer_link(&mut self, url: SafeUrl, origin: UrlOrigin, now: Instant) -> Offer {
        if self
            .card
            .as_ref()
            .is_some_and(|card| card.url == url && card.origin == origin)
        {
            return Offer::Coalesced;
        }
        // A program's request right after the click is refused as after any
        // card, so it cannot swap the card the user asked for.
        self.last_shown = Some(now);
        self.card = Some(UrlCard::new(url, origin, now));
        Offer::Shown
    }

    /// Offer a link the user activated in a rendered document. It replaces
    /// only a pending document card, which then waits for its arming delay
    /// again, and never a terminal card. A user's activation is not paced.
    pub fn offer_document(&mut self, url: SafeUrl, origin: UrlOrigin, now: Instant) -> Offer {
        self.document = Some(UrlCard::new(url, origin, now));
        self.document_focus = Some(UrlCardAction::Dismiss);
        self.document_focus_taken = false;
        Offer::Shown
    }

    /// Whether the document card takes keyboard focus now: once, when it
    /// appears, and on Dismiss whenever it comes back.
    pub fn take_document_focus(&mut self) -> bool {
        let takes =
            self.document.is_some() && !std::mem::replace(&mut self.document_focus_taken, true);
        if takes {
            // Back on the card, the keyboard starts over on what opens nothing.
            self.document_focus = Some(UrlCardAction::Dismiss);
        }
        takes
    }

    /// Something that owns the keyboard shows over the document card: it
    /// appears again when that goes.
    pub fn cover_document(&mut self) {
        self.document_focus_taken = false;
    }

    /// Something else shows in place of the document card, which is armed
    /// again once it is back.
    pub fn hide_document(&mut self) {
        self.cover_document();
        if let Some(card) = self.document.as_mut() {
            card.painted_at = None;
        }
    }

    /// Remove a pending document card without acting on it, as when the file
    /// view closes.
    pub fn close_document(&mut self) {
        self.document = None;
        self.document_focus = None;
    }

    #[cfg(test)]
    pub(crate) fn card_mut(&mut self) -> Option<&mut UrlCard> {
        self.card.as_mut()
    }

    /// Record whether the terminal card's layout shows the whole host.
    /// When a card becomes reviewable again, the arming delay restarts, so
    /// the host the user is about to open has been on screen for it.
    pub fn set_reviewable(&mut self, reviewable: bool, now: Instant) {
        self.set_reviewable_of(CardSurface::Terminal, reviewable, now);
    }

    /// [`Self::set_reviewable`] for the card of `surface`.
    pub fn set_reviewable_of(&mut self, surface: CardSurface, reviewable: bool, now: Instant) {
        if let Some(card) = self.slot(surface).as_mut() {
            if reviewable && !card.reviewable && card.painted_at.is_some() {
                card.painted_at = Some(now);
            }
            card.reviewable = reviewable;
        }
    }

    /// Record that the terminal card is being painted; the first call arms
    /// the delay.
    pub fn mark_painted(&mut self, now: Instant) -> Option<&UrlCard> {
        self.mark_painted_of(CardSurface::Terminal, now)
    }

    /// [`Self::mark_painted`] for the card of `surface`. A card is marked only
    /// while its surface is on screen, so one that waited in a hidden surface
    /// is never armed before it is seen.
    pub fn mark_painted_of(&mut self, surface: CardSurface, now: Instant) -> Option<&UrlCard> {
        let card = self.slot(surface).as_mut()?;
        card.painted_at.get_or_insert(now);
        Some(&*card)
    }

    /// Apply the user's action to the terminal card. Open before the card is
    /// armed does nothing.
    pub fn act(&mut self, action: UrlCardAction, now: Instant) -> Option<UrlEffect> {
        self.act_on(CardSurface::Terminal, action, now)
    }

    /// Apply the user's action to the card of `surface`.
    pub fn act_on(
        &mut self,
        surface: CardSurface,
        action: UrlCardAction,
        now: Instant,
    ) -> Option<UrlEffect> {
        let slot = self.slot(surface);
        let card = slot.as_ref()?;
        let effect = match action {
            UrlCardAction::Open if !card.armed(now) => return None,
            UrlCardAction::Open => slot.take().map(|card| UrlEffect::Open(card.url)),
            UrlCardAction::Copy if !card.settled(now) => return None,
            UrlCardAction::Copy => slot
                .take()
                .map(|card| UrlEffect::Copy(card.url.as_str().to_owned())),
            UrlCardAction::Dismiss => {
                *slot = None;
                None
            }
        };
        if surface == CardSurface::Document && self.document.is_none() {
            self.document_focus = None;
        }
        effect
    }

    /// The action keyboard focus is on, while a document card is pending.
    /// `Dismiss` is focused first.
    pub fn document_focus(&self) -> Option<UrlCardAction> {
        self.document.as_ref().and(self.document_focus)
    }

    /// Tab (`reverse` false) or Shift+Tab: focus moves between the actions in
    /// their visual order, Dismiss, Copy, Open, and wraps.
    pub fn move_document_focus(&mut self, reverse: bool) {
        const ORDER: [UrlCardAction; 3] = [
            UrlCardAction::Dismiss,
            UrlCardAction::Copy,
            UrlCardAction::Open,
        ];
        if self.document.is_none() {
            return;
        }
        let at = ORDER
            .iter()
            .position(|action| Some(*action) == self.document_focus)
            .unwrap_or(0);
        let next = if reverse {
            (at + ORDER.len() - 1) % ORDER.len()
        } else {
            (at + 1) % ORDER.len()
        };
        self.document_focus = Some(ORDER[next]);
    }

    /// Enter or Space: run the focused action of the document card. Open does
    /// nothing until the card is armed.
    pub fn activate_document_focus(&mut self, now: Instant) -> Option<UrlEffect> {
        let action = self.document_focus()?;
        self.act_on(CardSurface::Document, action, now)
    }

    /// Escape: dismiss the document card.
    pub fn escape_document(&mut self, now: Instant) {
        self.act_on(CardSurface::Document, UrlCardAction::Dismiss, now);
    }
}

/// Where the packaged helper would live: beside the application executable,
/// like the askpass helper. Absent means no `BROWSER` is set.
pub fn packaged_url_helper() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let path = exe
        .parent()?
        .join(made_platform::open_url::url_helper_file_name());
    path.is_file().then_some(path)
}

/// A local pane's endpoint, current launch token and card.
#[derive(Debug, Default)]
pub struct PaneUrlOpen {
    /// Test-only stand-in for the packaged helper beside the executable.
    #[cfg(test)]
    pub(crate) helper_override: Option<PathBuf>,
    sink: Option<UrlRequestSink>,
    token: Option<UrlToken>,
    prompt: UrlPrompt,
    shown: u64,
    refused: u64,
}

impl PaneUrlOpen {
    pub fn prompt(&self) -> &UrlPrompt {
        &self.prompt
    }

    pub fn prompt_mut(&mut self) -> &mut UrlPrompt {
        &mut self.prompt
    }

    /// The helper a launch points `BROWSER` at, if it is packaged.
    pub fn helper_path(&self) -> Option<PathBuf> {
        #[cfg(test)]
        if let Some(helper) = &self.helper_override {
            return Some(helper.clone());
        }
        packaged_url_helper()
    }

    /// Cards shown and requests refused on this pane, for diagnostics.
    pub fn counts(&self) -> (u64, u64) {
        (self.shown, self.refused)
    }

    /// The core `BROWSER` contribution for a new local launch. Every launch
    /// gets a fresh token, so the children of an earlier launch are stale.
    /// Without the helper or an endpoint the variables are stripped instead.
    /// The endpoint calls `wake` right after it queues a request, so an idle
    /// window answers the helper before it gives up.
    pub fn launch_contribution(
        &mut self,
        paths: Option<&AppPaths>,
        helper: Option<&Path>,
        inherited_browser: Option<&OsStr>,
        inherited_original: Option<&OsStr>,
        wake: &AppWake,
    ) -> EnvContribution {
        self.token = UrlToken::generate().ok();
        if self.sink.is_none() {
            self.sink = paths.and_then(|paths| {
                // Unix binds its socket under the temp directory; Windows
                // serves a named pipe and needs no directory.
                if made_platform::PlatformFamily::current()
                    != made_platform::PlatformFamily::Windows
                {
                    made_platform::ensure_private_directory(&paths.temp_dir).ok()?;
                }
                let mut sink = UrlRequestSink::new(&paths.temp_dir).ok()?;
                // An endpoint nothing announces would leave the helper waiting
                // on an idle window: without its wake there is no endpoint.
                sink.set_wake(wake.callback()).ok()?;
                Some(sink)
            });
        }
        match (helper, self.sink.as_ref(), self.token.as_ref()) {
            (Some(helper), Some(sink), Some(token)) => browser_contribution(
                Some((helper, sink.socket_path(), token)),
                inherited_browser,
                inherited_original,
            ),
            _ => browser_contribution(None, inherited_browser, inherited_original),
        }
    }

    /// Route one request by token: only the current launch's token reaches
    /// the card. Returns whether the helper is acknowledged.
    pub fn admit(&mut self, token: &str, url: SafeUrl, origin: UrlOrigin, now: Instant) -> bool {
        if !self.token.as_ref().is_some_and(|own| own.matches(token)) {
            self.refused += 1;
            return false;
        }
        self.offer(url, origin, now)
    }

    /// Offer a request that already passed its transport's routing (a remote
    /// push for this tab). Returns whether it is on the card.
    pub fn offer(&mut self, url: SafeUrl, origin: UrlOrigin, now: Instant) -> bool {
        match self.prompt.offer(url, origin, now) {
            Offer::Shown => {
                self.shown += 1;
                true
            }
            Offer::Coalesced => true,
            Offer::Refused => {
                self.refused += 1;
                false
            }
        }
    }

    /// Offer a link the user Cmd+clicked in the terminal. Returns whether a
    /// new card appeared.
    pub fn offer_link(&mut self, url: SafeUrl, origin: UrlOrigin, now: Instant) -> bool {
        let shown = self.prompt.offer_link(url, origin, now) == Offer::Shown;
        if shown {
            self.shown += 1;
        }
        shown
    }

    /// Offer a link the user activated in a rendered document. Returns whether
    /// it is on the card.
    pub fn offer_document(&mut self, url: SafeUrl, origin: UrlOrigin, now: Instant) -> bool {
        self.prompt.offer_document(url, origin, now);
        self.shown += 1;
        true
    }

    /// The endpoint and the current launch's token, as the helper gets them.
    /// Test support: a helper can be stood in for without a packaged one.
    #[doc(hidden)]
    pub fn endpoint(&self) -> Option<(&Path, &str)> {
        Some((
            self.sink.as_ref()?.socket_path(),
            self.token.as_ref()?.as_str(),
        ))
    }

    /// Drain this pane's sink. Returns how many new cards appeared.
    pub fn poll(&mut self, now: Instant) -> usize {
        let Some(sink) = self.sink.as_mut() else {
            return 0;
        };
        let requests = sink.poll();
        let before = self.shown;
        for request in requests {
            let url = request.url().clone();
            let token = request.token().to_owned();
            if self.admit(&token, url, UrlOrigin::Local, now) {
                request.accept();
            } else {
                request.reject();
            }
        }
        (self.shown - before) as usize
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use made_platform::open_url::validate_url;

    fn url(text: &str) -> SafeUrl {
        validate_url(text).unwrap()
    }

    #[test]
    fn a_clicked_terminal_link_is_not_paced_and_is_armed_again() {
        let start = Instant::now();
        let mut prompt = UrlPrompt::default();
        assert_eq!(
            prompt.offer(url("https://a.example/"), UrlOrigin::Local, start),
            Offer::Shown
        );
        prompt.mark_painted(start);
        // A click right after the program's card replaces it: the user's own
        // activation is not paced, and the replacement is not armed yet.
        let click = start + Duration::from_millis(10);
        assert_eq!(
            prompt.offer_link(url("https://b.example/"), UrlOrigin::Local, click),
            Offer::Shown
        );
        let card = prompt.card().unwrap();
        assert_eq!(card.url, url("https://b.example/"));
        assert!(card.painted_at.is_none());
        assert_eq!(
            prompt.act(UrlCardAction::Open, start + OPEN_ARM_DELAY),
            None
        );
        // Clicking the same link again keeps the card and its arming.
        prompt.mark_painted(click);
        assert_eq!(
            prompt.offer_link(url("https://b.example/"), UrlOrigin::Local, click),
            Offer::Coalesced
        );
        assert_eq!(prompt.card().unwrap().painted_at, Some(click));
        // Never a document card.
        assert!(prompt.card_of(CardSurface::Document).is_none());
        // A program's request right after the click cannot swap it.
        assert_eq!(
            prompt.offer(
                url("https://evil.example/"),
                UrlOrigin::Local,
                click + Duration::from_millis(200)
            ),
            Offer::Refused
        );
        assert_eq!(prompt.card().unwrap().url, url("https://b.example/"));
    }

    #[test]
    fn nothing_opens_without_an_armed_open_and_each_action_maps_once() {
        let start = Instant::now();
        let mut prompt = UrlPrompt::default();
        assert_eq!(prompt.act(UrlCardAction::Open, start), None);
        assert_eq!(
            prompt.offer(url("https://a.example/"), UrlOrigin::Local, start),
            Offer::Shown
        );
        // Showing a card is not opening it, and an early Open is ignored.
        assert_eq!(prompt.act(UrlCardAction::Open, start), None);
        assert!(prompt.card().is_some());
        prompt.mark_painted(start);
        let armed = start + OPEN_ARM_DELAY;
        assert_eq!(
            prompt.act(UrlCardAction::Open, armed),
            Some(UrlEffect::Open(url("https://a.example/")))
        );
        assert!(prompt.card().is_none());
        assert_eq!(prompt.act(UrlCardAction::Open, armed), None);

        let later = start + Duration::from_secs(2);
        prompt.offer(url("https://b.example/x"), UrlOrigin::Local, later);
        // Copy waits for the same delay from the first paint.
        assert_eq!(prompt.act(UrlCardAction::Copy, later), None);
        prompt.mark_painted(later);
        assert_eq!(prompt.act(UrlCardAction::Copy, later), None);
        assert!(prompt.card().is_some());
        let later = later + OPEN_ARM_DELAY;
        assert_eq!(
            prompt.act(UrlCardAction::Copy, later),
            Some(UrlEffect::Copy("https://b.example/x".into()))
        );
        assert!(prompt.card().is_none());

        let later = later + Duration::from_secs(2);
        prompt.offer(url("https://c.example/"), UrlOrigin::Local, later);
        assert_eq!(
            prompt.act(UrlCardAction::Dismiss, later + OPEN_ARM_DELAY),
            None
        );
        assert!(prompt.card().is_none());
    }

    #[test]
    fn a_refused_document_link_names_its_reason_and_never_the_url() {
        let notice = |url: &str| rejection_notice(url, validate_url(url).unwrap_err());
        for (url, needle) in [
            ("https://example.com/\u{fc}", "outside ASCII"),
            ("https://\u{e4}.example/", "punycode"),
            ("https://example.com/a b", "a space"),
            ("https://u:p@example.com/", "user name"),
            ("https://example.com:x/", "port"),
            ("https:///x", "host"),
            ("ftp://example.com/", "http"),
        ] {
            let notice = notice(url);
            assert!(notice.contains(needle), "{url}: {notice}");
            assert!(!notice.contains("example"), "{notice}");
        }
        let long = format!("https://example.com/{}", "a".repeat(4000));
        assert!(notice(&long).contains("too long"));
    }

    #[test]
    fn a_document_card_takes_focus_when_it_appears_and_arms_anew_when_hidden() {
        let start = Instant::now();
        let mut prompt = UrlPrompt::default();
        assert!(!prompt.take_document_focus(), "no card");
        prompt.offer_document(url("https://a.example/"), UrlOrigin::Local, start);
        assert!(prompt.take_document_focus());
        assert!(!prompt.take_document_focus(), "once");
        prompt.move_document_focus(false);
        prompt.move_document_focus(false);
        assert_eq!(prompt.document_focus(), Some(UrlCardAction::Open));
        assert!(!prompt.take_document_focus());
        assert_eq!(prompt.document_focus(), Some(UrlCardAction::Open), "kept");
        prompt.cover_document();
        assert!(prompt.take_document_focus(), "when it appears again");
        assert_eq!(
            prompt.document_focus(),
            Some(UrlCardAction::Dismiss),
            "from the start"
        );
        prompt.mark_painted_of(CardSurface::Document, start);
        prompt.hide_document();
        let later = start + OPEN_ARM_DELAY;
        assert_eq!(
            prompt.act_on(CardSurface::Document, UrlCardAction::Open, later),
            None,
            "hidden, it is not armed"
        );
        prompt.mark_painted_of(CardSurface::Document, later);
        assert!(prompt
            .act_on(
                CardSurface::Document,
                UrlCardAction::Open,
                later + OPEN_ARM_DELAY
            )
            .is_some());
    }

    #[test]
    fn arming_restarts_when_the_card_becomes_reviewable() {
        let start = Instant::now();
        let mut prompt = UrlPrompt::default();
        prompt.offer(url("https://a.example/"), UrlOrigin::Local, start);
        prompt.mark_painted(start);
        prompt.set_reviewable(false, start);
        let shown = start + Duration::from_secs(5);
        assert!(
            !prompt.card().unwrap().armed(shown),
            "not while unreviewable"
        );
        assert!(prompt.card().unwrap().settled(shown), "Copy still works");
        prompt.set_reviewable(true, shown);
        let card = prompt.card().unwrap();
        assert!(!card.armed(shown));
        assert!(!card.armed(shown + OPEN_ARM_DELAY - Duration::from_millis(1)));
        assert!(card.armed(shown + OPEN_ARM_DELAY));
        assert_eq!(prompt.act(UrlCardAction::Open, shown), None);
        // Staying reviewable does not restart it again.
        prompt.set_reviewable(true, shown + OPEN_ARM_DELAY);
        assert_eq!(
            prompt.act(UrlCardAction::Open, shown + OPEN_ARM_DELAY),
            Some(UrlEffect::Open(url("https://a.example/")))
        );
    }

    #[test]
    fn one_card_coalesced_and_rate_limited() {
        let start = Instant::now();
        let mut prompt = UrlPrompt::default();
        let a = url("https://a.example/");
        assert_eq!(
            prompt.offer(a.clone(), UrlOrigin::Local, start),
            Offer::Shown
        );
        let soon = start + Duration::from_millis(100);
        assert_eq!(
            prompt.offer(a.clone(), UrlOrigin::Local, soon),
            Offer::Coalesced
        );
        assert_eq!(
            prompt.offer(url("https://b.example/"), UrlOrigin::Local, soon),
            Offer::Refused
        );
        assert_eq!(prompt.card().unwrap().url, a);
        // After the window a new URL replaces the card and re-arms Open.
        let later = start + LOCAL_WINDOW;
        assert_eq!(
            prompt.offer(url("https://b.example/"), UrlOrigin::Local, later),
            Offer::Shown
        );
        assert!(!prompt.card().unwrap().armed(later + OPEN_ARM_DELAY));
        // A remote card names its server and uses the remote window.
        let remote = UrlOrigin::Remote("build-box".into());
        let r = later + REMOTE_WINDOW;
        assert_eq!(prompt.offer(a.clone(), remote.clone(), r), Offer::Shown);
        assert_eq!(prompt.card().unwrap().origin, remote);
    }

    #[test]
    fn open_arms_from_the_first_paint_not_from_the_offer() {
        let start = Instant::now();
        let mut prompt = UrlPrompt::default();
        prompt.offer(url("https://a.example/"), UrlOrigin::Local, start);
        // The card waited in a hidden tab: long after the offer it is still
        // unarmed because nobody has seen it.
        let seen = start + Duration::from_secs(30);
        assert_eq!(prompt.act(UrlCardAction::Open, seen), None);
        assert_eq!(prompt.card().unwrap().arming_left(seen), None);
        prompt.mark_painted(seen);
        // Later paints do not move the arming point.
        prompt.mark_painted(seen + Duration::from_millis(300));
        let early = seen + OPEN_ARM_DELAY - Duration::from_millis(1);
        assert!(prompt.card().unwrap().arming_left(early).is_some());
        assert_eq!(prompt.act(UrlCardAction::Open, early), None);
        assert_eq!(
            prompt.act(UrlCardAction::Open, seen + OPEN_ARM_DELAY),
            Some(UrlEffect::Open(url("https://a.example/")))
        );
    }

    #[test]
    fn a_document_card_has_its_own_origin_and_keyboard_focus_starts_on_dismiss() {
        let start = Instant::now();
        let mut prompt = UrlPrompt::default();
        assert_eq!(prompt.document_focus(), None);
        let remote = UrlOrigin::Remote("build-box".into());
        prompt.offer_document(url("https://example.com/docs"), remote.clone(), start);
        let card = prompt.card_of(CardSurface::Document).unwrap();
        assert_eq!(card.origin, remote, "a remote tab's card names its server");
        assert!(prompt.card().is_none(), "no terminal card appeared");
        assert_eq!(prompt.document_focus(), Some(UrlCardAction::Dismiss));
    }

    #[test]
    fn tab_and_shift_tab_cycle_the_actions_and_enter_on_open_waits_for_arming() {
        let start = Instant::now();
        let mut prompt = UrlPrompt::default();
        prompt.offer_document(url("https://example.com/"), UrlOrigin::Local, start);
        prompt.mark_painted_of(CardSurface::Document, start);
        let order = |prompt: &UrlPrompt| prompt.document_focus().unwrap();
        prompt.move_document_focus(false);
        assert_eq!(order(&prompt), UrlCardAction::Copy);
        prompt.move_document_focus(false);
        assert_eq!(order(&prompt), UrlCardAction::Open);
        prompt.move_document_focus(false);
        assert_eq!(order(&prompt), UrlCardAction::Dismiss, "wraps");
        prompt.move_document_focus(true);
        assert_eq!(order(&prompt), UrlCardAction::Open, "Shift+Tab goes back");
        // Enter on Open before the delay does nothing and keeps the card.
        assert_eq!(prompt.activate_document_focus(start), None);
        assert!(prompt.card_of(CardSurface::Document).is_some());
        // After it, Enter opens and removes the card.
        assert_eq!(
            prompt.activate_document_focus(start + OPEN_ARM_DELAY),
            Some(UrlEffect::Open(url("https://example.com/")))
        );
        assert!(prompt.card_of(CardSurface::Document).is_none());
        assert_eq!(prompt.document_focus(), None);
    }

    #[test]
    fn escape_dismisses_a_document_card_and_enter_on_dismiss_opens_nothing() {
        let start = Instant::now();
        let mut prompt = UrlPrompt::default();
        prompt.offer_document(url("https://example.com/"), UrlOrigin::Local, start);
        prompt.escape_document(start);
        assert!(prompt.card_of(CardSurface::Document).is_none());
        prompt.offer_document(url("https://example.com/"), UrlOrigin::Local, start);
        assert_eq!(
            prompt.activate_document_focus(start + OPEN_ARM_DELAY),
            None,
            "Dismiss opens nothing"
        );
        assert!(prompt.card_of(CardSurface::Document).is_none());
    }

    #[test]
    fn one_visible_card_per_pane_with_both_origins_pending() {
        let start = Instant::now();
        let mut prompt = UrlPrompt::default();
        // A terminal request arrives while the file view covers the terminal:
        // it stays pending and unarmed, because nothing paints it.
        assert_eq!(
            prompt.offer(url("https://terminal.example/"), UrlOrigin::Local, start),
            Offer::Shown
        );
        assert!(prompt.card().unwrap().painted_at.is_none());
        // The user activates two document links: the second replaces only the
        // document card and waits for its arming delay again.
        let later = start + Duration::from_secs(5);
        prompt.offer_document(url("https://one.example/"), UrlOrigin::Local, later);
        prompt.mark_painted_of(CardSurface::Document, later);
        assert!(prompt
            .card_of(CardSurface::Document)
            .unwrap()
            .armed(later + OPEN_ARM_DELAY));
        prompt.offer_document(
            url("https://two.example/"),
            UrlOrigin::Local,
            later + OPEN_ARM_DELAY,
        );
        let replaced = prompt.card_of(CardSurface::Document).unwrap();
        assert_eq!(replaced.url, url("https://two.example/"));
        assert!(replaced.painted_at.is_none(), "re-armed");
        assert_eq!(
            prompt.card().unwrap().url,
            url("https://terminal.example/"),
            "the terminal card is untouched"
        );
        assert_eq!(prompt.document_focus(), Some(UrlCardAction::Dismiss));
        // Closing the file view removes the document card and nothing else;
        // the terminal card is then painted and arms from that first paint.
        prompt.close_document();
        assert!(prompt.card_of(CardSurface::Document).is_none());
        let shown = later + Duration::from_secs(10);
        assert!(
            !prompt.card().unwrap().armed(shown),
            "not armed before seen"
        );
        prompt.mark_painted(shown);
        assert!(!prompt.card().unwrap().armed(shown));
        assert!(prompt.card().unwrap().armed(shown + OPEN_ARM_DELAY));
    }

    #[test]
    fn a_document_request_while_a_terminal_card_is_shown_leaves_it_unchanged() {
        let start = Instant::now();
        let mut prompt = UrlPrompt::default();
        prompt.offer(url("https://terminal.example/"), UrlOrigin::Local, start);
        prompt.mark_painted(start);
        prompt.offer_document(url("https://doc.example/"), UrlOrigin::Local, start);
        let armed_at = start + OPEN_ARM_DELAY;
        assert!(
            prompt.card().unwrap().armed(armed_at),
            "the terminal card keeps its arming"
        );
        prompt.close_document();
        assert_eq!(
            prompt.act(UrlCardAction::Open, armed_at),
            Some(UrlEffect::Open(url("https://terminal.example/")))
        );
    }

    #[test]
    fn terminal_origin_coalescing_and_refusal_are_unchanged_beside_a_document_card() {
        let start = Instant::now();
        let mut prompt = UrlPrompt::default();
        let a = url("https://a.example/");
        assert_eq!(
            prompt.offer(a.clone(), UrlOrigin::Local, start),
            Offer::Shown
        );
        prompt.offer_document(url("https://doc.example/"), UrlOrigin::Local, start);
        let soon = start + Duration::from_millis(100);
        assert_eq!(prompt.offer(a, UrlOrigin::Local, soon), Offer::Coalesced);
        assert_eq!(
            prompt.offer(url("https://b.example/"), UrlOrigin::Local, soon),
            Offer::Refused,
            "a document card does not reset the terminal window"
        );
    }

    #[test]
    fn document_requests_count_without_recording_a_url() {
        let mut pane = PaneUrlOpen::default();
        assert!(pane.offer_document(
            url("https://doc.example/secret"),
            UrlOrigin::Local,
            Instant::now()
        ));
        assert_eq!(pane.counts(), (1, 0));
    }

    #[test]
    fn requests_route_only_with_the_current_launch_token() {
        let start = Instant::now();
        let mut pane = PaneUrlOpen::default();
        // No launch yet: nothing is admitted.
        assert!(!pane.admit(
            &"0".repeat(32),
            url("https://a.example/"),
            UrlOrigin::Local,
            start
        ));
        let helper = Path::new("/opt/made/made-open");
        let _ = pane.launch_contribution(None, Some(helper), None, None, &AppWake::new());
        let first = pane.token.clone().unwrap();
        let foreign = UrlToken::generate().unwrap();
        assert!(!pane.admit(
            foreign.as_str(),
            url("https://a.example/"),
            UrlOrigin::Local,
            start
        ));
        assert!(pane.prompt().card().is_none());
        // A relaunch rotates the token: the earlier launch's children are stale.
        let _ = pane.launch_contribution(None, Some(helper), None, None, &AppWake::new());
        assert!(!pane.admit(
            first.as_str(),
            url("https://a.example/"),
            UrlOrigin::Local,
            start
        ));
        let current = pane.token.clone().unwrap();
        assert!(pane.admit(
            current.as_str(),
            url("https://a.example/"),
            UrlOrigin::Local,
            start
        ));
        assert_eq!(pane.counts(), (1, 3));
    }

    #[test]
    fn browser_is_set_only_with_a_helper_and_an_endpoint() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let paths = AppPaths {
            install_root: root.join("install"),
            resource_dir: root.join("install"),
            data_dir: root.join("data"),
            plugin_root: root.join("plugin"),
            plugin_dir: root.join("plugin").join("opencode-made"),
            shipped_plugins_dir: None,
            plugin_source: made_platform::PluginDirSource::DevelopmentRepository,
            opencode_config_path: root.join("config").join("cli.json"),
            log_dir: root.join("log"),
            temp_dir: root.join("temp"),
        };
        let helper = temp.path().join("made-open");
        let get = |c: &EnvContribution, key: &str| {
            c.set
                .iter()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.to_string_lossy().into_owned())
        };
        let mut pane = PaneUrlOpen::default();
        let set = pane.launch_contribution(
            Some(&paths),
            Some(&helper),
            Some(OsStr::new("lynx")),
            None,
            &AppWake::new(),
        );
        assert_eq!(
            get(&set, "BROWSER").as_deref(),
            Some(helper.to_str().unwrap())
        );
        assert_eq!(get(&set, "MADE_ORIGINAL_BROWSER").as_deref(), Some("lynx"));
        assert!(get(&set, "MADE_URL_SOCKET").is_some());
        assert!(get(&set, "MADE_URL_TOKEN").is_some());

        let mut missing = PaneUrlOpen::default();
        let unset = missing.launch_contribution(
            Some(&paths),
            None,
            Some(OsStr::new("lynx")),
            None,
            &AppWake::new(),
        );
        assert!(unset.set.is_empty(), "the user's BROWSER stays untouched");
        assert!(unset.strip.contains(&"MADE_URL_SOCKET"));
        assert!(unset.strip.contains(&"MADE_URL_TOKEN"));
        assert!(!unset.strip.contains(&"BROWSER"));

        // Without a helper, an inherited Made helper BROWSER (Made started
        // from a Made pane) would only fail: restore the original or drop it.
        let outer = OsStr::new("/outer/made-open");
        let restored = missing.launch_contribution(
            Some(&paths),
            None,
            Some(outer),
            Some(OsStr::new("lynx")),
            &AppWake::new(),
        );
        assert_eq!(get(&restored, "BROWSER").as_deref(), Some("lynx"));
        let dropped =
            missing.launch_contribution(Some(&paths), None, Some(outer), None, &AppWake::new());
        assert!(get(&dropped, "BROWSER").is_none());
        assert!(dropped.strip.contains(&"BROWSER"));
    }
}
