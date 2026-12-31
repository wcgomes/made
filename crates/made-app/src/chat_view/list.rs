//! The list of the items of one conversation, or of one subagent.
//!
//! Only items near the visible part are laid out; the others keep the height
//! they had, or an estimate. The list holds on to something on screen: to its
//! end while it follows the conversation, otherwise to the first item that is
//! visible, so that nothing that the user reads moves when heights change.

use std::collections::{HashMap, HashSet, VecDeque};
use std::ops::Range;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

use eframe::egui::{
    self, CornerRadius, EventFilter, Id, Key, Pos2, Rangef, Rect, Sense, Stroke, StrokeKind, Ui,
};
use made_chat::{Activity, Item, ItemId, ItemKind, Older, StepState, TaskId, TaskState};

use super::block::{self, Summary, Tally, TOGETHER};
use super::item::{
    estimate, gap, row_button, small_button, Body, Cx, Extent, Kept, Target, HEAD, INDENT,
};
use super::{changes, kit, motion, words, ChatIntent};
use crate::theme::{self, paint_line_icon, LineIcon};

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
/// How long something is looked for, and how long it shines.
const SEEK: f64 = 3.0;
const SHINE: f64 = 1.4;
/// Items at the end that are looked at in every frame. Those before change no
/// more.
const LAST: usize = 64;
/// How far a call goes up into the line of its block, and from how far below a
/// new one comes.
const RISE: f32 = 22.0;
const COME: f32 = 28.0;
/// Time in one frame to compare the changes that the lines of blocks add up.
const COMPARE: Duration = Duration::from_millis(4);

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
    place: Place,
    /// The user opened the block that it is in.
    shown: bool,
    /// One of the newest of a block at work, and one that the user opened
    /// while its block was closed: both show below the line.
    latest: bool,
    held: bool,
    /// What the agent made in the block that ends here.
    kept: Option<Box<Kept>>,
    /// The lines that its item added and removed, for one of its revisions.
    changed: Option<(u64, Option<(usize, usize)>)>,
    /// What the line of the block that begins here showed.
    tally: Option<Box<Tally>>,
    look: Option<Look>,
    turn: Turn,
    /// When it was drawn last on screen.
    drawn: f64,
}

/// How a call below the line of its block was drawn last, which is all that is
/// left of it when it goes.
struct Look {
    shapes: Vec<egui::Shape>,
    /// Where the line was.
    line: Pos2,
    /// How far below it the call was, and how much of it showed.
    below: f32,
    shown: f32,
}

/// The way of a call to its place below the line.
enum Turn {
    Still,
    /// Others came or went, or it did. Off screen its time passes too.
    Begins {
        since: f64,
    },
    Runs {
        from: f32,
        /// How much of it showed when this began.
        shown: f32,
        since: f64,
    },
}

/// A call that goes up into the line of its block.
struct Leaving {
    block: ItemId,
    look: Look,
    since: f64,
}

/// Where a row stands: alone, or in a block under one line.
#[derive(PartialEq)]
enum Place {
    Alone,
    First(Block),
    Within,
}

struct Block {
    count: usize,
    /// Tells whether anything in it changed.
    key: u64,
    /// Made when it comes on screen.
    line: Option<Box<Summary>>,
    /// The lines of all changes are in it.
    whole: bool,
}

impl PartialEq for Block {
    fn eq(&self, other: &Self) -> bool {
        (self.count, self.key) == (other.count, other.key)
    }
}

/// What the height of a row has besides its item.
#[derive(Clone, Copy)]
struct Room {
    hidden: bool,
    above: f32,
    below: f32,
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
            place: Place::Alone,
            shown: false,
            latest: false,
            held: false,
            kept: None,
            changed: None,
            tally: None,
            look: None,
            turn: Turn::Still,
            drawn: f64::NEG_INFINITY,
        }
    }

    /// The line of a closed block tells about it.
    fn is_brief(&self) -> bool {
        self.place != Place::Alone && !self.shown
    }

    /// It is behind that line.
    fn hidden(&self) -> bool {
        self.is_brief() && !self.latest && !self.held
    }

    fn room(&self) -> Room {
        let kept = self.kept.as_ref().filter(|_| self.is_brief());
        Room {
            hidden: self.hidden(),
            above: self.above,
            below: kept.map_or(0.0, |kept| kept.height),
        }
    }

    /// Whether the lines that its item changed are known.
    fn is_compared(&self, item: &Item) -> bool {
        match &item.kind {
            ItemKind::Tool(tool) if !tool.changes.is_empty() => self
                .changed
                .is_some_and(|(known, _)| known == item.revision()),
            _ => true,
        }
    }

    /// The lines that its item added and removed. A change is compared once.
    fn changed(&mut self, item: &Item) -> Option<(usize, usize)> {
        let ItemKind::Tool(tool) = &item.kind else {
            return None;
        };
        let known = self.changed.filter(|(known, _)| *known == item.revision());
        let (_, sum) = known.unwrap_or_else(|| {
            let counts = tool.changes.iter();
            let counts = counts.filter_map(|change| changes::counts(&change.diff));
            let sum = counts.reduce(|sum, count| (sum.0 + count.0, sum.1 + count.1));
            (item.revision(), sum)
        });
        self.changed = Some((item.revision(), sum));
        sum
    }

    /// Paints what the agent made below its closed block. Returns whether that
    /// is to open.
    fn paint_kept(&mut self, ui: &mut Ui, block: &ItemId, origin: Pos2, cx: &mut Cx<'_>) -> bool {
        let is_brief = self.is_brief();
        let kept = self.kept.as_mut().filter(|_| is_brief);
        kept.is_some_and(|kept| kept.paint(ui, block.as_str(), origin, cx))
    }

    /// The room between the line of its block and the first call, the same as
    /// between two calls.
    fn below_line(&self) -> f32 {
        if self.hidden() {
            0.0
        } else {
            3.0
        }
    }

    /// The room above it, and that of the line of its block.
    fn lead(&self, before: Option<&Item>, item: &Item) -> f32 {
        match self.place {
            Place::Alone => gap(before, item),
            Place::First(..) => gap(before, item) + HEAD + self.below_line(),
            Place::Within if self.hidden() => 0.0,
            Place::Within => gap(before, item),
        }
    }
}

impl Row {
    /// How far from its place `below` the line the call is now, and how much of
    /// it shows.
    fn turn(&mut self, below: f32, now: f64) -> (f32, f32) {
        if let Turn::Begins { since } = self.turn {
            let (from, shown) = match &self.look {
                Some(look) => (look.below - below, look.shown),
                // It stood alone until now.
                None if block::in_sight(self.drawn, now) => (0.0, 1.0),
                None => (COME, 0.0),
            };
            self.turn = Turn::Runs { from, shown, since };
        }
        if let Turn::Runs { from, shown, since } = self.turn {
            if let Some(share) = block::turned(since, now) {
                return (from * (1.0 - share), shown + (1.0 - shown) * share);
            }
        }
        self.turn = Turn::Still;
        (0.0, 1.0)
    }
}

fn line_id(serial: u64, first: &ItemId) -> Id {
    Id::unique(("made-chat-block", serial, first.as_str()))
}

/// An item on screen, from the top of the visible part.
#[derive(Clone, Copy)]
struct Placed {
    index: usize,
    top: f32,
}

/// The viewport of the list this frame and whether it stayed where it was.
#[derive(Clone, Copy)]
struct Viewport {
    top: f32,
    same: bool,
}

/// When an item was sent or finished, and for the last answer to a message
/// how long the agent took and with what. Also the seconds until these words change.
fn when(items: &VecDeque<Item>, index: usize, works: bool) -> Option<(String, u64)> {
    let item = &items[index];
    let at = item.at?;
    let is_user = |item: &Item| matches!(item.kind, ItemKind::User(_));
    let answered = || {
        let from = items.range(..index).rposition(is_user)?;
        let after = |item: &&Item| matches!(item.kind, ItemKind::User(_) | ItemKind::Answer(_));
        let is_last = match items.range(index + 1..).find(after) {
            Some(next) => is_user(next),
            // More may come.
            None => !works,
        };
        is_last.then_some(from)
    };
    let from = if is_user(item) { None } else { answered() };
    let took = from.and_then(|from| at.duration_since(items[from].at?).ok());
    let (mut words, left) = words::when(at, SystemTime::now(), took);
    if let Some(from) = from {
        let parts = items.range(from + 1..).take_while(|item| !is_user(item));
        words += &words::made(parts.filter_map(|item| item.made.as_ref()));
    }
    Some((words, left))
}

/// Something that comes on screen at the wish of the user.
struct Seek {
    item: ItemId,
    target: Target,
    /// It is given up then: what is shown may not hold it.
    until: f64,
    /// Its item was brought near the screen.
    near: bool,
    /// Frames in which it was found: heights become known only then.
    found: u8,
}

/// What the user was brought to, which shines for a moment.
struct Mark {
    item: ItemId,
    /// From the top left corner of the item.
    rect: Rect,
    since: f64,
}

/// A block that the user opened. It stays in its place, also while its images
/// load.
struct Opened {
    first: ItemId,
    /// The state of what is in it, and how tall it was then.
    key: u64,
    height: f32,
    /// It was not laid out since.
    fresh: bool,
}

/// The end coming into view.
struct Glide {
    from: f32,
    since: f64,
}

pub(super) enum Scroll {
    /// To the item at this place.
    To(usize),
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
    opened: Option<Opened>,
    leaving: Vec<Leaving>,
    /// The end was on screen in the last frame.
    at_end: bool,
    glide: Option<Glide>,
    /// Where the last item was on screen in the last frame.
    last: Option<(ItemId, f32)>,
    /// Something new came below the visible part.
    unseen: bool,
    seen: usize,
    asked: Option<usize>,
    pending: Option<Scroll>,
    seek: Option<Seek>,
    mark: Option<Mark>,
    grip: Option<f32>,
    /// How far below its place the end was in the last frame.
    past: f32,
    /// The top and height of the viewport last frame.
    view: Option<(f32, f32)>,
    frame: u64,
    boxes: Vec<Rect>,
    /// The last item with steps.
    steps: Option<usize>,
    /// Tasks that stand in the conversation.
    named: HashSet<TaskId>,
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
            opened: None,
            leaving: Vec::new(),
            at_end: true,
            glide: None,
            last: None,
            unseen: false,
            seen: 0,
            asked: None,
            pending: None,
            seek: None,
            mark: None,
            grip: None,
            past: 0.0,
            view: None,
            frame: 0,
            boxes: Vec::new(),
            steps: None,
            named: HashSet::new(),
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

    /// Brings `target` of the item `item` on screen.
    pub(super) fn seek(&mut self, item: ItemId, target: Target, now: f64) {
        self.mark = None;
        self.seek = Some(Seek {
            item,
            target,
            until: now + SEEK,
            near: false,
            found: 0,
        });
    }

    /// Shows the item that is looked for, and scrolls to it unless it is on
    /// screen.
    fn go_near(&mut self, items: &VecDeque<Item>, screen: f32, now: f64) {
        let Some(seek) = &mut self.seek else { return };
        let index = items.iter().position(|item| item.id == seek.item);
        let Some(index) = index.filter(|_| now < seek.until) else {
            self.seek = None;
            return;
        };
        if std::mem::replace(&mut seek.near, true) {
            return;
        }
        if let Some(first) = self.closed_block(index) {
            self.turn(items, first);
        }
        // What stands on screen stays where it is.
        let mut top = self.offset;
        let known = index >= self.anchor
            && self.rows.range(self.anchor..index).all(|row| {
                top += row.height;
                top < screen
            });
        let row = &self.rows[index];
        let whole = known && top + row.above >= 0.0 && top + row.height <= screen;
        self.follow = false;
        self.loose = true;
        self.glide = None;
        if !whole {
            self.pending = Some(Scroll::To(index));
        }
    }

    /// Where the steps of the agent are.
    pub(super) fn steps(&self) -> Option<usize> {
        self.steps
    }

    /// Whether the call that started the task is in the conversation.
    fn names(&self, task: &TaskId) -> bool {
        self.named.contains(task)
    }

    #[cfg(test)]
    pub(super) fn glides(&self) -> bool {
        self.glide.is_some()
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
    fn sync(&mut self, source: &Source<'_>, cx: &Cx<'_>) {
        let items = source.items;
        let first = self.rows.front().map(|row| row.id.clone());
        let from = if self.match_rows(items) {
            self.steps = None;
            self.named.clear();
            0
        } else {
            items.len().saturating_sub(LAST)
        };
        let older = first.is_some() && first != self.rows.front().map(|row| row.id.clone());
        self.look_at(source, from, older, cx);
    }

    /// Finds the blocks, the steps and the tasks among the items from `from`
    /// on. With `older` there are new ones at the start.
    fn look_at(&mut self, source: &Source<'_>, mut from: usize, older: bool, cx: &Cx<'_>) {
        let (items, conversation, folder) = (source.items, cx.conversation, cx.folder);
        let works = match source.parent {
            None => *conversation.activity() == Activity::Working,
            Some(task) => {
                let task = conversation.task(task);
                task.is_some_and(|task| task.state == TaskState::Running)
            }
        };
        while from > 0 && self.rows[from - 1].place != Place::Alone {
            from -= 1;
        }
        let mut start = from;
        while start < items.len() {
            let run = items
                .range(start..)
                .take_while(|item| block::folds(item, conversation));
            let count = run.count();
            for (index, item) in items.range(start..start + count.max(1)).enumerate() {
                match &item.kind {
                    // A list that the agent emptied has the place of those
                    // before it. A call that only begins says nothing yet.
                    ItemKind::Plan(plan)
                        if !plan.steps.is_empty()
                            || plan.text.is_empty() && item.state == made_chat::ItemState::Done =>
                    {
                        self.steps = Some(start + index);
                    }
                    ItemKind::Tool(tool) => {
                        if let Some(task) = tool.task.as_ref().filter(|task| !self.names(task)) {
                            self.named.insert(task.clone());
                        }
                    }
                    _ => {}
                }
            }
            if count < TOGETHER {
                self.stand_alone(items, start);
                start += 1;
                continue;
            }
            let range = start..start + count;
            // Earlier calls take the line of the block to them. What comes
            // after the block stays where it is.
            let held = older && range.contains(&self.anchor);
            let below = self.anchor..range.end;
            let before = held.then(|| heights(self.rows.range(below.clone())));
            self.group(items, range, works, folder, cx.now);
            if let Some(before) = before {
                self.offset += before - heights(self.rows.range(below));
            }
            start += count;
        }
    }

    /// Takes a row out of the block it was in.
    fn stand_alone(&mut self, items: &VecDeque<Item>, index: usize) {
        let row = &mut self.rows[index];
        if row.place == Place::Alone {
            return;
        }
        let was = row.room();
        row.place = Place::Alone;
        row.shown = false;
        row.kept = None;
        row.tally = None;
        row.look = None;
        self.size(items, index, was);
    }

    /// Makes one block of the rows in `range`.
    fn group(
        &mut self,
        items: &VecDeque<Item>,
        range: Range<usize>,
        works: bool,
        folder: &Path,
        now: f64,
    ) {
        let first = range.start;
        let count = range.len();
        let of = || items.range(range.clone());
        let live = works && range.end == items.len();
        let key = block::key(of(), live);
        if let Place::First(block) = &self.rows[first].place {
            if block.count == count && block.key == key {
                return;
            }
        }
        let grouped = |row: &Row| row.place != Place::Alone;
        let shown = self.rows.range(range.clone()).any(|row| row.shown);
        let latest = if live {
            block::latest(of())
        } else {
            Vec::new()
        };
        let made = block::Made::of(of());
        let mut kept = (!made.is_empty()).then(|| Box::new(Kept::new(made, folder)));
        let row = &mut self.rows[first];
        if live && row.place == Place::Alone && block::in_sight(row.drawn, now) {
            row.tally = Some(Box::new(Tally::new(row.drawn)));
        }
        // What changed while nobody saw the block does not move.
        let in_sight = row.tally.as_ref().is_some_and(|tally| tally.in_sight(now));
        let block = self.rows[first].id.clone();
        // What follows a block that closes takes the place of its calls.
        let is_last = range.end == items.len();
        let mut turns = false;
        for index in range.clone() {
            let row = &mut self.rows[index];
            let was = row.room();
            // What the user opened stays when a block forms around it.
            row.held |= !grouped(row) && row.fold.open;
            row.shown = shown;
            row.latest = latest.contains(&(index - first));
            row.kept = kept.take_if(|_| index + 1 == range.end);
            row.place = if index == first {
                Place::First(Block {
                    count,
                    key,
                    line: None,
                    whole: false,
                })
            } else {
                row.tally = None;
                Place::Within
            };
            turns |= row.latest && !block::in_sight(row.drawn, now);
            if row.hidden() {
                row.drawn = f64::NEG_INFINITY;
                row.turn = Turn::Still;
                if let Some(look) = row.look.take() {
                    turns = true;
                    // One that is open is too tall to go into a line.
                    if in_sight && is_last && !row.fold.open {
                        self.leaving.push(Leaving {
                            block: block.clone(),
                            look,
                            since: now,
                        });
                    }
                }
            }
            self.size(items, index, was);
        }
        for row in self.rows.range_mut(range) {
            if !in_sight {
                row.look = None;
                row.turn = Turn::Still;
            } else if turns && row.latest && !row.shown {
                row.turn = Turn::Begins { since: now };
            }
        }
    }

    /// Counts what the block that begins at `first` did. Returns whether that
    /// is all: comparing many changes goes on in the next frames.
    fn tell(&mut self, items: &VecDeque<Item>, first: usize, until: Instant) -> bool {
        let Place::First(block) = &self.rows[first].place else {
            return true;
        };
        if block.whole {
            return true;
        }
        let range = first..first + block.count;
        let of = items.range(range.clone());
        let of = of.zip(self.rows.range_mut(range.clone()));
        let mut left = of.filter(|(item, row)| !row.is_compared(item));
        // One at least, so that it comes to an end.
        for (item, row) in left.by_ref() {
            row.changed(item);
            if Instant::now() >= until {
                break;
            }
        }
        let whole = left.next().is_none();
        let of = items.range(range.clone()).zip(self.rows.range_mut(range));
        let line = Summary::of(of.map(|(item, row)| {
            let changed = if whole { row.changed(item) } else { None };
            (item, changed)
        }));
        if let Place::First(block) = &mut self.rows[first].place {
            block.line = Some(Box::new(line));
            block.whole = whole;
        }
        whole
    }

    /// Whether the block that the user opened grew by itself since the last
    /// frame, and not by what the agent does.
    fn opened_grew(&mut self) -> bool {
        let Some(opened) = &mut self.opened else {
            return false;
        };
        let first = self.rows.iter().rposition(|row| row.id == opened.first);
        let block = first.and_then(|first| match &self.rows[first].place {
            Place::First(block) => Some((first..first + block.count, block.key)),
            _ => None,
        });
        let Some((range, key)) = block else {
            self.opened = None;
            return false;
        };
        let height = heights(self.rows.range(range));
        let same = opened.fresh || opened.key == key;
        let grew = same && height > opened.height + 0.5;
        opened.fresh = false;
        opened.key = key;
        opened.height = height;
        grew
    }

    /// Gives a row its height after its place changed from `was`.
    fn size(&mut self, items: &VecDeque<Item>, index: usize, was: Room) {
        let before = index.checked_sub(1).map(|before| &items[before]);
        let row = &mut self.rows[index];
        // The anchor holds on to the item, not to the room above it.
        row.above = row.lead(before, &items[index]);
        let now = row.room();
        if now.hidden {
            row.body = None;
            row.height = now.above + now.below;
        } else if was.hidden {
            row.height = now.above + estimate(&items[index], self.width) + now.below;
        } else {
            row.height += now.above - was.above + now.below - was.below;
        }
    }

    /// Opens or closes the block that begins at `first`.
    fn turn(&mut self, items: &VecDeque<Item>, first: usize) {
        let Place::First(block) = &self.rows[first].place else {
            return;
        };
        let end = (first + block.count).min(self.rows.len());
        let shown = !self.rows[first].shown;
        for index in first..end {
            let row = &mut self.rows[index];
            let was = row.room();
            row.shown = shown;
            row.held = false;
            self.size(items, index, was);
        }
    }

    /// Where the block begins that the row is in, unless that is open.
    fn closed_block(&self, index: usize) -> Option<usize> {
        let row = &self.rows[index];
        if row.place == Place::Alone || row.shown {
            return None;
        }
        let mut before = (0..=index).rev();
        before.find(|at| matches!(self.rows[*at].place, Place::First(_)))
    }

    /// Makes the rows those of `items`. Returns whether there are other ones
    /// than before.
    fn match_rows(&mut self, items: &VecDeque<Item>) -> bool {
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
            return false;
        }
        if count == 0 {
            self.anchor = 0;
            self.append(items);
            return true;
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
            return true;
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
        true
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
        let row = &mut self.rows[index];
        let above = row.lead(index.checked_sub(1).map(|before| &items[before]), item);
        row.above = above;
        let wide = self.width;
        let below = |row: &mut Row, ui: &mut Ui, top: f32, cx: &mut Cx<'_>| {
            let is_brief = row.is_brief();
            let kept = row.kept.as_mut().filter(|_| is_brief);
            kept.map_or(Extent::default(), |kept| {
                let visible = Rangef::new(-top, cx.screen - top);
                kept.lay_out(ui, (wide, visible), cx)
            })
        };
        if row.hidden() {
            let extent = below(row, ui, top + above, cx);
            row.height = above + extent.height;
            return extent.shift;
        }
        let is_brief = row.is_brief();
        let inset = if row.place == Place::Alone {
            0.0
        } else {
            INDENT
        };
        let last = match items.get(index + 1) {
            Some(next) => matches!(next.kind, ItemKind::User(_)),
            None => *cx.conversation.activity() != Activity::Working,
        };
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
        let width = self.width - inset;
        let extent = body.lay_out(ui, item, (width, visible), open, (last, is_brief), cx);
        let kept = below(row, ui, top + extent.height, cx);
        row.height = above + extent.height + kept.height;
        extent.shift + kept.shift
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
        let row = &mut self.rows[self.anchor];
        let above = row.lead(before, &source.items[self.anchor]);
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
        let pointer = ui.input(|input| input.pointer.hover_pos());
        let covered = cx.covered.zip(pointer);
        if covered.is_some_and(|(covered, at)| covered.contains(at)) {
            return 0.0;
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
            Some(Scroll::To(index)) => {
                self.move_by(1.0);
                self.anchor = index.min(self.rows.len().saturating_sub(1));
                self.offset = 16.0;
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

    /// The item that holds the place on screen, and where it is.
    pub(super) fn place_now(&self) -> (usize, f32) {
        (self.anchor, self.offset)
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
        self.sync(source, cx);
        if (width - self.width).abs() > 0.5 {
            self.width = width;
            for (index, item) in source.items.iter().enumerate() {
                if self.rows[index].body.is_none() {
                    let before = index.checked_sub(1).map(|before| &source.items[before]);
                    let row = &mut self.rows[index];
                    row.height = row.lead(before, item);
                    if !row.hidden() {
                        row.height += estimate(item, width);
                    }
                    row.height += row.room().below;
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
        self.go_near(source.items, cx.screen, cx.now);
        self.move_as_asked(cx.screen, cx.now, moves);

        let top_room = match source.older {
            Older::No => TOP,
            _ => TOP_OLDER,
        };
        let view = (rect.top(), rect.height());
        let same = self.view == Some(view);
        self.view = Some(view);
        let viewport = Viewport { top: view.0, same };
        let placed = self.place_all(ui, source, top_room, moves, viewport, cx);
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
        viewport: Viewport,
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
            let grew = self.opened_grew();
            if let Some(end) = self.end_of(&placed) {
                let place = cx.screen - BOTTOM;
                let mut last = self.rows.iter().rev().take(64);
                let moving = last.any(|row| row.fold.at(cx.now).1);
                if end > place + 0.5 {
                    // It grew out of the screen while its end was in sight.
                    self.follow = self.loose && self.at_end && !moving && !grew;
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
                let past = self.glide(ui, &placed, moves, viewport, cx);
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
            .map(|last| {
                // The newest calls of a closed block take turns below its
                // line, which stays where it is.
                let first = self.closed_block(last.index);
                let first = first.and_then(|first| placed.iter().find(|item| item.index == first));
                first.unwrap_or(last)
            })
            .map(|last| (self.rows[last.index].id.clone(), viewport.top + last.top));
        placed
    }

    /// How far below its place the end still is.
    fn glide(
        &mut self,
        ui: &Ui,
        placed: &[Placed],
        moves: bool,
        viewport: Viewport,
        cx: &Cx<'_>,
    ) -> f32 {
        if !moves || !viewport.same {
            self.glide = None;
            self.past = 0.0;
            return 0.0;
        }
        let left = self.glide.as_ref().map_or(0.0, |glide| {
            let time = ((cx.now - glide.since) / GLIDE).clamp(0.0, 1.0) as f32;
            glide.from * (1.0 - time).powi(3)
        });
        let mut shrinks = false;
        let grown = self.last.as_ref().and_then(|(id, top)| {
            let now = placed.iter().find(|item| self.rows[item.index].id == *id)?;
            // A block that ends closes over its newest calls.
            shrinks = matches!(self.rows[now.index].place, Place::First(_));
            Some(top - (viewport.top + now.top))
        });
        let shown = if self.glide.is_some() { self.past } else { 0.0 };
        let past = match grown {
            // It grew since the last frame: the way starts anew from what is
            // on screen.
            Some(grown) if grown > shown + 0.5 || (shrinks && grown < shown - 0.5) => {
                let most = (cx.screen / 2.0).min(OVER);
                let past = grown.clamp(-most, most);
                self.glide = Some(Glide {
                    from: past,
                    since: cx.now,
                });
                past
            }
            _ => left,
        };
        if past.abs() < 0.5 {
            self.glide = None;
            self.past = 0.0;
            return 0.0;
        }
        self.past = past;
        // An answer that arrives keeps this going for minutes, and not every
        // screen holds the frames back.
        ui.ctx()
            .request_repaint_after(crate::metrics::ACTIVE_REPAINT_INTERVAL);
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
        let mut turned = None;
        let mut closed = None;
        let mut focus = None;
        let until = Instant::now() + COMPARE;
        let moves = motion(ui.ctx());
        // Where the line of the block is that the next rows are in.
        let mut line_at = None;
        self.leaving
            .retain(|leaving| moves && block::turned(leaving.since, cx.now).is_some());
        let mut turns = false;
        let by_key =
            ui.input(|input| input.key_pressed(Key::Enter) || input.key_pressed(Key::Space));
        for Placed { index, top } in placed {
            let item = &source.items[*index];
            let above = self.rows[*index].above;
            if let Place::First(_) = self.rows[*index].place {
                let at = column
                    + egui::vec2(
                        0.0,
                        (top + above - self.rows[*index].below_line() - HEAD).round(),
                    );
                let rect = Rect::from_min_size(at, egui::vec2(self.width, HEAD));
                if super::item::near(ui, rect) && !self.tell(source.items, *index, until) {
                    ui.ctx().request_repaint();
                }
                line_at = Some(at);
                for leaving in self.leaving.iter().filter(|it| it.block == item.id) {
                    leaving.paint(ui, at, cx.now);
                    turns = true;
                }
                let row = &mut self.rows[*index];
                let id = line_id(cx.serial, &item.id);
                if let Place::First(Block {
                    line: Some(line), ..
                }) = &row.place
                {
                    if super::item::near(ui, rect) {
                        let tally = row.tally.get_or_insert_default();
                        tally.take(line, cx.now, moves);
                        turns |= tally.turns();
                        if line.paint(ui, rect, id, row.shown, tally, cx) {
                            turned = Some(*index);
                        }
                    }
                }
            }
            // The first call of a block tells its controls from others: the
            // last one is another with each call.
            let row = &self.rows[*index];
            let closed_at = (row.kept.is_some() || row.held).then(|| self.closed_block(*index));
            let closed_at = closed_at.flatten();
            let block = closed_at.map(|first| &source.items[first].id);
            let row = &mut self.rows[*index];
            if row.hidden() {
                let origin = column + egui::vec2(0.0, (top + above).round());
                if block.is_some_and(|block| row.paint_kept(ui, block, origin, cx)) {
                    turned = closed_at;
                    focus = closed_at;
                }
                continue;
            }
            let inset = if row.place == Place::Alone {
                0.0
            } else {
                INDENT
            };
            // What moves from frame to frame moves by whole points: text
            // stays sharp.
            let mut origin = column + egui::vec2(inset, (top + above).round());
            let open = row.fold.open;
            let below = line_at.map(|line| (line, column.y + top + above - line.y));
            let mut below = below.filter(|_| moves && row.latest && row.is_brief());
            let mut shows = 1.0;
            if let Some((_, below)) = &mut below {
                let (away, share) = row.turn(*below, cx.now);
                *below += away;
                turns |= !matches!(row.turn, Turn::Still);
                origin.y = (origin.y + away).round();
                shows = share;
            }
            let Some(body) = row.body.as_mut() else {
                continue;
            };
            let seek = self.seek.as_mut().filter(|seek| seek.item == item.id);
            cx.seek = seek.as_ref().map(|seek| seek.target.clone());
            cx.sought = None;
            cx.when = None;
            if matches!(item.kind, ItemKind::User(_) | ItemKind::Answer(_)) {
                let size = egui::vec2(self.width, row.height - row.above);
                if ui.rect_contains_pointer(Rect::from_min_size(origin, size)) {
                    let works = *cx.conversation.activity() == Activity::Working;
                    if let Some((words, left)) = when(source.items, *index, works) {
                        cx.when = Some(words);
                        ui.ctx().request_repaint_after(Duration::from_secs(left));
                    }
                }
            }
            let opacity = ui.opacity();
            ui.multiply_opacity(shows);
            let first = below.map(|_| shapes_in(ui));
            let toggled = body.paint(ui, item, origin, open, cx);
            ui.set_opacity(opacity);
            row.look = below.zip(first).map(|((line, below), first)| Look {
                shapes: shapes_from(ui, first),
                line,
                below,
                shown: shows,
            });
            let size = egui::vec2(self.width, row.height - row.above);
            if super::item::near(ui, Rect::from_min_size(origin, size)) {
                row.drawn = cx.now;
            }
            if let (Some(seek), Some(place)) = (seek, cx.sought.take()) {
                seek.found += 1;
                if let Target::Thing(_) = seek.target {
                    self.mark = Some(Mark {
                        item: item.id.clone(),
                        rect: place.translate(-origin.to_vec2()),
                        since: cx.now,
                    });
                }
                // The words bring themselves on screen from now on.
                if seek.found > 3 || matches!(seek.target, Target::Words { .. }) {
                    self.seek = None;
                }
            }
            if let Some(mark) = self.mark.as_ref().filter(|mark| mark.item == item.id) {
                let place = mark.rect.translate(origin.to_vec2());
                if !paint_mark(ui, place, cx.now - mark.since) {
                    self.mark = None;
                }
            }
            let row = &mut self.rows[*index];
            let below = top + row.height - row.room().below;
            let below = column + egui::vec2(0.0, below.round());
            if block.is_some_and(|block| row.paint_kept(ui, block, below, cx)) {
                turned = closed_at;
                focus = closed_at;
            }
            let row = &mut self.rows[*index];
            if toggled {
                if row.is_brief() {
                    let was = row.room();
                    row.held = !open;
                    if row.hidden() {
                        closed = Some((*index, was));
                        focus = closed_at;
                    }
                }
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
        cx.seek = None;
        if turns {
            ui.ctx().request_repaint();
        }
        if self.seek.is_some() {
            ui.ctx().request_repaint();
        }
        ui.set_clip_rect(old);
        if let Some(first) = focus.filter(|_| by_key) {
            // The control that had it is gone.
            let id = line_id(cx.serial, &source.items[first].id);
            ui.memory_mut(|memory| memory.request_focus(id));
        }
        if let Some((index, was)) = closed {
            // The line of its block tells about it again.
            self.size(source.items, index, was);
        }
        if let Some(first) = turned {
            let range = match &self.rows[first].place {
                Place::First(block) => first..(first + block.count).min(self.rows.len()),
                _ => first..first,
            };
            let height = heights(self.rows.range(range));
            self.turn(source.items, first);
            self.opened = self.rows[first].shown.then(|| Opened {
                first: self.rows[first].id.clone(),
                key: 0,
                height,
                fresh: true,
            });
            self.follow = false;
            self.loose = true;
            self.glide = None;
            ui.ctx().request_repaint();
        }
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
            if small_button(ui, at, words, id, cx) {
                cx.intents.push(ChatIntent::LoadOlder {
                    parent: source.parent.cloned(),
                });
            }
        } else {
            let font = kit::font(12.5);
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
        let font = kit::font(12.5);
        let color = theme::TEXT_PRIMARY;
        let galley = ui.painter().layout_no_wrap(words.to_owned(), font, color);
        let size = egui::vec2(galley.size().x + 44.0, 28.0);
        let center = egui::pos2(rect.center().x, rect.bottom() - 26.0);
        let place = Rect::from_center_size(center, size);
        let (response, pressed) = row_button(ui, place, id, words, cx);
        let radius = CornerRadius::same(14);
        let fill = if response.hovered() {
            kit::SOFT
        } else {
            kit::MENU
        };
        let painter = ui.painter();
        painter.add(theme::SHADOW_FLOAT.as_shape(place, radius));
        painter.rect_filled(place, radius, fill);
        let line = if self.unseen {
            theme::ACCENT
        } else {
            kit::MENU_LINE
        };
        painter.rect_stroke(place, radius, Stroke::new(1.0, line), StrokeKind::Inside);
        let at = egui::pos2(place.left() + 14.0, center.y - galley.size().y / 2.0);
        let icon = egui::pos2(place.right() - 18.0, center.y);
        painter.galley(at, galley, color);
        paint_line_icon(painter, icon, 15.0, LineIcon::ChevronDown, color);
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

impl Leaving {
    /// Draws the call on its way up, below the line at `line`.
    fn paint(&self, ui: &Ui, line: Pos2, now: f64) {
        let Some(share) = block::turned(self.since, now) else {
            return;
        };
        let up = egui::vec2(0.0, (RISE * share).round());
        let mut painter = ui.painter().clone();
        painter.multiply_opacity((1.0 - share).powi(2));
        painter.extend(self.look.shapes.iter().map(|shape| {
            let mut shape = shape.clone();
            shape.translate(line - self.look.line - up);
            shape
        }));
    }
}

/// How many shapes were drawn so far where `ui` draws.
fn shapes_in(ui: &Ui) -> usize {
    let layer = ui.layer_id();
    let count = |layers: &egui::layers::GraphicLayers| layers.get(layer).map(|it| it.next_idx().0);
    ui.ctx().graphics(count).unwrap_or_default()
}

/// Those drawn since there were `first`.
fn shapes_from(ui: &Ui, first: usize) -> Vec<egui::Shape> {
    let layer = ui.layer_id();
    ui.ctx().graphics(|layers| {
        let shapes = layers
            .get(layer)
            .into_iter()
            .flat_map(|it| it.all_entries());
        shapes.skip(first).map(|it| it.shape.clone()).collect()
    })
}

/// Lets a place shine for a moment. Returns whether it still does.
fn paint_mark(ui: &Ui, rect: Rect, time: f64) -> bool {
    let left = SHINE - time;
    if left <= 0.0 {
        return false;
    }
    let shown = if motion(ui.ctx()) {
        ui.ctx().request_repaint();
        (left / 0.5).min(1.0) as f32
    } else {
        let left = std::time::Duration::from_secs_f64(left + 0.005);
        ui.ctx().request_repaint_after(left);
        1.0
    };
    let stroke = Stroke::new(2.0, theme::ACCENT.gamma_multiply(shown));
    let radius = CornerRadius::same(14);
    let place = rect.expand(3.0);
    ui.painter()
        .rect_stroke(place, radius, stroke, StrokeKind::Middle);
    true
}

/// The step that the agent is at, for the line above the message field.
pub(super) struct Now<'a> {
    pub(super) plan: &'a made_chat::Plan,
    pub(super) words: String,
    pub(super) done: usize,
    pub(super) all: usize,
    /// Whether the agent works, and on this step.
    pub(super) working: bool,
    pub(super) running: bool,
}

impl<'a> Now<'a> {
    /// `None` when no step is left. `working` is whether the agent works.
    pub(super) fn of(items: &'a VecDeque<Item>, index: usize, working: bool) -> Option<Self> {
        let ItemKind::Plan(plan) = &items.get(index)?.kind else {
            return None;
        };
        let find = |state| plan.steps.iter().find(|step| step.state == state);
        let running = find(StepState::Running);
        let step = running.or_else(|| find(StepState::Open))?;
        let states = plan.steps.iter().map(|step| step.state);
        let (done, all) = super::item::count_steps(states);
        Some(Self {
            plan,
            words: super::escape::one_line(&step.text, 200),
            done,
            all,
            working,
            running: working && running.is_some(),
        })
    }
}

fn heights<'a>(rows: impl Iterator<Item = &'a Row>) -> f32 {
    rows.map(|row| row.height).sum()
}
