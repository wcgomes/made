//! What an agent tab draws for its modes: the conversation or the terminal
//! that ended in place of the live one, the switch, and the tab's questions.

use eframe::egui::{
    self, Align, CornerRadius, FontId, Rect, RichText, Sense, Stroke, StrokeKind, Ui, UiBuilder,
};

use super::{CardPlace, Content, Reply, TabCard, Workbench};
use crate::tab_mode::TabMode;
use crate::theme::{self, Layout};

const SCRIM: egui::Color32 = egui::Color32::from_rgba_unmultiplied_const(10, 11, 14, 150);
const MARGIN: f32 = 16.0;
const PADDING: f32 = 14.0;
const RADIUS: u8 = 10;
/// How long the new side takes to appear.
const FADE_SECONDS: f32 = 0.15;

/// The id of a control of the tab's cards, or of the switch as `switch`.
pub fn tab_mode_action_id(pane_id: &str, action: &str) -> egui::Id {
    egui::Id::unique(("made-tab-mode", pane_id.to_owned(), action.to_owned()))
}

impl Workbench {
    /// The content of an agent tab while that is not its live terminal.
    /// Whether it was drawn.
    pub(crate) fn other_content_ui(&mut self, ui: &mut Ui, body: Rect) -> bool {
        let content = self.content();
        if content == Content::Terminal {
            return false;
        }
        let mut child = ui.new_child(
            UiBuilder::new()
                .max_rect(body)
                .id_salt(("made-tab-content", self.pane_id())),
        );
        child.set_clip_rect(body.intersect(ui.clip_rect()));
        let live = match content {
            Content::Still => {
                if let Some(mut still) = self.modes.still.take() {
                    let _ = still.ui(
                        &mut child,
                        &self.platform,
                        &mut self.metrics,
                        self.diag.log_mut(),
                    );
                    self.modes.still = Some(still);
                }
                false
            }
            Content::Chat { live } => {
                self.show_conversation(&mut child, live);
                live
            }
            Content::Terminal => false,
        };
        if !live {
            // The old side can be read but takes nothing any more.
            let id = tab_mode_action_id(self.pane_id(), "cover");
            ui.interact(body, id, Sense::click_and_drag());
        }
        true
    }

    /// Let the new side appear after a switch, on top of what was drawn.
    pub(crate) fn switch_motion_ui(&mut self, ui: &Ui, body: Rect, radius: u8) {
        if self.modes.serial == 0 {
            return;
        }
        let settled = self.modes.is_settled();
        let id = tab_mode_action_id(self.pane_id(), "motion").with(self.modes.serial);
        let shown = ui.ctx().animate_bool_with_time(
            id,
            settled,
            crate::ui::motion_time(ui.ctx(), FADE_SECONDS),
        );
        if settled && shown < 1.0 {
            ui.painter().rect_filled(
                body,
                CornerRadius::same(radius),
                theme::BG_TERMINAL.gamma_multiply(1.0 - shown),
            );
        }
    }

    /// The button that switches between the terminal and the chat.
    pub(crate) fn mode_switch_ui(&mut self, ui: &mut Ui, rect: Rect) {
        let Some(switch) = self.mode_switch() else {
            return;
        };
        let (glyph, label) = match switch.to {
            TabMode::Chat => (theme::IconGlyph::Comment, "Switch to Chat User Interface"),
            TabMode::Terminal => (
                theme::IconGlyph::Terminal,
                "Switch to Terminal User Interface",
            ),
        };
        let mut button = ui.new_child(UiBuilder::new().max_rect(rect));
        let action = theme::icon_action_enabled(
            &mut button,
            tab_mode_action_id(self.pane_id(), "switch"),
            glyph,
            label,
            false,
            rect.height(),
            theme::BG_HEADER,
            switch.enabled,
        );
        if let Some(hint) = switch.hint {
            action
                .response
                .on_hover_text(hint.clone())
                .on_disabled_hover_text(hint);
        }
        if action.activated {
            self.note_chat_input(Vec::new(), Some(Reply::Toggle));
        }
    }

    /// The tab shows a conversation, also one that takes nothing any more.
    pub(crate) fn shows_conversation(&self) -> bool {
        matches!(self.content(), Content::Chat { .. })
    }

    /// A panel of the chat has the place of all of it.
    pub(crate) fn chat_is_filled(&self) -> bool {
        self.live_chat().is_some_and(|view| view.is_filled())
    }

    /// The message field of the chat on screen.
    pub(crate) fn chat_field(&self) -> Option<egui::Id> {
        self.live_chat().map(|view| view.field_id())
    }

    /// The control of the artifacts, left of the switch.
    pub(crate) fn artifacts_button_ui(&mut self, ui: &Ui, card: Rect) {
        let globe = self.browser_button_rect(card);
        let controls = self
            .mode_switch_rect(card)
            .or(self.desktop_button_rect(card, globe))
            .or(globe);
        let id = tab_mode_action_id(self.pane_id(), "artifacts");
        let Some(width) = self.live_chat().and_then(|view| view.artifacts_width(ui)) else {
            return;
        };
        let Some(beside) = controls else { return };
        let size = egui::vec2(width, beside.height());
        let at = egui::pos2(beside.left() - 2.0 - width, beside.top());
        if at.x > card.left() {
            self.show_artifacts(ui, Rect::from_min_size(at, size), id);
        }
    }

    /// Something else has the place of the card, which takes the keyboard again
    /// when it returns.
    pub(crate) fn forget_tab_card(&self, ui: &Ui) {
        let shown_id = tab_mode_action_id(self.pane_id(), "card");
        ui.data_mut(|data| data.remove::<String>(shown_id));
    }

    /// The question, failure or state of the tab over its content.
    pub(crate) fn tab_card_ui(&mut self, ui: &mut Ui, body: Rect, layout: &Layout) {
        let shown_id = tab_mode_action_id(self.pane_id(), "card");
        let Some(card) = self.tab_card() else {
            self.forget_tab_card(ui);
            return;
        };
        let new = ui.data_mut(|data| {
            let shown = data.get_temp_mut_or_default::<String>(shown_id);
            let new = *shown != card.title;
            shown.clone_from(&card.title);
            new
        });
        if let Some(reply) = card_ui(ui, body, layout, &card, self.pane_id(), new) {
            self.note_chat_input(Vec::new(), Some(reply));
        }
    }
}

fn reply_name(reply: Reply) -> &'static str {
    match reply {
        Reply::StopAndSwitch => "stop-and-switch",
        Reply::SwitchWhenDone => "switch-when-done",
        Reply::Switch => "agree",
        Reply::Stay => "stay",
        Reply::Trust => "trust",
        Reply::NotNow => "not-now",
        Reply::UseTerminal => "use-terminal",
        Reply::UseChat => "use-chat",
        Reply::TryAgain => "try-again",
        Reply::ShowTerminal => "show-terminal",
        Reply::CancelWaiting => "cancel-waiting",
        Reply::CloseTab => "close-tab",
        Reply::KeepOpen => "keep-open",
        Reply::Toggle => "switch",
    }
}

fn card_ui(
    ui: &mut Ui,
    body: Rect,
    layout: &Layout,
    card: &TabCard,
    pane_id: &str,
    new: bool,
) -> Option<Reply> {
    let dialog = card.place == CardPlace::Dialog;
    if dialog {
        let id = tab_mode_action_id(pane_id, "scrim");
        ui.interact(body, id, Sense::click_and_drag());
        ui.painter()
            .rect_filled(body, CornerRadius::same(layout.card_radius), SCRIM);
    }
    let width = (body.width() - 2.0 * MARGIN).clamp(120.0, 440.0);
    let inner_width = width - 2.0 * PADDING;
    let title = ui.painter().layout(
        card.title.clone(),
        FontId::proportional(13.0),
        theme::TEXT_PRIMARY,
        inner_width,
    );
    let lines: Vec<_> = card
        .lines
        .iter()
        .map(|line| {
            ui.painter().layout(
                line.clone(),
                FontId::proportional(11.5),
                theme::TEXT_SECONDARY,
                inner_width,
            )
        })
        .collect();
    let gap = layout.gap;
    let button = layout.button_height.max(24.0);
    // Side by side where all of them fit, else one under the other.
    let buttons: f32 = card
        .actions
        .iter()
        .map(|(_, label)| {
            let font = FontId::proportional(12.0);
            let text = ui
                .painter()
                .layout_no_wrap((*label).to_owned(), font, theme::TEXT_PRIMARY);
            text.size().x + 28.0 + gap
        })
        .sum();
    let in_row = buttons <= inner_width;
    let rows = if in_row { 1 } else { card.actions.len() };
    let foot = rows as f32 * (button + gap);
    let text_height =
        title.size().y + lines.iter().map(|line| line.size().y + gap).sum::<f32>() + gap;
    let height = (text_height + foot + 2.0 * PADDING).min(body.height() - 2.0 * gap);
    let size = egui::vec2(width, height.max(button + 2.0 * PADDING));
    let rect = if card.place == CardPlace::Foot {
        let left = body.center().x - width * 0.5;
        Rect::from_min_size(egui::pos2(left, body.bottom() - MARGIN - size.y), size)
    } else {
        Rect::from_center_size(body.center(), size)
    };
    ui.interact(
        rect,
        tab_mode_action_id(pane_id, "surface"),
        Sense::click_and_drag(),
    );
    let radius = CornerRadius::same(RADIUS);
    let painter = ui.painter().with_clip_rect(ui.clip_rect().intersect(body));
    painter.add(theme::SHADOW_FLOAT.as_shape(rect, radius));
    painter.rect(
        rect,
        radius,
        theme::BG_CARD,
        Stroke::new(1.0, theme::BORDER),
        StrokeKind::Inside,
    );
    let inner = rect.shrink(PADDING);
    let text = Rect::from_min_max(
        inner.min,
        egui::pos2(inner.right(), (inner.bottom() - foot).max(inner.top())),
    );
    let mut content = ui.new_child(
        UiBuilder::new()
            .id_salt(("made-tab-card", pane_id))
            .max_rect(text)
            .layout(egui::Layout::top_down(Align::Min)),
    );
    content.set_clip_rect(text.expand(2.0).intersect(body));
    content.spacing_mut().item_spacing = egui::vec2(gap, gap);
    egui::ScrollArea::vertical()
        .id_salt("lines")
        .max_height(text.height())
        .show(&mut content, |ui| {
            ui.label(
                RichText::new(&card.title)
                    .font(FontId::proportional(13.0))
                    .color(theme::TEXT_PRIMARY),
            );
            for line in &card.lines {
                ui.add(
                    egui::Label::new(
                        RichText::new(line)
                            .font(FontId::proportional(11.5))
                            .color(theme::TEXT_SECONDARY),
                    )
                    .wrap(),
                );
            }
        });

    let ids: Vec<_> = card
        .actions
        .iter()
        .map(|(reply, _)| tab_mode_action_id(pane_id, reply_name(*reply)))
        .collect();
    let ctx = ui.ctx().clone();
    // A dialog owns the keyboard. A page takes it once, and a card below the
    // content leaves it where it is.
    let focused = ctx.memory(egui::Memory::focused);
    let outside = focused.is_none_or(|focused| !ids.contains(&focused));
    if outside && (dialog || (new && card.place == CardPlace::Page)) {
        if let Some(first) = ids.first() {
            ctx.memory_mut(|memory| memory.request_focus(*first));
        }
    }
    let mut chosen = None;
    let row = Rect::from_min_max(
        egui::pos2(inner.left(), inner.bottom() - foot + gap),
        inner.max,
    );
    let mut foot_ui = ui.new_child(UiBuilder::new().max_rect(row).layout(if in_row {
        egui::Layout::right_to_left(Align::Center)
    } else {
        egui::Layout::top_down(Align::Max)
    }));
    foot_ui.spacing_mut().item_spacing = egui::vec2(gap, gap);
    for (index, ((reply, label), id)) in card.actions.iter().zip(&ids).enumerate() {
        let height = layout.button_height;
        let gap = theme::BG_CARD;
        let action = if index == 0 {
            theme::primary_action(&mut foot_ui, *id, label, height, true, gap)
        } else {
            theme::secondary_action(&mut foot_ui, *id, label, height, true, gap)
        };
        if action.activated {
            chosen = Some(*reply);
        }
    }
    if dialog && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
    {
        chosen = card.actions.last().map(|(reply, _)| *reply);
    }
    chosen
}
