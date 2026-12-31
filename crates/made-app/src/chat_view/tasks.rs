//! Subagents and background commands: the strip above the message field, and
//! the view of one of them.

use std::collections::HashSet;
use std::time::{Duration, SystemTime};

use eframe::egui::{self, Color32, CornerRadius, Id, Rangef, Rect, Response, Sense, Stroke, Ui};
use made_chat::{Conversation, ItemKind, ItemState, Task, TaskId, TaskKind, TaskState};

use super::composer::{Composer, Recipient};
use super::escape::{one_line, reveal};
use super::item::{
    fill_output, last_line, lines_height, paint_lines, paint_state, row_button, scroll_by_keyboard,
    show_steps, Cx, Doc,
};
use super::kit::{self, icon_button};
use super::list::{Now, Source, Thread, COLUMN, SIDE};
use super::text_block::{Style, TextBlock};
use super::{words, ChatIntent};
use crate::theme::{self, paint_line_icon, LineIcon};

/// Height of a card.
pub(super) const CARD: f32 = 62.0;
const CARD_GAP: f32 = 6.0;
/// A row of the panel above the message field, where many may stand.
const ROW: f32 = 27.0;
const ROW_GAP: f32 = 1.0;
/// Rows of the panel that show at once.
const ROWS: f32 = 10.5;
const PANEL: f32 = 640.0;
/// Least room in a row for what a task does: before that its model gives way.
const DOES: f32 = 110.0;
/// Sample of the widest duration the column holds, so a counter growing from
/// seconds to minutes or hours never moves the model beside it.
const COUNT_SAMPLE: &str = "99 h 59 min";
/// Room for the mark of what is in the background, and for it with its word.
const MARK: f32 = 22.0;
const BADGE: f32 = 105.0;
/// How long the pointer rests before the panel opens, and how long it may be
/// away before that closes.
pub(super) const REST: f64 = 0.25;
pub(super) const AWAY: f64 = 0.3;
/// A press on what just appeared was not meant for it.
const SEEN: f64 = 0.3;
const PILLS: f32 = 38.0;
const PILL: f32 = 30.0;
/// Widest name in a pill.
const NAME: f32 = 200.0;
/// Widest words on what its task does.
const PURPOSE: f32 = 280.0;
/// Room for the pill of several tasks, and the least of it.
const MANY: f32 = 130.0;
const FEW: f32 = 62.0;
/// How wide the button is for a kind of which nothing runs.
const END: f32 = 34.0;
/// The least room for the pill of what failed.
const FAILED: f32 = 104.0;
/// Most tasks of a kind with a pill each, and the least room there for what a
/// subagent does.
const MOST: usize = 8;
const WORDS: f32 = 90.0;
const BAR: f32 = 52.0;
/// Least height of the steps of a subagent.
const STEPS: f32 = 40.0;
/// From the end of the steps to what the subagent reported.
const RESULT_HEAD: f32 = 34.0;
/// Least room for a task's prompt or command: some lines can be read.
const BOX: f32 = 66.0;
/// Least height of the output of a command.
const OUTPUT: f32 = 60.0;
/// The line below a long text that shows more of it.
const FOOT: f32 = 28.0;
/// How much of the view a text takes at most when the user wants more of it.
const WIDE: f32 = 0.6;

fn state(state: TaskState) -> ItemState {
    match state {
        TaskState::Running => ItemState::Running,
        TaskState::Done => ItemState::Done,
        TaskState::Failed => ItemState::Failed,
        TaskState::Stopped | TaskState::Lost => ItemState::Interrupted,
    }
}

/// How long a task took or has been at work. Asks for a frame when that
/// changes.
fn time(ui: &Ui, task: &Task) -> Option<String> {
    let running = task.state == TaskState::Running;
    let end = if running {
        Some(SystemTime::now())
    } else {
        task.ended
    };
    let time = end?.duration_since(task.started?).ok()?;
    let (time, next) = words::elapsed(time.as_secs());
    if running {
        ui.ctx().request_repaint_after(Duration::from_secs(next));
    }
    Some(time)
}

/// State and time of a task in words.
fn told(ui: &Ui, task: &Task) -> String {
    let words = words::task_state(task.state);
    match time(ui, task) {
        Some(time) if task.state == TaskState::Running => time,
        Some(time) => format!("{words}, {time}"),
        None => words.to_owned(),
    }
}

/// The same where a mark shows the state: only what the mark does not say.
fn told_short(ui: &Ui, task: &Task) -> String {
    match task.state {
        TaskState::Running | TaskState::Done => time(ui, task).unwrap_or_default(),
        state => words::task_state(state).to_owned(),
    }
}

/// The color of a task: a subagent has that of its name.
pub(super) fn color(task: &Task) -> Color32 {
    match task.kind {
        TaskKind::Subagent => kit::color_of(&words::task_title(task)),
        TaskKind::Command(_) => theme::TEXT_SECONDARY,
    }
}

/// What a subagent or a command is called: a command by itself.
fn title(task: &Task) -> String {
    match &task.kind {
        TaskKind::Subagent => words::task_title(task),
        TaskKind::Command(command) => one_line(&reveal(first(command)).text, 300),
    }
}

/// As much of a command as one line may hold.
fn first(command: &str) -> &str {
    let end = command.char_indices().nth(900);
    &command[..end.map_or(command.len(), |(at, _)| at)]
}

/// What a screen reader says of a task.
fn spoken(ui: &Ui, task: &Task) -> String {
    let mut name = format!("{}: {}", words::task_kind(task), words::task_title(task));
    let more = match &task.kind {
        TaskKind::Subagent => words::task_purpose(task),
        TaskKind::Command(_) => Some(title(task)).filter(|title| !name.ends_with(title.as_str())),
    };
    let background = is_in_background(task).then(|| "in the background".to_owned());
    let parts = [more, model(task), effort(task), background];
    for part in parts.into_iter().flatten() {
        name.push_str(", ");
        name.push_str(&part);
    }
    format!("{name}, {}. Open", told(ui, task))
}

fn model(task: &Task) -> Option<String> {
    let model = task.model.as_ref().map(|model| one_line(model, 60));
    model.filter(|model| !model.is_empty())
}

fn effort(task: &Task) -> Option<String> {
    words::effort(task.effort.as_ref()?)
}

/// What a subagent does right now, when it tells.
fn activity(task: &Task, cx: &Cx<'_>) -> Option<String> {
    if task.state != TaskState::Running {
        return None;
    }
    let item = cx.conversation.items(Some(&task.id)).back()?;
    let ItemKind::Tool(tool) = &item.kind else {
        return None;
    };
    if item.state != ItemState::Running {
        return None;
    }
    let phrase = words::tool(tool, item.state, cx.folder);
    Some(format!("{} {}", phrase.verb, phrase.object))
}

/// Paints the mark and the name of a task with what is known of it, from
/// `left` on.
fn paint_name(ui: &Ui, left: egui::Pos2, task: &Task, room: f32) {
    let end = paint_words(ui, left, task, room);
    paint_badge(ui, end, task, left.x + room);
}

/// The same without what says that it runs in the background. Returns where it
/// ends.
fn paint_words(ui: &Ui, left: egui::Pos2, task: &Task, room: f32) -> egui::Pos2 {
    let end = left.x + room;
    let quiet = theme::TEXT_TERTIARY;
    let mut at = left;
    if let TaskKind::Command(_) = task.kind {
        at.x = kit::text(
            ui,
            at,
            &title(task),
            kit::mono(13.0),
            theme::TEXT_PRIMARY,
            room,
        );
        return at;
    }
    // The name comes first where there is little room.
    let color = color(task);
    let background = is_in_background(task);
    let least = if background { MARK } else { 0.0 };
    at.x = kit::text(ui, at, &title(task), kit::bold(14.0), color, room - least);
    // What says that it is in the background comes before its model.
    let end = match end - at.x {
        _ if !background => end,
        left if left > BADGE => end - BADGE,
        _ => end - MARK,
    };
    let told: Vec<String> = [model(task), effort(task)].into_iter().flatten().collect();
    if !told.is_empty() && end - at.x > 50.0 {
        at.x += 9.0;
        let told = told.join(" \u{b7} ");
        at.x = kit::text(ui, at, &told, kit::font(12.5), quiet, end - at.x);
    }
    at
}

/// Paints the model and the effort of a task up to `right`, as far as there is
/// room for whole words. Returns where they begin, with a gap.
fn paint_model(ui: &Ui, right: egui::Pos2, task: &Task, room: f32) -> f32 {
    let model = model(task);
    let both = [model.clone(), effort(task)];
    let both: Vec<String> = both.into_iter().flatten().collect();
    let color = theme::TEXT_TERTIARY;
    for words in [both.join(" \u{b7} "), model.unwrap_or_default()] {
        let words = ui.painter().layout_no_wrap(words, kit::font(12.0), color);
        let size = words.size();
        if size.x > 0.0 && size.x + 12.0 <= room {
            let at = egui::pos2(right.x - size.x, right.y - size.y / 2.0);
            ui.painter().galley(at, words, color);
            return at.x - 12.0;
        }
    }
    right.x
}

fn paint_badge(ui: &Ui, mut at: egui::Pos2, task: &Task, end: f32) {
    if !is_in_background(task) {
        return;
    }
    at.x += 9.0;
    let color = theme::TEXT_SECONDARY;
    if end - at.x <= BADGE - 9.0 {
        // Without room for the word.
        let mark = egui::pos2(at.x + 6.0, at.y);
        paint_line_icon(ui.painter(), mark, 13.0, LineIcon::Layers, color);
    } else {
        let words = "background".to_owned();
        let words = ui.painter().layout_no_wrap(words, kit::font(11.5), color);
        let size = egui::vec2(words.size().x + 33.0, 18.0);
        let place = Rect::from_min_size(egui::pos2(at.x, at.y - 9.0), size);
        let ground = Color32::from_rgb(0x26, 0x2C, 0x35);
        ui.painter()
            .rect_filled(place, CornerRadius::same(6), ground);
        let mark = egui::pos2(at.x + 14.0, at.y);
        paint_line_icon(ui.painter(), mark, 13.0, LineIcon::Layers, color);
        let at = egui::pos2(at.x + 25.0, at.y - words.size().y / 2.0);
        ui.painter().galley(at, words, color);
    }
}

/// Paints the sign of the background behind the mark of a subagent of 15 points
/// at `center`, which is painted after it, on a ground of the color `ground`.
fn paint_behind(ui: &Ui, center: egui::Pos2, ground: Color32) {
    let at = center + egui::vec2(4.0, -0.4);
    let color = Color32::from_rgb(0x7F, 0x88, 0x98);
    paint_line_icon(ui.painter(), at, 14.25, LineIcon::Layers, color);
    // Around the head and the antenna a gap keeps the two apart.
    let head = Rect::from_min_max(
        center + egui::vec2(-4.4, -2.5),
        center + egui::vec2(4.4, 4.4),
    );
    let radius = CornerRadius::same(3);
    ui.painter().rect_filled(head.expand(1.3), radius, ground);
    let antenna = Rect::from_center_size(center - egui::vec2(0.0, 3.6), egui::vec2(2.6, 4.8));
    ui.painter().rect_filled(antenna, 1.0, ground);
}

fn paint_tile(ui: &Ui, slot: Rect, task: &Task) {
    let icon = match task.kind {
        TaskKind::Subagent => LineIcon::Agent,
        TaskKind::Command(_) => LineIcon::Prompt,
    };
    kit::tile(ui, slot, icon, color(task));
}

/// Draws a task as a card that opens it.
pub(super) fn show_card(ui: &Ui, rect: Rect, id: Id, task: &Task, cx: &mut Cx<'_>) {
    let (response, pressed) = row_button(ui, rect, id, &spoken(ui, task), cx);
    if pressed {
        cx.follow = Some(task.id.clone());
    }
    let radius = CornerRadius::same(12);
    let lit = response.hovered() || response.has_focus();
    let fill = if lit { kit::CARD } else { kit::PANEL };
    ui.painter().rect_filled(rect, radius, fill);
    if response.has_focus() {
        theme::paint_inside_focus_ring(ui.painter(), rect, radius);
    }
    let center = rect.center().y;
    let slot = Rect::from_center_size(
        egui::pos2(rect.left() + 29.0, center),
        egui::Vec2::splat(34.0),
    );
    paint_tile(ui, slot, task);
    let quiet = theme::TEXT_TERTIARY;
    let chevron = egui::pos2(rect.right() - 25.0, center);
    paint_line_icon(ui.painter(), chevron, 16.0, LineIcon::ChevronRight, quiet);
    let mark = egui::pos2(rect.right() - 51.0, center);
    paint_state(ui, mark, state(task.state));
    let words = told_short(ui, task);
    let right = egui::pos2(mark.x - 16.0, center);
    let begins = kit::text_before(ui, right, &words, kit::font(12.5), quiet);
    let left = rect.left() + 58.0;
    let room = (if words.is_empty() {
        begins
    } else {
        begins - 16.0
    }) - left;
    let mut below = Vec::new();
    match &task.kind {
        TaskKind::Subagent => {
            if let Some(purpose) = words::task_purpose(task) {
                below.push((purpose, kit::font(13.5), theme::TEXT_SECONDARY));
            }
            if let Some(activity) = activity(task, cx) {
                let words = if below.is_empty() {
                    activity
                } else {
                    format!("\u{b7} {activity}")
                };
                below.push((words, kit::font(12.5), quiet));
            }
        }
        TaskKind::Command(_) => {
            let line = last_line(&task.output);
            let color = if task.state == TaskState::Failed {
                theme::ERROR
            } else {
                quiet
            };
            if !line.is_empty() {
                below.push((line, kit::mono(12.0), color));
            }
        }
    }
    let first = if below.is_empty() {
        center
    } else {
        center - 11.0
    };
    paint_name(ui, egui::pos2(left, first), task, room);
    let mut at = egui::pos2(left, center + 11.0);
    for (words, font, color) in below {
        let end = left + room;
        at.x = kit::text(ui, at, &words, font, color, end - at.x) + 6.0;
    }
}

/// What works for the conversation: the step the agent is at, its subagents and
/// its commands in the background.
pub(super) struct Strip {
    panel: Option<Panel>,
    /// The kind whose pill the pointer rests on, and since when; without a
    /// time after a press, which was for something else.
    over: Option<(usize, Option<f64>)>,
    /// The kind whose panel is to open.
    wanted: Option<usize>,
    /// Since when the user could see here that a task failed. What failed
    /// before is no news.
    since: SystemTime,
    /// Those that ran in sight: not every agent tells when one ended.
    ran: HashSet<TaskId>,
    /// Those that the user has seen since they failed.
    seen: HashSet<TaskId>,
    /// Whether the list of the steps is open, and was opened with the keyboard,
    /// which goes back to the pill.
    listed: Option<bool>,
    /// It was only measured so far.
    fresh: bool,
    /// The kind whose pill had the keyboard and gives way to the button at the
    /// end.
    handed: Option<usize>,
}

/// The open list of the tasks of one kind.
struct Panel {
    kind: usize,
    /// The user pressed for it: it stays without the pointer.
    pinned: bool,
    /// It was opened with the keyboard, which goes back to the pill.
    by_key: bool,
    /// The keyboard is to go into it.
    takes: bool,
    rect: Rect,
    /// Since when the pointer is elsewhere.
    away: Option<f64>,
    /// The task that the user is asked about before it stops, and since when.
    asked: Option<(TaskId, f64)>,
    /// It was opened at the end of the line, where a kind is of which nothing
    /// runs.
    at_end: bool,
}

/// The tasks of one kind: subagents, then commands.
struct Group<'a> {
    kind: usize,
    /// What runs, then what ended, the last first.
    tasks: Vec<&'a Task>,
    /// Those that run.
    running: usize,
    /// It has a button at the end of the line instead of pills.
    at_end: bool,
}

impl Default for Strip {
    fn default() -> Self {
        Self {
            panel: None,
            over: None,
            wanted: None,
            since: SystemTime::now(),
            ran: HashSet::new(),
            seen: HashSet::new(),
            listed: None,
            fresh: false,
            handed: None,
        }
    }
}

impl Strip {
    /// Draws one line: `now`, what failed, and a pill for each kind of task that
    /// runs, or a button at the end for one that did, which open a panel.
    /// `opened` is the task in view.
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        base: Id,
        now: Option<&Now<'_>>,
        thread: &Thread,
        opened: Option<&TaskId>,
        cx: &mut Cx<'_>,
    ) {
        let tasks = cx.conversation.tasks();
        let beside: Vec<&Task> = tasks
            .iter()
            .filter(|task| is_beside(task, thread, cx))
            .collect();
        for task in &beside {
            if task.state == TaskState::Running && !self.ran.contains(&task.id) {
                self.ran.insert(task.id.clone());
            }
        }
        // It is for this frame only: later the keyboard is elsewhere.
        let handed = self.handed.take();
        // The pill of an open panel stays until that is closed.
        let kept = self.panel.as_ref().filter(|panel| !panel.at_end);
        let kept = kept.map(|panel| panel.kind);
        let pinned = self.panel.as_ref().filter(|panel| panel.pinned);
        let pinned = pinned.map(|panel| panel.kind);
        let mut failed: Vec<&Task> = Vec::new();
        for task in beside.iter().rev().copied() {
            let news = task.ended.is_some_and(|ended| ended >= self.since);
            if task.state != TaskState::Failed || !(news || self.ran.contains(&task.id)) {
                continue;
            }
            if opened == Some(&task.id) {
                self.seen.insert(task.id.clone());
            }
            if !self.seen.contains(&task.id) {
                failed.push(task);
            }
        }
        let groups = [0, 1].map(|of| {
            let known = tasks.iter().filter(|task| kind(task) == of);
            let is_running = |task: &&Task| task.state == TaskState::Running;
            let (mut tasks, mut rest): (Vec<_>, Vec<_>) = known.partition(is_running);
            let running = tasks.len();
            rest.reverse();
            tasks.append(&mut rest);
            Group {
                kind: of,
                tasks,
                running,
                at_end: running == 0 && kept != Some(of),
            }
        });
        let groups = groups.into_iter().filter(|group| !group.tasks.is_empty());
        let (at_end, groups): (Vec<_>, Vec<_>) = groups.partition(|group| group.at_end);
        if now.is_none() {
            self.listed = None;
        }
        if groups.is_empty() && at_end.is_empty() && failed.is_empty() && now.is_none() {
            self.panel = None;
            self.wanted = None;
            return;
        }
        let width = ui.available_width();
        let (rect, _) = ui.allocate_exact_size(egui::vec2(width, PILLS), Sense::hover());
        let center = rect.top() + PILL / 2.0;
        let mut right = rect.right() - 4.0;
        right -= at_end.len() as f32 * (END + CARD_GAP);
        let mut end = right + CARD_GAP;
        let mut at = egui::pos2(rect.left() + 4.0, center);
        if let Some(now) = now {
            let news = if failed.is_empty() {
                0.0
            } else {
                FAILED + CARD_GAP
            };
            let end = right - news - groups.len() as f32 * (FEW + CARD_GAP);
            let (pill, pressed) = show_now(ui, at, end, base.with("step"), now, cx);
            at.x = pill.rect.right() + CARD_GAP;
            self.show_steps(ui, base.with("steps"), &pill, now, pressed, cx);
        }
        // What failed comes first, until the user has seen it.
        if let Some((task, more)) = failed.split_first() {
            let end = right - groups.len() as f32 * (FEW + CARD_GAP);
            let id = base.with("failed");
            let (end, pressed) = show_failed(ui, at, end, id, task, more.len(), cx);
            at.x = end + CARD_GAP;
            if pressed && more.is_empty() {
                cx.follow = Some(task.id.clone());
            } else if pressed {
                self.wanted = Some(kind(task));
                ui.ctx().request_repaint();
            }
        }
        let pills = share_line(ui, &groups, right - at.x);
        for group in &groups {
            let mut whole: Option<Response> = None;
            let mut opens = false;
            for (index, (_, task, width)) in pills.iter().enumerate() {
                if pills[index].0 != group.kind {
                    continue;
                }
                let later = &pills[index + 1..];
                let rest: f32 = later.iter().map(|(_, _, width)| width + CARD_GAP).sum();
                let free = right - at.x - width - rest;
                let end = if free >= 0.0 {
                    // What is left tells what each of them does.
                    at.x + width + free / (later.len() + 1) as f32
                } else {
                    right - rest.min((right - at.x + CARD_GAP) / 2.0)
                };
                let one = task.and_then(|task| {
                    let id = base.with(("pill", task.id.as_str()));
                    show_pill(ui, at, end, id, task, cx)
                });
                let (response, pressed) = one.map_or_else(
                    || show_many(ui, at, end, base.with(("pills", group.kind)), group, cx),
                    |response| (response, false),
                );
                at.x = response.rect.right() + CARD_GAP;
                opens |= pressed;
                whole = Some(match whole {
                    Some(whole) => whole.union(response),
                    None => response,
                });
            }
            // The pills of a kind open the same panel.
            if let Some(whole) = whole {
                self.show_panel(ui, base, &whole, group, opens, cx);
            }
        }
        for group in &at_end {
            let size = egui::vec2(END, PILL);
            let place = Rect::from_min_size(egui::pos2(end, rect.top()), size);
            let id = base.with(("ended", group.kind));
            let (response, pressed) = show_ended(ui, place, id, group, cx);
            if handed == Some(group.kind) {
                response.request_focus();
            }
            self.show_panel(ui, base, &response, group, pressed, cx);
            end = place.right() + CARD_GAP;
        }
        let kinds = groups.iter().chain(&at_end).map(|group| group.kind);
        let kinds: Vec<usize> = kinds.collect();
        let is_gone = |panel: &Panel| !kinds.contains(&panel.kind);
        if self.panel.as_ref().is_some_and(is_gone) {
            self.panel = None;
        }
        // What failed stays told while a panel is open: a pill that went would
        // move the others away from the pointer.
        let now_open = self.panel.as_ref().map(|panel| panel.kind);
        let left = pinned.filter(|left| now_open != Some(*left));
        if let Some(left) = left {
            let known = failed.iter().filter(|task| kind(task) == left);
            self.seen.extend(known.map(|task| task.id.clone()));
            ui.ctx().request_repaint();
        }
    }

    /// Opens, draws and closes the list of the steps above its pill.
    fn show_steps(
        &mut self,
        ui: &Ui,
        popup: Id,
        pill: &Response,
        now: &Now<'_>,
        pressed: bool,
        cx: &mut Cx<'_>,
    ) {
        let opened = pressed && !egui::Popup::is_id_open(ui.ctx(), popup);
        let width = PANEL.min(ui.min_rect().width() - 20.0);
        let shown = above(pill, popup, pill.rect)
            .open_memory(pressed.then_some(egui::SetOpenCommand::Toggle))
            .show(|ui| {
                ui.set_width(width);
                let opened = opened || self.fresh;
                self.fresh = opened && ui.is_sizing_pass();
                show_steps(ui, popup, now.plan, room_above(ui, pill), opened, cx);
            });
        if shown.is_some() {
            self.listed
                .get_or_insert_with(|| pressed && by_key(ui.ctx()));
        } else if self.listed.take() == Some(true) && ui.memory(|it| it.focused().is_none()) {
            pill.request_focus();
        }
    }

    /// Opens, draws and closes the panel of `group` above its pill.
    fn show_panel(
        &mut self,
        ui: &Ui,
        base: Id,
        pill: &Response,
        group: &Group<'_>,
        pressed: bool,
        cx: &mut Cx<'_>,
    ) {
        let ctx = ui.ctx();
        let popup = base.with(("tasks", group.kind));
        let is_open = egui::Popup::is_id_open(ctx, popup);
        let mut panel = self.panel.take_if(|panel| panel.kind == group.kind);
        if !is_open {
            if panel.is_some() {
                self.over = Some((group.kind, None));
            }
            if panel.is_some_and(|panel| panel.by_key) && ctx.memory(|it| it.focused().is_none()) {
                pill.request_focus();
                if group.running == 0 && !group.at_end {
                    self.handed = Some(group.kind);
                    ctx.request_repaint();
                }
            }
            panel = None;
        }
        let wanted = self.wanted.take_if(|wanted| *wanted == group.kind);
        let mut fresh = false;
        if pressed || wanted.is_some() {
            if panel.as_ref().is_some_and(|panel| panel.pinned) {
                self.over = Some((group.kind, None));
                egui::Popup::close_id(ctx, popup);
                return;
            }
            fresh = true;
            let new = Panel::new(group, true, pressed && by_key(ctx));
            panel = Some(new);
        } else if panel.is_none() && self.rests(ctx, pill, group.kind, cx.now) {
            fresh = true;
            panel = Some(Panel::new(group, false, false));
        }
        let Some(mut panel) = panel else { return };
        // A press on the pill of one task opened that instead.
        let elsewhere = !panel.pinned && pill.clicked();
        if elsewhere || panel.leaves(ctx, pill.rect, cx.now) {
            self.over = Some((group.kind, None));
            egui::Popup::close_id(ctx, popup);
            return;
        }
        if fresh {
            egui::Popup::open_id(ctx, popup);
        }
        // Within the column, with its own edge.
        let column = ui.min_rect();
        let width = PANEL.min(column.width() - 20.0);
        let left = pill.rect.left().min(column.right() - width - 18.0);
        let anchor = pill.rect.with_min_x(left);
        let shown = above(pill, popup, anchor).open_memory(None).show(|ui| {
            ui.set_width(width);
            let most = room_above(ui, pill);
            panel.show_rows(ui, popup, &group.tasks, most, cx);
        });
        if let Some(shown) = shown {
            panel.rect = shown.response.rect;
        }
        if fresh {
            // The press that opened it was outside of it.
            egui::Popup::open_id(ctx, popup);
            ctx.request_repaint();
        }
        self.panel = Some(panel);
    }

    /// Whether the pointer has rested on the pill for long enough.
    fn rests(&mut self, ctx: &egui::Context, pill: &Response, kind: usize, now: f64) -> bool {
        // The panel of the other kind gives way, a menu does not.
        let other = self.panel.as_ref().is_some_and(|panel| !panel.pinned);
        let free = other || !egui::Popup::is_any_open(ctx);
        let down = ctx.input(|input| input.pointer.any_down());
        if pill.contains_pointer() && (down || pill.clicked()) {
            self.over = Some((kind, None));
            return false;
        }
        if !pill.contains_pointer() || !free {
            self.over.take_if(|(over, _)| *over == kind);
            return false;
        }
        let since = match self.over {
            Some((over, since)) if over == kind => since,
            _ => Some(now),
        };
        self.over = Some((kind, since));
        let Some(since) = since else { return false };
        let left = REST - (now - since);
        if left > 0.0 {
            ctx.request_repaint_after(Duration::from_secs_f64(left + 0.005));
            return false;
        }
        true
    }
}

/// A panel above `pill` that begins at the left of `anchor`.
fn above(pill: &Response, id: Id, anchor: Rect) -> egui::Popup<'_> {
    egui::Popup::menu(pill)
        .id(id)
        .anchor(anchor)
        .align(egui::RectAlign::TOP_START)
        .align_alternatives(&[egui::RectAlign::TOP_END, egui::RectAlign::BOTTOM_START])
        .gap(8.0)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .frame(kit::menu_frame().inner_margin(egui::Margin::same(6)))
}

/// How high such a panel may be.
fn room_above(ui: &Ui, pill: &Response) -> f32 {
    (pill.rect.top() - ui.ctx().content_rect().top() - 40.0).max(80.0)
}

impl Panel {
    fn new(group: &Group<'_>, pinned: bool, by_key: bool) -> Self {
        Self {
            kind: group.kind,
            at_end: group.at_end,
            pinned,
            by_key,
            takes: by_key,
            rect: Rect::NOTHING,
            away: None,
            asked: None,
        }
    }

    /// Whether it closes because the pointer went elsewhere.
    fn leaves(&mut self, ctx: &egui::Context, pill: Rect, now: f64) -> bool {
        let at = ctx.input(|input| input.pointer.hover_pos());
        // The way from the pill to the panel belongs to both.
        let near = [pill.expand2(egui::vec2(0.0, 12.0)), self.rect.expand(4.0)];
        let is_near = at.is_some_and(|at| near.iter().any(|place| place.contains(at)));
        if self.pinned || self.asked.is_some() || is_near {
            self.away = None;
            return false;
        }
        let left = AWAY - (now - *self.away.get_or_insert(now));
        if left > 0.0 {
            ctx.request_repaint_after(Duration::from_secs_f64(left + 0.005));
        }
        left <= 0.0
    }

    fn show_rows(&mut self, ui: &mut Ui, id: Id, tasks: &[&Task], most: f32, cx: &mut Cx<'_>) {
        let is_asked = |task: &Task| self.asked.as_ref().is_some_and(|(id, _)| *id == task.id);
        if !tasks.iter().any(|task| is_asked(task) && can_stop(task)) {
            self.asked = None;
        }
        let stops = tasks.iter().any(|task| can_stop(task));
        let most = most.min(ROWS * (ROW + ROW_GAP));
        egui::ScrollArea::vertical()
            .max_height(most)
            // The first frame of a menu has the room below the control only.
            .min_scrolled_height(most)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = ROW_GAP;
                let outer = cx.reveal.take();
                for (index, task) in tasks.iter().enumerate() {
                    let size = egui::vec2(ui.available_width(), ROW);
                    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
                    let id = id.with(("row", task.id.as_str()));
                    // The first look at a menu measures it only.
                    if self.takes && index == 0 && !ui.is_sizing_pass() {
                        self.takes = false;
                        ui.memory_mut(|memory| memory.request_focus(id));
                    }
                    self.show_row(ui, rect, id, task, stops, cx);
                }
                bring_up(ui, cx.reveal.map(|(range, _)| range));
                cx.reveal = outer;
            });
    }

    /// Draws one task, which opens on a press, with the way to stop it.
    /// `stops` keeps room for that in every row.
    fn show_row(
        &mut self,
        ui: &mut Ui,
        rect: Rect,
        id: Id,
        task: &Task,
        stops: bool,
        cx: &mut Cx<'_>,
    ) {
        let (response, pressed) = row_button(ui, rect, id, &spoken(ui, task), cx);
        let radius = CornerRadius::same(9);
        let mut ground = kit::MENU;
        if response.contains_pointer() || response.has_focus() {
            ground = kit::SOFT;
            ui.painter().rect_filled(rect, radius, ground);
        }
        if response.has_focus() {
            theme::paint_inside_focus_ring(ui.painter(), rect, radius);
        }
        let center = rect.center().y;
        let mut right = egui::pos2(rect.right() - 10.0, center);
        let asked = self.asked.as_ref().filter(|(id, _)| *id == task.id);
        let asked = asked.map(|(_, since)| *since);
        if let Some(since) = asked {
            let end = egui::pos2(rect.right() - 7.0, center);
            let (begins, answer) = show_question(ui, end, SLOT, id, since, cx);
            right.x = begins;
            if answer.is_some() {
                self.asked = None;
                if by_key(ui.ctx()) {
                    ui.memory_mut(|memory| memory.request_focus(id));
                }
            }
            if answer == Some(true) {
                cx.intents.push(ChatIntent::StopTask(task.id.clone()));
            }
        } else {
            if stops {
                right.x = rect.right() - 36.0;
            }
            if can_stop(task) {
                self.show_stop(ui, rect, id, task, cx);
            }
            let mark = right.x - 9.0;
            paint_state(ui, egui::pos2(mark, center), state(task.state));
            let quiet = theme::TEXT_TERTIARY;
            let font = kit::font(12.5);
            let words = told_short(ui, task);
            let count = ui
                .painter()
                .layout_no_wrap(words.clone(), font.clone(), quiet)
                .size()
                .x
                .max(
                    ui.painter()
                        .layout_no_wrap(COUNT_SAMPLE.to_owned(), font.clone(), quiet)
                        .size()
                        .x,
                );
            kit::text_before(ui, egui::pos2(mark - 14.0, center), &words, font, quiet);
            right.x = mark - 14.0 - count - 8.0;
        }
        let icon = if is_subagent(task) {
            LineIcon::Agent
        } else {
            LineIcon::Prompt
        };
        let mark = egui::pos2(rect.left() + 17.0, center);
        if is_in_background(task) {
            paint_behind(ui, mark, ground);
        }
        paint_line_icon(ui.painter(), mark, 15.0, icon, color(task));
        let end = right.x - 8.0;
        let mut at = egui::pos2(rect.left() + 33.0, center);
        let (font, tone) = match task.kind {
            TaskKind::Subagent => (kit::bold(13.0), color(task)),
            TaskKind::Command(_) => (kit::mono(12.5), theme::TEXT_PRIMARY),
        };
        at.x = kit::text(ui, at, &title(task), font, tone, end - at.x) + 9.0;
        let does = purpose(task).or_else(|| match task.kind {
            TaskKind::Subagent => activity(task, cx),
            TaskKind::Command(_) => Some(last_line(&task.output)),
        });
        let does = does.filter(|does| !does.is_empty());
        let least = if does.is_some() { DOES } else { 0.0 };
        let begins = paint_model(ui, egui::pos2(end, center), task, end - at.x - least);
        if let Some(does) = does.filter(|_| begins - at.x > 40.0) {
            let color = theme::TEXT_SECONDARY;
            kit::text(ui, at, &does, kit::font(12.5), color, begins - at.x);
        }
        // A key that is still down from the answer does not open it.
        if pressed && asked.is_none() && !is_held(ui.ctx()) {
            cx.follow = Some(task.id.clone());
            ui.close();
        }
    }

    fn show_stop(&mut self, ui: &Ui, rect: Rect, id: Id, task: &Task, cx: &mut Cx<'_>) {
        let slot = slot(egui::pos2(rect.right() - 7.0, rect.center().y), 0.0);
        let name = format!("Stop {}", title(task));
        let (response, pressed) = row_button(ui, slot, id.with("stop"), &name, cx);
        let lit = response.hovered() || response.has_focus();
        let color = if lit {
            theme::ERROR
        } else {
            theme::TEXT_TERTIARY
        };
        let square = Rect::from_center_size(slot.center(), egui::Vec2::splat(9.0));
        ui.painter().rect_filled(square, 2.0, color);
        if response.has_focus() {
            theme::paint_inside_focus_ring(ui.painter(), slot, CornerRadius::same(7));
        }
        let keyboard = pressed && by_key(ui.ctx());
        response.on_hover_text("Stop");
        if pressed {
            self.asked = Some((task.id.clone(), cx.now));
            if keyboard {
                ui.memory_mut(|memory| memory.request_focus(id.with("confirm")));
            }
            ui.ctx().request_repaint();
        }
    }
}

/// Asks before a task stops, as a row of Made asks before it deletes: the way
/// back is where the press was, `wide` up to `end`. Returns where it begins,
/// and the answer.
fn show_question(
    ui: &Ui,
    end: egui::Pos2,
    wide: f32,
    id: Id,
    since: f64,
    cx: &mut Cx<'_>,
) -> (f32, Option<bool>) {
    let mut mark = |slot: Rect, id: Id, icon, name: &str, color: Color32| {
        let (response, pressed) = row_button(ui, slot, id, name, cx);
        let radius = CornerRadius::same(7);
        if response.hovered() || response.has_focus() {
            ui.painter().rect_filled(slot, radius, kit::CARD);
        }
        paint_line_icon(ui.painter(), slot.center(), 16.0, icon, color);
        if response.has_focus() {
            theme::paint_inside_focus_ring(ui.painter(), slot, radius);
        }
        response.on_hover_text(name);
        pressed
    };
    let check = slot(end, wide + 2.0);
    let mut cancel = slot(end, 0.0);
    cancel.min.x = end.x - wide;
    let yes = id.with("confirm");
    let yes = mark(check, yes, LineIcon::Check, "Confirm stop", theme::ACCENT);
    let no = id.with("cancel");
    let no = mark(cancel, no, LineIcon::Close, "Cancel", theme::ERROR);
    let at = egui::pos2(check.left() - 6.0, end.y);
    let begins = kit::text_before(ui, at, "Stop it?", kit::font(12.5), theme::WARNING);
    if yes || no {
        ui.ctx().request_repaint();
    }
    let yes = yes && cx.now - since >= SEEN && !is_held(ui.ctx());
    (begins, (yes || no).then_some(yes))
}

/// Side of a small control in a row.
const SLOT: f32 = 24.0;

/// Brings what the keyboard went to on screen, from inside of a scroll area.
fn bring_up(ui: &Ui, range: Option<Rangef>) {
    if let Some(range) = range {
        let place = Rect::from_x_y_ranges(ui.max_rect().x_range(), range);
        let none = egui::style::ScrollAnimation::none();
        ui.scroll_to_rect_animation(place.expand(4.0), None, none);
        ui.ctx().request_repaint();
    }
}

/// The place of a small control that ends at `end`, or `before` that.
fn slot(end: egui::Pos2, before: f32) -> Rect {
    let center = egui::pos2(end.x - SLOT / 2.0 - before, end.y);
    Rect::from_center_size(center, egui::Vec2::splat(SLOT))
}

/// Whether the press comes from a key that is only held down: whoever asked for
/// the stop with it has not answered yet.
fn is_held(ctx: &egui::Context) -> bool {
    let press = |event: &egui::Event| match event {
        egui::Event::Key {
            key: egui::Key::Enter | egui::Key::Space,
            pressed: true,
            repeat,
            ..
        } => Some(*repeat),
        _ => None,
    };
    // Without any it comes from the pointer or a screen reader.
    ctx.input(|input| {
        let mut presses = input.events.iter().filter_map(press).peekable();
        presses.peek().is_some() && presses.all(|repeat| repeat)
    })
}

/// Whether a press came from the keyboard: that counts as a click too.
fn by_key(ctx: &egui::Context) -> bool {
    !ctx.input(|input| input.pointer.any_click())
}

fn can_stop(task: &Task) -> bool {
    task.can_stop && task.state == TaskState::Running
}

/// The place of the kind of `task` among the pills.
fn kind(task: &Task) -> usize {
    usize::from(!is_subagent(task))
}

/// Whether only the line above the message field tells how a task ended. A
/// subagent that its agent waits for stands in the conversation too, when the
/// agent told where.
fn is_beside(task: &Task, thread: &Thread, cx: &Cx<'_>) -> bool {
    if task.background || matches!(task.kind, TaskKind::Command(_)) {
        return true;
    }
    let Some(parent) = &task.parent else {
        return !thread.names(&task.id);
    };
    let of_parent = cx.conversation.items(Some(parent));
    !of_parent.iter().any(
        |item| matches!(&item.kind, ItemKind::Tool(tool) if tool.task.as_ref() == Some(&task.id)),
    )
}

/// The ground of a pill, which acts.
fn pill(ui: &Ui, rect: Rect, id: Id, name: &str, cx: &mut Cx<'_>) -> (Response, bool) {
    let (response, pressed) = row_button(ui, rect, id, name, cx);
    let radius = CornerRadius::same(9);
    let lit = response.hovered() || response.has_focus();
    let fill = if lit {
        kit::SOFT
    } else {
        Color32::from_rgb(0x1F, 0x24, 0x2C)
    };
    ui.painter().rect_filled(rect, radius, fill);
    if response.has_focus() {
        theme::paint_inside_focus_ring(ui.painter(), rect, radius);
    }
    (response, pressed)
}

/// Draws the step that the agent is at, quieter while nobody works on it.
/// Returns its place and whether it was pressed.
fn show_now(
    ui: &Ui,
    left: egui::Pos2,
    right: f32,
    id: Id,
    now: &Now<'_>,
    cx: &mut Cx<'_>,
) -> (Response, bool) {
    const PARTS: f32 = 52.0;
    const LEAST: f32 = 40.0;
    let count = format!("{} of {}", now.done, now.all);
    let color = theme::TEXT_TERTIARY;
    let count = ui.painter().layout_no_wrap(count, kit::font(13.0), color);
    let around = 11.0 + PARTS + 9.0 + 9.0 + count.size().x + 11.0;
    let room = (right - left.x - around).min(300.0);
    let (color, accent) = if now.working {
        (theme::TEXT_PRIMARY, theme::ACCENT)
    } else {
        (theme::TEXT_TERTIARY, theme::ACCENT.gamma_multiply(0.5))
    };
    let words = (room >= LEAST).then(|| {
        let job = theme::ellipsized_job(now.words.as_str(), kit::font(13.0), color, room);
        ui.painter().layout_job(job)
    });
    // With little room only the count is left.
    let width = match &words {
        Some(words) => around + words.size().x,
        None => 11.0 + count.size().x + 11.0,
    };
    let size = egui::vec2(width, PILL);
    let rect = Rect::from_min_size(egui::pos2(left.x, left.y - PILL / 2.0), size);
    let state = if now.running { "at work" } else { "to do" };
    let name = format!(
        "Task {state}: {}, {} of {} done. Show all",
        now.words, now.done, now.all
    );
    let (response, pressed) = pill(ui, rect, id, &name, cx);
    let mut after = rect.left() + 11.0;
    if let Some(words) = words {
        let bar = Rect::from_min_size(egui::pos2(after, left.y - 2.0), egui::vec2(PARTS, 4.0));
        kit::progress(ui, bar, now.done, now.running, now.all, accent);
        let at = egui::pos2(bar.right() + 9.0, left.y - words.size().y / 2.0);
        after = at.x + words.size().x + 9.0;
        ui.painter().galley(at, words, color);
    }
    let at = egui::pos2(after, left.y - count.size().y / 2.0);
    ui.painter().galley(at, count, theme::TEXT_TERTIARY);
    (response, pressed)
}

/// Says that a task failed, and how many more did. Returns where it ends and
/// whether the user wants to see.
fn show_failed(
    ui: &Ui,
    left: egui::Pos2,
    right: f32,
    id: Id,
    task: &Task,
    more: usize,
    cx: &mut Cx<'_>,
) -> (f32, bool) {
    let end = if more == 0 {
        "failed".to_owned()
    } else {
        format!("and {more} more failed")
    };
    let name = format!("{}: {} {end}. Open", words::task_kind(task), title(task));
    let color = theme::ERROR;
    let mut end = ui.painter().layout_no_wrap(end, kit::font(13.0), color);
    let font = match task.kind {
        TaskKind::Subagent => kit::bold(13.0),
        TaskKind::Command(_) => kit::mono(12.5),
    };
    let mut around = 33.0 + 7.0 + end.size().x + 11.0;
    let mut room = (right - left.x - around).min(NAME);
    if room < 24.0 {
        // With little room it says how many failed.
        let short = if more == 0 {
            "failed".to_owned()
        } else {
            format!("{} failed", more + 1)
        };
        end = ui.painter().layout_no_wrap(short, kit::font(13.0), color);
        around = 33.0 + end.size().x + 11.0;
        room = 0.0;
    }
    let tone = theme::TEXT_PRIMARY;
    let name_shown = if room > 0.0 {
        title(task)
    } else {
        String::new()
    };
    let job = theme::ellipsized_job(name_shown, font, tone, room);
    let words = ui.painter().layout_job(job);
    let size = egui::vec2(around + words.size().x, PILL);
    let rect = Rect::from_min_size(egui::pos2(left.x, left.y - PILL / 2.0), size);
    let (_, pressed) = pill(ui, rect, id, &name, cx);
    let line = Stroke::new(1.0, color.gamma_multiply(0.45));
    let radius = CornerRadius::same(9);
    ui.painter()
        .rect_stroke(rect, radius, line, egui::StrokeKind::Inside);
    let mark = egui::pos2(rect.left() + 18.0, left.y);
    paint_line_icon(ui.painter(), mark, 15.0, LineIcon::Warning, color);
    let at = egui::pos2(rect.left() + 33.0, left.y - words.size().y / 2.0);
    let gap = if room > 0.0 { 7.0 } else { 0.0 };
    let after = at.x + words.size().x + gap;
    ui.painter().galley(at, words, tone);
    let at = egui::pos2(after, left.y - end.size().y / 2.0);
    ui.painter().galley(at, end, color);
    (rect.right(), pressed)
}

/// Draws a subagent or command that runs in few words. Returns where it ends, or
/// `None` when there is no room for it.
fn show_pill(
    ui: &Ui,
    left: egui::Pos2,
    right: f32,
    id: Id,
    task: &Task,
    cx: &mut Cx<'_>,
) -> Option<Response> {
    let (font, tone, icon) = match task.kind {
        TaskKind::Subagent => (kit::bold(13.0), color(task), LineIcon::Agent),
        TaskKind::Command(_) => (kit::mono(12.5), theme::TEXT_PRIMARY, LineIcon::Prompt),
    };
    let quiet = theme::TEXT_TERTIARY;
    let time = ui
        .painter()
        .layout_no_wrap(told_short(ui, task), kit::font(13.0), quiet);
    let gap = if time.size().x > 0.0 { 7.0 } else { 0.0 };
    let around = 34.0 + gap + time.size().x + 10.0;
    let room = (right - left.x - around).min(NAME);
    if room < 40.0 {
        return None;
    }
    let job = theme::ellipsized_job(title(task), font, tone, room);
    let name = ui.painter().layout_job(job);
    let mut width = around + name.size().x;
    // What it does, as far as there is room.
    let room = (right - left.x - width - 8.0).min(PURPOSE);
    let purpose = purpose(task).filter(|_| room > 60.0).map(|purpose| {
        let color = theme::TEXT_SECONDARY;
        let job = theme::ellipsized_job(purpose, kit::font(13.0), color, room);
        ui.painter().layout_job(job)
    });
    let beside = purpose.as_ref().map_or(0.0, |it| it.size().x + 8.0);
    width += beside;
    let rect = Rect::from_min_size(
        egui::pos2(left.x, left.y - PILL / 2.0),
        egui::vec2(width, PILL),
    );
    let (response, pressed) = pill(ui, rect, id, &spoken(ui, task), cx);
    if pressed {
        cx.follow = Some(task.id.clone());
    }
    let mark = egui::pos2(rect.left() + 18.0, left.y);
    let shade = if task.kind == TaskKind::Subagent {
        tone
    } else {
        theme::TEXT_SECONDARY
    };
    if task.state == TaskState::Running {
        kit::working_icon(ui, mark, icon, shade, id);
    } else {
        paint_line_icon(ui.painter(), mark, 16.0, icon, shade);
    }
    let at = egui::pos2(rect.left() + 33.0, left.y - name.size().y / 2.0);
    let after = at.x + name.size().x + beside + gap;
    if let Some(purpose) = purpose {
        let at = egui::pos2(at.x + name.size().x + 8.0, left.y - purpose.size().y / 2.0);
        ui.painter().galley(at, purpose, theme::TEXT_SECONDARY);
    }
    ui.painter().galley(at, name, tone);
    let at = egui::pos2(after, left.y - time.size().y / 2.0);
    ui.painter().galley(at, time, quiet);
    Some(response)
}

/// Shares `room` among the pills: one for each task that runs while they fit,
/// or one for all of a kind. Returns the kind, the task and the least width of
/// each.
fn share_line<'a>(ui: &Ui, groups: &[Group<'a>], room: f32) -> Vec<(usize, Option<&'a Task>, f32)> {
    let pills = |group: &Group<'a>, apart: bool| -> Vec<(usize, Option<&'a Task>, f32)> {
        if !apart && group.running != 1 {
            return vec![(group.kind, None, MANY)];
        }
        let several = group.running > 1;
        let running = group.tasks.iter().take(group.running);
        let pill = running.map(|task| {
            // Subagents may share a name: only what they do tells them apart.
            let words = several && is_subagent(task) && purpose(task).is_some();
            let words = if words { WORDS } else { 0.0 };
            (group.kind, Some(*task), pill_width(ui, task) + words)
        });
        pill.collect()
    };
    let can = |kind: usize| {
        let of_kind = groups.iter().find(|group| group.kind == kind);
        // More than this never fit, and need no measuring.
        of_kind.is_some_and(|group| (2..=MOST).contains(&group.running))
    };
    // The subagents stay apart rather than the commands.
    for (agents, commands) in [(true, true), (true, false), (false, true)] {
        if agents && !can(0) || commands && !can(1) {
            continue;
        }
        let line = groups.iter();
        let line = line.flat_map(|group| pills(group, [agents, commands][group.kind]));
        let line: Vec<_> = line.collect();
        let width: f32 = line.iter().map(|(_, _, width)| width + CARD_GAP).sum();
        if width - CARD_GAP <= room {
            return line;
        }
    }
    groups
        .iter()
        .flat_map(|group| pills(group, false))
        .collect()
}

/// Width of the pill of one task without what it does.
fn pill_width(ui: &Ui, task: &Task) -> f32 {
    let font = if is_subagent(task) {
        kit::bold(13.0)
    } else {
        kit::mono(12.5)
    };
    let color = theme::TEXT_PRIMARY;
    let job = theme::ellipsized_job(title(task), font, color, NAME);
    let name = ui.painter().layout_job(job).size().x;
    let time = told_short(ui, task);
    let time = ui
        .painter()
        .layout_no_wrap(time, kit::font(13.0), color)
        .size()
        .x;
    34.0 + name + 7.0 + time + 10.0
}

fn is_subagent(task: &Task) -> bool {
    task.kind == TaskKind::Subagent
}

/// Whether the agent that started a subagent goes on meanwhile. A command here
/// is always in the background, so nothing is told of that.
fn is_in_background(task: &Task) -> bool {
    is_subagent(task) && task.background
}

fn counted(count: usize, subagents: bool) -> String {
    let kind = if subagents { "subagent" } else { "command" };
    let more = if count == 1 { "" } else { "s" };
    format!("{count} {kind}{more}")
}

/// Draws one pill for the tasks of a kind. Returns whether it was pressed.
fn show_many(
    ui: &Ui,
    left: egui::Pos2,
    right: f32,
    id: Id,
    group: &Group<'_>,
    cx: &mut Cx<'_>,
) -> (Response, bool) {
    let subagents = group.kind == 0;
    let icon = if subagents {
        LineIcon::Agent
    } else {
        LineIcon::Prompt
    };
    let (count, whole) = if group.running > 0 {
        (group.running, counted(group.running, subagents))
    } else {
        let ended = group.tasks.iter();
        let ended = ended.filter(|task| task.state != TaskState::Running);
        let count = ended.count();
        (count, format!("{count} finished"))
    };
    let color = theme::TEXT_PRIMARY;
    let lay = |text: String| ui.painter().layout_no_wrap(text, kit::font(13.0), color);
    let mut words = lay(whole.clone());
    if left.x + 34.0 + words.size().x + 11.0 > right {
        words = lay(count.to_string());
    }
    let size = egui::vec2(34.0 + words.size().x + 11.0, PILL);
    let rect = Rect::from_min_size(egui::pos2(left.x, left.y - PILL / 2.0), size);
    let (response, pressed) = pill(ui, rect, id, &format!("{whole}. Show all"), cx);
    let mark = egui::pos2(rect.left() + 18.0, left.y);
    let shade = theme::TEXT_SECONDARY;
    if group.running > 0 {
        kit::working_icon(ui, mark, icon, shade, id);
    } else {
        paint_line_icon(ui.painter(), mark, 16.0, icon, shade);
    }
    let at = egui::pos2(rect.left() + 33.0, left.y - words.size().y / 2.0);
    ui.painter().galley(at, words, color);
    (response, pressed)
}

/// Draws the button for a kind of which nothing runs.
/// Returns whether it was pressed.
fn show_ended(ui: &Ui, rect: Rect, id: Id, group: &Group<'_>, cx: &mut Cx<'_>) -> (Response, bool) {
    let subagents = group.kind == 0;
    let kind = if subagents { "subagents" } else { "commands" };
    let name = format!("All {kind}, {}", group.tasks.len());
    let (response, pressed) = pill(ui, rect, id, &name, cx);
    let icon = if subagents {
        LineIcon::Agent
    } else {
        LineIcon::Prompt
    };
    let color = if response.hovered() || response.has_focus() {
        theme::TEXT_PRIMARY
    } else {
        theme::TEXT_TERTIARY
    };
    paint_line_icon(ui.painter(), rect.center(), 16.0, icon, color);
    (response, pressed)
}

/// What the task is for as the agent tells it, or else what it was asked.
fn purpose(task: &Task) -> Option<String> {
    let title = title(task);
    let told = [Some(&task.description), task.prompt.as_ref()];
    let mut told = told.into_iter().flatten().map(|it| one_line(it, 200));
    told.find(|text| !text.is_empty() && *text != title)
}

/// The view of one task.
pub(super) struct OpenTask {
    pub(super) id: TaskId,
    thread: Thread,
    prompt: Option<TextBlock>,
    prompt_len: usize,
    result: Option<Doc>,
    result_len: usize,
    result_height: f32,
    command: Option<TextBlock>,
    output: TextBlock,
    output_len: usize,
    /// Since when the user is asked before it stops, and how wide the button
    /// was.
    asked: Option<(f64, f32)>,
    /// The user wants more of the prompt or command, and of the result.
    more: bool,
    more_result: bool,
    /// What the user writes to this subagent.
    pub(super) composer: Composer,
    /// It has a message field.
    pub(super) writes: bool,
}

impl OpenTask {
    pub(super) fn new(id: TaskId) -> Self {
        Self {
            id,
            thread: Thread::default(),
            prompt: None,
            prompt_len: 0,
            result: None,
            result_len: 0,
            result_height: 0.0,
            command: None,
            output: TextBlock::new(Style::code()),
            output_len: 0,
            asked: None,
            more: false,
            more_result: false,
            composer: Composer::default(),
            writes: false,
        }
    }

    /// Who gets what the user writes here; `None` where nobody does. What was
    /// written stays in sight when the subagent takes no more.
    pub(super) fn recipient(&self, task: &Task, conversation: &Conversation) -> Option<Recipient> {
        let written = self.composer.has_draft() || conversation.told(&task.id).next().is_some();
        let writes = task.takes_messages || written;
        writes.then(|| Recipient {
            task: task.id.clone(),
            name: words::task_title(task),
            color: color(task),
            takes: task.takes_messages,
            can_stop: can_stop(task),
        })
    }

    pub(super) fn thread(&mut self) -> &mut Thread {
        &mut self.thread
    }

    fn sync(&mut self, task: &Task, cx: &mut Cx<'_>) {
        let length = task.prompt.as_ref().map_or(0, |text| text.len());
        if let Some(text) = task.prompt.as_ref().filter(|_| length != self.prompt_len) {
            let style = Style {
                font: kit::font(14.0),
                row: 22.0,
                ..Style::small(theme::TEXT_SECONDARY)
            };
            let text = super::escape::readable(text.trim());
            self.prompt = Some(TextBlock::of(style, &text));
        }
        self.prompt_len = length;
        let length = task.result.as_ref().map_or(0, |text| text.len());
        if let Some(text) = task.result.as_ref().filter(|_| length != self.result_len) {
            self.result = Some(Doc::of(text));
        }
        self.result_len = length;
        if let (TaskKind::Command(command), None) = (&task.kind, &self.command) {
            self.command = Some(TextBlock::revealed(Style::code(), reveal(command)));
        }
        let length = task.output.len() + task.output.dropped();
        if length != self.output_len {
            if cx.feed {
                cx.fed = true;
                self.output_len = length;
                fill_output(&mut self.output, &task.output);
            } else {
                cx.unfed = true;
            }
        }
    }

    /// Draws the task into `rect`. Returns whether the user goes back.
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        rect: Rect,
        base: Id,
        task: &Task,
        cx: &mut Cx<'_>,
    ) -> bool {
        let base = base.with(("open-task", task.id.as_str()));
        self.sync(task, cx);
        let width = (rect.width() - 2.0 * SIDE).clamp(80.0, COLUMN).round();
        let left = (rect.center().x - width / 2.0).round();
        let column = Rect::from_min_max(
            egui::pos2(left, rect.top()),
            egui::pos2(left + width, rect.bottom()),
        );
        let back = show_bar(ui, column, rect, base, task, &mut self.asked, cx);
        let body = rect.with_min_y((rect.top() + BAR).min(rect.bottom()));
        let tall = rect.height();
        let least = self.least(ui, width, tall, task);
        if least <= tall {
            self.show_parts(ui, rect, tall, base, task, cx);
            return back;
        }
        // For lack of room the parts scroll together, the steps with a line
        // more.
        let mut inner = ui.new_child(egui::UiBuilder::new().max_rect(body));
        inner.set_clip_rect(ui.clip_rect().intersect(body));
        egui::ScrollArea::vertical()
            .id_salt(base.with("parts"))
            .min_scrolled_height(0.0)
            .auto_shrink([false, false])
            .show(&mut inner, |ui| {
                scroll_by_keyboard(ui, body, base.with("parts-keys"), "Details", cx);
                let at = ui.max_rect().min;
                let size = egui::vec2(rect.width(), least + STEPS - BAR);
                ui.allocate_space(size);
                let whole = Rect::from_min_size(at, size);
                let whole = whole.with_min_y(whole.top() - BAR);
                let outer = cx.reveal.take();
                self.show_parts(ui, whole, tall, base, task, cx);
                // Steps that are out of sight in their own box end with it.
                let range = cx.reveal.map(|(range, _)| {
                    let (top, bottom) = (whole.top() + BAR, whole.bottom());
                    Rangef::new(range.min.clamp(top, bottom), range.max.clamp(top, bottom))
                });
                bring_up(ui, range);
                cx.reveal = outer;
            });
        back
    }

    /// Height of the task's prompt in a view `tall`, and whether it stands in
    /// a box that scrolls.
    fn prompt_height(&mut self, ui: &Ui, width: f32, tall: f32) -> (f32, bool) {
        let Some(prompt) = &mut self.prompt else {
            return (0.0, false);
        };
        let most = (tall * 0.2).clamp(BOX, 120.0);
        let whole = prompt.lay_out(ui, width);
        if whole <= most {
            return (whole + 6.0, false);
        }
        let most = if self.more {
            most.max(tall * WIDE)
        } else {
            most
        };
        (lines_height(ui, prompt, width, most) + FOOT + 8.0, true)
    }

    /// The same for a command.
    fn command_height(&mut self, ui: &Ui, width: f32, tall: f32) -> (f32, bool) {
        let Some(command) = &mut self.command else {
            return (0.0, false);
        };
        let most = (tall * 0.3).clamp(BOX, 200.0);
        let least = lines_height(ui, command, width, most);
        let whole = lines_height(ui, command, width, f32::MAX);
        if whole <= least {
            return (whole + 8.0, false);
        }
        let most = if self.more {
            most.max(tall * WIDE)
        } else {
            most
        };
        (lines_height(ui, command, width, most) + FOOT + 8.0, true)
    }

    fn result_height(&self, tall: f32) -> f32 {
        let share = if self.more_result { WIDE } else { 0.4 };
        self.result_height.clamp(24.0, (tall * share).max(60.0))
    }

    /// The height that the parts of a view `tall` need to stand apart.
    fn least(&mut self, ui: &Ui, width: f32, tall: f32, task: &Task) -> f32 {
        let above = BAR + 16.0 + self.prompt_height(ui, width, tall).0;
        above
            + match &task.kind {
                TaskKind::Subagent if self.result.is_some() => {
                    STEPS + RESULT_HEAD + self.result_height(tall) + 8.0
                }
                TaskKind::Subagent => STEPS,
                TaskKind::Command(_) => self.command_height(ui, width, tall).0 + OUTPUT + 12.0,
            }
    }

    /// Draws all but the bar at the top of `rect`, each with its share of a
    /// view `tall`. Where `rect` is higher than that, they scroll together.
    fn show_parts(
        &mut self,
        ui: &mut Ui,
        rect: Rect,
        tall: f32,
        base: Id,
        task: &Task,
        cx: &mut Cx<'_>,
    ) {
        let width = (rect.width() - 2.0 * SIDE).clamp(80.0, COLUMN).round();
        let left = (rect.center().x - width / 2.0).round();
        let column = Rect::from_min_max(
            egui::pos2(left, rect.top()),
            egui::pos2(left + width, rect.bottom()),
        );
        let mut top = rect.top() + BAR + 16.0;
        let (height, boxed) = self.prompt_height(ui, width, tall);
        if let Some(prompt) = &mut self.prompt {
            let at = egui::pos2(left, top);
            // Words of the conversation have no ground; many of them scroll.
            if boxed {
                let place = Rect::from_min_size(at, egui::vec2(width, height - 8.0));
                let id = base.with("prompt");
                if paint_long(ui, prompt, place, id, "Task", self.more, cx) {
                    self.more = !self.more;
                }
            } else {
                super::item::paint_block(ui, prompt, at, base.with("prompt"), cx);
            }
            top += height;
        }
        match &task.kind {
            TaskKind::Subagent => {
                let bottom = self.show_result(ui, column, tall, base, cx);
                let place = Rect::from_min_max(
                    egui::pos2(rect.left(), top),
                    egui::pos2(rect.right(), bottom.max(top + STEPS)),
                );
                let items = cx.conversation.items(Some(&task.id));
                if items.is_empty() {
                    let words = if task.state == TaskState::Running {
                        "Its steps show here as it works"
                    } else {
                        "The agent does not show its steps"
                    };
                    let font = kit::font(13.5);
                    let align = egui::Align2::LEFT_TOP;
                    let at = egui::pos2(left, top + 8.0);
                    let color = theme::TEXT_TERTIARY;
                    ui.painter().text(at, align, words, font, color);
                }
                let source = Source {
                    items,
                    older: cx.conversation.older(Some(&task.id)),
                    parent: Some(&task.id),
                };
                let id = base.with("list");
                if task.kind == TaskKind::Subagent {
                    cx.busy = color(task);
                }
                let before = self.thread.place_now();
                let reveal = cx.reveal;
                self.thread.show(ui, place, id, &source, cx);
                cx.reveal = cx.reveal.or(reveal);
                if rect.height() > tall && self.thread.place_now() != before {
                    // Only what the steps leave of the wheel moves the rest.
                    ui.input_mut(|input| input.smooth_scroll_delta.y = 0.0);
                }
                cx.busy = theme::ACCENT;
            }
            TaskKind::Command(_) => {
                let (height, long) = self.command_height(ui, width, tall);
                if let Some(command) = &mut self.command {
                    let size = egui::vec2(width, height - 8.0);
                    let place = Rect::from_min_size(egui::pos2(left, top), size);
                    let id = base.with("command");
                    if !long {
                        paint_lines(ui, command, place, id, "Command", false, cx);
                    } else if paint_long(ui, command, place, id, "Command", self.more, cx) {
                        self.more = !self.more;
                    }
                    top += height;
                }
                let most = (rect.bottom() - 12.0 - top).max(OUTPUT);
                if self.output.rows() == 0 && self.output.text().is_empty() {
                    let font = kit::font(13.5);
                    let align = egui::Align2::LEFT_TOP;
                    let color = theme::TEXT_TERTIARY;
                    let at = egui::pos2(left, top + 4.0);
                    ui.painter().text(at, align, "No output yet", font, color);
                } else {
                    let height = lines_height(ui, &mut self.output, width, most - 16.0);
                    let place =
                        Rect::from_min_size(egui::pos2(left, top), egui::vec2(width, height));
                    let id = base.with("output");
                    paint_lines(ui, &mut self.output, place, id, "Output", true, cx);
                }
            }
        }
    }

    /// Draws what a subagent reported at the bottom of `column`. Returns where
    /// that begins.
    fn show_result(
        &mut self,
        ui: &mut Ui,
        column: Rect,
        tall: f32,
        base: Id,
        cx: &mut Cx<'_>,
    ) -> f32 {
        let height = self.result_height(tall);
        let Some(result) = &mut self.result else {
            return column.bottom();
        };
        let place = Rect::from_min_max(
            egui::pos2(column.left(), column.bottom() - height - 8.0),
            egui::pos2(column.right(), column.bottom() - 8.0),
        );
        let title = place.top() - 22.0;
        let font = kit::font(12.5);
        let align = egui::Align2::LEFT_TOP;
        let color = theme::TEXT_TERTIARY;
        let at = egui::pos2(column.left(), title);
        ui.painter().text(at, align, "Result", font, color);
        if self.result_height > (tall * 0.4).max(60.0) {
            let right = egui::pos2(column.right(), title + 8.0);
            let id = base.with("more-result");
            if show_more(ui, right, id, "Result", self.more_result, cx) {
                self.more_result = !self.more_result;
            }
        }
        let line = egui::Stroke::new(1.0, kit::DIVIDER);
        ui.painter().hline(column.x_range(), title - 8.0, line);
        let mut inner = ui.new_child(egui::UiBuilder::new().max_rect(place));
        inner.set_clip_rect(ui.clip_rect().intersect(place));
        let whole = &mut self.result_height;
        egui::ScrollArea::vertical()
            .id_salt(base.with("result"))
            .min_scrolled_height(0.0)
            .auto_shrink([false, false])
            .show(&mut inner, |ui| {
                let id = base.with("result-keys");
                scroll_by_keyboard(ui, place, id, "Result", cx);
                let at = ui.max_rect().min;
                let clip = ui.clip_rect();
                let seen = Rangef::new(clip.top() - at.y, clip.bottom() - at.y);
                *whole = result.lay_out(ui, place.width() - 12.0, seen).height;
                ui.allocate_space(egui::vec2(place.width(), *whole));
                result.paint(ui, at, base.with("result"), true, cx);
            });
        if (self.result_height(tall) - height).abs() > 0.5 {
            ui.ctx().request_discard("a result was laid out");
        }
        place.top() - RESULT_HEAD
    }
}

/// A long text in a box with a line below it that shows more or less of it.
/// Returns whether that was pressed.
fn paint_long(
    ui: &mut Ui,
    block: &mut TextBlock,
    rect: Rect,
    id: Id,
    name: &str,
    more: bool,
    cx: &mut Cx<'_>,
) -> bool {
    ui.painter().rect_filled(rect, 10.0, kit::CODE);
    let lines = rect.with_max_y(rect.bottom() - FOOT);
    paint_lines(ui, block, lines, id, name, false, cx);
    let line = Stroke::new(1.0, kit::DIVIDER);
    let across = rect.x_range().shrink(1.0);
    ui.painter().hline(across, lines.bottom(), line);
    let right = egui::pos2(rect.right() - 8.0, rect.bottom() - FOOT / 2.0);
    show_more(ui, right, id.with("more"), name, more, cx)
}

/// The control that shows more or less of a text, with its end at `right`.
fn show_more(ui: &Ui, right: egui::Pos2, id: Id, name: &str, more: bool, cx: &mut Cx<'_>) -> bool {
    let (words, icon) = if more {
        ("Show less", LineIcon::ChevronDown)
    } else {
        ("Show more", LineIcon::ChevronRight)
    };
    let galley = |color| {
        let words = words.to_owned();
        ui.painter().layout_no_wrap(words, kit::font(12.5), color)
    };
    let width = galley(theme::TEXT_SECONDARY).size().x + 32.0;
    let rect = Rect::from_min_max(
        egui::pos2(right.x - width, right.y - 11.0),
        egui::pos2(right.x, right.y + 11.0),
    );
    let spoken = format!("{words} of the {}", name.to_lowercase());
    let (response, pressed) = row_button(ui, rect, id, &spoken, cx);
    let lit = response.hovered() || response.has_focus();
    let color = if lit {
        theme::TEXT_PRIMARY
    } else {
        theme::TEXT_SECONDARY
    };
    let radius = egui::CornerRadius::same(7);
    if lit {
        ui.painter().rect_filled(rect, radius, kit::SOFT);
    }
    let mark = egui::pos2(rect.left() + 13.0, right.y);
    paint_line_icon(ui.painter(), mark, 12.0, icon, color);
    let galley = galley(color);
    let at = egui::pos2(rect.left() + 24.0, right.y - galley.size().y / 2.0);
    ui.painter().galley(at, galley, color);
    if response.has_focus() {
        theme::paint_inside_focus_ring(ui.painter(), rect, radius);
    }
    if pressed {
        ui.ctx().request_repaint();
    }
    pressed
}

/// The name of the task with the way back and, where it can, the way to stop
/// it.
fn show_bar(
    ui: &mut Ui,
    column: Rect,
    rect: Rect,
    base: Id,
    task: &Task,
    asked: &mut Option<(f64, f32)>,
    cx: &mut Cx<'_>,
) -> bool {
    let bar = rect.with_max_y(rect.top() + BAR);
    ui.painter().rect_filled(bar, 0.0, kit::PANEL);
    let line = Stroke::new(1.0, kit::DIVIDER);
    ui.painter().hline(rect.x_range(), bar.bottom(), line);
    let center = bar.center().y;
    let place = Rect::from_center_size(
        egui::pos2(column.left() + 14.0, center),
        egui::Vec2::splat(28.0),
    );
    let id = base.with("back");
    let name = "Back to the conversation";
    let back = icon_button(ui, place, id, LineIcon::Back, name, cx);
    // The corner belongs to the tab.
    let right = column.right().min(rect.right() - cx.corner_width);
    let mut right = egui::pos2(right, center);
    if !can_stop(task) || !matches!(task.kind, TaskKind::Command(_)) {
        *asked = None;
    } else if let Some((since, wide)) = *asked {
        let (begins, answer) = show_question(ui, right, wide, base, since, cx);
        if answer.is_some() {
            *asked = None;
            if by_key(ui.ctx()) {
                ui.memory_mut(|memory| memory.request_focus(base.with("stop")));
            }
        }
        if answer == Some(true) {
            cx.intents.push(ChatIntent::StopTask(task.id.clone()));
        }
        right.x = begins - 12.0;
    } else {
        let size = egui::Vec2::splat(32.0);
        let rect = Rect::from_min_size(egui::pos2(right.x - size.x, center - size.y / 2.0), size);
        let pressed = super::composer::stop_button(ui, rect, base.with("stop"), "Stop", true, cx);
        if pressed {
            *asked = Some((cx.now, right.x - rect.left()));
            if by_key(ui.ctx()) {
                ui.memory_mut(|memory| memory.request_focus(base.with("confirm")));
            }
            ui.ctx().request_repaint();
        }
        right.x = rect.left() - 12.0;
    }
    let quiet = theme::TEXT_TERTIARY;
    let words = told_short(ui, task);
    let mark = egui::pos2(right.x - 9.0, center);
    paint_state(ui, mark, state(task.state));
    let begins = kit::text_before(
        ui,
        egui::pos2(mark.x - 16.0, center),
        &words,
        kit::font(12.5),
        quiet,
    );
    let name_right = if words.is_empty() { mark.x } else { begins };
    let tile = Rect::from_center_size(
        egui::pos2(column.left() + 57.0, center),
        egui::Vec2::splat(30.0),
    );
    paint_tile(ui, tile, task);
    let left = egui::pos2(column.left() + 83.0, center);
    let room = name_right - 16.0 - left.x;
    paint_name(ui, left, task, room);
    let place = Rect::from_min_size(
        egui::pos2(left.x, bar.top()),
        egui::vec2(room.max(1.0), BAR),
    );
    let response = ui.interact(place, base.with("name"), Sense::hover());
    let name = spoken(ui, task);
    let name = name.trim_end_matches(". Open");
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, name));
    back
}
