//! How the details of the context and of the usage open beside the message: the
//! pointer rests on the control, or a press keeps them open. Only the latter
//! are a popup for egui: those of the pointer take no key from the chat.

use std::time::Duration;

use eframe::egui::{self, Id, Rect, Response};

use super::tasks::{AWAY, REST};

/// The open details of one control.
struct Card {
    popup: Id,
    /// The user pressed for it: it stays without the pointer.
    pinned: bool,
    rect: Rect,
    /// Since when the pointer is elsewhere.
    away: Option<f64>,
}

/// Which of the details are open. They give way to each other.
#[derive(Default)]
pub(super) struct Meters {
    card: Option<Card>,
    /// The control under the pointer and since when, or `None` when it is not
    /// to open before the pointer comes again.
    over: Option<(Id, Option<f64>)>,
}

impl Meters {
    /// Whether the details `popup` of `control` are to be drawn now.
    pub(super) fn opens(&mut self, control: &Response, popup: Id, pressed: bool, now: f64) -> bool {
        let ctx = &control.ctx;
        let mut card = self.card.take_if(|card| card.popup == popup);
        let is_gone = |card: &Card| match card.pinned {
            true => !egui::Popup::is_id_open(ctx, popup),
            // A menu was opened, or Escape was pressed for something else too.
            false => {
                egui::Popup::is_any_open(ctx)
                    || ctx.input(|input| input.key_pressed(egui::Key::Escape))
            }
        };
        if card.as_ref().is_some_and(is_gone) {
            self.over = Some((popup, None));
            card = None;
        }
        let rests = self.rests(control, popup, now);
        let new = |pinned| Card {
            popup,
            pinned,
            rect: Rect::NOTHING,
            away: None,
        };
        let closes = match &mut card {
            Some(card) if pressed => std::mem::replace(&mut card.pinned, true),
            Some(card) => card.leaves(control, now),
            None => {
                card = (pressed || rests).then(|| new(pressed));
                false
            }
        };
        if closes {
            if pressed {
                self.over = Some((popup, None));
            }
            egui::Popup::close_id(ctx, popup);
            ctx.request_repaint();
            return false;
        }
        let Some(card) = card else { return false };
        if card.pinned {
            egui::Popup::open_id(ctx, popup);
        }
        self.card = Some(card);
        true
    }

    /// `popup` as [`Self::opens`] said: open or not.
    pub(super) fn hold<'a>(&self, popup: egui::Popup<'a>, open: bool) -> egui::Popup<'a> {
        let popup = popup.close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
        if open && self.card.as_ref().is_some_and(|card| card.pinned) {
            popup.open_memory(None)
        } else {
            popup.open(open)
        }
    }

    /// The details were drawn at `rect`.
    pub(super) fn drew(&mut self, ctx: &egui::Context, rect: Rect, pressed: bool) {
        let Some(card) = &mut self.card else { return };
        card.rect = rect;
        if pressed {
            // The press that opened it was outside of it.
            egui::Popup::open_id(ctx, card.popup);
            ctx.request_repaint();
        }
    }

    /// Whether the pointer has rested on the control for long enough.
    fn rests(&mut self, control: &Response, popup: Id, now: f64) -> bool {
        let ctx = &control.ctx;
        if !control.contains_pointer() {
            self.over.take_if(|(over, _)| *over == popup);
            return false;
        }
        // The other details give way, a menu and what a press keeps do not.
        let free = !egui::Popup::is_any_open(ctx);
        if control.clicked() || ctx.input(|input| input.pointer.any_down()) {
            self.over = Some((popup, None));
            return false;
        }
        let since = match self.over {
            Some((over, since)) if over == popup => since,
            _ => Some(now),
        };
        self.over = Some((popup, since));
        let Some(since) = since.filter(|_| free) else {
            return false;
        };
        let left = REST - (now - since);
        if left > 0.0 {
            ctx.request_repaint_after(Duration::from_secs_f64(left + 0.005));
        }
        left <= 0.0
    }
}

impl Card {
    /// Whether it closes because the pointer went elsewhere.
    fn leaves(&mut self, control: &Response, now: f64) -> bool {
        let ctx = &control.ctx;
        let at = ctx.input(|input| input.pointer.hover_pos());
        // The way from the control to the details belongs to both.
        let way = control.rect.expand2(egui::vec2(0.0, 12.0));
        let near = [way, self.rect.expand(4.0)];
        if self.pinned || at.is_some_and(|at| near.iter().any(|place| place.contains(at))) {
            self.away = None;
            return false;
        }
        let left = AWAY - (now - *self.away.get_or_insert(now));
        if left > 0.0 {
            ctx.request_repaint_after(Duration::from_secs_f64(left + 0.005));
        }
        left <= 0.0
    }
}
