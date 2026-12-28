//! Taking back messages, bringing them back and branching: the list of
//! messages, what the user reads before it happens, and what became of it.
//! Everything in it is what the agent says it can do and did.

use std::time::{Duration, SystemTime};

use eframe::egui::{
    self, Align2, Color32, CornerRadius, EventFilter, Id, Key, Margin, Modifiers, Rect, Sense,
    Stroke, Ui,
};
use made_chat::{
    Asked, ChatError, Conversation, FilePath, FileRule, Function, NotCovered, Part, Point, PointId,
    Preview, Restored, Rewound, Scope, TaskKind, TaskState, Text,
};

use super::composer::may_change;
use super::escape::{self, one_line};
use super::item::{scroll_by_keyboard, Cx};
use super::kit::{self, icon_button, Button, Kind, Notice};
use super::{words, ChatIntent};
use crate::theme::{self, paint_line_icon, LineIcon};

/// Time that what will happen is in sight before a button takes it.
const SEEN: f64 = 0.5;
const LIST: f32 = 380.0;
const ROW: f32 = 52.0;
const HEAD: f32 = 58.0;
const FOOT: f32 = 38.0;
/// Room for the names of files before they scroll.
const FILES: f32 = 104.0;

/// What a text in the message field asked for instead of a message.
pub(super) enum Wants {
    Own(Function, Option<Text>),
    OnlyThere(String),
}

struct Confirm {
    point: PointId,
    /// When what happens was first known.
    since: Option<f64>,
    /// When what is lost for good was first in sight: it may have to be
    /// scrolled to.
    warned: Option<f64>,
    /// Its first and its last line were in sight, which may take two looks.
    ends: [bool; 2],
    /// Not all that is told has room.
    long: bool,
}

struct Open {
    /// Taking back, or making a branch.
    function: Function,
    /// `None` for the last row.
    row: Option<usize>,
    confirm: Option<Confirm>,
    /// It is only the question before something that can lose changes for
    /// good, which the agent would do at once.
    losing: bool,
    /// Since when that is in sight.
    since: Option<f64>,
    /// Brings the row into view, once it is drawn.
    scroll: bool,
    /// It has the keyboard.
    held: bool,
}

/// What the agent did, or why nothing happened, until the user goes on.
struct Told {
    icon: LineIcon,
    tone: Color32,
    title: String,
    text: String,
    terminal: bool,
}

#[derive(Default)]
pub(super) struct Rewind {
    open: Option<Open>,
    /// When Escape was pressed for the first time.
    escape: Option<f64>,
    told: Option<Told>,
}

impl Rewind {
    pub(super) fn is_open(&self) -> bool {
        self.open.is_some()
    }

    /// The user went on: what was told is over.
    pub(super) fn go_on(&mut self) {
        self.told = None;
        self.escape = None;
        self.open = None;
    }

    pub(super) fn take(&mut self, wants: Wants, agent: &str, cx: &mut Cx<'_>) {
        self.told = None;
        let own = &cx.conversation.capabilities().own;
        match wants {
            Wants::Own(Function::TakeBack, _) => {
                if own.take_back.is_some_and(|back| back.chosen) {
                    self.list(Function::TakeBack, cx.intents);
                } else {
                    self.act(Function::TakeBack, cx);
                }
            }
            Wants::Own(Function::Restore, _) => self.act(Function::Restore, cx),
            Wants::Own(Function::Branch, name) => {
                let chosen = own.branch.is_some_and(|branch| branch.before_message);
                if chosen && name.is_none() && !cx.conversation.items(None).is_empty() {
                    self.list(Function::Branch, cx.intents);
                } else {
                    cx.intents.push(ChatIntent::Branch { before: None, name });
                }
            }
            // The message field shows them itself.
            Wants::Own(Function::Servers, _) => {}
            Wants::OnlyThere(typed) => {
                self.told = Some(only_there(&one_line(&typed, 60), agent));
            }
        }
    }

    /// Does what the agent does at once, or asks first when it can lose what
    /// was changed by hand since messages were taken back.
    fn act(&mut self, function: Function, cx: &mut Cx<'_>) {
        let back = cx.conversation.capabilities().own.take_back;
        let loses = match back.map(|back| back.files) {
            Some(FileRule::Always(rule) | FileRule::Chosen(rule)) => rule.loses_changes_meanwhile,
            _ => false,
        };
        self.told = None;
        if loses && cx.conversation.can_restore() {
            self.open = Some(Open {
                losing: true,
                ..Open::new(function)
            });
        } else {
            cx.intents.push(at_once(function));
        }
    }

    fn list(&mut self, function: Function, intents: &mut Vec<ChatIntent>) {
        intents.push(ChatIntent::ListPoints);
        self.told = None;
        self.open = Some(Open::new(function));
    }

    /// Escape with nothing else to do. Twice opens the list of messages, or
    /// says that the agent takes them back in the terminal.
    pub(super) fn escape(
        &mut self,
        conversation: &Conversation,
        agent: &str,
        now: f64,
        intents: &mut Vec<ChatIntent>,
    ) {
        let own = &conversation.capabilities().own;
        let Some(twice) = own.escape_twice else {
            return;
        };
        if !may_change(conversation) || conversation.items(None).is_empty() {
            self.escape = None;
            return;
        }
        let within = twice
            .within
            .map_or(f64::INFINITY, |time| time.as_secs_f64());
        if self.escape.is_some_and(|first| now - first <= within) {
            self.escape = None;
            if own.take_back.is_some() {
                self.list(Function::TakeBack, intents);
            } else if let Some(command) = own.only_there.first() {
                self.told = Some(only_there(&format!("/{}", command.as_str()), agent));
            }
        } else {
            self.escape = Some(now);
        }
    }

    /// Something else happened: the next Escape is a first one again.
    pub(super) fn follow_input(&mut self, ui: &Ui, conversation: &Conversation) {
        let Some(first) = self.escape else { return };
        let other = ui.input(|input| {
            input.events.iter().any(|event| match event {
                egui::Event::Key { key, pressed, .. } => *pressed && *key != Key::Escape,
                egui::Event::PointerButton { .. }
                | egui::Event::Text(_)
                | egui::Event::Ime(_)
                | egui::Event::Paste(_) => true,
                _ => false,
            })
        });
        let twice = conversation.capabilities().own.escape_twice;
        let within = twice.and_then(|twice| twice.within);
        let left = within.map(|time| first + time.as_secs_f64() - ui.input(|input| input.time));
        if other || !may_change(conversation) || left.is_some_and(|left| left < 0.0) {
            self.escape = None;
        } else if let Some(left) = left {
            let left = Duration::from_secs_f64(left + 0.005);
            ui.ctx().request_repaint_after(left);
        }
    }

    /// The words for the line above the message field, and whether it goes on.
    pub(super) fn line(&self, conversation: &Conversation) -> Option<(&'static str, bool)> {
        match conversation.changing() {
            Some(Function::TakeBack) => Some(("Taking back…", true)),
            Some(Function::Restore) => Some(("Bringing back…", true)),
            Some(Function::Branch) => Some(("Making a copy…", true)),
            Some(Function::Servers) => None,
            None if self.escape.is_some() => {
                let here = conversation.capabilities().own.take_back.is_some();
                let words = if here {
                    "Press Escape again to go back to a message"
                } else {
                    "Press Escape again to see how to go back to a message"
                };
                Some((words, false))
            }
            None => None,
        }
    }

    pub(super) fn tell(&mut self, rewound: &Rewound, conversation: &Conversation) {
        let rule = conversation.capabilities().own.take_back;
        let left_out: &[NotCovered] = match rule.map(|back| back.files) {
            Some(FileRule::Chosen(rule) | FileRule::Always(rule)) => rule.not_covered,
            _ => &[],
        };
        self.told = Some(told(rewound, left_out));
    }

    pub(super) fn branch_failed(&mut self, error: &ChatError) {
        self.told = Some(Told {
            icon: LineIcon::Branch,
            tone: theme::WARNING,
            title: "There is no branch".to_owned(),
            text: format!("{} This conversation is as it was.", words::refusal(error)),
            terminal: false,
        });
    }

    /// Says what became of it, with the way back as long as there is one.
    pub(super) fn show_told(&mut self, ui: &mut Ui, base: Id, cx: &mut Cx<'_>) {
        let restore = cx.conversation.can_restore() && may_change(cx.conversation);
        let own = cx.conversation.own_commands();
        let restore = restore
            .then(|| {
                own.into_iter()
                    .find(|own| own.function == Function::Restore)
            })
            .flatten();
        let standing;
        let told = match &self.told {
            Some(told) => told,
            None if restore.is_some() => {
                standing = Told {
                    icon: LineIcon::Undo,
                    tone: theme::INFO,
                    title: "Messages are taken back".to_owned(),
                    text: "They can come back until the next message.".to_owned(),
                    terminal: false,
                };
                &standing
            }
            None => return,
        };
        let command = restore.map(|own| format!("/{}", own.name));
        let mut back = Button::new("Bring back", Kind::Soft).icon(LineIcon::Undo);
        back.code = command.as_deref().unwrap_or_default();
        let terminal = Button::new("Use terminal", Kind::Soft).icon(LineIcon::Prompt);
        let button = if told.terminal {
            Some((terminal, ChatIntent::UseTerminal))
        } else {
            restore.map(|_| (back, at_once(Function::Restore)))
        };
        // It cannot be closed while it is the way back.
        let closes = restore.is_none();
        let width = ui.available_width();
        let close_room = if closes { 32.0 } else { 0.0 };
        let taken = button
            .as_ref()
            .map_or(0.0, |(button, _)| button.width(ui) + 8.0);
        // It goes below the words where there is little room beside them.
        let below = taken > 0.0 && width - taken - close_room < 300.0;
        let right = close_room + if below { 0.0 } else { taken };
        let notice = Notice {
            icon: told.icon,
            tone: told.tone,
            title: &told.title,
            text: &told.text,
        };
        let words = notice.height(ui, width, right);
        let more = if below { Button::HEIGHT + 12.0 } else { 0.0 };
        let size = egui::vec2(width, words + more);
        let (whole, response) = ui.allocate_exact_size(size, Sense::hover());
        Notice::paint_ground(ui, whole, told.tone);
        let rect = whole.with_max_y(whole.top() + words);
        notice.paint(ui, rect, right);
        let spoken = format!("{}. {}", told.title, told.text);
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &spoken));
        let mut at = egui::pos2(rect.right() - 10.0, rect.center().y);
        let mut close = false;
        let mut again = false;
        if closes {
            let place = Rect::from_center_size(at - egui::vec2(14.0, 0.0), egui::Vec2::splat(28.0));
            let id = base.with("told-close");
            close = icon_button(ui, place, id, LineIcon::Close, "Close this note", cx);
            at.x -= 34.0;
        }
        if let Some((button, intent)) = button {
            if below {
                let left = rect.left() + Notice::INDENT + button.width(ui);
                at = egui::pos2(left, rect.bottom() + Button::HEIGHT / 2.0);
            }
            if button.before(ui, at, base.with("told-act"), cx).1 {
                again = intent == ChatIntent::Restore;
                if !again {
                    cx.intents.push(intent);
                }
                close = true;
            }
        }
        ui.add_space(10.0);
        if close {
            self.told = None;
        }
        if again {
            self.act(Function::Restore, cx);
            ui.ctx().request_repaint();
        }
    }

    /// Draws the list or the question over `card`, the message field. Returns
    /// whether it was closed, so that the field gets the keyboard again.
    pub(super) fn show(&mut self, ui: &mut Ui, base: Id, card: Rect, cx: &mut Cx<'_>) -> bool {
        if !cx.active {
            // What covers the chat has the keys.
            self.open = None;
        }
        let Some(open) = &mut self.open else {
            return false;
        };
        // A request or an answer comes first, and the messages are others then.
        if !may_change(cx.conversation) || !cx.conversation.requests().is_empty() {
            self.open = None;
            return true;
        }
        let id = base.with("rewind");
        let screen = ui.ctx().content_rect();
        let most = (card.top() - 8.0 - screen.top() - 12.0).max(120.0);
        let width = card.width();
        let shown = egui::Area::new(id.with("area"))
            .order(egui::Order::Foreground)
            .pivot(Align2::LEFT_BOTTOM)
            .fixed_pos(card.left_top() - egui::vec2(0.0, 8.0))
            .constrain(false)
            .show(ui.ctx(), |ui| {
                kit::menu_frame()
                    .inner_margin(Margin::same(6))
                    .show(ui, |ui| {
                        ui.set_width(width - 14.0);
                        ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
                        ui.spacing_mut().scroll.kinetic.rubber_band = false;
                        open.hold_keyboard(ui, id, cx);
                        open.show(ui, id, most - 14.0, cx)
                    })
                    .inner
            });
        let outside = ui.input(|input| {
            let at = input.pointer.interact_pos();
            input.pointer.any_pressed() && at.is_some_and(|at| !shown.response.rect.contains(at))
        });
        if shown.inner || outside {
            self.open = None;
            ui.ctx().request_repaint();
        }
        // Outside, what was pressed takes the keyboard.
        shown.inner
    }
}

/// `command` belongs to the interface of `agent`.
fn only_there(command: &str, agent: &str) -> Told {
    Told {
        icon: LineIcon::Prompt,
        tone: theme::INFO,
        title: format!("{command} works only in the terminal"),
        text: format!(
            "{agent} has it in its own interface. Nothing was sent, and the conversation goes on \
             there."
        ),
        terminal: true,
    }
}

fn at_once(function: Function) -> ChatIntent {
    match function {
        Function::Restore => ChatIntent::Restore,
        _ => ChatIntent::TakeBackLast,
    }
}

impl Open {
    fn new(function: Function) -> Self {
        Self {
            function,
            row: None,
            confirm: None,
            losing: false,
            since: None,
            scroll: true,
            held: false,
        }
    }

    /// The keyboard is on the whole, and Tab goes to the buttons in it.
    fn hold_keyboard(&mut self, ui: &Ui, id: Id, cx: &Cx<'_>) {
        if !cx.active {
            return;
        }
        let spot = Rect::from_min_size(ui.cursor().min, egui::vec2(1.0, 1.0));
        let response = ui.interact(spot, id, Sense::focusable_noninteractive());
        response.widget_info(|| {
            let name = match self.function {
                Function::Branch => "Branch the conversation",
                Function::Restore => "Bring the messages back",
                Function::TakeBack | Function::Servers => "Go back to a message",
            };
            egui::WidgetInfo::labeled(egui::Role::Dialog, true, name)
        });
        if !self.held {
            self.held = true;
            ui.memory_mut(|memory| memory.request_focus(id));
        }
        let filter = EventFilter {
            tab: self.confirm.is_none() && !self.losing,
            horizontal_arrows: true,
            vertical_arrows: true,
            escape: true,
        };
        ui.memory_mut(|memory| memory.set_focus_lock_filter(id, filter));
    }

    /// Returns whether it is done.
    fn show(&mut self, ui: &mut Ui, id: Id, most: f32, cx: &mut Cx<'_>) -> bool {
        if self.losing {
            return self.show_losing(ui, id, cx);
        }
        let points = match cx.conversation.points() {
            Asked::Here(points) => points,
            Asked::Refused(error) => {
                let why = words::refusal(error);
                return self.show_words(ui, id, "The messages could not be listed.", &why, cx);
            }
            Asked::Not | Asked::Waiting => {
                ui.ctx().request_repaint_after(Duration::from_secs(1));
                return self.show_words(ui, id, "Looking for the messages…", "", cx);
            }
        };
        let branch = self.function == Function::Branch;
        let rows: Vec<&Point> = points
            .points
            .iter()
            .filter(|point| !branch || point.can_branch)
            .collect();
        if rows.is_empty() && !branch {
            let words = "There is no message to go back to.";
            return self.show_words(ui, id, words, "", cx);
        }
        if let Some(confirm) = &mut self.confirm {
            let Some(at) = rows.iter().position(|point| point.id == confirm.point) else {
                self.confirm = None;
                return false;
            };
            let after = rows.len() - at - 1;
            let chosen = Chosen {
                point: rows[at],
                after,
                stays: why_it_stays(&rows, at),
            };
            return match confirm.show(ui, id, &chosen, most, cx) {
                Answer::None => false,
                Answer::Back => {
                    self.confirm = None;
                    self.held = false;
                    self.scroll = true;
                    ui.ctx().request_repaint();
                    false
                }
                Answer::Done => true,
            };
        }
        self.show_list(ui, id, &rows, points.more, most, cx)
    }

    /// Asks before changes made by hand are lost. Returns whether it is done.
    fn show_losing(&mut self, ui: &mut Ui, id: Id, cx: &mut Cx<'_>) -> bool {
        if ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape)) {
            return true;
        }
        let restores = self.function == Function::Restore;
        let (title, label, files) = if restores {
            (
                "Bring the messages back?",
                "Bring back",
                "The files that these messages changed go back with them.",
            )
        } else {
            (
                "Take back one more message?",
                "Take back",
                "The files that the message changed go back too.",
            )
        };
        let mut done = false;
        question(ui, title, |ui| {
            fact(ui, LineIcon::Pen, theme::TEXT_PRIMARY, files);
            fact(ui, LineIcon::Warning, theme::WARNING, LOST_MEANWHILE);
            let since = *self.since.get_or_insert(cx.now);
            let open = seen(ui, since, cx.now);
            ui.horizontal(|ui| {
                let mut button = Button::new(label, Kind::Danger);
                button.waits = !open;
                if button.show(ui, id.with("losing"), cx) && open {
                    cx.intents.push(at_once(self.function));
                    done = true;
                }
                let cancel = Button::new("Cancel", Kind::Ghost);
                done |= cancel.show(ui, id.with("cancel"), cx);
            });
        });
        done
    }

    fn show_words(
        &mut self,
        ui: &mut Ui,
        id: Id,
        title: &str,
        text: &str,
        cx: &mut Cx<'_>,
    ) -> bool {
        let (rect, response) =
            ui.allocate_exact_size(egui::vec2(ui.available_width(), 44.0), Sense::hover());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, title));
        let at = egui::pos2(rect.left() + 10.0, rect.center().y);
        let room = rect.width() - 54.0;
        let end = kit::text(ui, at, title, kit::font(13.5), theme::TEXT_PRIMARY, room);
        let at = egui::pos2(end + 8.0, at.y);
        let room = rect.right() - 44.0 - at.x;
        kit::text(ui, at, text, kit::font(13.0), theme::TEXT_TERTIARY, room);
        let place = Rect::from_center_size(
            egui::pos2(rect.right() - 20.0, rect.center().y),
            egui::Vec2::splat(28.0),
        );
        let close = icon_button(ui, place, id.with("close"), LineIcon::Close, "Close", cx);
        close || ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape))
    }

    fn show_list(
        &mut self,
        ui: &mut Ui,
        id: Id,
        rows: &[&Point],
        more: bool,
        most: f32,
        cx: &mut Cx<'_>,
    ) -> bool {
        let branch = self.function == Function::Branch;
        // A branch can also have everything.
        let count = rows.len() + usize::from(branch);
        let marked = self.row.unwrap_or(count - 1).min(count - 1);
        let mut row = marked;
        let key = |key| ui.input_mut(|input| input.consume_key(Modifiers::NONE, key));
        if key(Key::Escape) {
            return true;
        }
        if key(Key::ArrowUp) {
            row = (row + count - 1) % count;
        }
        if key(Key::ArrowDown) {
            row = (row + 1) % count;
        }
        if key(Key::Home) {
            row = 0;
        }
        if key(Key::End) {
            row = count - 1;
        }
        let page = 6;
        if key(Key::PageUp) {
            row = row.saturating_sub(page);
        }
        if key(Key::PageDown) {
            row = (row + page).min(count - 1);
        }
        let mut chosen = (key(Key::Enter) || key(Key::Tab)).then_some(row);
        self.scroll |= row != marked;
        self.row = Some(row);

        let (title, text) = if branch {
            ("Branch the conversation", "The copy opens in a new tab.")
        } else {
            (
                "Go back to a message",
                "Choose the message to take back, with all that came after it.",
            )
        };
        let head = egui::vec2(ui.available_width(), HEAD);
        let (head, _) = ui.allocate_exact_size(head, Sense::hover());
        let at = egui::pos2(head.left() + 10.0, head.top() + 18.0);
        let room = head.width() - 20.0;
        kit::text(ui, at, title, kit::bold(14.5), theme::TEXT_PRIMARY, room);
        let mut text = text.to_owned();
        if more {
            text.push_str(" Earlier ones are not in the list.");
        }
        let at = egui::pos2(at.x, head.top() + 38.0);
        kit::text(ui, at, &text, kit::font(12.5), theme::TEXT_TERTIARY, room);

        let tall = count as f32 * (ROW + 2.0) - 2.0;
        let tall = tall.min(LIST).min((most - HEAD - FOOT).max(ROW));
        let now = SystemTime::now();
        egui::ScrollArea::vertical()
            .id_salt(id.with("rows"))
            .auto_shrink([false, false])
            .min_scrolled_height(tall)
            .max_height(tall)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                for index in 0..count {
                    let size = egui::vec2(ui.available_width(), ROW);
                    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
                    if index == row && self.scroll {
                        self.scroll = false;
                        let none = egui::style::ScrollAnimation::none();
                        ui.scroll_to_rect_animation(rect, None, none);
                    }
                    if !ui.is_rect_visible(rect) {
                        continue;
                    }
                    let id = id.with(("row", index));
                    let point = rows.get(index).copied();
                    let stays = (!branch).then(|| why_it_stays(rows, index)).flatten();
                    if show_row(ui, rect, id, point, stays, index == row, now) {
                        chosen = Some(index);
                    }
                }
            });
        let (foot, _) =
            ui.allocate_exact_size(egui::vec2(ui.available_width(), FOOT), Sense::hover());
        let line = Stroke::new(1.0, kit::LINE);
        ui.painter().hline(foot.x_range(), foot.top() + 4.0, line);
        let at = egui::pos2(foot.left() + 10.0, foot.top() + 22.0);
        let hints = [("↑↓", "move"), ("Enter", "choose"), ("Esc", "close")];
        kit::keys(ui, at, &hints, 14.0);

        let Some(chosen) = chosen else { return false };
        self.row = Some(chosen);
        let point = rows.get(chosen);
        if branch {
            let before = point.map(|point| point.id.clone());
            cx.intents.push(ChatIntent::Branch { before, name: None });
            return true;
        }
        let Some(point) = point.filter(|point| !point.scopes.is_empty()) else {
            return false;
        };
        let back = cx.conversation.capabilities().own.take_back;
        if back.is_some_and(|back| back.files != FileRule::Stay) {
            cx.intents.push(ChatIntent::Preview(point.id.clone()));
        }
        self.confirm = Some(Confirm {
            point: point.id.clone(),
            since: None,
            warned: None,
            ends: [false; 2],
            long: false,
        });
        ui.ctx().request_repaint();
        false
    }
}

/// One message of the list; without one, all of the conversation.
fn show_row(
    ui: &Ui,
    rect: Rect,
    id: Id,
    point: Option<&Point>,
    stays: Option<&str>,
    marked: bool,
    now: SystemTime,
) -> bool {
    let response = ui.interact(rect.intersect(ui.clip_rect()), id, Sense::CLICK);
    let radius = CornerRadius::same(9);
    if marked {
        ui.painter().rect_filled(rect, radius, kit::MARKED);
    } else if response.hovered() {
        let fill = kit::MARKED.gamma_multiply(0.5);
        ui.painter().rect_filled(rect, radius, fill);
    }
    let (title, mut details) = match point {
        Some(point) => {
            let text = one_line(&point.text, 200);
            let text = if text.is_empty() {
                "A message without text".to_owned()
            } else {
                text
            };
            let ago = point.sent.and_then(|sent| now.duration_since(sent).ok());
            (
                text,
                ago.map_or(String::new(), |ago| ago_words(ago.as_secs())),
            )
        }
        None => (
            "All of the conversation".to_owned(),
            "The copy has every message".to_owned(),
        ),
    };
    let open = point.is_none_or(|point| point.can_branch || !point.scopes.is_empty());
    if !open {
        details = "This message cannot be taken back".to_owned();
    } else if let Some(stays) = stays {
        details = format!("Only files go back: {stays}");
    }
    let center = rect.center().y;
    let left = rect.left() + 10.0;
    let slot = Rect::from_center_size(egui::pos2(left + 14.0, center), egui::Vec2::splat(28.0));
    let (icon, tone) = match point {
        Some(_) => (LineIcon::Place, theme::INFO),
        None => (LineIcon::Branch, theme::ACCENT),
    };
    let tone = if open { tone } else { theme::TEXT_DISABLED };
    kit::tile(ui, slot, icon, tone);
    let left = left + 39.0;
    let room = rect.right() - 10.0 - left;
    let first = if details.is_empty() {
        center
    } else {
        center - 9.5
    };
    let color = if open {
        theme::TEXT_PRIMARY
    } else {
        theme::TEXT_DISABLED
    };
    kit::text(
        ui,
        egui::pos2(left, first),
        &title,
        kit::font(14.0),
        color,
        room,
    );
    let at = egui::pos2(left, center + 9.5);
    let color = theme::TEXT_TERTIARY;
    kit::text(ui, at, &details, kit::font(12.5), color, room);
    let name = format!("{title}. {details}");
    let role = egui::Role::MenuItem;
    response.widget_info(|| egui::WidgetInfo::selected(role, open, marked, &name));
    open && response.clicked()
}

/// Why the conversation cannot go back to before the message `index` although
/// its files can.
fn why_it_stays(rows: &[&Point], index: usize) -> Option<&'static str> {
    let stays = |index: usize| {
        rows.get(index)
            .is_some_and(|point| !point.scopes.is_empty() && !point.scopes.iter().any(goes_back))
    };
    let first = index == 0 && !stays(1);
    stays(index).then_some(if first {
        "nothing comes before the first message"
    } else {
        "the conversation was compacted after it"
    })
}

fn goes_back(scope: &Scope) -> bool {
    *scope != Scope::Files
}

/// Whether what is in sight `since` then was there long enough to be read.
fn seen(ui: &Ui, since: f64, now: f64) -> bool {
    let left = since + SEEN - now;
    if left > 0.0 {
        let left = Duration::from_secs_f64(left + 0.005);
        ui.ctx().request_repaint_after(left);
    }
    left <= 0.0
}

/// The place of a question with its title.
fn question(ui: &mut Ui, title: &str, content: impl FnOnce(&mut Ui)) {
    egui::Frame::new()
        .inner_margin(Margin {
            left: 10,
            right: 10,
            top: 8,
            bottom: 8,
        })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing = egui::vec2(8.0, 10.0);
            let title = egui::RichText::new(title)
                .font(kit::bold(15.0))
                .color(theme::TEXT_PRIMARY);
            ui.add(egui::Label::new(title).selectable(false));
            content(ui);
        });
}

fn ago_words(seconds: u64) -> String {
    match seconds {
        0..60 => "Just now".to_owned(),
        60..86_400 => {
            // Minutes say nothing any more after an hour.
            let seconds = if seconds < 3600 {
                seconds
            } else {
                seconds / 3600 * 3600
            };
            format!("{} ago", words::elapsed(seconds).0)
        }
        86_400..172_800 => "1 day ago".to_owned(),
        _ => format!("{} days ago", seconds / 86_400),
    }
}

enum Answer {
    None,
    Back,
    Done,
}

/// What the user has to know about the files before they go back.
struct Files<'a> {
    names: &'a [FilePath],
    words: String,
    tone: Color32,
    /// The agent can put them back here.
    can: bool,
    /// What else has to be told of it.
    rule: Option<Restored>,
}

/// The message that the question is about.
struct Chosen<'a> {
    point: &'a Point,
    /// How many came later.
    after: usize,
    /// Why the conversation cannot go back there.
    stays: Option<&'static str>,
}

impl Confirm {
    /// Says what will happen, and asks.
    fn show(
        &mut self,
        ui: &mut Ui,
        id: Id,
        chosen: &Chosen<'_>,
        most: f32,
        cx: &mut Cx<'_>,
    ) -> Answer {
        if ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape)) {
            return Answer::Back;
        }
        let Some(back) = cx.conversation.capabilities().own.take_back else {
            return Answer::Back;
        };
        let point = chosen.point;
        let empty = Asked::Not;
        let preview = match back.files {
            FileRule::Stay => &empty,
            _ => cx.conversation.preview_of(&self.point),
        };
        let choice = point.scopes.len() > 1;
        let files = files_told(back.files, preview, &point.scopes, choice);
        let mut answer = Answer::None;
        question(ui, "Go back to before this message?", |ui| {
            let rows = self.rows(ui, point, &files);
            let buttons = rows as f32 * (Button::HEIGHT + ui.spacing().item_spacing.y) + 12.0;
            let room = (most - 16.0 - 30.0 - buttons - 20.0).max(48.0);
            let facts = egui::ScrollArea::vertical()
                .id_salt(id.with("facts"))
                .auto_shrink([false, true])
                .min_scrolled_height(room)
                .max_height(room)
                .show(ui, |ui| {
                    self.show_facts(ui, chosen, &files, cx);
                    // After the names, whose own box would take the movement.
                    if self.long {
                        let rect = ui.clip_rect();
                        scroll_by_keyboard(ui, rect, id.with("facts keys"), "What happens", cx);
                    }
                });
            let long = facts.content_size.y > facts.inner_rect.height() + 0.5;
            if long != self.long {
                self.long = long;
                ui.ctx().request_repaint();
            }
            answer = self.show_buttons(ui, id, point, &files, cx);
        });
        answer
    }

    fn show_facts(
        &mut self,
        ui: &mut Ui,
        chosen: &Chosen<'_>,
        files: &Option<Files<'_>>,
        cx: &Cx<'_>,
    ) {
        let Chosen {
            point,
            after,
            stays,
        } = *chosen;
        ui.spacing_mut().item_spacing.y = 9.0;
        egui::Frame::new()
            .fill(kit::CODE)
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::symmetric(12, 9))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let color = theme::TEXT_PRIMARY;
                let text = one_line(&point.text, 400);
                let mut job = egui::text::LayoutJob::simple(
                    text,
                    kit::font(13.5),
                    color,
                    ui.available_width(),
                );
                job.wrap.max_rows = 2;
                ui.add(egui::Label::new(job).selectable(false));
            });
        if let Some(stays) = stays {
            let words = format!("The conversation stays as it is: {stays}.");
            fact(ui, LineIcon::Place, theme::TEXT_SECONDARY, &words);
        } else {
            let words = match after {
                0 => "The message and its answer leave the conversation.".to_owned(),
                1 => "The message leaves the conversation, with the one after it and their \
                      answers."
                    .to_owned(),
                _ => format!(
                    "The message leaves the conversation, with the {after} after it and their \
                     answers."
                ),
            };
            let words = format!("{words} Its text comes back to the message field.");
            fact(ui, LineIcon::Place, theme::TEXT_SECONDARY, &words);
        }
        let Some(files) = files else {
            // Known in a moment.
            fact(
                ui,
                LineIcon::Clock,
                theme::TEXT_TERTIARY,
                "Finding out what happens to files…",
            );
            return;
        };
        fact(ui, LineIcon::Pen, files.tone, &files.words);
        if !files.names.is_empty() {
            show_names(ui, files.names, cx);
        }
        if let Some(rule) = files.rule {
            if let Some(words) = lost(rule, cx.conversation) {
                let place = fact(ui, LineIcon::Warning, theme::WARNING, words);
                let sight = ui.clip_rect().expand(0.5);
                self.ends[0] |= sight.y_range().contains(place.top());
                self.ends[1] |= sight.y_range().contains(place.bottom());
                if self.ends == [true; 2] {
                    self.warned.get_or_insert(cx.now);
                }
            }
            if !rule.not_covered.is_empty() {
                let words = format!("Not put back: {}.", not_covered(rule.not_covered));
                fact(ui, LineIcon::Shield, theme::TEXT_SECONDARY, &words);
            }
        }
        let back = cx.conversation.capabilities().own.take_back;
        let runs = cx.conversation.tasks().iter().any(|task| {
            task.state == TaskState::Running && matches!(task.kind, TaskKind::Command(_))
        });
        if runs && back.is_some_and(|back| back.ends_commands) {
            let words = "Commands that run in the background end.";
            fact(ui, LineIcon::Prompt, theme::WARNING, words);
        }
        if stays.is_some() {
            return;
        }
        let words = match back {
            Some(back) if back.restorable => "It can be brought back until the next message.",
            Some(back) if back.returns_unsent => {
                "It is final with the next message. If the chat closes before it, the messages \
                 are there again."
            }
            _ => "The messages cannot be brought back.",
        };
        fact(ui, LineIcon::Undo, theme::TEXT_SECONDARY, words);
    }

    /// The rows that the buttons take.
    fn rows(&self, ui: &Ui, point: &Point, files: &Option<Files<'_>>) -> usize {
        let scopes = open_scopes(point, files);
        let names = scopes
            .iter()
            .map(|scope| scope_name(*scope, scopes.len(), point));
        let (width, gap) = (ui.available_width(), ui.spacing().item_spacing.x);
        let (mut rows, mut at) = (1, 0.0);
        for name in names.chain(["Back"]) {
            let wide = Button::new(name, Kind::Soft).width(ui);
            if at > 0.0 && at + wide > width {
                rows += 1;
                at = 0.0;
            }
            at += wide + gap;
        }
        rows
    }

    fn show_buttons(
        &mut self,
        ui: &mut Ui,
        id: Id,
        point: &Point,
        files: &Option<Files<'_>>,
        cx: &mut Cx<'_>,
    ) -> Answer {
        let scopes = open_scopes(point, files);
        let loses = files.as_ref().and_then(|files| files.rule);
        let loses = loses.is_some_and(|rule| lost(rule, cx.conversation).is_some());
        // What will happen has to be known and in sight for a moment.
        if files.is_some() {
            self.since.get_or_insert(cx.now);
        }
        let known = self.since.is_some_and(|since| seen(ui, since, cx.now));
        let warned = self.warned.is_some_and(|since| seen(ui, since, cx.now));
        let mut answer = Answer::None;
        ui.horizontal_wrapped(|ui| {
            for scope in &scopes {
                let label = scope_name(*scope, scopes.len(), point);
                let loses = loses && *scope != Scope::Conversation;
                let open = known && (warned || !loses);
                let kind = if loses { Kind::Danger } else { Kind::Soft };
                let mut button = Button::new(label, kind);
                button.waits = !open;
                let size = egui::vec2(button.width(ui), Button::HEIGHT);
                let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
                let pressed = button.press(ui, rect, id.with(label), cx);
                if pressed && open {
                    cx.intents.push(ChatIntent::TakeBack {
                        point: self.point.clone(),
                        scope: *scope,
                    });
                    answer = Answer::Done;
                }
            }
            if Button::new("Back", Kind::Ghost).show(ui, id.with("back"), cx) {
                answer = Answer::Back;
            }
        });
        answer
    }
}

const LOST_MEANWHILE: &str =
    "What was changed by hand in such a file since messages were taken back is lost for good.";

/// The changes that nothing brings back after the files went back.
fn lost(rule: Restored, conversation: &Conversation) -> Option<&'static str> {
    if rule.loses_later_changes {
        Some("What you or others changed in these files since then is lost for good.")
    } else {
        (rule.loses_changes_meanwhile && conversation.can_restore()).then_some(LOST_MEANWHILE)
    }
}

/// What the user can choose from there, as far as it is known.
fn open_scopes(point: &Point, files: &Option<Files<'_>>) -> Vec<Scope> {
    let can = files.as_ref().is_none_or(|files| files.can);
    let scopes = point.scopes.iter().copied();
    scopes
        .filter(|scope| can || *scope == Scope::Conversation)
        .collect()
}

fn scope_name(scope: Scope, count: usize, point: &Point) -> &'static str {
    match scope {
        _ if count == 1 && point.scopes.len() == 1 => "Take back",
        Scope::Both => "Conversation and files",
        Scope::Conversation => "Only the conversation",
        Scope::Files => "Only the files",
    }
}

/// What happens to the files, or `None` while the agent has not said it.
fn files_told<'a>(
    rule: FileRule,
    preview: &'a Asked<Preview>,
    scopes: &[Scope],
    choice: bool,
) -> Option<Files<'a>> {
    let quiet = |words: String, can| Files {
        names: &[],
        words,
        tone: theme::TEXT_SECONDARY,
        can,
        rule: None,
    };
    let restored = match rule {
        FileRule::Stay => return Some(quiet("Your files stay as they are.".to_owned(), false)),
        FileRule::Chosen(restored) | FileRule::Always(restored) => restored,
    };
    if scopes.iter().all(|scope| *scope == Scope::Conversation) {
        let words = "Your files stay as they are: the agent cannot put them back here.";
        return Some(quiet(words.to_owned(), false));
    }
    let preview = match preview {
        Asked::Not | Asked::Waiting => return None,
        Asked::Refused(error) => {
            let why = words::refusal(error);
            return Some(Files {
                tone: theme::WARNING,
                rule: Some(restored),
                ..quiet(
                    format!("The agent did not say which files would change. {why}"),
                    true,
                )
            });
        }
        Asked::Here(preview) => preview,
    };
    if let Some(error) = &preview.refused {
        let why = words::refusal(error);
        return Some(Files {
            tone: theme::WARNING,
            ..quiet(format!("The files cannot be put back here. {why}"), false)
        });
    }
    let with = if choice { "With the files, " } else { "" };
    let lines = preview.lines.map_or(String::new(), |(more, less)| {
        format!(" (+{more} \u{2212}{less} lines)")
    });
    let (names, words): (&[FilePath], String) = match &preview.files {
        None => (
            &[],
            format!(
                "{with}those that the agent changed since then go back. It does not say which."
            ),
        ),
        Some(files) => match files.len() {
            0 => {
                let words = "No file would change.".to_owned();
                return Some(quiet(words, true));
            }
            1 => (
                files,
                format!("{with}1 file goes back to how it was{lines}:"),
            ),
            count => (
                files,
                format!("{with}{count} files go back to how they were{lines}:"),
            ),
        },
    };
    let words = match words.chars().next() {
        Some(first) if with.is_empty() => {
            first.to_uppercase().collect::<String>() + &words[first.len_utf8()..]
        }
        _ => words,
    };
    Some(Files {
        names,
        words,
        tone: theme::TEXT_PRIMARY,
        can: true,
        rule: Some(restored),
    })
}

fn not_covered(kinds: &[NotCovered]) -> String {
    let words: Vec<&str> = kinds
        .iter()
        .map(|kind| match kind {
            NotCovered::Commands => "what commands changed",
            NotCovered::Subagents => "what subagents changed",
            NotCovered::Links => "links",
            NotCovered::LargeFiles => "new files over 2 MB",
            NotCovered::OutsideGit => "files outside of this folder or of a Git project",
            NotCovered::Ignored => "files that Git ignores",
        })
        .collect();
    match words.split_last() {
        Some((last, [])) => (*last).to_owned(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
        None => String::new(),
    }
}

/// A sentence with its mark.
fn fact(ui: &mut Ui, icon: LineIcon, tone: Color32, words: &str) -> Rect {
    let width = ui.available_width();
    let galley = ui
        .painter()
        .layout(words.to_owned(), kit::font(13.0), tone, width - 26.0);
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(width, galley.size().y), Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, words));
    let line = galley.rows.first().map_or(16.0, |row| row.height());
    let at = egui::pos2(rect.left() + 8.0, rect.top() + line / 2.0);
    paint_line_icon(ui.painter(), at, 16.0, icon, tone);
    ui.painter()
        .galley(rect.min + egui::vec2(26.0, 0.0), galley, tone);
    rect
}

/// The files that would change, all of them, in a box that scrolls.
fn show_names(ui: &mut Ui, names: &[FilePath], cx: &Cx<'_>) {
    const LINE: f32 = 24.0;
    let margin = Margin {
        left: 26,
        ..Margin::ZERO
    };
    egui::Frame::new().inner_margin(margin).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        egui::ScrollArea::vertical()
            .id_salt("names")
            .auto_shrink([false, true])
            .max_height(FILES)
            .show_rows(ui, LINE, names.len(), |ui, rows| {
                for name in &names[rows] {
                    let name = escape::path(name, cx.folder);
                    let size = egui::vec2(ui.available_width(), LINE);
                    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
                    let at = egui::pos2(rect.left() + 8.0, rect.center().y);
                    kit::file_icon(ui, at, 16.0, &name);
                    let at = egui::pos2(rect.left() + 23.0, at.y);
                    let color = theme::TEXT_SECONDARY;
                    kit::text(ui, at, &name, kit::mono(12.5), color, rect.width() - 24.0);
                    let role = egui::Role::Label;
                    response.widget_info(|| egui::WidgetInfo::labeled(role, true, &name));
                }
            });
    });
}

/// What the agent did, part by part. It never puts back `left_out`.
fn told(rewound: &Rewound, left_out: &[NotCovered]) -> Told {
    let back = rewound.function == Function::Restore;
    let failed = rewound.error.is_some();
    let parts = [rewound.conversation, rewound.files];
    let changed = parts.contains(&Part::Changed);
    let unknown = parts.contains(&Part::Unknown);
    let title = match (back, changed, failed || unknown) {
        (_, true, true) => "Only a part of it is known to be done",
        (_, false, _) if unknown => "It is not known what was done",
        (false, true, false) if rewound.conversation != Part::Changed => "The files are put back",
        (false, true, false) => "Taken back",
        (true, true, false) => "Brought back",
        (false, false, _) => "Nothing was taken back",
        (true, false, _) => "Nothing was brought back",
    };
    let conversation = match rewound.conversation {
        Part::Changed if back => "The messages are in the conversation again.",
        Part::Changed if rewound.message.is_some() => {
            "The message left the conversation and is in the field below."
        }
        Part::Changed => "The message left the conversation.",
        Part::Unknown => "The agent did not say whether the conversation changed.",
        Part::Unchanged | Part::NotAsked => "The conversation is as it was.",
    };
    let count = rewound.changed.len();
    let mut files = match rewound.files {
        Part::Changed if count == 0 => "Files were changed.".to_owned(),
        Part::Changed => {
            let names: Vec<String> = rewound
                .changed
                .iter()
                .take(3)
                .map(|file| {
                    let name = file.file_name().unwrap_or(file.as_os_str());
                    one_line(&name.to_string_lossy(), 60)
                })
                .collect();
            let more = count - names.len();
            let more = if more > 0 {
                format!(" and {more} more")
            } else {
                String::new()
            };
            let files = if count == 1 {
                "1 file was"
            } else {
                &format!("{count} files were")
            };
            let what = if back { "changed again" } else { "put back" };
            format!("{files} {what}: {}{more}.", names.join(", "))
        }
        Part::Unchanged if failed => "No file was changed.".to_owned(),
        // Whether there was something to change, nothing tells.
        Part::Unchanged if back || left_out.is_empty() => "No file was changed.".to_owned(),
        Part::Unchanged => {
            let kinds = not_covered(left_out);
            format!("No file was put back. The agent never puts back {kinds}.")
        }
        Part::NotAsked => "Your files stay as they are.".to_owned(),
        Part::Unknown => "The agent did not say which files changed.".to_owned(),
    };
    if rewound.skipped > 0 {
        match rewound.skipped {
            1 => files.push_str(" 1 file was left as it is."),
            count => files.push_str(&format!(" {count} files were left as they are.")),
        }
    }
    let mut text = format!("{conversation} {files}");
    if let Some(error) = &rewound.error {
        text = format!("{} {text}", words::refusal(error));
    }
    let good = changed && !failed && !unknown;
    Told {
        icon: if good {
            LineIcon::Undo
        } else {
            LineIcon::Warning
        },
        tone: if good { theme::INFO } else { theme::WARNING },
        title: title.to_owned(),
        text,
        terminal: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_time_is_told_as_short_as_it_can_be() {
        let told = [5, 61, 3 * 3600 + 1500, 90_000, 200_000].map(ago_words);
        assert_eq!(
            told,
            [
                "Just now",
                "1 min ago",
                "3 h ago",
                "1 day ago",
                "2 days ago"
            ]
        );
    }

    #[test]
    fn what_is_not_covered_is_a_sentence() {
        let all = [
            NotCovered::OutsideGit,
            NotCovered::LargeFiles,
            NotCovered::Subagents,
        ];
        let outside = "files outside of this folder or of a Git project";
        assert_eq!(not_covered(&all[..1]), outside);
        assert_eq!(
            not_covered(&all),
            format!("{outside}, new files over 2 MB and what subagents changed")
        );
    }
}
