//! Subagents and background commands: the strip above the message field, and
//! the view of one of them.

use std::time::{Duration, SystemTime};

use eframe::egui::{self, CornerRadius, FontId, Id, Rangef, Rect, Sense, Ui};
use made_chat::{ItemState, Task, TaskId, TaskKind, TaskState};

use super::escape::reveal;
use super::item::{
    fill_output, lines_height, named, paint_lines, paint_state, row_button, scroll_by_keyboard,
    small_button, Cx, Doc,
};
use super::kit::icon_button;
use super::list::{Source, Thread, COLUMN, SIDE};
use super::text_block::{Style, TextBlock};
use super::{words, ChatIntent};
use crate::theme::{self, IconGlyph};

const ROW: f32 = 28.0;
const SHOWN: usize = 3;
const BAR: f32 = 40.0;

fn state(state: TaskState) -> ItemState {
    match state {
        TaskState::Running => ItemState::Running,
        TaskState::Done => ItemState::Done,
        TaskState::Failed => ItemState::Failed,
        TaskState::Stopped | TaskState::Lost => ItemState::Interrupted,
    }
}

/// State and time of a task in words. Asks for a frame when they change.
fn told(ui: &Ui, task: &Task) -> String {
    let running = task.state == TaskState::Running;
    let end = if running {
        Some(SystemTime::now())
    } else {
        task.ended
    };
    let time = task.started.zip(end);
    let time = time.and_then(|(from, to)| to.duration_since(from).ok());
    let words = words::task_state(task.state);
    let Some(time) = time else {
        return words.to_owned();
    };
    let (time, next) = words::elapsed(time.as_secs());
    if running {
        ui.ctx().request_repaint_after(Duration::from_secs(next));
        return time;
    }
    format!("{words}, {time}")
}

#[derive(Default)]
pub(super) struct Strip {
    all: bool,
}

impl Strip {
    /// Draws the tasks that run, and the way to the finished ones.
    pub(super) fn show(&mut self, ui: &mut Ui, base: Id, cx: &mut Cx<'_>) {
        let tasks = cx.conversation.tasks();
        if tasks.is_empty() {
            return;
        }
        let running = tasks.iter().filter(|task| task.state == TaskState::Running);
        let count = running.clone().count();
        let mut rows: Vec<&Task> = running.collect();
        if self.all {
            let ended = tasks.iter().rev();
            rows.extend(ended.filter(|task| task.state != TaskState::Running));
        } else {
            rows.truncate(SHOWN);
        }
        let hidden = tasks.len() - rows.len();
        ui.spacing_mut().item_spacing.y = 0.0;
        egui::ScrollArea::vertical()
            .id_salt(base.with("tasks"))
            .auto_shrink([false, true])
            .max_height(5.5 * ROW)
            .show(ui, |ui| {
                for task in rows {
                    show_row(ui, base.with(("task", task.id.as_str())), task, cx);
                }
            });
        if hidden > 0 || self.all {
            let more = if self.all {
                "Show fewer tasks".to_owned()
            } else if count > SHOWN {
                format!("Show all {} tasks", tasks.len())
            } else if hidden == 1 {
                "1 finished task".to_owned()
            } else {
                format!("{hidden} finished tasks")
            };
            let id = base.with("more-tasks");
            let gap = theme::BG_CARD;
            ui.horizontal(|ui| {
                ui.add_space(6.0);
                let action = theme::ghost_action(ui, id, &more, false, 24.0, gap);
                if named(action, &more, cx).activated {
                    self.all = !self.all;
                    ui.ctx().request_repaint();
                }
            });
        }
        ui.add_space(6.0);
    }
}

fn show_row(ui: &mut Ui, id: Id, task: &Task, cx: &mut Cx<'_>) {
    let size = egui::vec2(ui.available_width(), ROW);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let told = told(ui, task);
    let name = words::task_name(task);
    let kind = words::task_kind(task);
    let mut line = rect;
    // The end of the column of the conversation.
    let mut inset = 14.0;
    let running = task.state == TaskState::Running;
    if running && task.can_stop {
        let at = egui::pos2(rect.right() - 58.0, rect.center().y - 12.0);
        let id = id.with("stop");
        if small_button(ui, at, "Stop", id, cx).1 {
            cx.intents.push(ChatIntent::StopTask(task.id.clone()));
        }
        line.max.x = at.x - 4.0;
        inset = 6.0;
    }
    let label = format!("{kind}: {name}, {told}. Open");
    let (response, pressed) = row_button(ui, line, id, &label, cx);
    if pressed {
        cx.follow = Some(task.id.clone());
    }
    let radius = CornerRadius::same(6);
    let lit = response.hovered() || response.has_focus();
    if lit {
        ui.painter().rect_filled(line, radius, theme::BG_HOVER);
    }
    if response.has_focus() {
        theme::paint_inside_focus_ring(ui.painter(), line, radius);
    }
    let center = rect.center().y;
    let mark = egui::pos2(rect.left() + 22.0, center);
    paint_state(ui, mark, state(task.state));
    let font = FontId::proportional(12.5);
    let color = theme::TEXT_TERTIARY;
    let painter = ui.painter();
    let time = painter.layout_no_wrap(told, font.clone(), color);
    let right = line.right() - inset - time.size().x;
    let at = egui::pos2(right, center - time.size().y / 2.0);
    painter.galley(at, time, color);
    let left = rect.left() + 38.0;
    let verb = painter.layout_no_wrap(kind.to_owned(), font.clone(), color);
    let from = left + verb.size().x + 8.0;
    painter.galley(egui::pos2(left, center - verb.size().y / 2.0), verb, color);
    let color = if lit {
        theme::TEXT_PRIMARY
    } else {
        theme::TEXT_SECONDARY
    };
    let room = right - from - 12.0;
    theme::paint_ellipsized_centered(painter, from, center, name, font, color, room);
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
            let style = Style::small(theme::TEXT_SECONDARY);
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
        let mut top = rect.top() + BAR + 8.0;
        if let Some(prompt) = &mut self.prompt {
            let most = (rect.height() * 0.2).clamp(40.0, 120.0);
            let height = lines_height(ui, prompt, width, most);
            let place = Rect::from_min_size(egui::pos2(left, top), egui::vec2(width, height));
            paint_lines(ui, prompt, place, base.with("prompt"), "Task", false, cx);
            top += height + 8.0;
        }
        match &task.kind {
            TaskKind::Subagent => {
                let bottom = self.show_result(ui, column, base, cx);
                let place = Rect::from_min_max(
                    egui::pos2(rect.left(), top),
                    egui::pos2(rect.right(), bottom.max(top + 40.0)),
                );
                let items = cx.conversation.items(Some(&task.id));
                if items.is_empty() {
                    let words = if task.state == TaskState::Running {
                        "Its steps show here as it works"
                    } else {
                        "The agent does not show its steps"
                    };
                    let font = FontId::proportional(13.0);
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
                self.thread.show(ui, place, id, &source, cx);
            }
            TaskKind::Command(_) => {
                if let Some(command) = &mut self.command {
                    let most = (rect.height() * 0.3).clamp(40.0, 200.0);
                    let height = lines_height(ui, command, width, most);
                    let place =
                        Rect::from_min_size(egui::pos2(left, top), egui::vec2(width, height));
                    let id = base.with("command");
                    paint_lines(ui, command, place, id, "Command", false, cx);
                    top += height + 8.0;
                }
                let most = (rect.bottom() - 12.0 - top).max(60.0);
                if self.output.rows() == 0 && self.output.text().is_empty() {
                    let font = FontId::proportional(13.0);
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
        back
    }

    /// Draws what a subagent reported at the bottom of `column`. Returns where
    /// that begins.
    fn show_result(&mut self, ui: &mut Ui, column: Rect, base: Id, cx: &mut Cx<'_>) -> f32 {
        let Some(result) = &mut self.result else {
            return column.bottom();
        };
        let most = (column.height() * 0.4).max(60.0);
        let height = self.result_height.clamp(24.0, most);
        let place = Rect::from_min_max(
            egui::pos2(column.left(), column.bottom() - height - 8.0),
            egui::pos2(column.right(), column.bottom() - 8.0),
        );
        let title = place.top() - 22.0;
        let font = FontId::proportional(12.5);
        let align = egui::Align2::LEFT_TOP;
        let color = theme::TEXT_TERTIARY;
        let at = egui::pos2(column.left(), title);
        ui.painter().text(at, align, "Result", font, color);
        let line = egui::Stroke::new(1.0, theme::BORDER);
        ui.painter().hline(column.x_range(), title - 8.0, line);
        let mut inner = ui.new_child(egui::UiBuilder::new().max_rect(place));
        inner.set_clip_rect(ui.clip_rect().intersect(place));
        let whole = &mut self.result_height;
        egui::ScrollArea::vertical()
            .id_salt(base.with("result"))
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
        if (self.result_height.clamp(24.0, most) - height).abs() > 0.5 {
            ui.ctx().request_discard("a result was laid out");
        }
        title - 12.0
    }
}

/// The name of the task with the way back and, where it can, the way to stop
/// it.
fn show_bar(ui: &mut Ui, column: Rect, rect: Rect, base: Id, task: &Task, cx: &mut Cx<'_>) -> bool {
    let center = rect.top() + BAR / 2.0;
    let place = Rect::from_center_size(
        egui::pos2(column.left() + 12.0, center),
        egui::Vec2::splat(24.0),
    );
    let id = base.with("back");
    let name = "Back to the conversation";
    let back = icon_button(ui, place, id, crate::theme::LineIcon::Back, name, cx);
    // The corner belongs to the tab.
    let mut right = column.right().min(rect.right() - super::CORNER.x);
    if task.state == TaskState::Running && task.can_stop {
        let at = egui::pos2(right - 44.0, center - 12.0);
        if small_button(ui, at, "Stop", base.with("stop"), cx).1 {
            cx.intents.push(ChatIntent::StopTask(task.id.clone()));
        }
        right = at.x - 10.0;
    }
    let font = FontId::proportional(12.5);
    let color = theme::TEXT_TERTIARY;
    let told = told(ui, task);
    let painter = ui.painter();
    let time = painter.layout_no_wrap(told, font, color);
    right -= time.size().x;
    painter.galley(egui::pos2(right, center - time.size().y / 2.0), time, color);
    let mark = egui::pos2(column.left() + 38.0, center);
    paint_state(ui, mark, state(task.state));
    let left = column.left() + 52.0;
    let font = FontId::proportional(15.0);
    let color = theme::TEXT_PRIMARY;
    let room = right - left - 12.0;
    let name = words::task_name(task);
    theme::paint_ellipsized_centered(ui.painter(), left, center, name, font, color, room);
    let line = egui::Stroke::new(1.0, theme::BORDER);
    ui.painter().hline(rect.x_range(), rect.top() + BAR, line);
    back
}
