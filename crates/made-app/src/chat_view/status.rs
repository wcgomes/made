//! What the chat says about itself: that it connects, works, waits, is empty
//! or has ended.

use eframe::egui::{self, FontId, Id, Rect, Sense, Ui};
use made_chat::{Activity, ChatError};

use super::item::{named, paint_busy, Cx, INDENT};
use super::request::note;
use super::{words, ChatIntent};
use crate::theme;

const LINE: f32 = 26.0;

/// Draws the text of a conversation without messages into the middle of
/// `rect`.
pub(super) fn show_empty(ui: &mut Ui, rect: Rect, id: Id, agent: &str, cx: &mut Cx<'_>) {
    let font = FontId::proportional(theme::HERO_SIZE);
    let words = match cx.conversation.activity() {
        Activity::Connecting => format!("Starting {agent}…"),
        Activity::Loading => "Loading the conversation…".to_owned(),
        Activity::Ended(error) => {
            let width = (rect.width() - 48.0).min(460.0);
            let place = Rect::from_center_size(
                rect.center(),
                egui::vec2(width, 180.0_f32.min(rect.height())),
            );
            let mut place = ui.new_child(egui::UiBuilder::new().max_rect(place));
            show_trouble(&mut place, id, agent, error, cx);
            return;
        }
        _ => {
            let at = rect.center() - egui::vec2(0.0, 12.0);
            let align = egui::Align2::CENTER_CENTER;
            let title = format!("What should {agent} do?");
            let color = theme::TEXT_PRIMARY;
            ui.painter().text(at, align, title, font, color);
            let hint = "Type @ to refer to a file, / for commands.";
            let font = FontId::proportional(13.0);
            let at = at + egui::vec2(0.0, 28.0);
            let color = theme::TEXT_TERTIARY;
            ui.painter().text(at, align, hint, font, color);
            return;
        }
    };
    let font = FontId::proportional(14.0);
    let color = theme::TEXT_SECONDARY;
    let galley = ui.painter().layout_no_wrap(words, font, color);
    let at = rect.center() - galley.size() / 2.0;
    let mark = egui::pos2(at.x - 14.0, rect.center().y);
    ui.painter().galley(at, galley, color);
    paint_busy(ui, mark);
}

/// Draws the line between the conversation and the message field. It keeps
/// its place while it is empty, so that nothing moves when work begins.
pub(super) fn show_line(ui: &mut Ui, empty: bool, words: Option<&str>, cx: &Cx<'_>) {
    let size = egui::vec2(ui.available_width(), LINE);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    let waits = !cx.conversation.requests().is_empty();
    let (words, busy) = match cx.conversation.activity() {
        _ if words.is_some() => (words.unwrap_or_default(), false),
        Activity::Working if waits => ("Waiting for your answer", false),
        Activity::Working => ("Working…", true),
        Activity::Connecting if !empty => ("Connecting again…", true),
        Activity::Loading if !empty => ("Loading the conversation…", true),
        _ => return,
    };
    let mut left = rect.left();
    let center = rect.center().y - 2.0;
    if busy {
        paint_busy(ui, egui::pos2(left + 8.0, center));
        left += INDENT;
    }
    let font = FontId::proportional(12.5);
    let color = theme::TEXT_TERTIARY;
    let room = rect.right() - left;
    theme::paint_ellipsized_centered(ui.painter(), left, center, words, font, color, room);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, words));
}

/// Why the conversation ended, and what the user can do.
pub(super) fn show_trouble(ui: &mut Ui, id: Id, agent: &str, error: &ChatError, cx: &mut Cx<'_>) {
    let trouble = words::trouble(agent, error);
    ui.spacing_mut().item_spacing = egui::vec2(8.0, 6.0);
    let font = FontId::proportional(15.0);
    let title = egui::RichText::new(&trouble.title)
        .font(font)
        .color(theme::TEXT_PRIMARY);
    ui.add(egui::Label::new(title).wrap().selectable(false));
    if !trouble.text.is_empty() {
        note(ui, &trouble.text, theme::TEXT_SECONDARY);
    }
    if let Some(detail) = trouble.detail.filter(|detail| !detail.trim().is_empty()) {
        egui::ScrollArea::vertical()
            .id_salt(id.with("detail"))
            .auto_shrink([false, true])
            .max_height(90.0)
            .show(ui, |ui| {
                let font = FontId::monospace(12.0);
                let detail = egui::RichText::new(detail)
                    .font(font)
                    .color(theme::TEXT_TERTIARY);
                ui.add(egui::Label::new(detail).wrap().selectable(true));
            });
    }
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        let gap = theme::BG_CARD;
        if let Some(again) = trouble.again {
            let action = theme::secondary_action(ui, id.with("again"), again, 28.0, true, gap);
            if named(action, again, cx).activated {
                cx.intents.push(ChatIntent::Reopen);
            }
        }
        if trouble.terminal {
            let label = "Use terminal";
            let action = theme::secondary_action(ui, id.with("terminal"), label, 28.0, true, gap);
            if named(action, label, cx).activated {
                cx.intents.push(ChatIntent::UseTerminal);
            }
        }
    });
    ui.add_space(6.0);
}
