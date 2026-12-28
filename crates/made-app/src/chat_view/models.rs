//! The list of models: groups by provider, a filter for a long one, and the
//! marks of those who make and sell them.

use std::borrow::Cow;
use std::ops::Range;
use std::sync::{Arc, OnceLock};

use eframe::egui::{
    self, Color32, CornerRadius, EventFilter, Id, Key, Margin, Modifiers, Pos2, Rect, Sense,
    Stroke, StrokeKind, TextFormat, Ui, Vec2,
};
use made_chat::{
    AgentOption, Maker, OptionKind, OptionValue, Price, Provider, ProviderId, ValueId,
};

use super::composer::{typed_part, HINT};
use super::escape::{one_line, readable};
use super::item::Cx;
use super::options::chosen;
use super::{kit, ChatIntent};
use crate::theme::{self, paint_line_icon, LineIcon};

pub(super) const WIDTH: f32 = 372.0;
/// More models than this have a filter.
const SHORT: usize = 10;
/// Most of a long list that shows at once.
const LIST: f32 = 380.0;
const GAP: f32 = 1.0;
const HEAD: f32 = 26.0;
const ROW: f32 = 32.0;
const NOTE: f32 = 31.0;
const FILTER: f32 = 40.0;
/// Where the name of a model begins in its row.
const NAME: f32 = 36.0;
const PAD: f32 = 10.0;
/// Room for the sign of the model in use, which every row leaves free.
const SIGN: f32 = 25.0;
/// Between two columns of a row.
const APART: f32 = 10.0;
/// A description with less room than this is left out.
const LEAST: f32 = 48.0;
/// Rows that a page key moves by.
const PAGE: usize = 10;

pub(super) fn is_long(values: &[OptionValue]) -> bool {
    values.len() > SHORT
}

enum What {
    /// A provider, from the model at this place of the list, and how many of
    /// its models show.
    Provider { of: usize, count: usize },
    /// The model at this place of the list.
    Model(usize),
}

/// A line of the list, from the top of all of them.
struct Line {
    top: f32,
    height: f32,
    what: What,
}

/// What the lines depend on besides the models.
#[derive(PartialEq)]
struct MadeFor {
    query: String,
    current: Option<ValueId>,
}

/// The open list.
#[derive(Default)]
pub(super) struct Models {
    query: String,
    lines: Vec<Line>,
    /// What `lines` was made of.
    values: Vec<OptionValue>,
    made_for: Option<MadeFor>,
    /// How wide the column of the prices is.
    prices: f32,
    /// The line that the keyboard is on while it writes into the filter.
    marked: usize,
    reveal: Reveal,
    offset: f32,
    /// How high the menu was last.
    shown: f32,
    /// An input method holds letters that are not in the filter yet.
    composing: bool,
    /// It opened, and nothing of it was seen yet.
    fresh: bool,
    /// The keyboard closed the list.
    left: bool,
}

#[derive(Default, PartialEq)]
enum Reveal {
    #[default]
    No,
    /// Moves no more than needed.
    Marked,
    /// The list opened: from its top, or around the marked line.
    Opened,
}

impl Models {
    /// Whether the keyboard closed the list, and goes back to its control.
    pub(super) fn gives_back(&mut self) -> bool {
        std::mem::take(&mut self.left)
    }

    /// Draws the list into its menu, which has room for `most`.
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        id: Id,
        option: &AgentOption,
        most: f32,
        opened: bool,
        cx: &mut Cx<'_>,
    ) {
        if opened {
            *self = Self::default();
            self.reveal = Reveal::Opened;
            self.fresh = true;
        }
        // The first look at a menu measures it only: nothing in it can have
        // the keyboard.
        let opened = self.fresh;
        self.fresh = ui.is_sizing_pass();
        let long = is_long(&option.values);
        let mut picked = None;
        if long {
            picked = self.show_filter(ui, id.with("filter"), option, opened, cx);
        }
        let by_key = picked.is_some();
        self.arrange(ui, option);
        let shows = |told: fn(&OptionValue) -> bool| {
            self.lines.iter().any(|line| match line.what {
                What::Model(at) => told(&option.values[at]),
                What::Provider { .. } => false,
            })
        };
        let sized = shows(|value| value.model.context.is_some());
        let priced = shows(|value| matches!(value.model.price, Some(Price::Tokens { .. })));
        let about = match (sized, priced) {
            (true, true) => "Context in tokens · US$ per million tokens, in / out",
            (true, false) => "Context in tokens",
            (false, true) => "US$ per million tokens, in / out",
            (false, false) => "",
        };
        let used = ui.cursor().top() - ui.min_rect().top();
        let mut rest = most - 14.0 - used;
        if !about.is_empty() {
            rest -= NOTE;
        }
        if long {
            rest = rest.min(LIST);
        }
        picked = self
            .show_lines(ui, id, option, rest.max(60.0), opened, cx)
            .or(picked);
        if !about.is_empty() {
            show_note(ui, about);
        }

        let pressed = |keys: &[Key]| {
            let mut keys = keys.iter();
            keys.any(|key| ui.input(|input| input.key_pressed(*key)))
        };
        let chosen = by_key || picked.is_some() && pressed(&[Key::Enter, Key::Space]);
        self.left = cx.active && (chosen || !opened && pressed(&[Key::Escape]));
        if let Some(at) = picked {
            let value = &option.values[at];
            if option.current.as_ref() != Some(&value.id) {
                cx.intents.push(ChatIntent::SetOption {
                    option: OptionKind::Model,
                    value: value.id.clone(),
                });
            }
            ui.close();
        }
        // The menu stands on its control: with another height it has another
        // place, before anyone sees it in the old one.
        let height = ui.min_rect().height();
        if (height - self.shown).abs() > 0.5 {
            self.shown = height;
            ui.ctx().request_discard("the menu changed its height");
        }
    }

    /// Draws the field that filters, and takes the keys of the list. Returns
    /// the model that Enter chose.
    fn show_filter(
        &mut self,
        ui: &mut Ui,
        id: Id,
        option: &AgentOption,
        opened: bool,
        cx: &mut Cx<'_>,
    ) -> Option<usize> {
        let focused = cx.active && ui.memory(|memory| memory.has_focus(id));
        let mut picked = None;
        if focused && !opened && !self.follow_input_method(ui) {
            picked = self.take_keys(ui, option);
        }
        let size = egui::vec2(ui.available_width(), FILTER - GAP);
        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
        let rect = rect.shrink2(egui::vec2(4.0, 0.0));
        let rect = Rect::from_min_max(
            egui::pos2(rect.left(), rect.top() + 3.0),
            egui::pos2(rect.right(), rect.bottom() - 1.0),
        );
        let ground = Color32::from_rgb(0x17, 0x1B, 0x21);
        let line = Stroke::new(1.0, theme::ACCENT.gamma_multiply(0.45));
        let radius = CornerRadius::same(10);
        ui.painter()
            .rect(rect, radius, ground, line, StrokeKind::Inside);
        let at = egui::pos2(rect.left() + 18.5, rect.center().y);
        paint_line_icon(
            ui.painter(),
            at,
            15.0,
            LineIcon::Search,
            theme::TEXT_TERTIARY,
        );
        let hint = "Filter models";
        let font = kit::font(14.0);
        let row = ui.fonts_mut(|fonts| fonts.row_height(&font));
        let top = (rect.center().y - row / 2.0).round();
        let place = Rect::from_min_max(
            egui::pos2(rect.left() + 35.0, top),
            egui::pos2(rect.right() - 11.0, top + row),
        );
        let hint_text = egui::RichText::new(hint).font(font.clone()).color(HINT);
        let mut place = ui.new_child(egui::UiBuilder::new().max_rect(place));
        place.visuals_mut().text_cursor.stroke = Stroke::new(2.0, theme::ACCENT);
        let edit = egui::TextEdit::singleline(&mut self.query)
            .id(id)
            .font(font)
            .text_color(theme::TEXT_PRIMARY)
            .hint_text(hint_text)
            .frame(egui::Frame::NONE)
            .margin(Margin::ZERO)
            .desired_width(f32::INFINITY)
            .event_filter(EventFilter {
                tab: false,
                horizontal_arrows: true,
                vertical_arrows: true,
                escape: true,
            });
        let response = place.add(edit);
        cx.stop(id);
        response.widget_info(|| egui::WidgetInfo {
            label: Some(hint.to_owned()),
            ..egui::WidgetInfo::text_edit(true, "", self.query.as_str(), "")
        });
        // It has the keyboard while the list is open. What opened the list is
        // not written into it.
        if cx.active && ui.memory(|memory| opened || memory.focused().is_none()) {
            response.request_focus();
        }
        picked
    }

    /// Returns whether an input method had a part in this frame: its Enter
    /// and its arrows are not those of the list.
    fn follow_input_method(&mut self, ui: &Ui) -> bool {
        let mut any = self.composing;
        ui.input(|input| {
            for event in &input.events {
                if let egui::Event::Ime(event) = event {
                    any = true;
                    self.composing = matches!(
                        event,
                        egui::ImeEvent::Preedit { text, .. } if !text.is_empty()
                    );
                }
            }
        });
        any
    }

    fn take_keys(&mut self, ui: &mut Ui, option: &AgentOption) -> Option<usize> {
        let key = |key| ui.input_mut(|input| input.consume_key(Modifiers::NONE, key));
        if !self.query.is_empty() && key(Key::Escape) {
            self.query.clear();
        }
        let rows: Vec<usize> = (0..self.lines.len())
            .filter(|at| matches!(self.lines[*at].what, What::Model(_)))
            .collect();
        let count = rows.len();
        let row = rows.iter().position(|at| *at == self.marked).unwrap_or(0);
        let mut next = row;
        if key(Key::ArrowDown) && count > 0 {
            next = (row + 1) % count;
        }
        if key(Key::ArrowUp) && count > 0 {
            next = (row + count - 1) % count;
        }
        if key(Key::PageDown) {
            next = (row + PAGE).min(count.saturating_sub(1));
        }
        if key(Key::PageUp) {
            next = row.saturating_sub(PAGE);
        }
        if next != row {
            self.marked = rows[next];
            self.reveal = Reveal::Marked;
        }
        if !key(Key::Enter) {
            return None;
        }
        // Letters of this frame are in no line yet.
        if self.made_for.as_ref()?.query != self.query || self.values != option.values {
            return None;
        }
        match self.lines.get(self.marked)?.what {
            What::Model(at) => Some(at),
            What::Provider { .. } => None,
        }
    }

    /// Finds the lines that show, when something changed.
    fn arrange(&mut self, ui: &Ui, option: &AgentOption) {
        let made_for = MadeFor {
            query: self.query.clone(),
            current: option.current.clone(),
        };
        let known = self.made_for.as_ref();
        if known == Some(&made_for) && self.values == option.values {
            return;
        }
        let same_query = known.is_some_and(|known| known.query == self.query);
        let kept = match self.lines.get(self.marked).map(|line| &line.what) {
            Some(What::Model(at)) if same_query => Some(self.values[*at].id.clone()),
            _ if self.query.trim().is_empty() => option.current.clone(),
            _ => None,
        };
        if self.values != option.values {
            self.values.clone_from(&option.values);
        }
        self.made_for = Some(made_for);
        self.lines.clear();
        let prices = self.values.iter().filter_map(|value| price(ui, value));
        self.prices = prices.map(|price| price.size().x).fold(0.0, f32::max);

        let mut groups: Vec<(Option<&ProviderId>, Vec<usize>)> = Vec::new();
        for (at, value) in self.values.iter().enumerate() {
            let provider = value.model.provider.as_ref().map(|provider| &provider.id);
            // The agent tells those of a provider one after the other.
            let last = groups.len().checked_sub(1);
            let group = last.filter(|last| groups[*last].0 == provider);
            let group = group.or_else(|| groups.iter().position(|(known, _)| *known == provider));
            match group {
                Some(group) => groups[group].1.push(at),
                None => groups.push((provider, vec![at])),
            }
        }
        let grouped = groups.len() > 1;
        let query = self.query.to_lowercase();
        let words: Vec<&str> = query.split_whitespace().collect();
        let mut top = 0.0;
        for (provider, mut rows) in groups {
            let sells = self.values[rows[0]].model.provider.as_ref();
            let sells = sells.map_or(String::new(), |provider| provider.name.to_lowercase());
            let left: Vec<&str> = words
                .iter()
                .copied()
                .filter(|word| !sells.contains(word))
                .collect();
            if !left.is_empty() {
                rows.retain(|at| {
                    let name = self.values[*at].name.to_lowercase();
                    left.iter().all(|word| name.contains(word))
                });
            }
            let Some(of) = rows.first().copied() else {
                continue;
            };
            let mut add = |height: f32, what| {
                self.lines.push(Line { top, height, what });
                top += height + GAP;
            };
            if grouped && provider.is_some() {
                let count = rows.len();
                add(HEAD, What::Provider { of, count });
            }
            for at in rows {
                add(ROW, What::Model(at));
            }
        }
        let mut lines = self.lines.iter();
        let place = lines.position(|line| match line.what {
            What::Model(at) => Some(&self.values[at].id) == kept.as_ref(),
            What::Provider { .. } => false,
        });
        let mut lines = self.lines.iter();
        let first = lines.position(|line| matches!(line.what, What::Model(_)));
        self.marked = place.or(first).unwrap_or(0);
        if !same_query {
            self.reveal = Reveal::Opened;
        }
    }

    /// The provider whose models stand at `top`.
    fn provider_at(&self, top: f32) -> Option<usize> {
        let before = self.lines.partition_point(|line| line.top <= top);
        (0..before)
            .rev()
            .find(|at| matches!(self.lines[*at].what, What::Provider { .. }))
    }

    /// Keeps the name of the provider in sight whose models are at the top of
    /// `view`, until the next one takes its place.
    fn show_provider_over(&self, ui: &mut Ui, id: Id, view: Rect, option: &AgentOption) {
        let Some(at) = self.provider_at(self.offset) else {
            return;
        };
        let What::Provider { of, count } = self.lines[at].what else {
            return;
        };
        if self.lines[at].top >= self.offset {
            return;
        }
        let mut after = self.lines[at + 1..].iter();
        let next = after.find(|line| matches!(line.what, What::Provider { .. }));
        let pushed = next.map_or(0.0, |next| (next.top - self.offset - HEAD).min(0.0));
        let size = egui::vec2(view.width(), HEAD);
        let rect = Rect::from_min_size(view.min + egui::vec2(0.0, pushed), size);
        let mut over = ui.new_child(egui::UiBuilder::new().max_rect(rect));
        over.shrink_clip_rect(view);
        // A press on it is none on the model below.
        over.interact(rect.intersect(view), id.with("provider"), Sense::CLICK);
        over.painter().rect_filled(rect, 0.0, kit::MENU);
        if let Some(provider) = &option.values[of].model.provider {
            show_provider(&over, rect, provider, count, &self.query);
        }
    }

    /// Where the list has to be scrolled to for the marked line. A provider
    /// comes into view with its first model.
    fn offset_for_marked(&self, room: f32, whole: f32) -> f32 {
        let Some(line) = self.lines.get(self.marked) else {
            return 0.0;
        };
        let bottom = line.top + line.height;
        let before = self.marked.checked_sub(1).map(|at| &self.lines[at]);
        let head = before.filter(|line| matches!(line.what, What::Provider { .. }));
        // Otherwise the name of its provider stands over the lines above it.
        let over = self.provider_at(line.top).map_or(0.0, |_| HEAD);
        let top = head.map_or(line.top - over, |head| head.top);
        let offset = match self.reveal {
            Reveal::Opened if bottom <= room => 0.0,
            Reveal::Opened => (top + bottom - room) / 2.0,
            _ => self.offset.min(top).max(bottom - room),
        };
        offset.clamp(0.0, (whole - room).max(0.0))
    }

    fn show_lines(
        &mut self,
        ui: &mut Ui,
        id: Id,
        option: &AgentOption,
        most: f32,
        opened: bool,
        cx: &mut Cx<'_>,
    ) -> Option<usize> {
        let Some(last) = self.lines.last() else {
            let size = egui::vec2(ui.available_width(), 48.0);
            let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
            let query = one_line(self.query.trim(), 60);
            let words = format!("No model matches “{query}”");
            let at = egui::pos2(rect.left() + 12.0, rect.center().y);
            let color = theme::TEXT_TERTIARY;
            let room = rect.width() - 24.0;
            kit::text(ui, at, &words, kit::font(13.5), color, room);
            return None;
        };
        let whole = last.top + last.height;
        let room = whole.min(most);
        let long = is_long(&option.values);
        let mut area = egui::ScrollArea::vertical()
            .id_salt("models")
            .max_height(room)
            // The first frame of a menu has the room below the control only.
            .min_scrolled_height(room)
            .auto_shrink([false, true]);
        if long && self.reveal != Reveal::No {
            area = area.vertical_scroll_offset(self.offset_for_marked(room, whole));
        }
        if !self.fresh {
            self.reveal = Reveal::No;
        }
        ui.spacing_mut().scroll.kinetic.rubber_band = false;
        let mut picked = None;
        let shown = area.show_viewport(ui, |ui, view| {
            ui.set_height(whole);
            let place = ui.max_rect();
            let first = if long {
                self.lines
                    .partition_point(|line| line.top + line.height < view.top())
            } else {
                // Each has the keyboard in turn, also one out of sight.
                0
            };
            for (at, line) in self.lines.iter().enumerate().skip(first) {
                if long && line.top > view.bottom() {
                    break;
                }
                let rect = Rect::from_min_size(
                    egui::pos2(place.left(), place.top() + line.top),
                    egui::vec2(place.width(), line.height),
                );
                match line.what {
                    What::Provider { of, count } => {
                        if let Some(provider) = &option.values[of].model.provider {
                            show_provider(ui, rect, provider, count, &self.query);
                        }
                    }
                    What::Model(index) => {
                        let value = &option.values[index];
                        let row = Row {
                            value,
                            rect,
                            current: option.current.as_ref() == Some(&value.id),
                            marked: long && at == self.marked,
                            long,
                            prices: self.prices,
                            query: &self.query,
                        };
                        let id = id.with(index);
                        let begins = option.current.is_none() && at == self.marked;
                        if opened && !long && (row.current || begins) {
                            ui.memory_mut(|memory| memory.request_focus(id));
                        }
                        if row.show(ui, id, cx) {
                            picked = Some(index);
                        }
                    }
                }
            }
        });
        self.offset = shown.state.clamped_offset().y;
        if long {
            self.show_provider_over(ui, id, shown.inner_rect, option);
        }
        picked
    }
}

/// Says below the list what its numbers are.
fn show_note(ui: &mut Ui, words: &str) {
    let size = egui::vec2(ui.available_width(), NOTE);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let line = Stroke::new(1.0, kit::LINE);
    ui.painter().hline(rect.x_range(), rect.top() + 3.0, line);
    let at = egui::pos2(rect.left() + PAD, rect.center().y + 2.5);
    let color = theme::TEXT_TERTIARY;
    let room = rect.width() - 2.0 * PAD;
    kit::text(ui, at, words, kit::font(11.5), color, room);
}

fn show_provider(ui: &Ui, rect: Rect, provider: &Provider, count: usize, query: &str) {
    let center = rect.bottom() - 12.0;
    let at = egui::pos2(rect.left() + PAD + 6.5, center);
    let known = [Some(&provider.id), provider.known_as.as_ref()];
    let mut known = known.into_iter().flatten();
    let art = known.find_map(|id| provider_art(id.as_str()));
    paint_art(ui, at, 13.0, art, Some(theme::TEXT_SECONDARY));
    let right = egui::pos2(rect.right() - PAD, center);
    let color = theme::TEXT_TERTIARY;
    let end = kit::text_before(ui, right, &count.to_string(), kit::font(12.0), color);
    let left = rect.left() + PAD + 20.0;
    let name = one_line(&provider.name, 80);
    let plain = TextFormat::simple(kit::bold(11.5), theme::TEXT_SECONDARY);
    let typed = TextFormat::simple(kit::bold(11.5), theme::ACCENT);
    let galley = lay_out(ui, &name, query, plain, typed, end - 8.0 - left);
    let at = egui::pos2(left, center - galley.size().y / 2.0);
    ui.painter().galley(at, galley, theme::TEXT_SECONDARY);
}

/// A model in the list.
struct Row<'a> {
    value: &'a OptionValue,
    rect: Rect,
    current: bool,
    marked: bool,
    long: bool,
    prices: f32,
    query: &'a str,
}

impl Row<'_> {
    /// Returns whether it was chosen.
    fn show(&self, ui: &mut Ui, id: Id, cx: &mut Cx<'_>) -> bool {
        let rect = self.rect;
        // In a long list the keyboard stays in the filter.
        let sense = if self.long {
            Sense::CLICK
        } else {
            Sense::click()
        };
        let mut response = ui.interact(rect, id, sense);
        if !self.long {
            cx.stop(id);
            if response.gained_focus() {
                ui.scroll_to_rect_animation(rect, None, egui::style::ScrollAnimation::none());
            }
        }
        let name = one_line(&self.value.name, 80);
        let radius = CornerRadius::same(8);
        if self.marked || response.has_focus() || !self.long && self.current {
            ui.painter().rect_filled(rect, radius, kit::MARKED);
        } else if response.hovered() {
            let color = kit::MARKED.gamma_multiply(0.5);
            ui.painter().rect_filled(rect, radius, color);
        }

        let center = rect.center().y;
        let mark = egui::pos2(rect.left() + PAD + 8.0, center);
        maker_mark(ui, mark, 16.0, self.value.model.maker);

        let mut right = rect.right() - PAD;
        if self.current {
            let at = egui::pos2(right - 7.5, center);
            paint_line_icon(ui.painter(), at, 15.0, LineIcon::Check, theme::ACCENT);
        }
        right -= SIGN;
        let middle = |galley: &egui::Galley| center - galley.size().y / 2.0;
        if let Some(price) = price(ui, self.value) {
            let at = egui::pos2(right - price.size().x, middle(&price));
            if self.value.model.price == Some(Price::Free) {
                let ground = theme::ACCENT.gamma_multiply(0.13);
                let badge = Rect::from_min_size(at, price.size());
                let badge = badge.expand2(egui::vec2(FREE, 1.0));
                let badge = badge.translate(egui::vec2(-FREE, 0.0));
                let corners = CornerRadius::same(5);
                ui.painter().rect_filled(badge, corners, ground);
                let at = at - egui::vec2(FREE, 0.0);
                ui.painter().galley(at, price, theme::ACCENT);
            } else {
                ui.painter().galley(at, price, theme::TEXT_TERTIARY);
            }
        }
        if self.prices > 0.0 {
            // Also without a price, so that the sizes stand below each other.
            right -= self.prices + APART;
        }
        if let Some(size) = self.value.model.context {
            let at = egui::pos2(right, center);
            let color = theme::TEXT_TERTIARY;
            right = kit::text_before(ui, at, &tokens(size), kit::font(12.0), color) - APART;
        }

        let left = rect.left() + NAME;
        let room = (right - left).max(20.0);
        let font = if self.current {
            kit::bold(13.5)
        } else {
            kit::font(13.5)
        };
        let plain = TextFormat::simple(font, theme::TEXT_PRIMARY);
        let typed = TextFormat::simple(kit::bold(13.5), theme::ACCENT);
        let label = lay_out(ui, &name, self.query, plain, typed, room);
        let mut cut = label.elided;
        let next = left + label.size().x + APART;
        let at = egui::pos2(left, middle(&label));
        ui.painter().galley(at, label, theme::TEXT_PRIMARY);
        let about = self.value.description.as_ref();
        let about = about.map_or(String::new(), |text| one_line(text, 160));
        if !about.is_empty() {
            let color = theme::TEXT_TERTIARY;
            let room = right - next;
            if room < LEAST {
                cut = true;
            } else {
                let job = theme::ellipsized_job(about.as_str(), kit::font(12.5), color, room);
                let about = ui.painter().layout_job(job);
                cut |= about.elided;
                let at = egui::pos2(next, middle(&about));
                ui.painter().galley(at, about, color);
            }
        }
        let details = details(self.value);
        if response.has_focus() {
            theme::paint_inside_focus_ring(ui.painter(), rect, radius);
        }
        if cut {
            let whole = format!("{name}\n{details}");
            response = response.on_hover_text(whole.trim_end());
        }
        response.widget_info(|| {
            let seller = self.value.model.provider.as_ref();
            let seller = seller.map_or(String::new(), |known| one_line(&known.name, 80));
            let free = match self.value.model.price {
                Some(Price::Free) => "Free",
                _ => "",
            };
            let parts = [name.as_str(), &seller, &details, free];
            let parts: Vec<&str> = parts.into_iter().filter(|part| !part.is_empty()).collect();
            let role = egui::Role::RadioButton;
            egui::WidgetInfo::selected(role, true, self.current, parts.join(". "))
        });
        if self.long {
            response.clicked()
        } else {
            chosen(ui, &response)
        }
    }
}

/// Room on each side of the word in the badge of a free model.
const FREE: f32 = 6.0;

/// What a model costs, as its row says it.
fn price(ui: &Ui, value: &OptionValue) -> Option<Arc<egui::Galley>> {
    let (words, font, color) = match value.model.price? {
        Price::Free => ("Free".to_owned(), kit::bold(10.5), theme::ACCENT),
        Price::Tokens {
            input,
            output,
            from,
        } => {
            let from = if from { "from " } else { "" };
            let words = format!("{from}{} / {}", dollars(input), dollars(output));
            (words, kit::font(12.0), theme::TEXT_TERTIARY)
        }
    };
    Some(ui.painter().layout_no_wrap(words, font, color))
}

/// All that the agent told about a model, in words.
fn details(value: &OptionValue) -> String {
    let mut parts = Vec::new();
    if let Some(text) = &value.description {
        let text = readable(text).trim().to_owned();
        if !text.is_empty() {
            parts.push(text);
        }
    }
    parts.extend(
        value
            .model
            .context
            .map(|size| format!("{} context", tokens(size))),
    );
    if let Some(Price::Tokens {
        input,
        output,
        from,
    }) = value.model.price
    {
        let from = if from { "from " } else { "" };
        let (input, output) = (dollars(input), dollars(output));
        parts.push(format!("{from}{input} in / {output} out"));
    }
    parts.join(" · ")
}

/// A number of tokens, such as `200K` and `1M`.
fn tokens(count: u64) -> String {
    match count {
        0..1_000 => count.to_string(),
        1_000..999_500 => format!("{}K", (count + 500) / 1_000),
        _ => {
            let tenths = (count + 50_000) / 100_000;
            match tenths % 10 {
                0 => format!("{}M", tenths / 10),
                rest => format!("{}.{rest}M", tenths / 10),
            }
        }
    }
}

/// Millionths of a dollar, such as `$5`, `$0.25` and `$0.0375`.
fn dollars(millionths: u64) -> String {
    let (whole, rest) = (millionths / 1_000_000, millionths % 1_000_000);
    if rest == 0 {
        return format!("${whole}");
    }
    let rest = format!("{rest:06}");
    let rest = rest.trim_end_matches('0');
    format!("${whole}.{rest:0<2}")
}

/// The parts of `label` that the words of `query` stand in, in order.
fn typed_parts(label: &str, query: &str) -> Vec<Range<usize>> {
    let query = query.to_lowercase();
    let words = query.split_whitespace();
    let mut parts: Vec<Range<usize>> = words
        .map(|word| typed_part(label, word))
        .filter(|part| !part.is_empty())
        .collect();
    parts.sort_by_key(|part| part.start);
    let mut apart: Vec<Range<usize>> = Vec::new();
    for part in parts {
        match apart.last_mut() {
            Some(last) if part.start <= last.end => last.end = last.end.max(part.end),
            _ => apart.push(part),
        }
    }
    apart
}

/// A line of text in which what was typed stands out.
fn lay_out(
    ui: &Ui,
    label: &str,
    query: &str,
    plain: TextFormat,
    typed: TextFormat,
    room: f32,
) -> Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::default();
    let mut at = 0;
    for part in typed_parts(label, query) {
        job.append(&label[at..part.start], 0.0, plain.clone());
        job.append(&label[part.clone()], 0.0, typed.clone());
        at = part.end;
    }
    job.append(&label[at..], 0.0, plain);
    job.wrap = egui::text::TextWrapping::truncate_at_width(room.max(1.0));
    ui.painter().layout_job(job)
}

/// A vendored mark, which draws in the color of its surroundings.
struct Art {
    name: &'static str,
    svg: &'static str,
    color: Color32,
}

macro_rules! art {
    ($($name:literal: $color:expr),+ $(,)?) => {
        [$(Art {
            name: $name,
            svg: include_str!(concat!("../../assets/model-marks/icons/", $name, ".svg")),
            color: $color,
        }),+]
    };
}

/// Colors that go with the theme and are near those of the owners.
const ART: [Art; 16] = art! {
    "alibaba": theme::VIOLET,
    "amazon-bedrock": theme::WARNING,
    "azure": theme::INFO,
    "deepseek": Color32::from_rgb(0x7F, 0x9B, 0xF0),
    "github-copilot": theme::TEXT_SECONDARY,
    "google": theme::INFO,
    "meta": Color32::from_rgb(0x7F, 0x9B, 0xF0),
    "minimax": theme::PINK,
    "mistral": theme::WARNING,
    "moonshotai": theme::TEXT_PRIMARY,
    "nvidia": theme::SUCCESS,
    "openai": theme::TEXT_PRIMARY,
    "opencode": theme::TEXT_PRIMARY,
    "openrouter": theme::TEXT_SECONDARY,
    "xai": theme::TEXT_PRIMARY,
    "zai": theme::TEXT_SECONDARY,
};

/// Which mark to paint: Claude Code's own, which has its color, or one of
/// [`ART`].
#[derive(Debug, Clone, Copy, PartialEq)]
enum Shown {
    Anthropic,
    Art(&'static str),
}

fn maker_art(maker: Maker) -> Shown {
    Shown::Art(match maker {
        Maker::Anthropic => return Shown::Anthropic,
        Maker::Alibaba => "alibaba",
        Maker::DeepSeek => "deepseek",
        Maker::Google => "google",
        Maker::Meta => "meta",
        Maker::MiniMax => "minimax",
        Maker::Mistral => "mistral",
        Maker::Moonshot => "moonshotai",
        Maker::Nvidia => "nvidia",
        Maker::OpenAi => "openai",
        Maker::XAi => "xai",
        Maker::Zai => "zai",
    })
}

/// The mark of a provider by OpenCode's identifiers, which name plans and
/// regions behind the name.
fn provider_art(id: &str) -> Option<Shown> {
    const KNOWN: [(&str, Shown); 20] = [
        ("alibaba", Shown::Art("alibaba")),
        ("amazon-bedrock", Shown::Art("amazon-bedrock")),
        ("anthropic", Shown::Anthropic),
        ("azure", Shown::Art("azure")),
        ("claude-agent", Shown::Anthropic),
        ("deepseek", Shown::Art("deepseek")),
        ("github-copilot", Shown::Art("github-copilot")),
        ("google", Shown::Art("google")),
        ("kimi", Shown::Art("moonshotai")),
        ("llama", Shown::Art("meta")),
        ("meta", Shown::Art("meta")),
        ("minimax", Shown::Art("minimax")),
        ("mistral", Shown::Art("mistral")),
        ("moonshotai", Shown::Art("moonshotai")),
        ("nvidia", Shown::Art("nvidia")),
        ("openai", Shown::Art("openai")),
        ("opencode", Shown::Art("opencode")),
        ("openrouter", Shown::Art("openrouter")),
        ("xai", Shown::Art("xai")),
        ("zai", Shown::Art("zai")),
    ];
    let known = KNOWN.iter().find(|(name, _)| {
        let rest = id.strip_prefix(name);
        rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('-'))
    });
    known.map(|(_, shown)| *shown)
}

/// The mark of who makes a model, or a neutral one.
pub(super) fn maker_mark(ui: &Ui, center: Pos2, side: f32, maker: Option<Maker>) {
    paint_art(ui, center, side, maker.map(maker_art), None);
}

/// Paints a mark in `color` or its own. egui draws it into a texture once for
/// each size and keeps it.
fn paint_art(ui: &Ui, center: Pos2, side: f32, shown: Option<Shown>, color: Option<Color32>) {
    let slot = Rect::from_center_size(center, Vec2::splat(side));
    let name = match shown {
        Some(Shown::Art(name)) => name,
        Some(Shown::Anthropic) => {
            let mark = crate::integrations::CLAUDE_CODE.descriptor().mark;
            crate::tooltip::paint_mark(ui, slot, mark);
            return;
        }
        None => {
            let color = color.unwrap_or(theme::TEXT_SECONDARY);
            paint_line_icon(ui.painter(), center, side, LineIcon::Cube, color);
            return;
        }
    };
    let Some(at) = ART.iter().position(|art| art.name == name) else {
        return;
    };
    let (uri, bytes) = &white()[at];
    egui::Image::from_bytes(Cow::Borrowed(uri.as_str()), bytes.clone())
        .tint(color.unwrap_or(ART[at].color))
        .paint_at(ui, slot);
}

/// The marks of [`ART`] in white, which takes on any color.
fn white() -> &'static [(String, Arc<[u8]>)] {
    static WHITE: OnceLock<Vec<(String, Arc<[u8]>)>> = OnceLock::new();
    WHITE.get_or_init(|| {
        let marks = ART.iter().map(|art| {
            let svg = art.svg.replace("currentColor", "#fff");
            let uri = format!("bytes://model-marks/{}.svg", art.name);
            (uri, Arc::from(svg.into_bytes()))
        });
        marks.collect()
    })
}
