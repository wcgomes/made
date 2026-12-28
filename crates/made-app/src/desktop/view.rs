//! The control over the terminal that turns the tool on for a conversation,
//! and the card that says why it cannot work yet.

use eframe::egui::{
    self, Align, CornerRadius, FontId, Key, Rect, RichText, Sense, Stroke, StrokeKind, Ui,
    UiBuilder,
};

use super::{Desktops, Status};
use crate::browser::{TabId, BUTTON_INSET, BUTTON_SIDE, DOT_RADIUS};
use crate::sanitize::sanitize_display;
use crate::theme::{self, Layout};
use crate::tui::TerminalTarget;
use crate::workbench::Workbench;

/// Between this control and the browser's.
const BUTTON_GAP: f32 = 2.0;
const MAX_APPLICATION: usize = 40;
const CARD_WIDTH: f32 = 420.0;
const CARD_MARGIN: f32 = 16.0;
const CARD_PADDING: f32 = 16.0;
const CARD_GAP: f32 = 10.0;
const CARD_BUTTON: f32 = 24.0;
const TITLE_SIZE: f32 = 15.0;
const TEXT_SIZE: f32 = 12.5;
const OPEN_SETTINGS: &str = "Open settings";
const LEAVE_OFF: &str = "Leave off";
const TURN_OFF: &str = "Turn off";
const CLOSE: &str = "Close";

/// UI state of one tab's control.
#[derive(Default)]
pub(crate) struct DesktopView {
    /// The user turned it on, and what the system says is not known yet.
    pending: bool,
    card: bool,
    /// The card opened because the user has just turned it on.
    just_on: bool,
    /// The card still has to take the keyboard.
    focus: bool,
    /// Also from another field: the user went to this terminal.
    take: bool,
}

impl DesktopView {
    pub(crate) fn take_keyboard(&mut self) {
        self.take = true;
    }
}

impl Status {
    fn needs_attention(&self) -> bool {
        matches!(self, Self::NeedsPermission | Self::Unavailable(_))
    }

    fn label(&self) -> String {
        match self {
            Self::Off => "Agent Desktop (off)".to_owned(),
            Self::On => "Agent Desktop (on)".to_owned(),
            Self::InUse { application } => {
                let label = "Agent Desktop (in use by the agent)";
                let name = application
                    .as_deref()
                    .map(|name| sanitize_display(name, MAX_APPLICATION))
                    .filter(|name| !name.trim().is_empty());
                name.map_or_else(|| label.to_owned(), |name| format!("{label}: {name}"))
            }
            Self::NeedsPermission => "Agent Desktop (needs permission)".to_owned(),
            Self::Unavailable(_) => "Agent Desktop (not available)".to_owned(),
        }
    }
}

/// What the card says and offers.
struct Card {
    title: &'static str,
    texts: Vec<String>,
    /// The one that changes something, and the one that Escape stands for.
    buttons: [(&'static str, Choice); 2],
}

#[derive(Clone, Copy)]
enum Choice {
    OpenSettings,
    TurnOff,
    Close,
}

impl Card {
    fn of(status: &Status, just_on: bool) -> Option<Self> {
        match status {
            Status::NeedsPermission => Some(Self {
                title: "Allow Made to control applications?",
                texts: vec![
                    "The system needs your permission for it, given to Made. It is called \
                     Accessibility, or Device Control and Data Access from macOS 27 on. The \
                     agent of this conversation can then read and operate the applications on \
                     your screen."
                        .to_owned(),
                    "Every program in Made's terminals can then control applications too, also \
                     while Agent Desktop is off."
                        .to_owned(),
                    "If the list already shows Made as on, as can happen after an update, remove \
                     Made from it and add it again."
                        .to_owned(),
                ],
                buttons: [
                    (OPEN_SETTINGS, Choice::OpenSettings),
                    (if just_on { LEAVE_OFF } else { TURN_OFF }, Choice::TurnOff),
                ],
            }),
            Status::Unavailable(reason) => Some(Self {
                title: "Agent Desktop cannot work here",
                texts: vec![reason.clone()],
                buttons: [(TURN_OFF, Choice::TurnOff), (CLOSE, Choice::Close)],
            }),
            _ => None,
        }
    }
}

impl Workbench {
    pub(crate) fn desktop_id(&self, part: &str) -> egui::Id {
        egui::Id::unique(("made-desktop", self.pane_id(), part.to_owned()))
    }

    fn desktops(&self) -> Option<(&Desktops, TabId)> {
        self.browser().desktop()
    }

    /// Where the control goes on a terminal card: beside the `browser` icon,
    /// or in its place while that one is hidden. A plain shell has it only
    /// while an agent's conversation is known in it.
    pub(crate) fn desktop_button_rect(&self, card: Rect, browser: Option<Rect>) -> Option<Rect> {
        let shown = self.desktops().is_some()
            && !self.is_remote()
            && card.width() > 120.0
            && (self.terminal_target() != TerminalTarget::Shell
                || !self.displayed_conversations().is_empty());
        shown.then(|| {
            let right = browser.map_or(card.right() - BUTTON_INSET, |it| it.left() - BUTTON_GAP);
            Rect::from_min_size(
                egui::pos2(right - BUTTON_SIDE, card.top() + BUTTON_INSET),
                egui::Vec2::splat(BUTTON_SIDE),
            )
        })
    }

    fn desktop_status(&self) -> Status {
        self.desktops().map_or(Status::Off, |(desktops, tab)| {
            desktops.status(tab, || self.agent_answers())
        })
    }

    fn switch_desktop(&self, on: bool) {
        if let Some((desktops, tab)) = self.desktops() {
            desktops.switch(tab, on);
        }
    }

    /// The control. A dot says that it is on, which pulses while the agent uses
    /// it, and a mark that something prevents its use.
    pub(crate) fn desktop_button_ui(&mut self, ui: &mut Ui, rect: Rect) {
        let status = self.desktop_status();
        let mut button = ui.new_child(UiBuilder::new().max_rect(rect));
        let action = theme::computer_action(
            &mut button,
            self.desktop_id("switch"),
            &status.label(),
            status != Status::Off,
            BUTTON_SIDE,
            theme::BG_HEADER,
        );
        let mark = rect.right_top() + egui::vec2(-4.0, 4.0);
        let dot = match &status {
            Status::Off => None,
            Status::On => Some(theme::ACCENT),
            Status::InUse { .. } => Some(crate::ui::busy_dot_color(ui)),
            Status::NeedsPermission | Status::Unavailable(_) => {
                let points = [(0.0, -4.0), (4.0, 3.0), (-4.0, 3.0)];
                let points = points.map(|(x, y)| mark + egui::vec2(x, y)).to_vec();
                let mark = egui::Shape::convex_polygon(points, theme::WARNING, Stroke::NONE);
                ui.painter().add(mark);
                None
            }
        };
        if let Some(color) = dot {
            ui.painter().circle_filled(mark, DOT_RADIUS, color);
        }
        if action.activated {
            if status.needs_attention() {
                self.open_desktop_card(false);
            } else {
                let on = status == Status::Off;
                self.switch_desktop(on);
                self.desktop_view.pending = on;
            }
            ui.ctx().request_repaint();
        }
    }

    pub(crate) fn desktop_card_open(&self) -> bool {
        self.desktop_view.card
    }

    /// The card has the tab, unless the tab asks something of its own.
    pub(crate) fn desktop_card_on_top(&self) -> bool {
        self.desktop_card_open() && !self.tab_asks()
    }

    /// Whether no other field has the keyboard than the card, or `also`.
    fn desktop_card_may_focus(&self, ctx: &egui::Context, also: &[Option<egui::Id>]) -> bool {
        let Some(focused) = ctx.memory(|memory| memory.focused()) else {
            return true;
        };
        let mut own = [OPEN_SETTINGS, LEAVE_OFF, TURN_OFF, CLOSE].into_iter();
        own.any(|button| self.desktop_id(button) == focused) || also.contains(&Some(focused))
    }

    fn open_desktop_card(&mut self, just_on: bool) {
        self.desktop_view = DesktopView {
            just_on,
            pending: false,
            card: true,
            focus: true,
            take: false,
        };
    }

    /// The card over a terminal's `body`, while it has something to say.
    pub(crate) fn desktop_card_ui(&mut self, ui: &mut Ui, body: Rect, layout: &Layout) {
        if self.desktop_view.pending {
            let checked = self
                .desktops()
                .is_none_or(|(desktops, _)| desktops.is_checked());
            if checked {
                self.open_desktop_card(true);
            }
        }
        if !self.desktop_view.card {
            return;
        }
        let Some(card) = Card::of(&self.desktop_status(), self.desktop_view.just_on) else {
            // It works, or the tab shows another conversation.
            self.close_desktop_card(ui.ctx());
            return;
        };
        let Some(choice) = self.paint_desktop_card(ui, body, layout, &card) else {
            return;
        };
        self.close_desktop_card(ui.ctx());
        match choice {
            Choice::OpenSettings => {
                let opened = self
                    .desktops()
                    .is_some_and(|(desktops, _)| desktops.open_settings().is_ok());
                if !opened {
                    self.set_notice("The system's settings could not be opened.");
                }
            }
            Choice::TurnOff => self.switch_desktop(false),
            Choice::Close => {}
        }
        ui.ctx().request_repaint();
    }

    /// The terminal gets the keyboard back, unless the user took it elsewhere.
    fn close_desktop_card(&mut self, ctx: &egui::Context) {
        self.desktop_view = DesktopView::default();
        if self.desktop_card_may_focus(ctx, &[]) {
            self.request_terminal_focus(ctx);
        }
    }

    fn paint_desktop_card(
        &mut self,
        ui: &mut Ui,
        body: Rect,
        layout: &Layout,
        card: &Card,
    ) -> Option<Choice> {
        // The terminal leaves the pointer alone here, as `terminal_card` asks.
        ui.interact(body, self.desktop_id("scrim"), Sense::click_and_drag());
        let corners = CornerRadius::same(layout.card_radius);
        ui.painter()
            .rect_filled(body, corners, crate::ui::URL_DIALOG_SCRIM);
        let width = (body.width() - 2.0 * CARD_MARGIN).clamp(0.0, CARD_WIDTH);
        let room = width - 2.0 * CARD_PADDING;
        let height = |text: &str, size: f32| {
            let font = FontId::proportional(size);
            let text = text.to_owned();
            ui.painter()
                .layout(text, font, theme::TEXT_PRIMARY, room)
                .size()
                .y
        };
        let texts: f32 = card.texts.iter().map(|it| height(it, TEXT_SIZE)).sum();
        let wanted = 2.0 * CARD_PADDING
            + height(card.title, TITLE_SIZE)
            + texts
            + CARD_GAP * (card.texts.len() + 1) as f32
            + CARD_BUTTON;
        let size = egui::vec2(width, wanted.min(body.height() - 2.0 * CARD_MARGIN));
        let rect = Rect::from_center_size(body.center(), size);
        let radius = CornerRadius::same(10);
        let painter = ui.painter().with_clip_rect(ui.clip_rect().intersect(body));
        painter.add(theme::SHADOW_FLOAT.as_shape(rect, radius));
        let border = Stroke::new(1.0, theme::BORDER);
        painter.rect(rect, radius, theme::BG_CARD, border, StrokeKind::Inside);

        let inner = rect.shrink(CARD_PADDING);
        let edge = inner.bottom() - CARD_BUTTON;
        let above = Rect::from_min_max(inner.min, egui::pos2(inner.right(), edge - CARD_GAP));
        let mut content = ui.new_child(
            UiBuilder::new()
                .id_salt("made-desktop-card")
                .max_rect(above)
                .layout(egui::Layout::top_down(Align::Min)),
        );
        egui::ScrollArea::vertical()
            .id_salt(self.desktop_id("text"))
            .auto_shrink([false, false])
            .show(&mut content, |ui| {
                ui.spacing_mut().item_spacing.y = CARD_GAP;
                let title = RichText::new(card.title).size(TITLE_SIZE);
                ui.label(title.color(theme::TEXT_PRIMARY));
                for text in &card.texts {
                    let text = RichText::new(text).size(TEXT_SIZE);
                    ui.label(text.color(theme::TEXT_SECONDARY));
                }
            });
        let below = Rect::from_min_max(egui::pos2(inner.left(), edge), inner.max);
        let mut row = ui.new_child(
            UiBuilder::new()
                .id_salt("made-desktop-card-buttons")
                .max_rect(below)
                .layout(egui::Layout::left_to_right(Align::Center)),
        );
        let mut chosen = None;
        let mut focused = None;
        for (index, (label, choice)) in card.buttons.into_iter().enumerate() {
            let id = self.desktop_id(label);
            let button =
                theme::secondary_action(&mut row, id, label, CARD_BUTTON, true, theme::BG_CARD);
            button
                .response
                .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
            if button.activated {
                chosen = Some(choice);
            }
            if button.response.has_focus() {
                focused = Some(index);
            }
            // Escape is an answer here, and does not only drop the focus. Tab
            // goes to the other button, not to the terminal behind the card.
            let filter = egui::EventFilter {
                escape: true,
                tab: true,
                ..Default::default()
            };
            row.memory_mut(|memory| memory.set_focus_lock_filter(id, filter));
        }
        let (_, safe) = card.buttons[1];
        let opens = std::mem::take(&mut self.desktop_view.focus);
        let take = std::mem::take(&mut self.desktop_view.take);
        let pressed = |key| ui.input(|input| input.key_pressed(key));
        let next = match focused {
            Some(_) if pressed(Key::Escape) => {
                chosen = Some(safe);
                None
            }
            Some(index) if pressed(Key::Tab) => Some(1 - index),
            Some(_) => None,
            // Never the terminal behind the card, which takes the keyboard
            // whenever nothing has it, as after a click. The harmless button:
            // the user may be typing.
            None => {
                let terminal = self.terminal.as_ref().and_then(|it| it.focus_id());
                let control = opens.then(|| self.desktop_id("switch"));
                let also = [terminal, control, self.chat_field()];
                (take || self.desktop_card_may_focus(ui.ctx(), &also)).then_some(1)
            }
        };
        if let Some(index) = next {
            let id = self.desktop_id(card.buttons[index].0);
            row.memory_mut(|memory| memory.request_focus(id));
        }
        chosen
    }
}
