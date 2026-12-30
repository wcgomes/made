//! Model, effort and mode beside the message field.

use eframe::egui::{
    self, Color32, CornerRadius, Id, Key, Margin, Rect, RectAlign, Sense, Stroke, Ui,
};
use made_chat::{AgentOption, Maker, OptionKind, OptionValue, ValueId};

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
/// Height of a level of effort, and the least room beside its name.
const LEVEL: f32 = 26.0;
const ASIDE: f32 = 5.0;
/// Room for the word before the levels.
const EFFORT: f32 = 56.0;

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
    /// The keyboard chose an effort, and goes back to its control.
    left: bool,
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

/// What an option is or changes to, and the words for that.
fn shown(option: &AgentOption, most: usize) -> (Option<&OptionValue>, String) {
    let changing = option.changing().and_then(|changing| {
        let mut values = option.values.iter();
        values.find(|value| value.id == *changing)
    });
    let value = changing.or(option.current_value());
    let kind = words::option_name(option.kind);
    let label = value.map_or(kind.to_owned(), |value| one_line(&value.name, most));
    let more = if changing.is_some() { "…" } else { "" };
    (value, format!("{label}{more}"))
}

fn menu_id(field: Id, kind: OptionKind) -> Id {
    field.with(("option", words::option_name(kind)))
}

impl Options {
    /// Draws the controls of the options into a row: one for the model with its
    /// effort, and one for each other. `after` is what comes behind them.
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        field: Id,
        after: f32,
        compact: bool,
        cx: &mut Cx<'_>,
    ) {
        let mut unasked = false;
        let is_model = |option: &AgentOption| {
            !option.values.is_empty()
                && matches!(option.kind, OptionKind::Model | OptionKind::Effort)
        };
        // Keep the model next to attachments and the main actions. Other
        // selectors can wrap when they cannot share the remaining room.
        let mut has_model = compact && cx.conversation.options().iter().any(is_model);
        if has_model {
            self.show_model(ui, field, 0.0, cx);
        }
        for option in cx.conversation.options() {
            if option.values.is_empty() {
                continue;
            }
            if matches!(option.kind, OptionKind::Model | OptionKind::Effort) {
                if !std::mem::replace(&mut has_model, true) {
                    let is_mode = |option: &&AgentOption| {
                        let of_model = [OptionKind::Model, OptionKind::Effort];
                        !option.values.is_empty() && !of_model.contains(&option.kind)
                    };
                    let modes = cx.conversation.options().iter().filter(is_mode);
                    let modes: f32 = modes
                        .map(|option| {
                            let words = width(ui, &shown(option, 26).1);
                            around(ui) + MARK + words + ui.spacing().item_spacing.x
                        })
                        .sum();
                    self.show_model(ui, field, modes + after, cx);
                }
                continue;
            }
            let id = menu_id(field, option.kind);
            let (value, label) = shown(option, 26);
            let kind = words::option_name(option.kind);
            let mut name = format!("{kind}: {label}");
            if value.is_some_and(|value| value.skips_approvals) {
                name.push_str(". Runs without asking");
            }
            let look = Look::Mode(value.map_or((LineIcon::Shield, None), mode_look));
            let (response, pressed) = trigger(ui, id, look, [&label, ""], 0.0, &name, cx);
            if pressed {
                self.asked = None;
            }
            let menu = open_menu(&response, id, pressed, WIDTH, |ui, popup, most| {
                self.show_menu(ui, popup, option, most, pressed, cx);
            });
            if !menu {
                let ours = self.asked.as_ref();
                unasked |= ours.is_some_and(|asked| asked.option == option.kind);
            }
        }
        if unasked {
            self.asked = None;
        }
    }

    /// Draws the control of the model and its effort, of which an agent may
    /// have only one. `after` is what follows it in the row.
    fn show_model(&mut self, ui: &mut Ui, field: Id, after: f32, cx: &mut Cx<'_>) {
        let options = cx.conversation.options();
        let of = |kind| {
            let mut options = options.iter();
            options.find(|option| option.kind == kind && !option.values.is_empty())
        };
        let (model, effort) = (of(OptionKind::Model), of(OptionKind::Effort));
        let id = menu_id(field, OptionKind::Model);
        let mut parts = [String::new(), String::new()];
        let mut names = Vec::new();
        let mut look = Look::Plain;
        for (option, part) in [model, effort].into_iter().zip(&mut parts) {
            let Some(option) = option else { continue };
            let (value, label) = shown(option, 40);
            names.push(format!("{}: {label}", words::option_name(option.kind)));
            if option.kind == OptionKind::Model {
                look = Look::Maker(value.and_then(|value| value.model.maker));
            }
            *part = label;
        }
        let [model_name, effort_name] = &parts;
        let label = if model.is_some() {
            [model_name.as_str(), effort_name]
        } else {
            [words::option_name(OptionKind::Effort), effort_name.as_str()]
        };
        let (response, pressed) = trigger(ui, id, look, label, after, &names.join(", "), cx);
        let width = if model.is_some() {
            models::WIDTH
        } else {
            WIDTH
        };
        open_menu(&response, id, pressed, width, |ui, popup, most| {
            // The first look at a menu measures it only: nothing in it can
            // have the keyboard.
            let opened = pressed || self.fresh;
            self.fresh = opened && ui.is_sizing_pass();
            let mut most = most;
            if let Some(model) = model {
                if model.changes_default {
                    warn_of_default(ui);
                }
                if let Some(effort) = effort {
                    most -= Levels::of(ui, effort).height() + 18.0;
                }
                self.models.show(ui, popup, model, most, pressed, cx);
            }
            if let Some(effort) = effort {
                if model.is_some() {
                    divide(ui);
                }
                if effort.changes_default && model.is_none_or(|model| !model.changes_default) {
                    warn_of_default(ui);
                }
                let takes = opened && model.is_none();
                self.left = show_levels(ui, popup.with("effort"), effort, takes, cx);
            }
        });
        if self.models.gives_back() || std::mem::take(&mut self.left) {
            ui.memory_mut(|memory| memory.request_focus(id));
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
        let (head, _) =
            ui.allocate_exact_size(egui::vec2(ui.available_width(), 27.0), Sense::hover());
        let at = egui::pos2(head.left() + 10.0, head.center().y + 1.0);
        let kind = words::option_name(option.kind);
        let color = theme::TEXT_TERTIARY;
        kit::text(ui, at, kind, kit::font(12.0), color, head.width());
        if option.changes_default {
            warn_of_default(ui);
        }
        // The first look at a menu measures it only: nothing in it can have
        // the keyboard.
        let opened = opened || self.fresh;
        self.fresh = opened && ui.is_sizing_pass();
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

fn warn_of_default(ui: &mut Ui) {
    ui.horizontal(|ui| {
        ui.add_space(10.0);
        let words = "Also changes the default for later conversations.";
        note(ui, words, theme::WARNING);
    });
}

/// Shows the menu of a control while it is open. `show` gets its identifier
/// and the room that it has. Returns whether it is open.
fn open_menu(
    control: &egui::Response,
    id: Id,
    pressed: bool,
    width: f32,
    show: impl FnOnce(&mut Ui, Id, f32),
) -> bool {
    let popup = id.with("menu");
    let screen = control.ctx.content_rect();
    let width = width.min(screen.width() - 32.0);
    // With its frame it keeps off the edge of the window.
    let left = control.rect.left().min(screen.right() - width - 22.0);
    let shown = egui::Popup::menu(control)
        .id(popup)
        .open_memory(pressed.then_some(egui::SetOpenCommand::Toggle))
        .anchor(control.rect.with_min_x(left))
        .align(RectAlign::TOP_START)
        .align_alternatives(&[RectAlign::TOP_END, RectAlign::BOTTOM_START])
        .gap(8.0)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .frame(kit::menu_frame().inner_margin(Margin::same(6)))
        .show(|ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing.y = 2.0;
            let most = (control.rect.top() - screen.top() - 40.0).max(80.0);
            show(ui, popup, most);
        });
    shown.is_some()
}

/// What stands before the words of a control.
enum Look {
    Plain,
    Maker(Option<Maker>),
    /// Its sign, and its color where it has one.
    Mode((LineIcon, Option<Color32>)),
}

/// In a row less wide than this the controls have no arrow.
const ARROWS: f32 = 330.0;
const ARROW: f32 = 13.0;
const PAD: f32 = 9.0;
const GAP: f32 = 7.0;
/// The sign before them, with its gap.
const MARK: f32 = SIGN + GAP;
const SIGN: f32 = 15.0;
/// Least room for a long name.
const LEAST: f32 = 40.0;

fn has_arrows(ui: &Ui) -> bool {
    ui.max_rect().width() >= ARROWS
}

/// What a control has around its words: its edges and its arrow.
fn around(ui: &Ui) -> f32 {
    let arrow = if has_arrows(ui) { GAP + ARROW } else { 0.0 };
    2.0 * PAD + arrow
}

/// The width of the words of a control.
fn width(ui: &Ui, words: &str) -> f32 {
    let color = theme::TEXT_SECONDARY;
    let words = ui
        .painter()
        .layout_no_wrap(words.to_owned(), kit::font(13.0), color);
    words.size().x
}

/// The control that opens a menu, with a second word of less weight where
/// there is one. A long name leaves room in the row for what comes `after`.
fn trigger(
    ui: &mut Ui,
    id: Id,
    look: Look,
    [label, more]: [&str; 2],
    after: f32,
    name: &str,
    cx: &mut Cx<'_>,
) -> (egui::Response, bool) {
    let tone = match look {
        Look::Mode((_, tone)) => tone,
        _ => None,
    };
    let color = tone.unwrap_or(theme::TEXT_SECONDARY);
    let mark = match look {
        Look::Plain => 0.0,
        _ => MARK,
    };
    let around = around(ui) + mark;
    let more = if more.is_empty() {
        String::new()
    } else {
        format!(" \u{b7} {more}")
    };
    let quiet = theme::TEXT_TERTIARY;
    let lay = |words: String| ui.painter().layout_no_wrap(words, kit::font(13.0), quiet);
    let mut more = lay(more);
    let row = ui.max_rect();
    let least = width(ui, label).min(LEAST);
    let beside = row.right() - ui.cursor().left() - after - around - 1.0;
    let mut room = beside - more.size().x;
    if room < least {
        // The second word is in the name of the control and in its menu.
        if beside >= least {
            more = lay(String::new());
            room = beside;
        } else {
            // They go into a row of their own.
            room = (row.width() - around - more.size().x).max(40.0);
        }
    }
    let job = theme::ellipsized_job(label, kit::font(13.0), color, room);
    let words = ui.painter().layout_job(job);
    let size = egui::vec2(around + words.size().x + more.size().x, 30.0);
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
    let left = rect.left() + PAD;
    let middle = egui::pos2(left + SIGN / 2.0, center);
    match look {
        Look::Plain => {}
        Look::Maker(maker) => models::maker_mark(ui, middle, SIGN, maker),
        Look::Mode((icon, _)) => paint_line_icon(ui.painter(), middle, SIGN, icon, color),
    }
    let mut at = egui::pos2(left + mark, center - words.size().y / 2.0);
    let next = at.x + words.size().x;
    ui.painter().galley(at, words, color);
    at.x = next;
    ui.painter().galley(at, more, quiet);
    if has_arrows(ui) {
        let at = egui::pos2(rect.right() - PAD - ARROW / 2.0, center);
        let color = tone.unwrap_or(quiet);
        paint_line_icon(ui.painter(), at, ARROW, LineIcon::ChevronDown, color);
    }
    if response.has_focus() {
        theme::paint_inside_focus_ring(ui.painter(), rect, radius);
    }
    (response, pressed)
}

/// Where the levels of effort stand: in one line where their names fit, with
/// the word for them before or above it, or in several that are all full.
struct Levels {
    above: bool,
    /// The widths of each line.
    lines: Vec<Vec<f32>>,
}

impl Levels {
    fn of(ui: &Ui, option: &AgentOption) -> Self {
        let color = theme::TEXT_PRIMARY;
        let names = option.values.iter().map(|value| {
            let name = one_line(&value.name, 40);
            // The one in use is bold.
            let words = ui.painter().layout_no_wrap(name, kit::bold(12.5), color);
            words.size().x + 2.0 * ASIDE
        });
        let names: Vec<f32> = names.collect();
        let whole = ui.available_width() - 14.0;
        let sum = |names: &[f32]| names.iter().sum::<f32>();
        let above = sum(&names) > whole - EFFORT;
        let room = if above { whole } else { whole - EFFORT };
        let count = names.len().max(1);
        let split = |lines: usize| names.chunks(count.div_ceil(lines));
        let fits = |lines: &usize| split(*lines).all(|line| sum(line) <= room);
        let lines = (1..count).find(fits).unwrap_or(count);
        let fill = |line: &[f32]| {
            let more = (room - sum(line)) / line.len() as f32;
            line.iter().map(|name| (name + more).min(room)).collect()
        };
        let lines = split(lines).map(fill).collect();
        Self { above, lines }
    }

    fn height(&self) -> f32 {
        let word = if self.above { LEVEL } else { 0.0 };
        word + self.lines.len() as f32 * LEVEL + 6.0
    }

    /// The place of each, from the left top of the first.
    fn places(&self) -> impl Iterator<Item = Rect> + '_ {
        self.lines.iter().enumerate().flat_map(|(line, widths)| {
            let mut left = 0.0;
            widths.iter().map(move |width| {
                let at = egui::pos2(left, line as f32 * LEVEL);
                left += width;
                Rect::from_min_size(at, egui::vec2(*width, LEVEL))
            })
        })
    }
}

/// The levels of effort beside each other. Returns whether the keyboard chose
/// one.
fn show_levels(ui: &mut Ui, id: Id, option: &AgentOption, opened: bool, cx: &mut Cx<'_>) -> bool {
    let levels = Levels::of(ui, option);
    let size = egui::vec2(ui.available_width(), levels.height());
    let (whole, _) = ui.allocate_exact_size(size, Sense::hover());
    let kind = words::option_name(option.kind);
    let at = egui::pos2(whole.left() + 10.0, whole.top() + 3.0 + LEVEL / 2.0);
    let color = theme::TEXT_TERTIARY;
    kit::text(ui, at, kind, kit::font(12.5), color, EFFORT - 10.0);
    let whole = if levels.above {
        whole.with_min_y(whole.top() + LEVEL)
    } else {
        whole.with_min_x(whole.left() + EFFORT)
    };
    let whole = whole.with_min_x(whole.left() + 4.0);
    let whole = whole.with_max_x(whole.right() - 4.0);
    let ground = Color32::from_rgb(0x19, 0x1D, 0x23);
    ui.painter()
        .rect_filled(whole, CornerRadius::same(9), ground);
    let inner = whole.shrink(3.0);
    let mut by_key = false;
    for (index, (value, place)) in option.values.iter().zip(levels.places()).enumerate() {
        let current = option.current.as_ref() == Some(&value.id);
        let rect = place.translate(inner.min.to_vec2());
        let id = id.with(index);
        if opened && (current || (index == 0 && option.current.is_none())) {
            ui.memory_mut(|memory| memory.request_focus(id));
        }
        let response = ui.interact(rect, id, Sense::click());
        cx.stop(id);
        let lit = response.hovered() || response.has_focus();
        let radius = CornerRadius::same(7);
        if current {
            let fill = Color32::from_rgb(0x32, 0x3A, 0x46);
            ui.painter().rect_filled(rect, radius, fill);
        } else if lit {
            ui.painter().rect_filled(rect, radius, kit::SOFT);
        }
        let name = one_line(&value.name, 40);
        let (font, color) = match (current, lit) {
            (true, _) => (kit::bold(12.5), theme::ACCENT),
            (false, true) => (kit::font(12.5), theme::TEXT_PRIMARY),
            (false, false) => (kit::font(12.5), theme::TEXT_SECONDARY),
        };
        let job = theme::ellipsized_job(name.as_str(), font, color, rect.width() - 4.0);
        let galley = ui.painter().layout_job(job);
        let at = rect.center() - galley.size() / 2.0;
        let cut = galley.elided;
        ui.painter().galley(at, galley, color);
        if response.has_focus() {
            theme::paint_inside_focus_ring(ui.painter(), rect, radius);
        }
        let details = value.description.as_ref();
        let details = details.map_or(String::new(), |text| readable(text));
        let details = details.trim();
        let role = egui::Role::RadioButton;
        response.widget_info(|| {
            let name = format!("{kind}: {name}. {details}");
            let name = name.trim_end_matches([' ', '.']);
            egui::WidgetInfo::selected(role, true, current, name)
        });
        if chosen(ui, &response) {
            if !current {
                cx.intents.push(ChatIntent::SetOption {
                    option: option.kind,
                    value: value.id.clone(),
                });
            }
            by_key = !ui.input(|input| input.pointer.any_click());
            ui.close();
        }
        let told = match (cut, details.is_empty()) {
            (true, false) => format!("{name}\n{details}"),
            (true, true) => name,
            (false, _) => details.to_owned(),
        };
        if !told.is_empty() {
            if response.has_focus() && theme::focus_visible(ui.ctx()) {
                response.show_tooltip_text(told);
            } else {
                response.on_hover_text(told);
            }
        }
    }
    by_key
}

/// Whether a row of a menu was chosen. The key that opened the menu gives the
/// row its focus, no more.
pub(super) fn chosen(ui: &Ui, response: &egui::Response) -> bool {
    let pressed =
        |input: &egui::InputState| input.key_pressed(Key::Enter) || input.key_pressed(Key::Space);
    response.clicked_by(egui::PointerButton::Primary)
        || (response.has_focus() && !response.gained_focus() && ui.input(pressed))
}

fn show_value(ui: &mut Ui, id: Id, value: &OptionValue, current: bool, cx: &mut Cx<'_>) -> bool {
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
    let (icon, tone) = mode_look(value);
    kit::tile(ui, slot, icon, tone.unwrap_or(theme::TEXT_SECONDARY));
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
