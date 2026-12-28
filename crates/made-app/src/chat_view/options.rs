//! Model, effort and mode beside the message field.

use eframe::egui::{
    self, CornerRadius, FontId, Id, Key, Margin, Rect, RectAlign, Sense, Stroke, Ui,
};
use made_chat::{AgentOption, OptionKind, OptionValue, ValueId};

use super::escape::{one_line, readable};
use super::item::{named, row_button, Cx};
use super::request::note;
use super::{words, ChatIntent};
use crate::theme::{self, IconGlyph};

/// Time before the confirmation takes an answer: the press that asked for it
/// is no answer.
const SEEN: f64 = 0.5;
const WIDTH: f32 = 300.0;

/// A mode without approvals that the user chose and has not confirmed.
struct Asked {
    option: OptionKind,
    value: ValueId,
    since: f64,
}

#[derive(Default)]
pub(super) struct Options {
    asked: Option<Asked>,
}

fn menu_id(field: Id, kind: OptionKind) -> Id {
    field.with(("option", words::option_name(kind)))
}

impl Options {
    /// Draws one control for each option into a row.
    pub(super) fn show(&mut self, ui: &mut Ui, field: Id, cx: &mut Cx<'_>) {
        let mut unasked = false;
        for option in cx.conversation.options() {
            if option.values.is_empty() {
                continue;
            }
            let id = menu_id(field, option.kind);
            let changing = option.changing().and_then(|changing| {
                let mut values = option.values.iter();
                values.find(|value| value.id == *changing)
            });
            let value = changing.or(option.current_value());
            let kind = words::option_name(option.kind);
            let label = value.map_or(kind.to_owned(), |value| one_line(&value.name, 26));
            let label = if changing.is_some() {
                format!("{label}…")
            } else {
                label
            };
            let name = format!("{kind}: {label}");
            let (response, pressed) = trigger(ui, id, &label, &name, cx);
            let open = pressed.then_some(egui::SetOpenCommand::Toggle);
            let popup = id.with("menu");
            if pressed {
                self.asked = None;
            }
            let shown = egui::Popup::menu(&response)
                .id(popup)
                .open_memory(open)
                .align(RectAlign::TOP_START)
                .align_alternatives(&[RectAlign::TOP_END, RectAlign::BOTTOM_START])
                .gap(6.0)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .frame(
                    egui::Frame::new()
                        .fill(theme::BG_CARD)
                        .stroke(Stroke::new(1.0, theme::BORDER_CONTROL))
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(Margin::same(6))
                        .shadow(theme::SHADOW_POPUP),
                )
                .show(|ui| {
                    let screen = ui.ctx().content_rect();
                    ui.set_width(WIDTH.min(screen.width() - 32.0));
                    ui.spacing_mut().item_spacing.y = 2.0;
                    let most = (response.rect.top() - screen.top() - 40.0).max(80.0);
                    self.show_menu(ui, popup, option, most, pressed, cx);
                });
            if shown.is_none() {
                let ours = self.asked.as_ref();
                unasked |= ours.is_some_and(|asked| asked.option == option.kind);
            }
            if value.is_some_and(|value| value.skips_approvals) {
                note(ui, "Runs without asking", theme::WARNING);
                ui.add_space(6.0);
            }
        }
        if unasked {
            self.asked = None;
        }
    }

    /// Says why the last change of an option did not happen.
    pub(super) fn show_refusals(&self, ui: &mut Ui, cx: &Cx<'_>) {
        for option in cx.conversation.options() {
            if let Some(error) = option.refused() {
                let kind = words::option_name(option.kind);
                let why = words::refusal(error);
                ui.add_space(4.0);
                let words = format!("{kind} not changed. {why}");
                note(ui, &words, theme::ERROR);
            }
        }
    }

    fn show_menu(
        &mut self,
        ui: &mut Ui,
        id: Id,
        option: &AgentOption,
        most: f32,
        opened: bool,
        cx: &mut Cx<'_>,
    ) {
        let asked = self.asked.take();
        if let Some(asked) = asked.filter(|asked| asked.option == option.kind) {
            if !self.confirm(ui, id, option, &asked, cx) {
                self.asked = Some(asked);
            }
            return;
        }
        ui.horizontal(|ui| {
            ui.add_space(8.0);
            note(ui, words::option_name(option.kind), theme::TEXT_TERTIARY);
        });
        if option.changes_default {
            ui.horizontal(|ui| {
                ui.add_space(8.0);
                let words = "Also changes the default for later conversations.";
                note(ui, words, theme::WARNING);
            });
        }
        ui.spacing_mut().scroll.kinetic.rubber_band = false;
        egui::ScrollArea::vertical()
            .max_height(most - 40.0)
            // The first frame of a menu has the room below the control only.
            .min_scrolled_height(most - 40.0)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                for (index, value) in option.values.iter().enumerate() {
                    let id = id.with(index);
                    let current = option.current.as_ref() == Some(&value.id);
                    if opened && (current || (index == 0 && option.current.is_none())) {
                        ui.memory_mut(|memory| memory.request_focus(id));
                    }
                    if !show_value(ui, id, value, current, cx) {
                        continue;
                    }
                    if current {
                        ui.close();
                    } else if value.skips_approvals {
                        self.asked = Some(Asked {
                            option: option.kind,
                            value: value.id.clone(),
                            since: cx.now,
                        });
                        ui.ctx().request_repaint();
                    } else {
                        cx.intents.push(ChatIntent::SetOption {
                            option: option.kind,
                            value: value.id.clone(),
                        });
                        ui.close();
                    }
                }
            });
    }

    /// Asks before commands run without asking. Returns whether it is done.
    fn confirm(
        &self,
        ui: &mut Ui,
        id: Id,
        option: &AgentOption,
        asked: &Asked,
        cx: &mut Cx<'_>,
    ) -> bool {
        let value = option.values.iter().find(|value| value.id == asked.value);
        let Some(value) = value else { return true };
        let mut done = false;
        egui::Frame::new()
            .inner_margin(Margin::same(8))
            .show(ui, |ui| {
                // The rows of a menu are justified; a sentence is not.
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
                    let font = FontId::proportional(15.0);
                    let title = format!("Change to {}?", one_line(&value.name, 60));
                    let title = egui::RichText::new(title)
                        .font(font)
                        .color(theme::TEXT_PRIMARY);
                    ui.add(egui::Label::new(title).wrap().selectable(false));
                    let words = "The agent then runs commands and changes files without asking \
                             you, until you change it back.";
                    note(ui, words, theme::TEXT_SECONDARY);
                    let open = cx.now - asked.since >= SEEN;
                    ui.horizontal(|ui| {
                        let gap = theme::BG_CARD;
                        let cancel = id.with("cancel");
                        let cancel = theme::secondary_action(ui, cancel, "Cancel", 28.0, true, gap);
                        let cancel = named(cancel, "Cancel", cx);
                        let run = id.with("confirm");
                        let label = "Run without asking";
                        let run = theme::secondary_action(ui, run, label, 28.0, open, gap);
                        let run = named(run, label, cx);
                        if cancel.activated {
                            done = true;
                            ui.close();
                        } else if run.activated && open {
                            cx.intents.push(ChatIntent::SetOption {
                                option: option.kind,
                                value: value.id.clone(),
                            });
                            done = true;
                            ui.close();
                        }
                    });
                    if !open {
                        let left = SEEN - (cx.now - asked.since) + 0.005;
                        let left = std::time::Duration::from_secs_f64(left.max(0.001));
                        ui.ctx().request_repaint_after(left);
                    }
                });
            });
        done
    }
}

/// The control that opens a menu.
fn trigger(
    ui: &mut Ui,
    id: Id,
    label: &str,
    name: &str,
    cx: &mut Cx<'_>,
) -> (egui::Response, bool) {
    let font = FontId::proportional(12.5);
    let color = theme::TEXT_TERTIARY;
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, color);
    let size = egui::vec2(galley.size().x + 30.0, 26.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let (response, pressed) = row_button(ui, rect, id, name, cx);
    let response = response.on_hover_text(name);
    let lit = response.hovered()
        || response.has_focus()
        || egui::Popup::is_id_open(ui.ctx(), id.with("menu"));
    let radius = CornerRadius::same(6);
    if lit {
        ui.painter().rect_filled(rect, radius, theme::BG_HOVER);
    }
    let color = if lit {
        theme::TEXT_PRIMARY
    } else {
        theme::TEXT_SECONDARY
    };
    let at = egui::pos2(rect.left() + 8.0, rect.center().y - galley.size().y / 2.0);
    ui.painter()
        .galley_with_override_text_color(at, galley, color);
    let slot = egui::pos2(rect.right() - 12.0, rect.center().y);
    let slot = Rect::from_center_size(slot, egui::Vec2::splat(12.0));
    let glyph = IconGlyph::ChevronDown;
    theme::paint_icon(ui.painter(), slot, glyph, theme::TEXT_TERTIARY);
    if response.has_focus() {
        theme::paint_inside_focus_ring(ui.painter(), rect, radius);
    }
    (response, pressed)
}

fn show_value(ui: &mut Ui, id: Id, value: &OptionValue, current: bool, cx: &mut Cx<'_>) -> bool {
    let width = ui.available_width();
    let room = width - 40.0;
    let font = FontId::proportional(13.0);
    let name = one_line(&value.name, 80);
    let painter = ui.painter();
    let label = painter.layout(name.clone(), font, theme::TEXT_PRIMARY, room);
    let mut details = value
        .description
        .as_ref()
        .map_or(String::new(), |text| readable(text));
    if value.skips_approvals {
        let words = "Runs commands without asking.";
        details = format!("{words} {details}").trim_end().to_owned();
    }
    let color = if value.skips_approvals {
        theme::WARNING
    } else {
        theme::TEXT_TERTIARY
    };
    let font = FontId::proportional(12.0);
    let below = (!details.is_empty()).then(|| painter.layout(details.clone(), font, color, room));
    let mut height = label.size().y + 10.0;
    if let Some(below) = &below {
        height += below.size().y + 1.0;
    }
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), Sense::hover());
    let response = ui.interact(rect, id, Sense::click());
    cx.stop(id);
    if response.gained_focus() {
        response.scroll_to_me(None);
    }
    let radius = CornerRadius::same(6);
    if response.hovered() || response.has_focus() {
        ui.painter().rect_filled(rect, radius, theme::BG_HOVER);
    }
    let first = rect.top() + 5.0 + label.size().y / 2.0;
    if current {
        let slot = egui::pos2(rect.left() + 14.0, first);
        let slot = Rect::from_center_size(slot, egui::Vec2::splat(14.0));
        theme::paint_icon(ui.painter(), slot, IconGlyph::Check, theme::ACCENT);
    }
    let at = egui::pos2(rect.left() + 28.0, rect.top() + 5.0);
    let next = at + egui::vec2(0.0, label.size().y + 1.0);
    ui.painter().galley(at, label, theme::TEXT_PRIMARY);
    if let Some(below) = below {
        ui.painter().galley(next, below, color);
    }
    if response.has_focus() {
        theme::paint_inside_focus_ring(ui.painter(), rect, radius);
    }
    let name = format!("{name}. {details}");
    let role = egui::Role::RadioButton;
    response.widget_info(|| egui::WidgetInfo::selected(role, true, current, &name));
    let pressed =
        |input: &egui::InputState| input.key_pressed(Key::Enter) || input.key_pressed(Key::Space);
    // The key that opened the menu gives the row its focus, no more.
    response.clicked_by(egui::PointerButton::Primary)
        || (response.has_focus() && !response.gained_focus() && ui.input(pressed))
}
