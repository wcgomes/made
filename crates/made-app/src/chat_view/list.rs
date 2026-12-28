//! The list of the items of one conversation, or of one subagent.
//!
//! Only items near the visible part are laid out; the others keep the height
//! they had, or an estimate. The list holds on to something on screen: to its
//! end while it follows the conversation, otherwise to the first item that is
//! visible, so that nothing that the user reads moves when heights change.

use std::collections::{HashMap, VecDeque};

use eframe::egui::{
    self, CornerRadius, EventFilter, Id, Key, Pos2, Rangef, Rect, Sense, Stroke, StrokeKind, Ui,
};
use made_chat::{Item, ItemId, Older, TaskId};

use super::item::{estimate, gap, row_button, small_button, Body, Cx};
use super::{motion, ChatIntent};
use crate::theme::{self, IconGlyph};

/// Widest column of a conversation.
pub(super) const COLUMN: f32 = 760.0;
/// Room at the sides of the column.
pub(super) const SIDE: f32 = 24.0;
const TOP: f32 = 20.0;
const TOP_OLDER: f32 = 52.0;
const BOTTOM: f32 = 20.0;
/// Items this far outside of the screen are laid out too.
const OVER: f32 = 240.0;
/// Laid out items that stay in memory when they leave the screen.
const KEPT: usize = 40;
/// Items from the start at which earlier ones are asked for.
const EARLY: usize = 4;
/// Time for the end to come back into view when the conversation grows.
const GLIDE: f64 = 0.2;
const FOLD: f64 = 0.16;
/// From this far above the end the way back is offered.
const FAR: f32 = 48.0;
const BAR: f32 = 10.0;

struct Fold {
    open: bool,
    from: f32,
    since: f64,
}

impl Fold {
    /// How far it is open, and whether it still moves.
    fn at(&self, now: f64) -> (f32, bool) {
        let target = if self.open { 1.0 } else { 0.0 };
        let time = ((now - self.since) / FOLD).clamp(0.0, 1.0) as f32;
        let eased = 1.0 - (1.0 - time).powi(3);
        (self.from + (target - self.from) * eased, time < 1.0)
    }
}

struct Row {
    id: ItemId,
    /// With the room above it.
    height: f32,
    /// The room above it, which depends on the item before.
    above: f32,
    body: Option<Box<Body>>,
    fold: Fold,
    /// The frame that last showed it.
    used: u64,
}

impl Row {
    fn new(before: Option<&Item>, item: &Item, width: f32) -> Self {
        let above = gap(before, item);
        Self {
            id: item.id.clone(),
            height: above + estimate(item, width),
            above,
            body: None,
            fold: Fold {
                open: false,
                from: 0.0,
                since: f64::NEG_INFINITY,
            },
            used: 0,
        }
    }
}

/// An item on screen, from the top of the visible part.
#[derive(Clone, Copy)]
struct Placed {
    index: usize,
    top: f32,
}

/// The end coming into view.
struct Glide {
    from: f32,
    since: f64,
}

pub(super) enum Scroll {
    By(f32),
    Page(f32),
    Start,
    End,
}

/// What the list shows besides the items of the conversation.
pub(super) struct Source<'a> {
    pub(super) items: &'a VecDeque<Item>,
    pub(super) older: Older,
    pub(super) parent: Option<&'a TaskId>,
}

pub(super) struct Thread {
    rows: VecDeque<Row>,
    width: f32,
    /// The first item on screen and where its room begins.
    anchor: usize,
    offset: f32,
    /// The end stays in view.
    follow: bool,
    /// A short end may leave room below: the user opened or closed something.
    loose: bool,
    /// The end was on screen in the last frame.
    at_end: bool,
    glide: Option<Glide>,
    /// Where the last item was in the last frame.
    last: Option<(ItemId, f32)>,
    /// Something new came below the visible part.
    unseen: bool,
    seen: usize,
    asked: Option<usize>,
    pending: Option<Scroll>,
    grip: Option<f32>,
    /// How far below its place the end was in the last frame.
    past: f32,
    frame: u64,
    boxes: Vec<Rect>,
    /// Items laid out in the last frame.
    #[cfg(test)]
    pub(super) laid_out: usize,
}

impl Default for Thread {
    fn default() -> Self {
        Self {
            rows: VecDeque::new(),
            width: 0.0,
            anchor: 0,
            offset: 0.0,
            follow: true,
            loose: false,
            at_end: true,
            glide: None,
            last: None,
            unseen: false,
            seen: 0,
            asked: None,
            pending: None,
            grip: None,
            past: 0.0,
            frame: 0,
            boxes: Vec::new(),
            #[cfg(test)]
            laid_out: 0,
        }
    }
}

impl Thread {
    /// Goes on with the end of the conversation.
    pub(super) fn follow(&mut self) {
        self.pending = Some(Scroll::End);
    }

    pub(super) fn scroll(&mut self, scroll: Scroll) {
        self.pending = Some(scroll);
    }

    #[cfg(test)]
    pub(super) fn is_following(&self) -> bool {
        self.follow
    }

    #[cfg(test)]
    pub(super) fn body(&self, id: &str) -> Option<&Body> {
        let row = self.rows.iter().find(|row| row.id.as_str() == id)?;
        row.body.as_deref()
    }

    #[cfg(test)]
    pub(super) fn body_mut(&mut self, id: &str) -> Option<&mut Body> {
        let row = self.rows.iter_mut().find(|row| row.id.as_str() == id)?;
        row.body.as_deref_mut()
    }

    #[cfg(test)]
    pub(super) fn open(&mut self, id: &str) {
        for row in &mut self.rows {
            if row.id.as_str() == id {
                row.fold.open = true;
            }
        }
    }

    /// Makes the rows those of `items`, keeping what is known about each.
    fn sync(&mut self, items: &VecDeque<Item>) {
        let same = |row: Option<&Row>, item: Option<&Item>| match (row, item) {
            (Some(row), Some(item)) => row.id == item.id,
            (None, None) => true,
            _ => false,
        };
        let count = self.rows.len();
        if count == items.len()
            && same(self.rows.front(), items.front())
            && same(self.rows.back(), items.back())
        {
            return;
        }
        if count == 0 {
            self.anchor = 0;
            self.append(items);
            return;
        }
        // Earlier items came, later ones, or both.
        let first = &self.rows[0].id;
        let start = items.iter().position(|item| item.id == *first);
        let kept = start.filter(|start| {
            start + count <= items.len() && same(self.rows.back(), items.get(start + count - 1))
        });
        if let Some(start) = kept {
            for index in (0..start).rev() {
                let before = index.checked_sub(1).map(|before| &items[before]);
                self.rows
                    .push_front(Row::new(before, &items[index], self.width));
            }
            self.anchor += start;
            self.append(items);
            return;
        }
        // Another list. What is still there stays as it is, and the view
        // holds on to the item closest to where it was.
        let mut known: HashMap<ItemId, Row> = HashMap::new();
        let mut order = Vec::with_capacity(count);
        for row in self.rows.drain(..) {
            order.push(row.id.clone());
            known.insert(row.id.clone(), row);
        }
        for (index, item) in items.iter().enumerate() {
            let before = index.checked_sub(1).map(|before| &items[before]);
            let row = known
                .remove(&item.id)
                .unwrap_or_else(|| Row::new(before, item, self.width));
            self.rows.push_back(row);
        }
        let places: HashMap<&ItemId, usize> = items
            .iter()
            .enumerate()
            .map(|(index, item)| (&item.id, index))
            .collect();
        let from = self.anchor.min(order.len().saturating_sub(1));
        let after = order[from..].iter().chain(order[..from].iter().rev());
        let found = after.filter_map(|id| places.get(id)).next();
        self.anchor = match found {
            Some(index) => *index,
            None => {
                self.follow = true;
                items.len().saturating_sub(1)
            }
        };
    }

    fn append(&mut self, items: &VecDeque<Item>) {
        for index in self.rows.len()..items.len() {
            let before = index.checked_sub(1).map(|before| &items[before]);
            self.rows
                .push_back(Row::new(before, &items[index], self.width));
        }
    }

    /// Lays out one item whose room begins at `top`. Returns how far what is
    /// on screen moved in it.
    fn lay(
        &mut self,
        ui: &mut Ui,
        index: usize,
        items: &VecDeque<Item>,
        top: f32,
        cx: &mut Cx<'_>,
    ) -> f32 {
        let item = &items[index];
        let above = gap(
            index.checked_sub(1).map(|before| &items[before]),
            &items[index],
        );
        let row = &mut self.rows[index];
        let body = row
            .body
            .get_or_insert_with(|| Box::new(Body::new(item, cx)));
        let (open, moving) = row.fold.at(cx.now);
        if moving {
            ui.ctx().request_repaint();
        }
        #[cfg(test)]
        if row.used != self.frame {
            self.laid_out += 1;
        }
        row.used = self.frame;
        let top = top + above;
        let visible = Rangef::new(-top, cx.screen - top);
        let extent = body.lay_out(ui, item, self.width, visible, open, cx);
        row.height = above + extent.height;
        row.above = above;
        extent.shift
    }

    /// Places the items from the end up, with the end `past` below its place.
    fn place_end(
        &mut self,
        ui: &mut Ui,
        source: &Source<'_>,
        past: f32,
        top_room: f32,
        cx: &mut Cx<'_>,
    ) -> Vec<Placed> {
        let mut placed = Vec::new();
        let mut bottom = cx.screen - BOTTOM + past;
        for index in (0..self.rows.len()).rev() {
            if bottom < -OVER {
                break;
            }
            // What is visible of an item depends on its height, which
            // depends on what is visible of it.
            for _ in 0..3 {
                let before = self.rows[index].height;
                self.lay(ui, index, source.items, bottom - before, cx);
                if (self.rows[index].height - before).abs() < 0.5 {
                    break;
                }
            }
            bottom -= self.rows[index].height;
            placed.push(Placed { index, top: bottom });
        }
        placed.reverse();
        let first = placed.first().filter(|first| first.index == 0);
        if first.is_some_and(|first| first.top > top_room) {
            // All of it fits: it begins at the top.
            placed.clear();
            self.anchor = 0;
            self.offset = top_room;
        }
        placed
    }

    /// Places the items around the anchor.
    fn place(
        &mut self,
        ui: &mut Ui,
        source: &Source<'_>,
        top_room: f32,
        cx: &mut Cx<'_>,
    ) -> Vec<Placed> {
        let count = self.rows.len();
        self.anchor = self.anchor.min(count.saturating_sub(1));
        // When another item came before it, the item stays where it is, not
        // the room above it.
        let before = self.anchor.checked_sub(1).map(|at| &source.items[at]);
        let above = gap(before, &source.items[self.anchor]);
        let row = &mut self.rows[self.anchor];
        let moved = above - row.above;
        row.above = above;
        row.height += moved;
        self.offset -= moved;
        // The first visible item is the anchor.
        while self.anchor > 0 && self.offset > 0.0 {
            let anchor = self.anchor - 1;
            let height = self.rows[anchor].height;
            self.lay(ui, anchor, source.items, self.offset - height, cx);
            self.offset -= self.rows[anchor].height;
            self.anchor = anchor;
        }
        while self.anchor + 1 < count && self.offset + self.rows[self.anchor].height < 0.0 {
            self.offset += self.rows[self.anchor].height;
            self.anchor += 1;
        }
        if self.anchor == 0 && self.offset > top_room {
            self.offset = top_room;
        }
        let mut placed = Vec::new();
        let mut top = self.offset;
        for index in self.anchor..count {
            if top > cx.screen + OVER {
                break;
            }
            let shift = self.lay(ui, index, source.items, top, cx);
            if index == self.anchor {
                self.offset -= shift;
                top -= shift;
            }
            placed.push(Placed { index, top });
            top += self.rows[index].height;
        }
        // The ones just above, for the keyboard and for the next frame.
        let mut top = self.offset;
        let mut index = self.anchor;
        while index > 0 && top > -OVER {
            index -= 1;
            let height = self.rows[index].height;
            self.lay(ui, index, source.items, top - height, cx);
            top -= self.rows[index].height;
            placed.insert(0, Placed { index, top });
        }
        placed
    }

    /// The bottom of the last item when it is among the placed ones.
    fn end_of(&self, placed: &[Placed]) -> Option<f32> {
        let last = placed.last()?;
        (last.index + 1 == self.rows.len()).then(|| last.top + self.rows[last.index].height)
    }

    fn take_input(&mut self, ui: &Ui, rect: Rect, id: Id, cx: &Cx<'_>) -> f32 {
        let response = ui.interact(rect, id, Sense::focusable_noninteractive());
        response
            .widget_info(|| egui::WidgetInfo::labeled(egui::Role::ScrollView, true, "Messages"));
        if response.has_focus() {
            let filter = EventFilter {
                vertical_arrows: true,
                ..EventFilter::default()
            };
            ui.memory_mut(|memory| memory.set_focus_lock_filter(id, filter));
            theme::paint_inside_focus_ring(ui.painter(), rect, CornerRadius::same(4));
        }
        if !cx.active {
            return 0.0;
        }
        if response.has_focus() {
            let pressed = |key| ui.input(|input| input.key_pressed(key));
            let scroll = if pressed(Key::ArrowUp) {
                Some(Scroll::By(48.0))
            } else if pressed(Key::ArrowDown) {
                Some(Scroll::By(-48.0))
            } else if pressed(Key::Home) {
                Some(Scroll::Start)
            } else if pressed(Key::End) {
                Some(Scroll::End)
            } else {
                None
            };
            self.pending = scroll.or(self.pending.take());
        }
        if ui.rect_contains_pointer(rect) {
            ui.input(|input| input.smooth_scroll_delta().y)
        } else {
            0.0
        }
    }

    fn move_by(&mut self, delta: f32) {
        if delta == 0.0 {
            return;
        }
        self.glide = None;
        self.loose = false;
        if delta > 0.0 {
            self.follow = false;
        }
        self.offset += delta;
    }

    fn move_as_asked(&mut self, screen: f32, now: f64, moves: bool) {
        match self.pending.take() {
            None => {}
            Some(Scroll::By(delta)) => self.move_by(delta),
            Some(Scroll::Page(pages)) => self.move_by(-pages * (screen - 48.0).max(48.0)),
            Some(Scroll::Start) => {
                self.move_by(1.0);
                self.anchor = 0;
                self.offset = f32::MAX;
            }
            Some(Scroll::End) => {
                if !self.follow && moves {
                    let most = (screen / 2.0).min(OVER);
                    self.glide = Some(Glide {
                        from: self.below(screen).clamp(0.0, most),
                        since: now,
                    });
                }
                // The end glides from where it is told, not from where the
                // last item was.
                self.last = None;
                self.follow = true;
                self.loose = false;
            }
        }
    }

    /// About how much there is below the screen.
    fn below(&self, screen: f32) -> f32 {
        let anchor = self.anchor.min(self.rows.len());
        self.offset + heights(self.rows.range(anchor..)) + BOTTOM - screen
    }

    /// Draws the list into `rect`.
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        rect: Rect,
        id: Id,
        source: &Source<'_>,
        cx: &mut Cx<'_>,
    ) {
        self.frame += 1;
        #[cfg(test)]
        {
            self.laid_out = 0;
        }
        cx.screen = rect.height();
        cx.reveal = None;
        cx.selecting = None;
        cx.stops.clear();
        cx.boxes.clear();
        let width = (rect.width() - 2.0 * SIDE).clamp(80.0, COLUMN).round();
        let left = (rect.center().x - width / 2.0).round();
        self.sync(source.items);
        if (width - self.width).abs() > 0.5 {
            self.width = width;
            for (index, item) in source.items.iter().enumerate() {
                if self.rows[index].body.is_none() {
                    let before = index.checked_sub(1).map(|before| &source.items[before]);
                    self.rows[index].height = gap(before, item) + estimate(item, width);
                }
            }
        }
        let moves = motion(ui.ctx());
        cx.stop(id);
        let wheel = self.take_input(ui, rect, id, cx);
        let pointer = ui.input(|input| input.pointer.hover_pos());
        let inner = pointer.is_some_and(|at| self.boxes.iter().any(|inner| inner.contains(at)));
        if !inner {
            self.move_by(wheel);
        }
        self.move_as_asked(cx.screen, cx.now, moves);

        let top_room = match source.older {
            Older::No => TOP,
            _ => TOP_OLDER,
        };
        let placed = self.place_all(ui, source, top_room, moves, cx);
        let column = Pos2::new(left, rect.top());
        self.paint(ui, rect, column, source, &placed, cx);
        if inner && wheel != 0.0 {
            // What the box under the pointer left over.
            let rest = ui.input(|input| input.smooth_scroll_delta().y);
            if rest != 0.0 {
                self.move_by(rest);
                ui.ctx().request_repaint();
            }
        }
        self.after(ui, rect, cx);
        self.show_older(ui, rect, column, source, &placed, cx);
        self.show_bar(ui, rect, cx.corner, id.with("bar"));
        self.show_way_back(ui, rect, id.with("end"), cx);
        self.evict();
        self.boxes.clone_from(&cx.boxes);
    }

    fn place_all(
        &mut self,
        ui: &mut Ui,
        source: &Source<'_>,
        top_room: f32,
        moves: bool,
        cx: &mut Cx<'_>,
    ) -> Vec<Placed> {
        let mut placed = Vec::new();
        if self.rows.is_empty() {
            self.last = None;
            self.at_end = true;
            return placed;
        }
        if !self.follow {
            placed = self.place(ui, source, top_room, cx);
            if let Some(end) = self.end_of(&placed) {
                let place = cx.screen - BOTTOM;
                let mut last = self.rows.iter().rev().take(64);
                let moving = last.any(|row| row.fold.at(cx.now).1);
                if end > place + 0.5 {
                    // It grew out of the screen while its end was in sight.
                    self.follow = self.loose && self.at_end && !moving;
                } else if !self.loose {
                    self.follow = true;
                }
                self.at_end = end <= place + 0.5;
            } else {
                self.at_end = false;
            }
        }
        if self.follow {
            self.loose = false;
            placed = self.place_end(ui, source, 0.0, top_room, cx);
            if placed.is_empty() {
                placed = self.place(ui, source, top_room, cx);
                self.glide = None;
            } else {
                let past = self.glide(ui, &placed, moves, cx);
                for item in &mut placed {
                    item.top += past;
                }
            }
            self.at_end = true;
            let first = placed
                .iter()
                .find(|item| item.top + self.rows[item.index].height > 0.0);
            if let Some(first) = first {
                self.anchor = first.index;
                self.offset = first.top;
            }
        }
        self.last = placed
            .last()
            .filter(|_| self.follow)
            .map(|last| (self.rows[last.index].id.clone(), last.top));
        placed
    }

    /// How far below its place the end still is.
    fn glide(&mut self, ui: &Ui, placed: &[Placed], moves: bool, cx: &Cx<'_>) -> f32 {
        if !moves {
            self.glide = None;
            return 0.0;
        }
        let left = self.glide.as_ref().map_or(0.0, |glide| {
            let time = ((cx.now - glide.since) / GLIDE).clamp(0.0, 1.0) as f32;
            glide.from * (1.0 - time).powi(3)
        });
        let grown = self.last.as_ref().and_then(|(id, top)| {
            let now = placed.iter().find(|item| self.rows[item.index].id == *id)?;
            Some(top - now.top)
        });
        let shown = if self.glide.is_some() { self.past } else { 0.0 };
        let past = match grown {
            // It grew since the last frame: the way starts anew from what is
            // on screen.
            Some(grown) if grown > shown + 0.5 => {
                let past = grown.min((cx.screen / 2.0).min(OVER));
                self.glide = Some(Glide {
                    from: past,
                    since: cx.now,
                });
                past
            }
            _ => left,
        };
        if past < 0.5 {
            self.glide = None;
            self.past = 0.0;
            return 0.0;
        }
        self.past = past;
        ui.ctx().request_repaint();
        past
    }

    fn paint(
        &mut self,
        ui: &mut Ui,
        rect: Rect,
        column: Pos2,
        source: &Source<'_>,
        placed: &[Placed],
        cx: &mut Cx<'_>,
    ) {
        let old = ui.clip_rect();
        ui.set_clip_rect(old.intersect(rect));
        for Placed { index, top } in placed {
            let item = &source.items[*index];
            let above = gap(index.checked_sub(1).map(|at| &source.items[at]), item);
            let row = &mut self.rows[*index];
            // What moves from frame to frame moves by whole points: text
            // stays sharp.
            let origin = column + egui::vec2(0.0, (top + above).round());
            let open = row.fold.open;
            let Some(body) = row.body.as_mut() else {
                continue;
            };
            if body.paint(ui, item, origin, open, cx) {
                row.fold = Fold {
                    open: !open,
                    from: if motion(ui.ctx()) {
                        row.fold.at(cx.now).0
                    } else if open {
                        0.0
                    } else {
                        1.0
                    },
                    since: cx.now,
                };
                self.follow = false;
                self.loose = true;
                self.glide = None;
                ui.ctx().request_repaint();
            }
        }
        ui.set_clip_rect(old);
    }

    /// Follows the keyboard and the selection.
    fn after(&mut self, ui: &Ui, rect: Rect, cx: &Cx<'_>) {
        let mut delta = 0.0;
        if let Some((range, to_top)) = cx.reveal {
            let room = 16.0;
            if to_top || range.min < rect.top() + room {
                delta = rect.top() + room - range.min;
            } else if range.max > rect.bottom() - room {
                delta = (rect.bottom() - room - range.max).max(rect.top() + room - range.min);
            }
        }
        if let Some(beyond) = cx.selecting.filter(|beyond| *beyond != 0.0) {
            delta = -(beyond * 0.3).clamp(-60.0, 60.0);
        }
        if delta.abs() > 0.5 {
            if delta < 0.0 && self.follow {
                return;
            }
            self.move_by(delta);
            ui.ctx().request_repaint();
        }
    }

    fn show_older(
        &mut self,
        ui: &mut Ui,
        rect: Rect,
        column: Pos2,
        source: &Source<'_>,
        placed: &[Placed],
        cx: &mut Cx<'_>,
    ) {
        if source.older == Older::No {
            return;
        }
        let Some(first) = placed.first() else { return };
        let count = source.items.len();
        if source.older == Older::Yes && first.index <= EARLY && self.asked != Some(count) {
            self.asked = Some(count);
            cx.intents.push(ChatIntent::LoadOlder {
                parent: source.parent.cloned(),
            });
        }
        if first.index > 0 || first.top < 0.0 {
            return;
        }
        let at = column + egui::vec2(self.width / 2.0, first.top - 28.0);
        let old = ui.clip_rect();
        ui.set_clip_rect(old.intersect(rect));
        if source.older == Older::Yes && self.asked == Some(count) && self.frame > 2 {
            // It was asked for and did not come.
            let words = "Load earlier messages";
            let id = Id::unique(("made-chat-older", cx.serial, source.parent));
            let left = at - egui::vec2(70.0, 12.0);
            if small_button(ui, left, words, id, cx).1 {
                cx.intents.push(ChatIntent::LoadOlder {
                    parent: source.parent.cloned(),
                });
            }
        } else {
            let font = crate::render::document_font(12.5, false, false);
            let words = "Loading earlier messages…";
            let align = egui::Align2::CENTER_CENTER;
            ui.painter()
                .text(at, align, words, font, theme::TEXT_TERTIARY);
        }
        ui.set_clip_rect(old);
    }

    fn show_bar(&mut self, ui: &Ui, rect: Rect, corner: f32, id: Id) {
        if self.rows.is_empty() {
            return;
        }
        // Adding up 2,000 heights takes about a microsecond.
        let whole = heights(self.rows.iter()) + TOP + BOTTOM;
        if whole <= rect.height() + 1.0 {
            self.grip = None;
            return;
        }
        let above = heights(self.rows.range(..self.anchor)) + TOP - self.offset;
        let track = Rect::from_min_max(
            egui::pos2(rect.right() - BAR, rect.top().max(corner) + 2.0),
            egui::pos2(rect.right(), rect.bottom() - 2.0),
        );
        let long = (rect.height() / whole * track.height()).max(28.0);
        let way = whole - rect.height();
        let room = track.height() - long;
        let place = (above / way).clamp(0.0, 1.0) * room;
        let response = ui.interact(track, id, Sense::DRAG | Sense::CLICK);
        let pressed = ui.input(|input| input.pointer.primary_down());
        if !pressed {
            self.grip = None;
        }
        if response.is_pointer_button_down_on() && pressed {
            if let Some(at) = response.interact_pointer_pos() {
                let within = at.y - track.top();
                let grip = *self.grip.get_or_insert_with(|| {
                    if (place..=place + long).contains(&within) {
                        within - place
                    } else {
                        long / 2.0
                    }
                });
                let wanted = ((within - grip) / room.max(1.0)).clamp(0.0, 1.0) * way;
                if (wanted - above).abs() > 0.5 {
                    self.go_to(wanted);
                    ui.ctx().request_repaint();
                }
            }
        }
        let lit = response.hovered() || self.grip.is_some();
        // Hidden at rest, like every bar of Made.
        let near = self.grip.is_some() || ui.rect_contains_pointer(rect);
        let time = if motion(ui.ctx()) { 0.14 } else { 0.0 };
        let shown = ui.ctx().animate_bool_with_time(id, near, time);
        if shown <= 0.0 {
            return;
        }
        let width = if lit { 6.0 } else { 4.0 };
        let thumb = Rect::from_min_size(
            egui::pos2(track.right() - width - 2.0, track.top() + place),
            egui::vec2(width, long),
        );
        let color = if lit {
            theme::SCROLL_THUMB_HOVER
        } else {
            theme::SCROLL_THUMB.gamma_multiply(0.55)
        };
        ui.painter()
            .rect_filled(thumb, CornerRadius::same(3), color.gamma_multiply(shown));
    }

    /// Shows what is `wanted` below the start.
    fn go_to(&mut self, wanted: f32) {
        self.glide = None;
        self.loose = false;
        self.follow = false;
        let mut top = TOP - wanted;
        self.anchor = 0;
        for (index, row) in self.rows.iter().enumerate() {
            self.anchor = index;
            if top + row.height > 0.0 {
                break;
            }
            top += row.height;
        }
        self.offset = top;
    }

    /// The control that goes to the end, which tells when something came.
    fn show_way_back(&mut self, ui: &Ui, rect: Rect, id: Id, cx: &mut Cx<'_>) {
        let count = self.rows.len();
        if self.follow {
            self.unseen = false;
            self.seen = count;
            return;
        }
        self.unseen |= count > self.seen && self.seen > 0;
        self.seen = count;
        if self.at_end || self.below(rect.height()) < FAR {
            self.unseen = false;
            return;
        }
        let words = if self.unseen {
            "New messages"
        } else {
            "Newest"
        };
        let font = crate::render::document_font(12.5, false, false);
        let color = theme::TEXT_PRIMARY;
        let galley = ui.painter().layout_no_wrap(words.to_owned(), font, color);
        let size = egui::vec2(galley.size().x + 44.0, 28.0);
        let center = egui::pos2(rect.center().x, rect.bottom() - 26.0);
        let place = Rect::from_center_size(center, size);
        let (response, pressed) = row_button(ui, place, id, words, cx);
        let radius = CornerRadius::same(14);
        let fill = if response.hovered() {
            theme::BG_SELECTED
        } else {
            theme::BG_ELEVATED
        };
        let painter = ui.painter();
        painter.add(theme::SHADOW_FLOAT.as_shape(place, radius));
        painter.rect_filled(place, radius, fill);
        let line = if self.unseen {
            theme::ACCENT
        } else {
            theme::BORDER_CONTROL
        };
        painter.rect_stroke(place, radius, Stroke::new(1.0, line), StrokeKind::Inside);
        let at = egui::pos2(place.left() + 14.0, center.y - galley.size().y / 2.0);
        let icon = egui::pos2(place.right() - 18.0, center.y);
        painter.galley(at, galley, color);
        let icon = Rect::from_center_size(icon, egui::Vec2::splat(14.0));
        theme::paint_icon(painter, icon, IconGlyph::ChevronDown, color);
        if response.has_focus() {
            theme::paint_focus_ring(ui, place, radius, theme::BG_CARD);
        }
        if pressed {
            self.follow();
            ui.ctx().request_repaint();
        }
    }

    /// Lets go of what was laid out and is far from the screen.
    fn evict(&mut self) {
        // Only rows around the anchor were touched: when there is little to
        // let go of, nothing is looked at.
        if !self.frame.is_multiple_of(32) {
            return;
        }
        let mut held: Vec<(u64, usize)> = self
            .rows
            .iter()
            .enumerate()
            .filter(|(_, row)| row.body.is_some() && row.used != self.frame)
            .map(|(index, row)| (row.used, index))
            .collect();
        if held.len() > KEPT {
            held.sort_unstable();
            for (_, index) in &held[..held.len() - KEPT] {
                self.rows[*index].body = None;
            }
        }
    }
}

fn heights<'a>(rows: impl Iterator<Item = &'a Row>) -> f32 {
    rows.map(|row| row.height).sum()
}
