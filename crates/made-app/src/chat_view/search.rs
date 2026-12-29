//! Looking for words in the text of a conversation.
//!
//! What was read of an item is kept while the bar is open, so that another
//! letter in the field costs a look through the text and no parsing. A long
//! conversation is read over several frames.

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use eframe::egui::{self, Id, Key, Modifiers, Rect, Sense, Ui};
use made_chat::{Conversation, Item, ItemId, ItemKind, ItemState, NoticeKind, Older, TaskId};

use super::code;
use super::escape::readable;
use super::files::Watch;
use super::item::{user_words, Cx, Target};
use super::kit::{self, icon_button, Button, Kind};
use super::ChatIntent;
use crate::rendered_view::document::{folded, Document};
use crate::theme::{self, paint_line_icon, LineIcon};

/// Time to read in a frame.
const READ: Duration = Duration::from_millis(5);
const WIDTH: f32 = 400.0;
const HEIGHT: f32 = 44.0;
const FOOT: f32 = 40.0;

struct Known {
    revision: u64,
    /// Bytes of the text, which can grow without another revision.
    bytes: usize,
    state: ItemState,
    words: String,
    count: usize,
}

/// The place where the search is.
#[derive(Clone, PartialEq)]
struct At {
    item: ItemId,
    nth: usize,
}

#[derive(Default)]
pub(super) struct Search {
    open: bool,
    focus: bool,
    text: String,
    /// The words that `Known::count` counts.
    words: String,
    parent: Option<TaskId>,
    watch: Watch,
    known: HashMap<ItemId, Known>,
    /// The items with the words, in order, and how often each has them.
    hits: Vec<(ItemId, usize)>,
    at: Option<At>,
    /// Items that were not read yet.
    left: bool,
}

/// The text of an item that is searched: what is said, not what was done.
fn text_of(item: &Item) -> Option<&str> {
    Some(match &item.kind {
        ItemKind::User(user) => &user.text,
        ItemKind::Answer(answer) => &answer.text,
        ItemKind::Plan(plan) => &plan.text,
        ItemKind::Notice(notice) if notice.kind != NoticeKind::Compaction => &notice.text,
        _ => return None,
    })
}

fn read(item: &Item, conversation: &Conversation) -> String {
    match &item.kind {
        ItemKind::User(user) => folded(&code::readable(&user_words(user, conversation))),
        ItemKind::Notice(notice) => folded(&readable(notice.text.trim())),
        _ => text_of(item).map_or_else(String::new, |text| Document::read(text).words()),
    }
}

impl Search {
    pub(super) fn is_open(&self) -> bool {
        self.open
    }

    /// Opens it, or gives the field the keyboard again.
    pub(super) fn open(&mut self) {
        self.open = true;
        self.focus = true;
    }

    pub(super) fn close(&mut self) {
        *self = Self {
            // The next search may be for the same.
            text: std::mem::take(&mut self.text),
            ..Self::default()
        };
    }

    fn total(&self) -> usize {
        self.hits.iter().map(|(_, count)| count).sum()
    }

    /// Which of all places it is at, from 1.
    fn number(&self) -> Option<usize> {
        let at = self.at.as_ref()?;
        let is_here = |(item, count): &(ItemId, usize)| *item == at.item && at.nth < *count;
        let index = self.hits.iter().position(is_here)?;
        let before: usize = self.hits[..index].iter().map(|(_, count)| count).sum();
        Some(before + at.nth + 1)
    }

    /// Goes to a place by its number from 0.
    fn go(&mut self, number: usize) -> Option<(ItemId, Target)> {
        let mut left = number;
        for (item, count) in &self.hits {
            if left < *count {
                self.at = Some(At {
                    item: item.clone(),
                    nth: left,
                });
                let target = Target::Words {
                    words: self.words.clone(),
                    nth: left,
                };
                return Some((item.clone(), target));
            }
            left -= count;
        }
        self.at = None;
        None
    }

    /// Reads what is new and counts. Returns whether the count may be another.
    fn update(&mut self, items: &VecDeque<Item>, conversation: &Conversation) -> bool {
        let words = folded(self.text.trim_matches('\n'));
        let mut changed = false;
        if words != self.words {
            self.words = words;
            changed = true;
            for known in self.known.values_mut() {
                known.count = count(&known.words, &self.words);
            }
        }
        let from = self.watch.changed_from(items);
        let from = if self.left { 0 } else { from };
        if from == 0 {
            changed = true;
        }
        self.left = false;
        let began = Instant::now();
        // The newest ones first: the search begins there.
        for item in items.range(from..).rev() {
            let Some(text) = text_of(item) else { continue };
            let known = self.known.get(&item.id);
            let same = known.is_some_and(|known| {
                known.revision == item.revision()
                    && known.bytes == text.len()
                    && known.state == item.state
            });
            if same {
                continue;
            }
            if began.elapsed() > READ {
                self.left = true;
                break;
            }
            let words = read(item, conversation);
            let known = Known {
                revision: item.revision(),
                bytes: text.len(),
                state: item.state,
                count: count(&words, &self.words),
                words,
            };
            self.known.insert(item.id.clone(), known);
            changed = true;
        }
        if changed {
            let hits = items.iter().filter_map(|item| {
                let count = self.known.get(&item.id)?.count;
                (count > 0).then(|| (item.id.clone(), count))
            });
            self.hits = hits.collect();
        }
        changed
    }

    /// Draws the bar below the top right corner of `rect` and looks for what
    /// is in it. Returns what to bring on screen.
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        rect: Rect,
        base: Id,
        parent: Option<&TaskId>,
        cx: &mut Cx<'_>,
    ) -> Option<(ItemId, Target)> {
        if self.parent.as_ref() != parent {
            self.parent = parent.cloned();
            self.watch = Watch::default();
            self.known.clear();
            self.at = None;
        }
        let before = self.words.clone();
        let place = self.place(rect, cx);
        let id = base.with("search");
        ui.interact(place, id.with("ground"), Sense::click_and_drag());
        kit::paint_menu(ui.painter(), place);
        let row = place.with_max_y(place.top() + HEIGHT);
        let mark = egui::pos2(row.left() + 20.0, row.center().y);
        let color = theme::TEXT_TERTIARY;
        paint_line_icon(ui.painter(), mark, 16.0, LineIcon::Search, color);
        let side = egui::Vec2::splat(28.0);
        let button = |index: f32| {
            let at = egui::pos2(row.right() - 22.0 - index * 30.0, row.center().y);
            Rect::from_center_size(at, side)
        };
        let count = ui
            .painter()
            .layout_no_wrap(self.told(), kit::font(12.5), color);
        let end = button(2.0).left() - 6.0;
        let at = egui::pos2(end - count.size().x, row.center().y - count.size().y / 2.0);
        let told = Rect::from_min_size(at, count.size());

        // The field takes no keys that go through the places.
        let field = id.with("field");
        let mut step = 0;
        if cx.active && ui.memory(|memory| memory.has_focus(field)) {
            let key = |modifiers, key| ui.input_mut(|input| input.consume_key(modifiers, key));
            if key(Modifiers::SHIFT, Key::Enter) || key(Modifiers::NONE, Key::ArrowDown) {
                step = 1;
            } else if key(Modifiers::NONE, Key::Enter) || key(Modifiers::NONE, Key::ArrowUp) {
                step = -1;
            }
        }
        let inner = Rect::from_min_max(
            egui::pos2(row.left() + 38.0, row.top()),
            egui::pos2(told.left() - 8.0, row.bottom()),
        );
        let mut line = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(inner)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        let edit = egui::TextEdit::singleline(&mut self.text)
            .id(field)
            .font(kit::font(14.0))
            .text_color(theme::TEXT_PRIMARY)
            .hint_text("Find in the conversation")
            .frame(egui::Frame::NONE)
            .align(egui::Align2::LEFT_CENTER)
            .min_size(inner.size())
            .desired_width(inner.width());
        let response = line.add(edit);
        cx.stop(field);
        if std::mem::take(&mut self.focus) {
            response.request_focus();
            let mut state = egui::TextEdit::load_state(ui.ctx(), field).unwrap_or_default();
            let all = egui::text::CCursorRange::two(
                egui::text::CCursor::new(0),
                egui::text::CCursor::new(self.text.chars().count()),
            );
            state.cursor.set_char_range(Some(all));
            egui::TextEdit::store_state(ui.ctx(), field, state);
        }

        let parent_items = cx.conversation.items(parent);
        self.update(parent_items, cx.conversation);
        if self.left {
            ui.ctx().request_repaint();
        }
        let role = egui::Role::Status;
        let words = self.told();
        let response = ui.interact(told, id.with("count"), Sense::hover());
        response.widget_info(|| egui::WidgetInfo::labeled(role, true, &words));
        ui.painter().galley(told.min, count, color);
        let up = "Earlier place";
        if icon_button(ui, button(2.0), id.with("up"), LineIcon::ChevronUp, up, cx) {
            step = -1;
        }
        let down = "Later place";
        if icon_button(
            ui,
            button(1.0),
            id.with("down"),
            LineIcon::ChevronDown,
            down,
            cx,
        ) {
            step = 1;
        }
        let close = "Close the search";
        let closes = icon_button(
            ui,
            button(0.0),
            id.with("close"),
            LineIcon::Close,
            close,
            cx,
        );
        self.show_foot(ui, place, id, cx);
        if closes {
            self.close();
            return None;
        }

        let total = self.total();
        let number = self.number();
        if self.words != before || (number.is_none() && total > 0) {
            // From the end, where the conversation is.
            ui.ctx().request_repaint();
            return self.go(total.checked_sub(1)?);
        }
        if step == 0 || total == 0 {
            return None;
        }
        ui.ctx().request_repaint();
        let now = number.map_or(0, |number| number - 1);
        self.go((now + if step > 0 { 1 } else { total - 1 }) % total)
    }

    /// Where the bar goes.
    pub(super) fn place(&self, rect: Rect, cx: &Cx<'_>) -> Rect {
        let width = WIDTH.min(rect.width() - 16.0);
        let foot = if self.is_short(cx) { FOOT } else { 0.0 };
        Rect::from_min_size(
            egui::pos2(rect.right() - 8.0 - width, cx.corner + 4.0),
            egui::vec2(width, HEIGHT + foot),
        )
    }

    fn is_short(&self, cx: &Cx<'_>) -> bool {
        cx.conversation.older(self.parent.as_ref()) != Older::No
    }

    fn told(&self) -> String {
        let total = self.total();
        if self.words.is_empty() {
            String::new()
        } else if total == 0 {
            if self.left { "Looking…" } else { "Not found" }.to_owned()
        } else {
            format!("{} of {total}", self.number().unwrap_or(total))
        }
    }

    fn show_foot(&self, ui: &Ui, place: Rect, id: Id, cx: &mut Cx<'_>) {
        if self.is_short(cx) {
            let foot = place.with_min_y(place.top() + HEIGHT);
            show_older(ui, foot, id, self.parent.as_ref(), cx);
        }
    }
}

fn count(text: &str, words: &str) -> usize {
    if words.is_empty() {
        return 0;
    }
    text.matches(words).count()
}

/// Says that earlier messages are not here, and offers to load them.
pub(super) fn show_older(ui: &Ui, rect: Rect, id: Id, parent: Option<&TaskId>, cx: &mut Cx<'_>) {
    let line = egui::Stroke::new(1.0, kit::MENU_LINE);
    ui.painter()
        .hline(rect.x_range().shrink(1.0), rect.top(), line);
    let center = rect.center().y;
    let color = theme::TEXT_TERTIARY;
    let mut end = rect.right() - 6.0;
    let words = if cx.conversation.older(parent) == Older::Loading {
        "Loading earlier messages…"
    } else {
        let button = Button::new("Load them", Kind::Soft);
        let size = egui::vec2(button.width(ui), 28.0);
        let at = egui::pos2(end - size.x, center - 14.0);
        if button.press(ui, Rect::from_min_size(at, size), id.with("older"), cx) {
            cx.intents.push(ChatIntent::LoadOlder {
                parent: parent.cloned(),
            });
        }
        end = at.x - 8.0;
        "Earlier messages are not loaded"
    };
    let at = egui::pos2(rect.left() + 18.0, center);
    kit::text(ui, at, words, kit::font(12.5), color, end - at.x);
    let place = Rect::from_min_max(egui::pos2(at.x, rect.top()), egui::pos2(end, rect.bottom()));
    let response = ui.interact(place, id.with("older-words"), Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, words));
}
