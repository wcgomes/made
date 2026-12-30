//! The images, pages and files that the agent made or showed, in a panel over
//! the conversation, and the control that opens it.
//!
//! They come from the loaded items and from what the connection found before
//! those. No folder is searched, nothing is kept on disk, and no thumbnail is
//! read while the panel is closed.

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use eframe::egui::{
    self, Color32, CornerRadius, Id, Rect, Sense, Stroke, StrokeKind, Ui, UiBuilder,
};
use made_chat::{
    Activity, Conversation, Earlier, Image, ImageSource, Item, ItemId, ItemKind, ItemState, Older,
    TaskId, TaskState,
};

use super::escape::one_line;
use super::files::{things_of, Thing, Watch};
use super::images::Look;
use super::item::{
    faint_icon, file_name, image_name, near, page_words, paint_dashed, row_button, two_lines_in,
    Cx, REFUSED,
};
use super::kit::{self, icon_button};
use super::search::show_older;
use super::{motion, ChatIntent};
use crate::browser::PageKind;
use crate::theme::{self, paint_line_icon, LineIcon};

const WIDTH: f32 = 388.0;
const PAD: f32 = 14.0;
const GAP: f32 = 12.0;
const HEADER: f32 = 57.0;
const FOOT: f32 = 46.0;
const THUMB: f32 = 112.0;
const TILE: f32 = THUMB + 25.0;
const SECTION: f32 = 28.0;
const ROW: f32 = 52.0;
const ROW_GAP: f32 = 6.0;
/// A panel with less room than this above the message field takes the place
/// of the chat.
const LEAST: f32 = 320.0;
/// How long the number shines when there is one more.
const SHINE: f64 = 1.6;
const THUMB_GROUND: Color32 = Color32::from_rgb(0x10, 0x14, 0x1A);
const LIT: Color32 = Color32::from_rgb(0x2F, 0x37, 0x43);
const FILE_GROUND: Color32 = Color32::from_rgb(0x26, 0x2C, 0x36);

/// What tells one artifact from another.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) enum Name {
    File(PathBuf),
    Web(String),
    Data(Bytes),
}

/// The bytes of an image. Only a few of them make its hash: there can be
/// megabytes.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Bytes(Arc<[u8]>);

impl Hash for Bytes {
    fn hash<H: Hasher>(&self, state: &mut H) {
        let bytes = &self.0;
        bytes.len().hash(state);
        for part in 0..4 {
            let from = bytes.len() / 4 * part;
            bytes[from..(from + 32).min(bytes.len())].hash(state);
        }
    }
}

pub(super) fn name_of(thing: &Thing) -> Option<Name> {
    Some(match thing {
        Thing::File(path, _) => Name::File(path.clone()),
        Thing::Image(image) => match &image.source {
            ImageSource::File(path) => Name::File(path.to_path_buf()),
            ImageSource::Remote(address) => Name::Web(address.to_string()),
            ImageSource::Data { bytes, .. } => Name::Data(Bytes(Arc::clone(bytes))),
            ImageSource::Missing => return None,
        },
    })
}

pub(super) struct Artifact {
    pub(super) thing: Thing,
    pub(super) item: ItemId,
    /// The subagent whose item it is.
    pub(super) task: Option<TaskId>,
}

/// Where one stands among all, the subagent, the item and what it is.
type Found<'a> = ((usize, usize), Option<&'a TaskId>, &'a ItemId, &'a Thing);

/// What was found in the items of one list.
#[derive(Default)]
struct Scope {
    watch: Watch,
    /// The revision and the state of the items that were looked at.
    seen: HashMap<ItemId, (u64, ItemState)>,
    /// Of the items that have some.
    things: HashMap<ItemId, Vec<Thing>>,
}

impl Scope {
    /// Looks at the items that are new or changed. Returns whether what they
    /// show did.
    fn update(&mut self, items: &std::collections::VecDeque<Item>, cx: &Cx<'_>) -> bool {
        let from = self.watch.changed_from(items);
        let mut changed = false;
        if from == 0 && !self.seen.is_empty() {
            let here: HashSet<&ItemId> = items.iter().map(|item| &item.id).collect();
            self.seen.retain(|item, _| here.contains(item));
            let before = self.things.len();
            self.things.retain(|item, _| here.contains(item));
            // Others may come before those that stay.
            changed = before > 0 || before != self.things.len();
        }
        for item in items.range(from..) {
            let now = (item.revision(), item.state);
            if self.seen.get(&item.id) == Some(&now) {
                continue;
            }
            self.seen.insert(item.id.clone(), now);
            let things = things_of(item, cx.folder);
            if things.is_empty() {
                changed |= self.things.remove(&item.id).is_some();
            } else if self.things.get(&item.id) != Some(&things) {
                self.things.insert(item.id.clone(), things);
                changed = true;
            }
        }
        changed
    }
}

/// What the user wants from the panel.
pub(super) enum Wish {
    Close,
    /// The place of this one in the conversation.
    Place(usize),
}

#[derive(Default)]
pub(super) struct Gallery {
    main: Scope,
    /// Of the items that are not loaded.
    earlier: Scope,
    tasks: HashMap<TaskId, Scope>,
    /// Newest first.
    list: Vec<Artifact>,
    names: HashSet<Name>,
    open: bool,
    /// It takes the place of the chat.
    pub(super) fills: bool,
    /// When the last new one came.
    lit: Option<f64>,
    /// It came while nobody saw the control.
    late: bool,
    /// The keyboard goes into the panel.
    focus: bool,
    #[cfg(test)]
    pub(super) looked: usize,
}

impl Gallery {
    pub(super) fn is_open(&self) -> bool {
        self.open
    }

    pub(super) fn at(&self, index: usize) -> Option<&Artifact> {
        self.list.get(index)
    }

    /// All of them, newest first.
    pub(super) fn all(&self) -> &[Artifact] {
        &self.list
    }

    /// The same as [`Self::update`] while nobody sees the control, which shines
    /// for a new one when it is back.
    pub(super) fn update_unseen(&mut self, cx: &mut Cx<'_>) {
        let late = std::mem::take(&mut self.late);
        let lit = self.lit;
        self.update(cx);
        self.late = late || self.lit != lit;
    }

    pub(super) fn toggle(&mut self) {
        self.open = !self.open;
        self.focus = self.open;
    }

    pub(super) fn close(&mut self) {
        self.open = false;
    }

    /// Takes what is new in the conversation, once a frame.
    pub(super) fn update(&mut self, cx: &mut Cx<'_>) {
        if std::mem::take(&mut self.late) {
            self.lit = Some(cx.now);
        }
        let conversation = cx.conversation;
        let mut changed = self.main.update(conversation.items(None), cx);
        match conversation.earlier() {
            Earlier::Unasked if conversation.older(None) != Older::No => {
                cx.intents.push(ChatIntent::LookBack);
            }
            Earlier::Found { items, .. } => changed |= self.earlier.update(items, cx),
            // Until the answer is here, what was found stays.
            _ => {}
        }
        let tasks = conversation.tasks();
        for task in tasks {
            if !self.tasks.contains_key(&task.id) {
                self.tasks.insert(task.id.clone(), Scope::default());
            }
            if let Some(scope) = self.tasks.get_mut(&task.id) {
                changed |= scope.update(conversation.items(Some(&task.id)), cx);
            }
        }
        if self.tasks.len() > tasks.len() {
            self.tasks
                .retain(|id, _| tasks.iter().any(|task| task.id == *id));
            changed = true;
        }
        if changed {
            self.list_all(conversation, cx.now);
        }
    }

    /// Makes the list of all, newest first, each at its latest place.
    fn list_all(&mut self, conversation: &Conversation, now: f64) {
        let mut found: Vec<Found<'_>> = Vec::new();
        // Where the subagents were started.
        let mut calls: HashMap<&TaskId, usize> = HashMap::new();
        if let Earlier::Found { items, .. } = conversation.earlier() {
            let away = |item: &&Item| conversation.item(&item.id).is_none();
            for (index, item) in items.iter().filter(away).enumerate() {
                for thing in self.earlier.things.get(&item.id).into_iter().flatten() {
                    found.push(((0, index), None, &item.id, thing));
                }
            }
        }
        for (index, item) in conversation.items(None).iter().enumerate() {
            let index = index + 1;
            if let ItemKind::Tool(tool) = &item.kind {
                if let Some(task) = &tool.task {
                    calls.insert(task, index);
                }
            }
            for thing in self.main.things.get(&item.id).into_iter().flatten() {
                found.push(((index, 0), None, &item.id, thing));
            }
        }
        for (id, scope) in &self.tasks {
            if scope.things.is_empty() {
                continue;
            }
            // A subagent of a subagent stands where the outer one does.
            let mut outer = id;
            for _ in 0..8 {
                let parent = conversation.task(outer);
                match parent.and_then(|task| task.parent.as_ref()) {
                    Some(parent) if !calls.contains_key(outer) => outer = parent,
                    _ => break,
                }
            }
            let place = calls.get(outer).copied().unwrap_or(usize::MAX);
            for (index, item) in conversation.items(Some(id)).iter().enumerate() {
                for thing in scope.things.get(&item.id).into_iter().flatten() {
                    found.push(((place, index + 1), Some(id), &item.id, thing));
                }
            }
        }
        // Those of one item stay in their order.
        found.sort_by_key(|(place, ..)| *place);
        let mut names = HashSet::new();
        let mut list = Vec::new();
        for (_, task, item, thing) in found.into_iter().rev() {
            let Some(name) = name_of(thing) else { continue };
            if names.insert(name) {
                list.push(Artifact {
                    thing: thing.clone(),
                    item: item.clone(),
                    task: task.cloned(),
                });
            }
        }
        // Earlier messages bring old ones, which are no news.
        let newest = list.first().and_then(|first| name_of(&first.thing));
        let works = *conversation.activity() == Activity::Working
            || conversation
                .tasks()
                .iter()
                .any(|task| task.state == TaskState::Running);
        if works && newest.is_some_and(|newest| !self.names.contains(&newest)) {
            self.lit = Some(now);
        }
        self.list = list;
        self.names = names;
        if self.list.is_empty() {
            self.open = false;
        }
    }

    // ── The control at the top ──────────────────────────────────────────────

    /// How wide the control is; `None` while there is nothing to open.
    pub(super) fn control_width(&self, ui: &Ui) -> Option<f32> {
        (!self.list.is_empty()).then(|| {
            let words = self.list.len().to_string();
            let color = theme::TEXT_PRIMARY;
            let words = ui.painter().layout_no_wrap(words, kit::bold(12.5), color);
            7.0 + 16.0 + 4.0 + words.size().x.ceil() + 10.0 + 3.0
        })
    }

    /// Draws the control into `rect`. Returns whether it was activated.
    pub(super) fn show_control(&mut self, ui: &Ui, rect: Rect, id: Id, active: bool) -> bool {
        let sense = if active {
            Sense::click()
        } else {
            Sense::hover()
        };
        let response = ui.interact(rect, id, sense);
        let count = self.list.len();
        let name = format!("Artifacts, {count}");
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, active, &name));
        let key = |input: &egui::InputState| {
            input.key_pressed(egui::Key::Enter) || input.key_pressed(egui::Key::Space)
        };
        let pressed = active && response.has_focus() && ui.input(key);
        let lit = response.hovered() || response.has_focus() || self.open;
        let radius = CornerRadius::same(7);
        if response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if lit {
            let ground = if self.open { LIT } else { kit::SOFT };
            ui.painter().rect_filled(rect, radius, ground);
        }
        let color = if lit {
            theme::TEXT_PRIMARY
        } else {
            theme::TEXT_SECONDARY
        };
        let mark = egui::pos2(rect.left() + 15.0, rect.center().y);
        paint_line_icon(ui.painter(), mark, 16.0, LineIcon::Grid, color);
        let words = ui
            .painter()
            .layout_no_wrap(count.to_string(), kit::bold(12.5), color);
        let size = egui::vec2(words.size().x + 10.0, 17.0);
        let at = egui::pos2(rect.left() + 27.0, rect.center().y - size.y / 2.0);
        let pill = Rect::from_min_size(at, size);
        let mut color = color;
        let shown = self.shine(ui);
        if shown > 0.0 {
            let ground = theme::ACCENT.gamma_multiply(shown);
            ui.painter()
                .rect_filled(pill, CornerRadius::same(6), ground);
            let dark = Color32::from_rgb(0x08, 0x14, 0x0D);
            color = color.lerp_to_gamma(dark, shown);
        }
        let at = pill.center() - words.size() / 2.0;
        ui.painter()
            .galley_with_override_text_color(at, words, color);
        if response.has_focus() {
            theme::paint_inside_focus_ring(ui.painter(), rect, radius);
        }
        let activated = response.clicked() || pressed;
        response.on_hover_text(format!("Artifacts ({count})"));
        activated
    }

    /// How much the number shines now.
    fn shine(&mut self, ui: &Ui) -> f32 {
        let Some(since) = self.lit else { return 0.0 };
        let left = since + SHINE - ui.input(|input| input.time);
        if left <= 0.0 {
            self.lit = None;
            return 0.0;
        }
        if !motion(ui.ctx()) {
            let left = Duration::from_secs_f64(left + 0.005);
            ui.ctx().request_repaint_after(left);
            return 1.0;
        }
        if left > 0.6 {
            let left = Duration::from_secs_f64(left - 0.6);
            ui.ctx().request_repaint_after(left);
            return 1.0;
        }
        ui.ctx().request_repaint();
        (left / 0.6) as f32
    }

    // ── The panel ───────────────────────────────────────────────────────────

    /// Where the panel goes in the view `rect`, whose message field begins at
    /// `dock`. `None` when it is closed.
    pub(super) fn place(
        &mut self,
        rect: Rect,
        dock: f32,
        asked: bool,
        cx: &Cx<'_>,
    ) -> Option<Rect> {
        if !self.open {
            self.fills = false;
            return None;
        }
        let top = cx.corner + 4.0;
        self.fills = dock - 8.0 - top < LEAST;
        // What the agent asks for comes first.
        if self.fills && asked {
            self.open = false;
            self.fills = false;
            return None;
        }
        if self.fills {
            return Some(rect);
        }
        let width = if rect.width() < 2.0 * WIDTH {
            rect.width() - 16.0
        } else {
            WIDTH
        };
        let inner = self.height(columns(width), files_beside(width));
        let foot = self.foot(cx);
        let height = (HEADER + inner + foot + 6.0).min(dock - 8.0 - top);
        let at = egui::pos2(rect.right() - 8.0 - width, top);
        Some(Rect::from_min_size(at, egui::vec2(width, height)))
    }

    fn foot(&self, cx: &Cx<'_>) -> f32 {
        let conversation = cx.conversation;
        let all_known = match conversation.earlier() {
            Earlier::Unasked | Earlier::Looking => true,
            Earlier::Found { whole, .. } => *whole,
        };
        if all_known || conversation.older(None) == Older::No {
            0.0
        } else {
            FOOT
        }
    }

    fn split(&self) -> (Vec<usize>, Vec<usize>) {
        (0..self.list.len()).partition(|at| matches!(self.list[*at].thing, Thing::Image(_)))
    }

    fn height(&self, columns: usize, beside: usize) -> f32 {
        let (images, files) = self.split();
        let mut height = 0.0;
        if !images.is_empty() {
            height += SECTION + images.len().div_ceil(columns) as f32 * (TILE + GAP);
        }
        if !files.is_empty() {
            height += SECTION + files.len().div_ceil(beside) as f32 * (ROW + ROW_GAP);
        }
        height + 4.0
    }

    /// Draws the panel into `rect`.
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        rect: Rect,
        base: Id,
        cx: &mut Cx<'_>,
    ) -> Option<Wish> {
        let id = base.with("artifacts");
        ui.interact(rect, id.with("ground"), Sense::click_and_drag());
        let radius = CornerRadius::same(16);
        let painter = ui.painter();
        if !self.fills {
            painter.add(theme::SHADOW_MENU.as_shape(rect, radius));
        }
        painter.rect_filled(rect, radius, kit::MENU);
        let line = Stroke::new(1.0, kit::MENU_LINE);
        painter.rect_stroke(rect, radius, line, StrokeKind::Inside);
        let mut wish = None;

        let middle = rect.top() + PAD + 16.0;
        let at = egui::pos2(rect.left() + PAD + 4.0, middle);
        let title = kit::bold(14.5);
        let end = kit::text(ui, at, "Artifacts", title, theme::TEXT_PRIMARY, 200.0);
        let count = self.list.len().to_string();
        let at = egui::pos2(end + 8.0, middle);
        kit::text(ui, at, &count, kit::font(13.0), theme::TEXT_TERTIARY, 60.0);
        let at = egui::pos2(rect.right() - PAD - 14.0, middle);
        let place = Rect::from_center_size(at, egui::Vec2::splat(28.0));
        let close = id.with("close");
        if icon_button(ui, place, close, LineIcon::Close, "Close artifacts", cx) {
            wish = Some(Wish::Close);
        }
        if std::mem::take(&mut self.focus) {
            ui.memory_mut(|memory| memory.request_focus(close));
        }

        let foot = self.foot(cx);
        if foot > 0.0 {
            let place = rect.with_min_y(rect.bottom() - foot);
            show_older(ui, place, id, None, cx);
        }
        let inner = Rect::from_min_max(
            egui::pos2(rect.left() + 1.0, rect.top() + HEADER),
            egui::pos2(rect.right() - 1.0, rect.bottom() - foot - 1.0),
        );
        let columns = columns(rect.width());
        let beside = files_beside(rect.width());
        let height = self.height(columns, beside);
        let mut place = ui.new_child(UiBuilder::new().max_rect(inner));
        place.set_clip_rect(ui.clip_rect().intersect(inner));
        // The keyboard brings on screen what it is on.
        let outer = cx.reveal.take();
        egui::ScrollArea::vertical()
            .id_salt(id.with("scroll"))
            .auto_shrink([false, false])
            .max_height(inner.height())
            .show(&mut place, |ui| {
                let size = egui::vec2(inner.width(), height);
                let (content, _) = ui.allocate_exact_size(size, Sense::hover());
                let content = content.shrink2(egui::vec2(PAD - 1.0, 0.0));
                let layout = (content, columns, beside);
                if let Some(index) = self.show_all(ui, layout, id, cx) {
                    wish = Some(Wish::Place(index));
                }
                if let Some((range, _)) = cx.reveal.take() {
                    let place = Rect::from_x_y_ranges(content.x_range(), range);
                    let none = egui::style::ScrollAnimation::none();
                    ui.scroll_to_rect_animation(place.expand(8.0), None, none);
                    ui.ctx().request_repaint();
                }
            });
        cx.reveal = outer;
        wish
    }

    /// Draws both parts. Returns the one whose place the user wants to see.
    fn show_all(
        &mut self,
        ui: &mut Ui,
        (rect, columns, beside): (Rect, usize, usize),
        id: Id,
        cx: &mut Cx<'_>,
    ) -> Option<usize> {
        let (images, files) = self.split();
        let mut wanted = None;
        let mut top = rect.top();
        let section = |ui: &Ui, words: &str, top: f32| {
            let at = egui::pos2(rect.left() + 4.0, top + 9.0);
            let color = theme::TEXT_TERTIARY;
            kit::text(ui, at, words, kit::font(12.0), color, 200.0);
        };
        let grid = |index: usize, columns: usize, height: f32, gap: f32, top: f32| {
            let width = (rect.width() - gap * (columns - 1) as f32) / columns as f32;
            let across = (index % columns) as f32;
            let down = (index / columns) as f32;
            let at = egui::vec2(across * (width + gap), down * (height + gap));
            Rect::from_min_size(egui::pos2(rect.left(), top) + at, egui::vec2(width, height))
        };
        if !images.is_empty() {
            section(ui, "Images", top);
            top += SECTION;
            for (index, which) in images.iter().enumerate() {
                let place = grid(index, columns, TILE, GAP, top);
                let Thing::Image(image) = &self.list[*which].thing else {
                    continue;
                };
                if near(ui, place) && show_image(ui, image, place, id.with(("image", index)), cx) {
                    wanted = Some(*which);
                }
                #[cfg(test)]
                if near(ui, place) {
                    self.looked += 1;
                }
            }
            top += images.len().div_ceil(columns) as f32 * (TILE + GAP);
        }
        if !files.is_empty() {
            section(ui, "Pages and files", top);
            top += SECTION;
            for (index, which) in files.iter().enumerate() {
                let place = grid(index, beside, ROW, ROW_GAP, top);
                let Thing::File(path, kind) = &self.list[*which].thing else {
                    continue;
                };
                let id = id.with(("file", index));
                if near(ui, place) && show_file(ui, path, *kind, place, id, cx) {
                    wanted = Some(*which);
                }
            }
        }
        wanted
    }
}

fn columns(width: f32) -> usize {
    ((width - 2.0 * PAD) / 220.0).round().max(2.0) as usize
}

fn files_beside(width: f32) -> usize {
    if width > 640.0 {
        2
    } else {
        1
    }
}

/// The part of a picture that fills a place of another shape.
fn cut(size: egui::Vec2, place: egui::Vec2) -> Rect {
    let whole = Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0));
    let (picture, wanted) = (size.x / size.y, place.x / place.y);
    if picture > wanted {
        let half = wanted / picture / 2.0;
        whole.with_min_x(0.5 - half).with_max_x(0.5 + half)
    } else {
        // The top of a page or of a long picture tells what it is.
        whole.with_max_y(picture / wanted)
    }
}

/// Draws a thumbnail with its name. Returns whether the user goes to its
/// place.
fn show_image(ui: &mut Ui, image: &Image, rect: Rect, id: Id, cx: &mut Cx<'_>) -> bool {
    let place = rect.with_max_y(rect.top() + THUMB);
    let radius = CornerRadius::same(12);
    let name = image_name(image).unwrap_or_else(|| "Image".to_owned());
    let mut look = cx.image(&image.source, true);
    let missing = match &image.source {
        ImageSource::File(path) => cx.files.look(path, cx.now).missing(),
        _ => None,
    };
    let gone = missing.is_some();
    if gone {
        look = Look::Missing;
    }
    let mut globe = None;
    let quiet = theme::TEXT_TERTIARY;
    let words = |ui: &Ui, words: &str, color: Color32| {
        let room = place.width() - 24.0;
        let job = theme::ellipsized_job(words, kit::font(12.5), color, room);
        let galley = ui.painter().layout_job(job);
        let at = egui::pos2(
            place.center().x - galley.size().x / 2.0,
            place.bottom() - 26.0 - galley.size().y / 2.0,
        );
        ui.painter().galley(at, galley, color);
    };
    match look {
        Look::Shown(texture, size) => {
            ui.painter().rect_filled(place, radius, THUMB_GROUND);
            // A small one is not blown up.
            if size.x < place.width() && size.y < place.height() {
                let at = Rect::from_center_size(place.center(), size);
                egui::Image::new((texture, size)).paint_at(ui, at);
            } else {
                egui::Image::new((texture, place.size()))
                    .uv(cut(size, place.size()))
                    .corner_radius(radius)
                    .paint_at(ui, place);
            }
        }
        Look::Waiting => {
            ui.painter().rect_filled(place, radius, THUMB_GROUND);
        }
        Look::Missing => {
            paint_dashed(ui, place);
            let at = place.center() - egui::vec2(0.0, 16.0);
            paint_line_icon(
                ui.painter(),
                at,
                22.0,
                LineIcon::Image,
                theme::TEXT_DISABLED,
            );
            let why = missing.unwrap_or(REFUSED);
            words(ui, why, theme::WARNING);
        }
        Look::Unasked => {
            ui.painter().rect_filled(place, radius, THUMB_GROUND);
            // The buttons of the tile stand here while the pointer is on it.
            let at = place.center() - egui::vec2(0.0, 16.0);
            globe = Some(at);
            let ImageSource::Remote(address) = &image.source else {
                return false;
            };
            let host = address.split("://").nth(1).unwrap_or(address);
            let host = host.split('/').next().unwrap_or_default();
            words(ui, &format!("From {}", one_line(host, 80)), quiet);
        }
    }

    // Where the buttons are, which show while the pointer or the keyboard is
    // on one of them.
    let opens = match look {
        Look::Missing if matches!(&image.source, ImageSource::File(_)) => {
            Some((LineIcon::Image, "Open"))
        }
        Look::Missing | Look::Waiting => None,
        Look::Unasked => Some((LineIcon::Image, "Load")),
        Look::Shown(..) => Some((LineIcon::Expand, "Enlarge")),
    };
    let side = egui::Vec2::splat(34.0);
    let shift = if opens.is_some() && cx.places {
        21.0
    } else {
        0.0
    };
    let first = Rect::from_center_size(place.center() - egui::vec2(shift, 0.0), side);
    let second = Rect::from_center_size(place.center() + egui::vec2(shift, 0.0), side);
    let ground = ui.interact(
        place.intersect(ui.clip_rect()),
        id.with("whole"),
        Sense::click(),
    );
    let open = opens.map(|(icon, does)| {
        let name = format!("{does} {name}");
        let (response, pressed) = row_button(ui, first, id.with("open"), &name, cx);
        (icon, does, response, pressed)
    });
    let show = format!("Show {name} in chat");
    let go = cx
        .places
        .then(|| row_button(ui, second, id.with("place"), &show, cx));
    let goes = go.as_ref().is_some_and(|(_, pressed)| *pressed);
    let held = go.as_ref().is_some_and(|(go, _)| go.has_focus())
        || open.as_ref().is_some_and(|open| open.2.has_focus());
    let lit = held || ui.rect_contains_pointer(place);
    let line = if lit {
        Stroke::new(2.0, theme::ACCENT)
    } else {
        Stroke::new(1.0, kit::MENU_LINE)
    };
    if let Some(at) = globe.filter(|_| !lit) {
        paint_line_icon(ui.painter(), at, 22.0, LineIcon::Globe, quiet);
    }
    if lit && globe.is_none() {
        let shade = Color32::from_rgba_unmultiplied(12, 15, 19, 140);
        ui.painter().rect_filled(place, radius, shade);
    }
    if lit || look != Look::Missing {
        ui.painter()
            .rect_stroke(place, radius, line, StrokeKind::Inside);
    }
    if !lit && cx.images.moves(&image.source) {
        let is_gif = name.to_ascii_lowercase().ends_with(".gif");
        let words = if is_gif { "GIF" } else { "Animation" };
        let color = theme::TEXT_PRIMARY;
        let words = ui
            .painter()
            .layout_no_wrap(words.to_owned(), kit::bold(11.0), color);
        let size = words.size() + egui::vec2(12.0, 4.0);
        let at = place.left_bottom() + egui::vec2(8.0, -8.0 - size.y);
        let tag = Rect::from_min_size(at, size);
        let shade = Color32::from_rgba_unmultiplied(12, 15, 19, 204);
        ui.painter().rect_filled(tag, CornerRadius::same(6), shade);
        ui.painter().galley(at + egui::vec2(6.0, 2.0), words, color);
    }
    let button = |ui: &Ui, rect: Rect, icon: LineIcon, response: &egui::Response| {
        let ground = if response.hovered() { kit::UNLIT } else { LIT };
        let radius = CornerRadius::same(10);
        ui.painter().rect_filled(rect, radius, ground);
        let color = theme::TEXT_PRIMARY;
        paint_line_icon(ui.painter(), rect.center(), 17.0, icon, color);
        if response.has_focus() {
            theme::paint_inside_focus_ring(ui.painter(), rect, radius);
        }
    };
    let mut opened = false;
    if let Some((icon, does, response, pressed)) = open {
        if lit {
            button(ui, first, icon, &response);
        }
        response.on_hover_text(does);
        opened = pressed || (ground.clicked() && !goes);
    }
    if let Some((go, _)) = go {
        if lit {
            button(ui, second, LineIcon::Place, &go);
        }
        go.on_hover_text("Show in chat");
    }
    if opened {
        cx.intents.push(match &image.source {
            ImageSource::Remote(address) if look == Look::Unasked => {
                cx.images.ask(address);
                ChatIntent::LoadImage(address.to_string())
            }
            ImageSource::File(path) => ChatIntent::OpenFile {
                path: path.to_path_buf(),
                line: None,
            },
            _ => ChatIntent::OpenImage(cx.images.with_bytes(image)),
        });
    }

    let at = egui::pos2(rect.left() + 9.0, place.bottom() + 15.0);
    let color = theme::TEXT_SECONDARY;
    if gone {
        faint_icon(ui, at, 15.0, &name);
    } else {
        kit::file_icon(ui, at, 15.0, &name);
    }
    let at = egui::pos2(rect.left() + 21.0, at.y);
    kit::text(ui, at, &name, kit::mono(12.0), color, rect.width() - 22.0);
    goes
}

/// Draws a page or another file. Returns whether the user goes to its place.
fn show_file(
    ui: &mut Ui,
    path: &PathBuf,
    kind: PageKind,
    rect: Rect,
    id: Id,
    cx: &mut Cx<'_>,
) -> bool {
    let name = file_name(path);
    let look = cx.files.look(path, cx.now);
    let missing = look.missing();
    let gone = missing.is_some();
    let icon = egui::pos2(rect.left() + 23.0, rect.center().y);
    if gone {
        paint_dashed(ui, rect);
        faint_icon(ui, icon, 24.0, &name);
    } else {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(11), FILE_GROUND);
        kit::file_icon(ui, icon, 24.0, &name);
    }
    let side = egui::Vec2::splat(32.0);
    let last = Rect::from_center_size(egui::pos2(rect.right() - 24.0, rect.center().y), side);
    let place = if cx.places {
        last.translate(egui::vec2(-40.0, 0.0))
    } else {
        last
    };
    let mut end = if cx.places {
        last.left()
    } else {
        rect.right() - 8.0
    };
    if !gone && cx.browser {
        end = place.left();
        let open = format!("Open {name} beside the chat");
        if icon_button(ui, place, id.with("open"), LineIcon::Globe, &open, cx) {
            cx.pages.remove(path);
            cx.intents.push(ChatIntent::OpenPage(path.clone()));
        }
    } else if !gone && kind == PageKind::Page {
        end = place.left();
        let open = format!("Open the source of {name}");
        if icon_button(ui, place, id.with("open"), LineIcon::Pen, &open, cx) {
            cx.intents.push(ChatIntent::OpenFile {
                path: path.clone(),
                line: None,
            });
        }
    }
    let show = format!("Show {name} in chat");
    let go = cx.places && icon_button(ui, last, id.with("place"), LineIcon::Place, &show, cx);
    let left = egui::pos2(rect.left() + 46.0, rect.center().y);
    let room = end - 4.0 - left.x;
    let failed = cx.pages.get(path).copied();
    let (below, colors) = match (missing, failed) {
        (Some(why), _) => (why.to_owned(), [theme::TEXT_SECONDARY, theme::WARNING]),
        (_, Some(why)) => (why.to_owned(), [theme::TEXT_PRIMARY, theme::WARNING]),
        _ => (
            page_words(kind, look),
            [theme::TEXT_PRIMARY, theme::TEXT_TERTIARY],
        ),
    };
    two_lines_in(ui, left, [&name, &below], kit::mono(12.5), colors, room);
    let place = Rect::from_min_max(
        egui::pos2(left.x, rect.top()),
        egui::pos2(left.x + room.max(1.0), rect.bottom()),
    );
    let response = ui.interact(place, id.with("name"), Sense::hover());
    let words = format!("{name}. {below}");
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &words));
    if failed.is_some() {
        response.on_hover_text(&below);
    }
    go
}
