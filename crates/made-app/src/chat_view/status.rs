//! What the chat says about itself: that it connects, works, waits, is empty
//! or has ended.

use eframe::egui::{self, Id, Rect, Sense, Ui};
use made_chat::{Activity, ChatError, CommandKind, ItemState, Reason};
use made_platform::PlatformFamily;

use super::item::{paint_busy, Cx, INDENT};
use super::kit::{self, Button, Kind, Notice};
use super::{words, ChatIntent};
use crate::theme::{self, LineIcon};

const LINE: f32 = 26.0;

/// Draws the text of a conversation without messages into the middle of
/// `rect`.
pub(super) fn show_empty(
    ui: &mut Ui,
    rect: Rect,
    id: Id,
    agent: &str,
    branch: Option<&str>,
    cx: &mut Cx<'_>,
) {
    let words = match cx.conversation.activity() {
        Activity::Connecting => format!("Starting {agent}…"),
        Activity::Loading => "Loading the conversation…".to_owned(),
        Activity::Ended(error) => {
            let width = (rect.width() - 48.0).min(560.0);
            let place = Rect::from_center_size(
                rect.center(),
                egui::vec2(width, 180.0_f32.min(rect.height())),
            );
            let mut place = ui.new_child(egui::UiBuilder::new().max_rect(place));
            show_trouble(&mut place, id, agent, error, cx);
            return;
        }
        _ => {
            show_start(ui, rect, branch, cx);
            return;
        }
    };
    let color = theme::TEXT_SECONDARY;
    let galley = ui.painter().layout_no_wrap(words, kit::font(14.0), color);
    let at = rect.center() - galley.size() / 2.0;
    let mark = egui::pos2(at.x - 14.0, rect.center().y);
    ui.painter().galley(at, galley, color);
    paint_busy(ui, mark);
}

/// Where the agent will work, and what can be put into the first message.
fn show_start(ui: &Ui, rect: Rect, branch: Option<&str>, cx: &Cx<'_>) {
    const TILE: f32 = 52.0;
    let height = 172.0;
    // Little room goes to the words first.
    let tile = rect.height() > height;
    let height = if tile { height } else { height - TILE - 12.0 };
    let painter = ui.painter();
    let mut at = rect.center() - egui::vec2(0.0, height / 2.0);
    if tile {
        let slot =
            Rect::from_min_size(egui::pos2(at.x - TILE / 2.0, at.y), egui::Vec2::splat(TILE));
        let ground = kit::tint(theme::TEXT_SECONDARY);
        painter.rect_filled(slot, egui::CornerRadius::same(15), ground);
        kit::agent_mark(ui, slot.center(), 28.0, cx);
        at.y += TILE + 12.0;
    }
    let align = egui::Align2::CENTER_CENTER;
    let title = "What are we building?";
    let color = theme::TEXT_PRIMARY;
    painter.text(
        at + egui::vec2(0.0, 12.0),
        align,
        title,
        kit::bold(20.0),
        color,
    );
    at.y += 45.0;

    let name = kit::folder_name(cx.folder);
    let (first, second) = (theme::TEXT_SECONDARY, theme::TEXT_TERTIARY);
    let font = || kit::font(14.0);
    let folder = painter.layout_no_wrap(name.clone(), font(), first);
    let branch = branch.map(|branch| super::escape::one_line(branch, 80));
    let branch = branch.map(|branch| {
        let words = format!("\u{b7}  {branch}");
        painter.layout_no_wrap(words, font(), second)
    });
    let after = branch.as_ref().map_or(0.0, |it| it.size().x + 7.0);
    let width = 23.0 + folder.size().x + after;
    let mut left = egui::pos2((at.x - width / 2.0).max(rect.left() + 8.0), at.y);
    kit::file_icon(ui, left + egui::vec2(8.0, 0.0), 16.0, &format!("{name}/"));
    left.x += 23.0;
    let next = left.x + folder.size().x + 7.0;
    let up = folder.size().y / 2.0;
    painter.galley(left - egui::vec2(0.0, up), folder, first);
    if let Some(branch) = branch {
        painter.galley(egui::pos2(next, left.y - up), branch, second);
    }
    at.y += 36.0;

    // Only what this agent takes.
    let commands = cx.conversation.commands();
    let has = |kind| commands.iter().any(|command| command.kind == kind);
    let mut hints = vec![("@", "files")];
    match (has(CommandKind::Command), has(CommandKind::Skill)) {
        (true, true) => hints.push(("/", "commands and skills")),
        (true, false) => hints.push(("/", "commands")),
        (false, true) => hints.push(("/", "skills")),
        (false, false) => {}
    }
    if cx.conversation.capabilities().images.is_some() {
        let paste = if PlatformFamily::current() == PlatformFamily::MacOs {
            "\u{2318}V"
        } else {
            "Ctrl+V"
        };
        hints.push((paste, "images"));
    }
    let width = kit::keys_width(ui, &hints, 18.0);
    let left = egui::pos2(at.x - width / 2.0, at.y);
    kit::keys(ui, left, &hints, 18.0);
}

/// Draws the line between the conversation and the message field. It keeps
/// its place while it is empty, so that nothing moves when work begins.
pub(super) fn show_line(ui: &mut Ui, empty: bool, told: Option<(&str, bool)>, cx: &Cx<'_>) {
    let size = egui::vec2(ui.available_width(), LINE);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    let waits = !cx.conversation.requests().is_empty();
    let (words, busy) = match cx.conversation.activity() {
        _ if told.is_some() => told.unwrap_or_default(),
        // What is asked for says it.
        Activity::Working if waits => return,
        Activity::Working => ("Working…", true),
        Activity::Connecting if !empty => ("Connecting again…", true),
        Activity::Loading if !empty => ("Loading the conversation…", true),
        _ => return,
    };
    let mut left = egui::pos2(rect.left(), rect.center().y - 3.0);
    if busy {
        paint_busy(ui, left + egui::vec2(8.0, 0.0));
        left.x += INDENT;
    }
    let color = theme::TEXT_TERTIARY;
    let room = rect.right() - left.x;
    kit::text(ui, left, words, kit::font(12.5), color, room);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, words));
}

/// Why the conversation ended, and what the user can do.
pub(super) fn show_trouble(ui: &mut Ui, id: Id, agent: &str, error: &ChatError, cx: &mut Cx<'_>) {
    let trouble = words::trouble(agent, error);
    let (icon, tone) = match error.reason() {
        Reason::SignedOut => (LineIcon::Prompt, theme::INFO),
        Reason::TooOld { .. } | Reason::InUse | Reason::NotFound => {
            (LineIcon::Warning, theme::WARNING)
        }
        _ => (LineIcon::Plug, theme::ERROR),
    };
    let mut text = trouble.text.clone();
    let last = cx.conversation.items(None).back();
    if last.is_some_and(|item| item.state == ItemState::Interrupted)
        && matches!(error.reason(), Reason::Ended)
    {
        text.push_str(" The last answer is incomplete.");
    }
    let mut actions = Vec::new();
    if trouble.terminal {
        actions.push(("Open terminal", "terminal", ChatIntent::UseTerminal));
    }
    if let Some(again) = trouble.again {
        // Signing in comes first.
        actions.push((again, "again", ChatIntent::Reopen));
    }
    let buttons: Vec<_> = (0..actions.len())
        .map(|index| {
            let kind = if index == 0 { Kind::Soft } else { Kind::Ghost };
            Button::new(actions[index].0, kind)
        })
        .collect();
    let taken: f32 = buttons.iter().map(|button| button.width(ui) + 6.0).sum();
    let width = ui.available_width();
    // They go below the words where there is little room beside them.
    let beside = width - taken > 300.0;
    let right = if beside { taken + 7.0 } else { 0.0 };
    let detail = trouble.detail.filter(|detail| !detail.trim().is_empty());
    let notice = Notice {
        icon,
        tone,
        title: &trouble.title,
        text: text.trim(),
    };
    let top = ui.cursor().min;
    let ground = ui.painter().add(egui::Shape::Noop);
    ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
    let size = egui::vec2(width, notice.height(ui, width, right));
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    let words = format!("{}. {}", notice.title, notice.text);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &words));
    notice.paint(ui, rect, right);
    if let Some(detail) = detail {
        let margin = egui::Margin {
            left: Notice::INDENT as i8,
            right: 13,
            top: 0,
            bottom: 12,
        };
        egui::Frame::new().inner_margin(margin).show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt(id.with("detail"))
                .auto_shrink([false, true])
                .max_height(90.0)
                .show(ui, |ui| {
                    let detail = egui::RichText::new(detail)
                        .font(kit::mono(12.0))
                        .color(theme::TEXT_TERTIARY);
                    ui.add(egui::Label::new(detail).wrap().selectable(true));
                });
        });
    }
    let mut at = if beside {
        egui::pos2(rect.right() - 13.0 + 6.0 - taken, rect.center().y)
    } else {
        let size = egui::vec2(width, Button::HEIGHT + 12.0);
        let (row, _) = ui.allocate_exact_size(size, Sense::hover());
        egui::pos2(
            row.left() + Notice::INDENT,
            row.top() + Button::HEIGHT / 2.0,
        )
    };
    for (button, (_, part, intent)) in buttons.iter().zip(actions) {
        let size = egui::vec2(button.width(ui), Button::HEIGHT);
        let place = Rect::from_min_size(at - egui::vec2(0.0, size.y / 2.0), size);
        if button.press(ui, place, id.with(part), cx) {
            cx.intents.push(intent);
        }
        at.x += size.x + 6.0;
    }
    let card = Rect::from_min_max(top, egui::pos2(top.x + width, ui.cursor().top()));
    let fill = tone.gamma_multiply(0.07);
    let ground_shape = egui::Shape::rect_filled(card, egui::CornerRadius::same(12), fill);
    ui.painter().set(ground, ground_shape);
}
