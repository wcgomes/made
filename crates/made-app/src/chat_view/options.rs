//! Model, effort and mode beside the message field.

use eframe::egui::{
    self, Color32, CornerRadius, Id, Key, Margin, Rect, RectAlign, Sense, Stroke, Ui,
};
use made_chat::{AgentOption, OptionKind, OptionValue, ValueId};

use super::escape::{one_line, readable};
use super::item::{row_button, Cx};
use super::kit::{self, Button, Kind};
use super::models::{self, Models};
use super::request::note;
use super::{words, ChatIntent};
use crate::theme::{self, paint_line_icon, LineIcon};

/// Time before the confirmation takes an answer: the press that asked for it
/// is no answer.
const SEEN: f64 = 0.5;
const WIDTH: f32 = 328.0;
/// Most levels that stand beside each other.
const BESIDE: usize = 6;

/// A mode without approvals that the user chose and has not confirmed.
struct Asked {
    option: OptionKind,
    value: ValueId,
    since: f64,
}

#[derive(Default)]
pub(super) struct Options {
    asked: Option<Asked>,
    models: Models,
    /// A menu opened, and nothing of it was seen yet.
    fresh: bool,
}

/// The sign of a mode, and its color where it is not the one that asks.
fn mode_look(value: &OptionValue) -> (LineIcon, Option<Color32>) {
    let name = value.name.to_lowercase();
    if value.skips_approvals {
        (LineIcon::Bolt, Some(theme::WARNING))
    } else if name.contains("edit") {
        (LineIcon::Pen, Some(theme::INFO))
    } else if name.contains("plan") {
        (LineIcon::List, Some(theme::VIOLET))
    } else {
        (LineIcon::Shield, None)
    }
}

/// How high `value` is among `values`, of four.
fn level(value: &OptionValue, values: &[OptionValue]) -> usize {
    kit::effort_level(value.id.as_str())
        .or_else(|| kit::effort_level(&value.name))
        .unwrap_or_else(|| {
            let place = values.iter().position(|known| known.id == value.id);
            place.map_or(0, |at| ((at + 1) * 4).div_ceil(values.len().max(1)))
        })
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
            let (response, pressed) = trigger(ui, id, option, value, &label, &name, cx);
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
                .gap(8.0)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .frame(kit::menu_frame().inner_margin(Margin::same(6)))
                .show(|ui| {
                    let screen = ui.ctx().content_rect();
                    let width = match option.kind {
                        OptionKind::Model => models::WIDTH,
                        _ => WIDTH,
                    };
                    ui.set_width(width.min(screen.width() - 32.0));
                    ui.spacing_mut().item_spacing.y = 2.0;
                    let most = (response.rect.top() - screen.top() - 40.0).max(80.0);
                    self.show_menu(ui, popup, option, most, pressed, cx);
                });
            if option.kind == OptionKind::Model && self.models.gives_back() {
                ui.memory_mut(|memory| memory.request_focus(id));
            }
            if shown.is_none() {
                let ours = self.asked.as_ref();
                unasked |= ours.is_some_and(|asked| asked.option == option.kind);
            }
            if value.is_some_and(|value| value.skips_approvals) {
                ui.add_space(6.0);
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
        if option.kind != OptionKind::Model || !models::is_long(&option.values) {
            let (head, _) =
                ui.allocate_exact_size(egui::vec2(ui.available_width(), 27.0), Sense::hover());
            let at = egui::pos2(head.left() + 10.0, head.center().y + 1.0);
            let kind = words::option_name(option.kind);
            let color = theme::TEXT_TERTIARY;
            kit::text(ui, at, kind, kit::font(12.0), color, head.width());
        }
        if option.changes_default {
            ui.horizontal(|ui| {
                ui.add_space(10.0);
                let words = "Also changes the default for later conversations.";
                note(ui, words, theme::WARNING);
            });
        }
        if option.kind == OptionKind::Model {
            self.models.show(ui, id, option, most, opened, cx);
            return;
        }
        // The first look at a menu measures it only: nothing in it can have
        // the keyboard.
        let opened = opened || self.fresh;
        self.fresh = opened && ui.is_sizing_pass();
        if option.kind == OptionKind::Effort && option.values.len() <= BESIDE {
            show_levels(ui, id, option, opened, cx);
            return;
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
                    if value.skips_approvals
                        && index > 0
                        && !option.values[index - 1].skips_approvals
                    {
                        divide(ui);
                    }
                    if !show_value(ui, id, option.kind, value, current, cx) {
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
                    ui.spacing_mut().item_spacing = egui::vec2(6.0, 10.0);
                    let title = format!("Change to {}?", one_line(&value.name, 60));
                    let title = egui::RichText::new(title)
                        .font(kit::bold(15.0))
                        .color(theme::TEXT_PRIMARY);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 12.0;
                        let side = egui::Vec2::splat(34.0);
                        let (rect, _) = ui.allocate_exact_size(side, Sense::hover());
                        kit::tile(ui, rect, LineIcon::Bolt, theme::WARNING);
                        ui.add(egui::Label::new(title).wrap().selectable(false));
                    });
                    let words = "The agent then runs commands and changes files without asking \
                             you, until you change it back.";
                    note(ui, words, theme::TEXT_SECONDARY);
                    let open = cx.now - asked.since >= SEEN;
                    ui.horizontal(|ui| {
                        let run = Button::new("Run without asking", Kind::Danger);
                        let size = egui::vec2(run.width(ui), Button::HEIGHT);
                        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
                        let run_id = id.with("confirm");
                        let response = run.paint(ui, rect, run_id, open);
                        if open {
                            cx.stop(run_id);
                        }
                        let run = response.clicked() || kit::pressed(ui, &response, cx);
                        let cancel = Button::new("Cancel", Kind::Ghost);
                        let cancel_id = id.with("cancel");
                        let cancelled = cancel.show(ui, cancel_id, cx);
                        // The row that asked is gone, and the keyboard with it.
                        ui.memory_mut(|memory| {
                            if memory.focused().is_none() {
                                memory.request_focus(cancel_id);
                            }
                        });
                        if cancelled {
                            done = true;
                            ui.close();
                        } else if run && open {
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

fn divide(ui: &mut Ui) {
    let size = egui::vec2(ui.available_width(), 9.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let line = Stroke::new(1.0, kit::LINE);
    let across = rect.x_range().shrink(10.0);
    ui.painter().hline(across, rect.center().y, line);
}

/// The control that opens a menu.
fn trigger(
    ui: &mut Ui,
    id: Id,
    option: &AgentOption,
    value: Option<&OptionValue>,
    label: &str,
    name: &str,
    cx: &mut Cx<'_>,
) -> (egui::Response, bool) {
    const PAD: f32 = 9.0;
    const GAP: f32 = 7.0;
    let is_mode = matches!(option.kind, OptionKind::Mode | OptionKind::Permission);
    let (icon, tone) = value.map_or((LineIcon::Shield, None), mode_look);
    let tone = tone.filter(|_| is_mode);
    let color = tone.unwrap_or(theme::TEXT_SECONDARY);
    let mark = match option.kind {
        OptionKind::Effort => kit::BARS.x,
        _ => 15.0,
    };
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), kit::font(13.0), color);
    let words = galley.size();
    let size = egui::vec2(2.0 * PAD + mark + GAP + words.x + GAP + 13.0, 30.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let (response, pressed) = row_button(ui, rect, id, name, cx);
    let response = response.on_hover_text(name);
    let open = egui::Popup::is_id_open(ui.ctx(), id.with("menu"));
    let lit = response.hovered() || response.has_focus() || open;
    let radius = CornerRadius::same(9);
    let fill = match tone {
        Some(tone) => tone.gamma_multiply(if lit { 0.2 } else { 0.12 }),
        None if lit => kit::SOFT,
        None => Color32::TRANSPARENT,
    };
    ui.painter().rect_filled(rect, radius, fill);
    let center = rect.center().y;
    let mut left = rect.left() + PAD;
    let middle = egui::pos2(left + mark / 2.0, center);
    match option.kind {
        OptionKind::Model => {
            models::maker_mark(ui, middle, mark, value.and_then(|value| value.model.maker));
        }
        OptionKind::Effort => {
            let level = value.map_or(0, |value| level(value, &option.values));
            kit::bars(ui, egui::pos2(left, center), level, theme::ACCENT);
        }
        _ => paint_line_icon(ui.painter(), middle, mark, icon, color),
    }
    left += mark + GAP;
    let at = egui::pos2(left, center - words.y / 2.0);
    ui.painter().galley(at, galley, color);
    let at = egui::pos2(rect.right() - PAD - 6.5, center);
    let color = tone.unwrap_or(theme::TEXT_TERTIARY);
    paint_line_icon(ui.painter(), at, 13.0, LineIcon::ChevronDown, color);
    if response.has_focus() {
        theme::paint_inside_focus_ring(ui.painter(), rect, radius);
    }
    (response, pressed)
}

/// The levels of effort beside each other.
fn show_levels(ui: &mut Ui, id: Id, option: &AgentOption, opened: bool, cx: &mut Cx<'_>) {
    let size = egui::vec2(ui.available_width(), 60.0);
    let (whole, _) = ui.allocate_exact_size(size, Sense::hover());
    let whole = whole.shrink2(egui::vec2(4.0, 0.0));
    let ground = Color32::from_rgb(0x19, 0x1D, 0x23);
    ui.painter()
        .rect_filled(whole, CornerRadius::same(11), ground);
    let inner = whole.shrink(3.0);
    let width = inner.width() / option.values.len() as f32;
    let mut told = option.current_value();
    for (index, value) in option.values.iter().enumerate() {
        let current = option.current.as_ref() == Some(&value.id);
        let at = egui::pos2(inner.left() + index as f32 * width, inner.top());
        let rect = Rect::from_min_size(at, egui::vec2(width, inner.height()));
        let id = id.with(index);
        if opened && (current || (index == 0 && option.current.is_none())) {
            ui.memory_mut(|memory| memory.request_focus(id));
        }
        let response = ui.interact(rect, id, Sense::click());
        cx.stop(id);
        let lit = response.hovered() || response.has_focus();
        if lit {
            told = Some(value);
        }
        let radius = CornerRadius::same(9);
        if current {
            let fill = Color32::from_rgb(0x32, 0x3A, 0x46);
            ui.painter().rect_filled(rect, radius, fill);
        } else if lit {
            ui.painter().rect_filled(rect, radius, kit::SOFT);
        }
        let bars = egui::pos2(rect.center().x - kit::BARS.x / 2.0, rect.top() + 16.0);
        let color = if current {
            theme::ACCENT
        } else {
            theme::TEXT_SECONDARY
        };
        kit::bars(ui, bars, level(value, &option.values), color);
        let name = one_line(&value.name, 40);
        let (font, color) = if current {
            (kit::bold(12.5), theme::TEXT_PRIMARY)
        } else {
            (kit::font(12.5), theme::TEXT_TERTIARY)
        };
        let job = theme::ellipsized_job(name.as_str(), font, color, width - 4.0);
        let galley = ui.painter().layout_job(job);
        let at = egui::pos2(rect.center().x - galley.size().x / 2.0, rect.top() + 30.0);
        ui.painter().galley(at, galley, color);
        if response.has_focus() {
            theme::paint_inside_focus_ring(ui.painter(), rect, radius);
        }
        let role = egui::Role::RadioButton;
        response.widget_info(|| egui::WidgetInfo::selected(role, true, current, &name));
        if chosen(ui, &response) {
            if !current {
                cx.intents.push(ChatIntent::SetOption {
                    option: option.kind,
                    value: value.id.clone(),
                });
            }
            ui.close();
        }
    }
    let details = told.and_then(|value| value.description.as_ref());
    match details.filter(|text| !text.trim().is_empty()) {
        Some(details) => {
            egui::Frame::new()
                .inner_margin(Margin {
                    left: 10,
                    right: 10,
                    top: 7,
                    bottom: 7,
                })
                .show(ui, |ui| note(ui, &readable(details), theme::TEXT_TERTIARY));
        }
        None => ui.add_space(4.0),
    }
}

/// Whether a row of a menu was chosen. The key that opened the menu gives the
/// row its focus, no more.
pub(super) fn chosen(ui: &Ui, response: &egui::Response) -> bool {
    let pressed =
        |input: &egui::InputState| input.key_pressed(Key::Enter) || input.key_pressed(Key::Space);
    response.clicked_by(egui::PointerButton::Primary)
        || (response.has_focus() && !response.gained_focus() && ui.input(pressed))
}

fn show_value(
    ui: &mut Ui,
    id: Id,
    kind: OptionKind,
    value: &OptionValue,
    current: bool,
    cx: &mut Cx<'_>,
) -> bool {
    let width = ui.available_width();
    let room = width - 10.0 - 39.0 - 36.0;
    let name = one_line(&value.name, 80);
    let painter = ui.painter();
    let mut details = value
        .description
        .as_ref()
        .map_or(String::new(), |text| readable(text));
    let (color, below) = if value.skips_approvals {
        let words = "Runs commands without asking.";
        details = format!("{words} {details}").trim_end().to_owned();
        (theme::WARNING, theme::TEXT_SECONDARY)
    } else {
        (theme::TEXT_PRIMARY, theme::TEXT_TERTIARY)
    };
    let label = painter.layout(name.clone(), kit::font(14.0), color, room);
    let details_font = kit::font(12.5);
    let lower =
        (!details.is_empty()).then(|| painter.layout(details.clone(), details_font, below, room));
    let words = label.size().y + lower.as_ref().map_or(0.0, |lower| lower.size().y + 3.0);
    let height = (words + 18.0).max(44.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), Sense::hover());
    let response = ui.interact(rect, id, Sense::click());
    cx.stop(id);
    if response.gained_focus() {
        response.scroll_to_me(None);
    }
    let radius = CornerRadius::same(9);
    if current || response.hovered() || response.has_focus() {
        ui.painter().rect_filled(rect, radius, kit::MARKED);
    }
    let center = rect.center().y;
    let slot = Rect::from_center_size(
        egui::pos2(rect.left() + 24.0, center),
        egui::Vec2::splat(28.0),
    );
    if matches!(kind, OptionKind::Mode | OptionKind::Permission) {
        let (icon, tone) = mode_look(value);
        kit::tile(ui, slot, icon, tone.unwrap_or(theme::TEXT_SECONDARY));
    } else {
        let ground = kit::tint(theme::TEXT_SECONDARY);
        ui.painter()
            .rect_filled(slot, CornerRadius::same(8), ground);
        kit::agent_mark(ui, slot.center(), 16.0, cx);
    }
    if current {
        let at = egui::pos2(rect.right() - 18.0, center);
        paint_line_icon(ui.painter(), at, 16.0, LineIcon::Check, theme::ACCENT);
    }
    let at = egui::pos2(rect.left() + 49.0, center - words / 2.0);
    let next = at + egui::vec2(0.0, label.size().y + 3.0);
    ui.painter().galley(at, label, color);
    if let Some(lower) = lower {
        ui.painter().galley(next, lower, below);
    }
    if response.has_focus() {
        theme::paint_inside_focus_ring(ui.painter(), rect, radius);
    }
    let name = format!("{name}. {details}");
    let role = egui::Role::RadioButton;
    response.widget_info(|| egui::WidgetInfo::selected(role, true, current, &name));
    chosen(ui, &response)
}
