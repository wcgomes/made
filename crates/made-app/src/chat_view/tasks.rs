//! Subagents and background commands: the strip above the message field, and
//! the view of one of them.

use std::collections::HashSet;
use std::time::{Duration, SystemTime};

use eframe::egui::{self, Color32, CornerRadius, Id, Rangef, Rect, Response, Sense, Stroke, Ui};
use made_chat::{ItemKind, ItemState, Task, TaskId, TaskKind, TaskState};

use super::escape::{one_line, reveal};
use super::item::{
    fill_output, last_line, lines_height, paint_lines, paint_state, row_button, scroll_by_keyboard,
    Cx, Doc,
};
use super::kit::{self, icon_button, Button, Kind};
use super::list::{Now, Source, Thread, COLUMN, SIDE};
use super::text_block::{Style, TextBlock};
use super::{words, ChatIntent};
use crate::theme::{self, paint_line_icon, LineIcon};

/// Height of a card.
pub(super) const CARD: f32 = 62.0;
const CARD_GAP: f32 = 6.0;
/// Cards that show at once above the message field.
const CARDS: f32 = 3.4;
const PILLS: f32 = 38.0;
const PILL: f32 = 30.0;
/// Widest name in a pill.
const NAME: f32 = 200.0;
const BAR: f32 = 52.0;
/// What the view of a task leaves to the cards above the message field.
const BESIDE_CARDS: f32 = 400.0;
/// Least height of the steps of a subagent.
const STEPS: f32 = 40.0;
/// From the end of the steps to what the subagent reported.
const RESULT_HEAD: f32 = 34.0;
/// Least room for a task's prompt or command: some lines can be read.
const BOX: f32 = 66.0;
/// Least height of the output of a command.
const OUTPUT: f32 = 60.0;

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
fn color(task: &Task) -> Color32 {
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
    for part in [more, model(task), effort(task)].into_iter().flatten() {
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
    let effort = task.effort.as_ref().map(|effort| one_line(effort, 30));
    effort.filter(|effort| !effort.is_empty())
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
    let end = left.x + room;
    let quiet = theme::TEXT_TERTIARY;
    let mut at = left;
    if let TaskKind::Command(_) = task.kind {
        kit::text(
            ui,
            at,
            &title(task),
            kit::mono(13.0),
            theme::TEXT_PRIMARY,
            room,
        );
        return;
    }
    let model = model(task);
    let effort = effort(task);
    // The name comes first where there is little room.
    let color = color(task);
    at.x = kit::text(ui, at, &title(task), kit::bold(14.0), color, room);
    if let Some(model) = model.filter(|_| end - at.x > 50.0) {
        at.x += 9.0;
        at.x = kit::text(ui, at, &model, kit::font(12.5), quiet, end - at.x);
    }
    if let Some(effort) = effort.filter(|_| end - at.x > 40.0) {
        at.x += 7.0;
        match kit::effort_level(&effort) {
            Some(level) => {
                kit::bars(ui, at, level, quiet);
                let place = Rect::from_center_size(
                    at + egui::vec2(kit::BARS.x / 2.0, 0.0),
                    kit::BARS + egui::vec2(6.0, 6.0),
                );
                let id = Id::unique(("made-chat-effort", place.min.x.to_bits(), task.id.as_str()));
                let response = ui.interact(place, id, Sense::hover());
                response.on_hover_text(format!("Effort: {effort}"));
                at.x += kit::BARS.x;
            }
            None => at.x = kit::text(ui, at, &effort, kit::font(12.5), quiet, end - at.x),
        }
    }
    if task.background && end - at.x > 104.0 {
        at.x += 9.0;
        let color = theme::TEXT_SECONDARY;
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

fn paint_tile(ui: &Ui, slot: Rect, task: &Task) {
    let icon = match task.kind {
        TaskKind::Subagent => LineIcon::Agent,
        TaskKind::Command(_) => LineIcon::Prompt,
    };
    kit::tile(ui, slot, icon, color(task));
}

/// The mark of the state of a task, in its color while it is at work.
fn paint_task_state(ui: &Ui, center: egui::Pos2, task: &Task) {
    match (&task.kind, task.state) {
        (TaskKind::Subagent, TaskState::Running) => kit::pulse(ui, center, color(task)),
        (_, known) => paint_state(ui, center, state(known)),
    }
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
    let right = egui::pos2(rect.right() - 51.0, center);
    let begins = kit::text_before(ui, right, &told_short(ui, task), kit::font(12.5), quiet);
    let mark = egui::pos2((right.x - 61.0).min(begins - 16.0), center);
    paint_task_state(ui, mark, task);
    let left = rect.left() + 58.0;
    let room = mark.x - 16.0 - left;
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

/// What works beside the conversation: the step the agent is at, and what
/// runs in the background.
pub(super) struct Strip {
    open: bool,
    /// Since when the user could see here that a task failed. What failed
    /// before is no news.
    since: SystemTime,
    /// Those that ran in sight: not every agent tells when one ended.
    ran: HashSet<TaskId>,
    /// Those that the user has seen since they failed.
    seen: HashSet<TaskId>,
}

impl Default for Strip {
    fn default() -> Self {
        Self {
            open: false,
            since: SystemTime::now(),
            ran: HashSet::new(),
            seen: HashSet::new(),
        }
    }
}

impl Strip {
    /// Draws one line, and more when the user opened it. `opened` is the task
    /// in view, with the height of the chat. Returns whether the user goes to
    /// the steps.
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        base: Id,
        now: Option<&Now>,
        thread: &Thread,
        opened: Option<(&TaskId, f32)>,
        cx: &mut Cx<'_>,
    ) -> bool {
        let tasks = cx.conversation.tasks();
        let beside: Vec<&Task> = tasks
            .iter()
            .filter(|task| is_beside(task, thread, cx))
            .collect();
        let is_running = |task: &&&Task| task.state == TaskState::Running;
        let running: Vec<&Task> = beside.iter().filter(is_running).copied().collect();
        // What ended and is told in the conversation needs no line here.
        let ended = beside
            .iter()
            .filter(|task| task.state != TaskState::Running && !thread.names(&task.id));
        let ended = ended.count();
        let failed: Vec<&Task> = beside
            .iter()
            .filter(|task| task.state == TaskState::Failed)
            .filter(|task| {
                let news = task.ended.is_some_and(|ended| ended >= self.since);
                news || self.ran.contains(&task.id)
            })
            .copied()
            .collect();
        for task in &running {
            if !self.ran.contains(&task.id) {
                self.ran.insert(task.id.clone());
            }
        }
        for task in &failed {
            if self.open || opened.is_some_and(|(id, _)| *id == task.id) {
                self.seen.insert(task.id.clone());
            }
        }
        let failed = failed.into_iter().rev();
        let failed: Vec<&Task> = failed
            .filter(|task| !self.seen.contains(&task.id))
            .collect();
        if running.is_empty() && ended == 0 && failed.is_empty() {
            self.open = false;
            if now.is_none() {
                return false;
            }
        }
        let width = ui.available_width();
        let (rect, _) = ui.allocate_exact_size(egui::vec2(width, PILLS), Sense::hover());
        let center = rect.top() + PILL / 2.0;
        let mut right = rect.right() - 4.0;
        if !beside.is_empty() && (!running.is_empty() || ended > 0 || !failed.is_empty()) {
            let name = if self.open {
                "Hide details"
            } else {
                "Show details"
            };
            let icon = if self.open {
                LineIcon::ChevronUp
            } else {
                LineIcon::ChevronDown
            };
            let side = egui::Vec2::splat(26.0);
            let place = Rect::from_center_size(egui::pos2(right - 13.0, center), side);
            if icon_button(ui, place, base.with("details"), icon, name, cx) {
                self.open = !self.open;
                ui.ctx().request_repaint();
            }
            right -= 34.0;
            // Beside the steps there is less room, and the pills say it.
            if now.is_none() || self.open {
                let words = if !running.is_empty() {
                    format!("{} in background", running.len())
                } else if ended > failed.len() || failed.is_empty() {
                    format!("{ended} finished")
                } else {
                    String::new()
                };
                let at = egui::pos2(right, center);
                right = kit::text_before(ui, at, &words, kit::font(12.5), theme::TEXT_TERTIARY);
                right -= 10.0;
            }
        }
        let mut at = egui::pos2(rect.left() + 4.0, center);
        let mut to_steps = false;
        if let Some(now) = now {
            let (end, pressed) = show_now(ui, at, right, base.with("step"), now, cx);
            to_steps = pressed;
            at.x = end + CARD_GAP;
        }
        if !self.open {
            // What failed comes first, until the user has seen it.
            if let Some((task, more)) = failed.split_first() {
                let id = base.with("failed");
                let (end, pressed) = show_failed(ui, at, right, id, task, more.len(), cx);
                at.x = end + CARD_GAP;
                if pressed && more.is_empty() {
                    cx.follow = Some(task.id.clone());
                } else if pressed {
                    self.open = true;
                    ui.ctx().request_repaint();
                }
            }
            for task in &running {
                let id = base.with(("pill", task.id.as_str()));
                match show_pill(ui, at, right, id, task, cx) {
                    Some(end) => at.x = end + CARD_GAP,
                    None => break,
                }
            }
            return to_steps;
        }
        let finished = beside.iter().rev().copied();
        let finished = finished.filter(|task| task.state != TaskState::Running);
        let cards: Vec<&Task> = running.iter().copied().chain(finished).collect();
        let most = CARDS * (CARD + CARD_GAP);
        let most = opened.map_or(most, |(_, tall)| (tall - BESIDE_CARDS).clamp(CARD, most));
        egui::ScrollArea::vertical()
            .id_salt(base.with("tasks"))
            .auto_shrink([false, true])
            .max_height(most)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = CARD_GAP;
                for task in cards {
                    let size = egui::vec2(ui.available_width(), CARD);
                    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
                    let id = base.with(("task", task.id.as_str()));
                    show_card(ui, rect, id, task, cx);
                }
            });
        ui.add_space(8.0);
        to_steps
    }
}

/// Whether a task stands above the message field. A subagent that its agent
/// waits for stands in the conversation, when the agent told where.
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

/// Draws the step that the agent is at. Returns where it ends and whether the
/// user goes to the steps.
fn show_now(
    ui: &Ui,
    left: egui::Pos2,
    right: f32,
    id: Id,
    now: &Now,
    cx: &mut Cx<'_>,
) -> (f32, bool) {
    const PARTS: f32 = 52.0;
    let count = format!("{} of {}", now.done, now.all);
    let color = theme::TEXT_TERTIARY;
    let count = ui.painter().layout_no_wrap(count, kit::font(13.0), color);
    let around = 11.0 + PARTS + 9.0 + 9.0 + count.size().x + 11.0;
    let room = (right - left.x - around).min(300.0);
    let color = theme::TEXT_PRIMARY;
    let job = theme::ellipsized_job(now.words.as_str(), kit::font(13.0), color, room.max(40.0));
    let words = ui.painter().layout_job(job);
    let size = egui::vec2(around + words.size().x, PILL);
    let rect = Rect::from_min_size(egui::pos2(left.x, left.y - PILL / 2.0), size);
    let name = format!(
        "Step at work: {}, {} of {} done. Show all",
        now.words, now.done, now.all
    );
    let (_, pressed) = pill(ui, rect, id, &name, cx);
    let bar = Rect::from_min_size(
        egui::pos2(rect.left() + 11.0, left.y - 2.0),
        egui::vec2(PARTS, 4.0),
    );
    kit::progress(ui, bar, now.done, now.running, now.all);
    let at = egui::pos2(bar.right() + 9.0, left.y - words.size().y / 2.0);
    let after = at.x + words.size().x + 9.0;
    ui.painter().galley(at, words, color);
    let at = egui::pos2(after, left.y - count.size().y / 2.0);
    ui.painter().galley(at, count, theme::TEXT_TERTIARY);
    (rect.right(), pressed)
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
    let end = ui.painter().layout_no_wrap(end, kit::font(13.0), color);
    let font = match task.kind {
        TaskKind::Subagent => kit::bold(13.0),
        TaskKind::Command(_) => kit::mono(12.5),
    };
    let around = 33.0 + 7.0 + end.size().x + 11.0;
    let room = (right - left.x - around).clamp(24.0, NAME);
    let tone = theme::TEXT_PRIMARY;
    let job = theme::ellipsized_job(title(task), font, tone, room);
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
    let after = at.x + words.size().x + 7.0;
    ui.painter().galley(at, words, tone);
    let at = egui::pos2(after, left.y - end.size().y / 2.0);
    ui.painter().galley(at, end, color);
    (rect.right(), pressed)
}

/// Draws what runs in the background in few words. Returns where it ends, or
/// `None` when there is no room for it.
fn show_pill(
    ui: &Ui,
    left: egui::Pos2,
    right: f32,
    id: Id,
    task: &Task,
    cx: &mut Cx<'_>,
) -> Option<f32> {
    let (font, tone, icon) = match task.kind {
        TaskKind::Subagent => (kit::bold(13.0), color(task), LineIcon::Agent),
        TaskKind::Command(_) => (kit::mono(12.5), theme::TEXT_PRIMARY, LineIcon::Prompt),
    };
    let job = theme::ellipsized_job(title(task), font, tone, NAME);
    let name = ui.painter().layout_job(job);
    let quiet = theme::TEXT_TERTIARY;
    let time = ui
        .painter()
        .layout_no_wrap(told_short(ui, task), kit::font(13.0), quiet);
    let gap = if time.size().x > 0.0 { 7.0 } else { 0.0 };
    let width = 34.0 + name.size().x + gap + time.size().x + 10.0;
    if left.x + width > right {
        return None;
    }
    let rect = Rect::from_min_size(
        egui::pos2(left.x, left.y - PILL / 2.0),
        egui::vec2(width, PILL),
    );
    let (response, pressed) = pill(ui, rect, id, &spoken(ui, task), cx);
    if pressed {
        cx.follow = Some(task.id.clone());
    }
    if let Some(purpose) = words::task_purpose(task) {
        response.on_hover_text(purpose);
    }
    let mark = egui::pos2(rect.left() + 18.0, left.y);
    let shade = if task.kind == TaskKind::Subagent {
        tone
    } else {
        theme::TEXT_SECONDARY
    };
    paint_line_icon(ui.painter(), mark, 16.0, icon, shade);
    let at = egui::pos2(rect.left() + 33.0, left.y - name.size().y / 2.0);
    let after = at.x + name.size().x + gap;
    ui.painter().galley(at, name, tone);
    let at = egui::pos2(after, left.y - time.size().y / 2.0);
    ui.painter().galley(at, time, quiet);
    Some(rect.right())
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
        }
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
        let back = show_bar(ui, column, rect, base, task, cx);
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
                self.show_parts(ui, whole, tall, base, task, cx);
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
            (whole + 6.0, false)
        } else {
            (lines_height(ui, prompt, width, most) + 8.0, true)
        }
    }

    fn command_height(&mut self, ui: &Ui, width: f32, tall: f32) -> f32 {
        let most = (tall * 0.3).clamp(BOX, 200.0);
        let command = self.command.as_mut();
        command.map_or(0.0, |command| lines_height(ui, command, width, most) + 8.0)
    }

    fn result_height(&self, tall: f32) -> f32 {
        self.result_height.clamp(24.0, (tall * 0.4).max(60.0))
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
                TaskKind::Command(_) => self.command_height(ui, width, tall) + OUTPUT + 12.0,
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
                paint_lines(ui, prompt, place, base.with("prompt"), "Task", false, cx);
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
                self.thread.show(ui, place, id, &source, cx);
                if rect.height() > tall && self.thread.place_now() != before {
                    // Only what the steps leave of the wheel moves the rest.
                    ui.input_mut(|input| input.smooth_scroll_delta.y = 0.0);
                }
                cx.busy = theme::ACCENT;
            }
            TaskKind::Command(_) => {
                let height = self.command_height(ui, width, tall);
                if let Some(command) = &mut self.command {
                    let size = egui::vec2(width, height - 8.0);
                    let place = Rect::from_min_size(egui::pos2(left, top), size);
                    let id = base.with("command");
                    paint_lines(ui, command, place, id, "Command", false, cx);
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

/// The name of the task with the way back and, where it can, the way to stop
/// it.
fn show_bar(ui: &mut Ui, column: Rect, rect: Rect, base: Id, task: &Task, cx: &mut Cx<'_>) -> bool {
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
    if task.state == TaskState::Running && task.can_stop {
        let button = Button::new("Stop", Kind::Soft);
        let (end, pressed) = button.before(ui, right, base.with("stop"), cx);
        if pressed {
            cx.intents.push(ChatIntent::StopTask(task.id.clone()));
        }
        right.x = end - 12.0;
    }
    let quiet = theme::TEXT_TERTIARY;
    let words = told_short(ui, task);
    right.x = kit::text_before(ui, right, &words, kit::font(12.5), quiet);
    if !words.is_empty() {
        right.x -= 9.0;
    }
    right.x -= 7.0;
    paint_task_state(ui, right, task);
    let tile = Rect::from_center_size(
        egui::pos2(column.left() + 57.0, center),
        egui::Vec2::splat(30.0),
    );
    paint_tile(ui, tile, task);
    let left = egui::pos2(column.left() + 83.0, center);
    let room = right.x - 16.0 - left.x;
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
