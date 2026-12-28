//! What the agent asks the user: permissions, questions and plans.
//!
//! A decision must be one that the user took about what is on screen. So the
//! controls of a request take only a press or a key that began after they had
//! been visible for a while, none is chosen beforehand, and the request never
//! takes the keyboard.

use std::time::Duration;

use eframe::egui::{
    self, CornerRadius, FontId, Id, Key, Margin, PointerButton, Rangef, Rect, Response, Sense,
    Stroke, StrokeKind, Ui,
};
use made_chat::{
    Access, Answer, Choice, Conversation, Diff, Effect, FileChange, FileChangeKind, OptionId,
    Permission, PlanApproval, Question, Questions, Reply, Request, RequestKind, Subject, Ticket,
    Written,
};

use super::changes;
use super::escape::{one_line, path, reveal, Shown};
use super::item::{named, paint_block, scroll_by_keyboard, Cx, Doc};
use super::text_block::{Style, TextBlock};
use super::{words, ChatIntent};
use crate::theme;

/// Time that the controls are on screen before they work.
const SEEN: f64 = 0.5;
const PAD: i8 = 14;

/// Keeps a press or a key from deciding something that was not on screen when
/// it began.
#[derive(Default)]
struct Gate {
    ticket: Option<Ticket>,
    since: f64,
    frame: u64,
    pressed: f64,
    open: bool,
}

impl Gate {
    fn see(&mut self, ui: &Ui, ticket: Ticket, now: f64, active: bool) {
        let frame = ui.ctx().cumulative_frame_nr();
        // It was hidden in between, or is another one, or a dialog covers it.
        if self.ticket != Some(ticket) || frame > self.frame + 1 || !active {
            self.since = now;
        }
        self.ticket = Some(ticket);
        self.frame = frame;
        if ui.input(|input| input.pointer.any_pressed()) {
            self.pressed = now;
        }
        let left = self.since + SEEN - now;
        self.open = left <= 0.0;
        if !self.open && active {
            let left = Duration::from_secs_f64(left.max(0.0) + 0.005);
            ui.ctx().request_repaint_after(left);
        }
    }

    /// Whether the user activated the control.
    fn lets(&self, ui: &Ui, response: &Response) -> bool {
        if !self.open {
            return false;
        }
        let pressed = response.clicked_by(PointerButton::Primary)
            && self.pressed >= self.since + SEEN
            // The press is of a frame that showed the open control.
            && self.pressed > 0.0;
        pressed || (response.has_focus() && !response.gained_focus() && began(ui))
    }
}

/// Whether Enter or Space went down in this frame, and is not held since
/// before.
fn began(ui: &Ui) -> bool {
    ui.input(|input| {
        input.events.iter().any(|event| {
            matches!(
                event,
                egui::Event::Key {
                    key: Key::Enter | Key::Space,
                    pressed: true,
                    repeat: false,
                    ..
                }
            )
        })
    })
}

#[derive(Default)]
struct Draft {
    selected: Vec<OptionId>,
    written: String,
}

/// What is laid out of the request on screen.
enum Content {
    Texts(Vec<TextBlock>),
    Plan(Box<Doc>),
}

struct Current {
    ticket: Ticket,
    content: Option<Content>,
    /// What the agent says about it, as its own words.
    words: Option<TextBlock>,
    replies: Vec<Draft>,
    step: usize,
    reason: String,
    sent: bool,
    /// Height of the content at the last look.
    height: f32,
    /// The part of it that shows at once.
    shown: f32,
    /// Lines in all when some are below the visible ones, 0 when they are not
    /// counted.
    more: Option<usize>,
}

#[derive(Default)]
pub(super) struct Requests {
    gate: Gate,
    current: Option<Current>,
    shown: f32,
}

impl Requests {
    /// Whether a question or a plan is open, which Escape does not stop.
    pub(super) fn holds_escape(conversation: &Conversation) -> bool {
        let first = conversation.requests().first();
        first.is_some_and(|request| {
            matches!(
                request.kind,
                RequestKind::Questions(_) | RequestKind::Plan(_)
            )
        })
    }

    /// The height that the content of the request had, which may be less.
    pub(super) fn content_height(&self) -> f32 {
        self.shown
    }

    /// Draws the first request into `ui`, with its content at most `most`
    /// high. `tight` saves room where there is little.
    pub(super) fn show(&mut self, ui: &mut Ui, most: f32, tight: bool, cx: &mut Cx<'_>) {
        self.shown = 0.0;
        let requests = cx.conversation.requests();
        let Some(request) = requests.first() else {
            self.current = None;
            self.gate.ticket = None;
            return;
        };
        let ticket = request.ticket();
        if self
            .current
            .as_ref()
            .is_none_or(|known| known.ticket != ticket)
        {
            self.current = Some(Current::new(request, cx));
        }
        self.gate.see(ui, ticket, cx.now, cx.active);
        let Some(current) = &mut self.current else {
            return;
        };
        let frame = egui::Frame::new()
            .fill(theme::BG_ELEVATED)
            .stroke(Stroke::new(1.0, theme::BORDER_CONTROL))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::symmetric(PAD, if tight { 8 } else { PAD }));
        let base = Id::unique(("made-chat-request", cx.serial, ticket));
        let gate = &self.gate;
        let answer = frame
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing = egui::vec2(6.0, if tight { 4.0 } else { 6.0 });
                show_title(ui, request, requests.len(), current.more, cx);
                match &request.kind {
                    RequestKind::Permission(asked) => {
                        let why = asked.incomplete;
                        current.show_content(ui, base, most, why, cx);
                        current.show_words(ui, base, cx);
                        current.show_choices(ui, base, request, why.is_some(), gate, cx)
                    }
                    RequestKind::Plan(plan) => {
                        let why = plan.incomplete;
                        current.show_content(ui, base, most, why, cx);
                        current.show_choices(ui, base, request, why.is_some(), gate, cx)
                    }
                    RequestKind::Questions(questions) => {
                        current.show_questions(ui, base, questions, most, gate, cx)
                    }
                    RequestKind::Unknown { .. } => {
                        note(
                            ui,
                            "The chat cannot show this request. The terminal can.",
                            theme::TEXT_SECONDARY,
                        );
                        current.show_choices(ui, base, request, true, gate, cx)
                    }
                }
            })
            .inner;
        if let Some(answer) = answer {
            if !current.sent {
                current.sent = true;
                // A written secret is not kept.
                current.replies.clear();
                cx.intents.push(ChatIntent::Answer { ticket, answer });
            }
        }
        self.shown = current.shown;
        ui.add_space(8.0);
    }
}

fn show_title(ui: &mut Ui, request: &Request, count: usize, more: Option<usize>, cx: &Cx<'_>) {
    let title = match &request.kind {
        RequestKind::Permission(asked) => words::permission(asked).to_owned(),
        RequestKind::Plan(_) => "Approve this plan?".to_owned(),
        RequestKind::Questions(questions) if questions.questions.len() == 1 => {
            let header = questions.questions[0].header.as_ref();
            header.map_or("Question".to_owned(), |header| one_line(header, 80))
        }
        RequestKind::Questions(_) => "Questions".to_owned(),
        RequestKind::Unknown { name, .. } => {
            format!("The agent asks for {}", one_line(name, 80))
        }
    };
    let task = request.task.as_ref().map(|id| {
        let task = cx.conversation.task(id);
        task.map_or("a subagent".to_owned(), |task| {
            format!("the subagent \"{}\"", words::task_name(task))
        })
    });
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 20.0), Sense::hover());
    let center = rect.center().y;
    let dot = egui::pos2(rect.left() + 4.0, center);
    ui.painter().circle_filled(dot, 3.5, theme::WARNING);
    let mut right = rect.right();
    let more = more.map(|lines| match lines {
        0 => "There is more below".to_owned(),
        lines => format!("There is more below: {lines} lines in all"),
    });
    let place = (count > 1).then(|| format!("1 of {count}"));
    for (words, color) in [(place, theme::TEXT_TERTIARY), (more, theme::TEXT_SECONDARY)] {
        let Some(words) = words else { continue };
        let font = FontId::proportional(12.0);
        let galley = ui.painter().layout_no_wrap(words, font, color);
        right -= galley.size().x;
        let at = egui::pos2(right, center - galley.size().y / 2.0);
        ui.painter().galley(at, galley, color);
        right -= 12.0;
    }
    let left = rect.left() + 16.0;
    let font = FontId::proportional(15.0);
    let galley = theme::paint_ellipsized_centered(
        ui.painter(),
        left,
        center,
        title.as_str(),
        font,
        theme::TEXT_PRIMARY,
        right - left,
    );
    if let Some(task) = &task {
        let from = left + galley.size().x + 10.0;
        let font = FontId::proportional(12.0);
        let words = format!("Asked by {task}");
        let room = right - from;
        if room > 60.0 {
            let color = theme::TEXT_TERTIARY;
            theme::paint_ellipsized_centered(ui.painter(), from, center, words, font, color, room);
        }
    }
    let name = match task {
        Some(task) => format!("{title} Asked by {task}"),
        None => title,
    };
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &name));
}

pub(super) fn note(ui: &mut Ui, words: &str, color: egui::Color32) {
    let font = FontId::proportional(12.5);
    let words = egui::RichText::new(words).font(font).color(color);
    ui.add(egui::Label::new(words).wrap().selectable(false));
}

fn headline(words: &str) -> TextBlock {
    TextBlock::of(Style::small(theme::TEXT_TERTIARY), words)
}

fn revealed(shown: Shown) -> TextBlock {
    TextBlock::revealed(
        Style {
            color: theme::TEXT_PRIMARY,
            ..Style::code()
        },
        shown,
    )
}

/// Everything that a permission asks for, complete.
fn texts(asked: &Permission, cx: &Cx<'_>) -> Vec<TextBlock> {
    let mut texts = Vec::new();
    for subject in &asked.subjects {
        match subject {
            Subject::Command { command, directory } => {
                texts.push(revealed(reveal(command)));
                if let Some(at) = directory.as_ref().filter(|at| at.as_path() != cx.folder) {
                    texts.push(headline(&format!("In {}", path(at, cx.folder))));
                }
            }
            Subject::Changes(changes) => {
                for change in changes {
                    change_texts(change, &mut texts, cx);
                }
            }
            Subject::Files { access, paths } => {
                texts.push(headline(match access {
                    Access::Read => "Read",
                    Access::Write => "Write",
                }));
                for file in paths {
                    texts.push(revealed(reveal(&file.to_string_lossy())));
                }
            }
            Subject::Address(address) => texts.push(revealed(reveal(address))),
            Subject::Tool { name, input } => {
                texts.push(revealed(reveal(name)));
                if !input.is_empty() {
                    texts.push(headline("With"));
                    texts.push(revealed(reveal(input)));
                }
            }
            Subject::Other { label, content } => {
                texts.push(headline(label));
                texts.push(revealed(reveal(content)));
            }
        }
    }
    texts
}

fn change_texts(change: &FileChange, texts: &mut Vec<TextBlock>, cx: &Cx<'_>) {
    let verb = match &change.kind {
        FileChangeKind::Added => "New file".to_owned(),
        FileChangeKind::Modified => "Change".to_owned(),
        FileChangeKind::Deleted => "Delete".to_owned(),
        FileChangeKind::Moved { from } => format!("Move from {}", path(from, cx.folder)),
    };
    texts.push(headline(&verb));
    texts.push(revealed(reveal(&path(&change.path, cx.folder))));
    match changes::build(&change.diff) {
        Some(changed) => texts.push(changed.block),
        None if change.diff == Diff::Unknown => {
            texts.push(headline("The agent did not say what changes in it."));
        }
        None => {}
    }
}

impl Current {
    fn new(request: &Request, cx: &Cx<'_>) -> Self {
        let mut words = None;
        let mut replies = Vec::new();
        let content = match &request.kind {
            RequestKind::Permission(asked) => {
                words = asked.reason.as_ref();
                Some(Content::Texts(texts(asked, cx)))
            }
            RequestKind::Plan(PlanApproval { text, .. }) => {
                (!text.is_empty()).then(|| Content::Plan(Box::new(Doc::of(text))))
            }
            RequestKind::Questions(questions) => {
                words = questions.text.as_ref();
                replies.resize_with(questions.questions.len(), Draft::default);
                None
            }
            RequestKind::Unknown { .. } => None,
        };
        let words = words.filter(|words| !words.trim().is_empty());
        let words = words.map(|words| {
            let style = Style::small(theme::TEXT_SECONDARY);
            TextBlock::revealed(style, reveal(words.trim()))
        });
        Self {
            ticket: request.ticket(),
            content,
            words,
            replies,
            step: 0,
            reason: String::new(),
            sent: false,
            height: 0.0,
            shown: 0.0,
            more: None,
        }
    }

    /// What the agent asks for, on its own ground, complete and scrollable.
    fn show_content(
        &mut self,
        ui: &mut Ui,
        base: Id,
        most: f32,
        incomplete: Option<made_chat::Incomplete>,
        cx: &mut Cx<'_>,
    ) {
        let Some(content) = &mut self.content else {
            if let Some(why) = incomplete {
                note(ui, words::incomplete(why), theme::WARNING);
            }
            return;
        };
        let margin = egui::vec2(12.0, 8.0);
        let width = ui.available_width() - 2.0 * margin.x;
        let mut lines = 0;
        if let Content::Texts(texts) = content {
            self.height = -4.0;
            for text in texts.iter_mut() {
                self.height += text.lay_out(ui, width) + 4.0;
                lines += text.rows();
            }
        }
        if self.height > 0.0 || matches!(content, Content::Plan(_)) {
            let height = self.height.clamp(20.0, most);
            self.shown = height;
            let size = egui::vec2(ui.available_width(), height + 2.0 * margin.y);
            let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
            let radius = CornerRadius::same(6);
            ui.painter().rect_filled(rect, radius, theme::BG_DEEP);
            let inner = rect.shrink2(egui::vec2(0.0, margin.y));
            let mut place = ui.new_child(egui::UiBuilder::new().max_rect(inner));
            place.set_clip_rect(ui.clip_rect().intersect(rect));
            let whole = &mut self.height;
            let output = egui::ScrollArea::vertical()
                .id_salt(base.with("content"))
                .auto_shrink([false, false])
                .show(&mut place, |ui| {
                    let name = "What is asked for";
                    scroll_by_keyboard(ui, rect, base.with("keys"), name, cx);
                    let mut at = ui.max_rect().min + egui::vec2(margin.x, 0.0);
                    cx.selecting = None;
                    match content {
                        Content::Texts(texts) => {
                            ui.allocate_space(egui::vec2(inner.width(), *whole));
                            for (index, text) in texts.iter_mut().enumerate() {
                                paint_block(ui, text, at, base.with(("text", index)), cx);
                                at.y += text.height() + 4.0;
                            }
                        }
                        Content::Plan(doc) => {
                            let clip = ui.clip_rect();
                            let seen = Rangef::new(clip.top() - at.y, clip.bottom() - at.y);
                            *whole = doc.lay_out(ui, width, seen).height;
                            ui.allocate_space(egui::vec2(inner.width(), *whole));
                            doc.paint(ui, at, base.with("plan"), true, cx);
                        }
                    }
                    if let Some(beyond) = cx.selecting.take().filter(|beyond| *beyond != 0.0) {
                        ui.scroll_with_delta(egui::vec2(0.0, -beyond * 0.3));
                        ui.ctx().request_repaint();
                    }
                });
            if (self.height.clamp(20.0, most) - height).abs() > 0.5 {
                ui.ctx().request_discard("a plan was laid out");
            }
            let left = output.content_size.y
                - output.inner_rect.height()
                - output.state.clamped_offset().y;
            let more = (left > 1.0).then_some(lines);
            if more != self.more {
                self.more = more;
                ui.ctx().request_repaint();
            }
        }
        if let Some(why) = incomplete {
            note(ui, words::incomplete(why), theme::WARNING);
        }
    }

    /// The agent's words, apart from what it asks for.
    fn show_words(&mut self, ui: &mut Ui, base: Id, cx: &mut Cx<'_>) {
        let Some(words) = &mut self.words else { return };
        note(ui, "The agent says:", theme::TEXT_TERTIARY);
        let indent = 10.0;
        let width = ui.available_width() - indent;
        let whole = words.lay_out(ui, width);
        let most = 5.0 * words.row_height();
        let size = egui::vec2(ui.available_width(), whole.min(most));
        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
        let line = Rangef::new(rect.top(), rect.bottom());
        let stroke = Stroke::new(2.0, theme::BORDER);
        ui.painter().vline(rect.left() + 1.0, line, stroke);
        let mut place = ui.new_child(egui::UiBuilder::new().max_rect(rect));
        place.set_clip_rect(ui.clip_rect().intersect(rect));
        egui::ScrollArea::vertical()
            .id_salt(base.with("words"))
            .auto_shrink([false, false])
            .show(&mut place, |ui| {
                if whole > most {
                    let id = base.with("words-keys");
                    scroll_by_keyboard(ui, rect, id, "What the agent says", cx);
                }
                let at = ui.max_rect().min + egui::vec2(indent, 0.0);
                ui.allocate_space(egui::vec2(rect.width(), whole));
                paint_block(ui, words, at, base.with("words"), cx);
                cx.selecting = None;
            });
    }

    fn show_choices(
        &mut self,
        ui: &mut Ui,
        base: Id,
        request: &Request,
        terminal: bool,
        gate: &Gate,
        cx: &mut Cx<'_>,
    ) -> Option<Answer> {
        let plan = matches!(request.kind, RequestKind::Plan(_));
        let choices: Vec<&Choice> = request.choices().collect();
        let mut chosen: Option<&Choice> = None;
        ui.add_space(2.0);
        let mut index = 0;
        while index < choices.len() {
            // Those that need no explanation stand in one row.
            let (label, details) = words::choice(choices[index], plan);
            if details.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    let mut label = label;
                    loop {
                        let id = base.with(("choice", choices[index].id.as_str()));
                        if button(ui, id, &label, &label, gate, cx) {
                            chosen = Some(choices[index]);
                        }
                        index += 1;
                        let Some(next) = choices.get(index) else {
                            break;
                        };
                        let (words, details) = words::choice(next, plan);
                        if !details.is_empty() {
                            break;
                        }
                        label = words;
                    }
                });
            } else {
                let id = base.with(("choice", choices[index].id.as_str()));
                let name = format!("{label}. {}", details.join(". "));
                ui.horizontal(|ui| {
                    if button(ui, id, &label, &name, gate, cx) {
                        chosen = Some(choices[index]);
                    }
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        ui.add_space(5.0);
                        for detail in &details {
                            note(ui, detail, theme::TEXT_TERTIARY);
                        }
                    });
                });
                index += 1;
            }
        }
        let reasons = choices
            .iter()
            .any(|choice| choice.takes_reason && choice.effect != Effect::Allow);
        if reasons {
            let hint = if plan {
                "What should change? (optional)"
            } else {
                "Why not? (optional, sent when you refuse)"
            };
            field(ui, base.with("reason"), &mut self.reason, hint, false);
        }
        if terminal && terminal_button(ui, base, cx) {
            cx.intents.push(ChatIntent::UseTerminal);
        }
        let choice = chosen?;
        let reason = self.reason.trim();
        let told = choice.takes_reason && !reason.is_empty();
        Some(Answer::Choice {
            choice: choice.id.clone(),
            reason: told.then(|| reason.into()),
        })
    }

    fn show_questions(
        &mut self,
        ui: &mut Ui,
        base: Id,
        questions: &Questions,
        most: f32,
        gate: &Gate,
        cx: &mut Cx<'_>,
    ) -> Option<Answer> {
        if self.sent {
            return None;
        }
        let count = questions.questions.len();
        self.step = self.step.min(count.saturating_sub(1));
        if self.step == 0 {
            self.show_words(ui, base, cx);
        }
        let mut go = false;
        let mut focused = false;
        if let Some(question) = questions.questions.get(self.step) {
            let step = self.step;
            let reply = &mut self.replies[step];
            let shown = egui::ScrollArea::vertical()
                .id_salt(base.with(("question", step)))
                .auto_shrink([false, true])
                .max_height(most)
                .min_scrolled_height(most)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let id = base.with(("question", step));
                    (go, focused) = show_question(ui, id, question, reply, gate, cx);
                });
            self.shown = shown.inner_rect.height();
        }
        ui.add_space(2.0);
        let missing = |question: &Question, reply: &Draft| {
            question.required && reply.selected.is_empty() && reply.written.trim().is_empty()
        };
        let here = questions
            .questions
            .get(self.step)
            .zip(self.replies.get(self.step));
        let ready = here.is_none_or(|(question, reply)| !missing(question, reply));
        let last = self.step + 1 >= count;
        let mut answer = None;
        ui.horizontal_wrapped(|ui| {
            if self.step > 0 {
                let id = base.with("back");
                if button(ui, id, "Back", "Back", gate, cx) {
                    self.step -= 1;
                    return;
                }
            }
            let label = if last { "Answer" } else { "Next" };
            let next = ui.add_enabled_ui(ready, |ui| {
                button(ui, base.with("next"), label, label, gate, cx)
            });
            if (next.inner || go) && ready {
                if last {
                    answer = Some(Answer::Replies(self.replies(questions)));
                } else {
                    self.step += 1;
                }
            }
            if questions.can_skip && button(ui, base.with("skip"), "Skip", "Skip", gate, cx) {
                answer = Some(Answer::Skip);
            }
            if count > 1 {
                let words = format!("{} of {count}", self.step + 1);
                note(ui, &words, theme::TEXT_TERTIARY);
            }
        });
        // Number keys choose while the card has the keyboard.
        let ids = ["back", "next", "skip"].map(|part| base.with(part));
        let holds = ui.memory(|memory| ids.iter().any(|id| memory.has_focus(*id)));
        if (holds || focused) && gate.open && cx.active {
            if let Some(question) = questions.questions.get(self.step) {
                choose_by_number(ui, question, &mut self.replies[self.step]);
            }
        }
        answer
    }

    fn replies(&self, questions: &Questions) -> Vec<Reply> {
        let pairs = questions.questions.iter().zip(&self.replies);
        pairs
            .map(|(question, reply)| Reply {
                question: question.id.clone(),
                selected: reply.selected.clone(),
                written: {
                    // A secret is what was typed, spaces included.
                    let secret = question.written == Written::Secret;
                    let text = if secret {
                        reply.written.as_str()
                    } else {
                        reply.written.trim()
                    };
                    (question.written != Written::No && !text.is_empty()).then(|| text.into())
                },
            })
            .collect()
    }
}

fn choose(question: &Question, reply: &mut Draft, option: &OptionId) {
    if !question.multiple {
        reply.selected.clear();
        reply.selected.push(option.clone());
        // An own answer would be a second one.
        reply.written.clear();
    } else if let Some(at) = reply.selected.iter().position(|known| known == option) {
        reply.selected.remove(at);
    } else {
        reply.selected.push(option.clone());
    }
}

fn choose_by_number(ui: &Ui, question: &Question, reply: &mut Draft) {
    let keys = [
        Key::Num1,
        Key::Num2,
        Key::Num3,
        Key::Num4,
        Key::Num5,
        Key::Num6,
        Key::Num7,
        Key::Num8,
        Key::Num9,
    ];
    for (key, option) in keys.iter().zip(&question.options) {
        let pressed = ui.input_mut(|input| {
            let before = input.events.len();
            input.events.retain(|event| {
                !matches!(event, egui::Event::Key { key: known, pressed: true, repeat: false, modifiers, .. }
                    if known == key && modifiers.is_none())
            });
            input.events.len() != before
        });
        if pressed {
            choose(question, reply, &option.id);
        }
    }
}

/// Returns whether Enter was pressed in the own answer, and whether an option
/// has the keyboard.
fn show_question(
    ui: &mut Ui,
    base: Id,
    question: &Question,
    reply: &mut Draft,
    gate: &Gate,
    cx: &mut Cx<'_>,
) -> (bool, bool) {
    let font = FontId::proportional(14.0);
    let words = super::escape::readable(&question.text);
    let text = egui::RichText::new(words)
        .font(font)
        .color(theme::TEXT_PRIMARY);
    ui.add(egui::Label::new(text).wrap().selectable(false));
    if question.multiple {
        note(ui, "Choose any number", theme::TEXT_TERTIARY);
    }
    let mut focused = false;
    ui.spacing_mut().item_spacing.y = 2.0;
    for (index, option) in question.options.iter().enumerate() {
        let chosen = reply.selected.contains(&option.id);
        let id = base.with(("option", index));
        let row = OptionRow {
            number: index + 1,
            label: one_line(&option.label, 400),
            details: option.description.as_deref().map(super::escape::readable),
            chosen,
            multiple: question.multiple,
        };
        let response = row.show(ui, id, gate, cx);
        focused |= response.has_focus();
        if gate.lets(ui, &response) {
            choose(question, reply, &option.id);
        }
    }
    let mut go = false;
    if question.written != Written::No {
        ui.add_space(4.0);
        let hint = match question.written {
            Written::Number => "A number",
            Written::Secret => "Hidden while you type",
            _ if question.options.is_empty() => "Your answer",
            _ => "Or your own answer",
        };
        let secret = question.written == Written::Secret;
        let id = base.with("written");
        let response = field(ui, id, &mut reply.written, hint, secret);
        cx.stop(id);
        if response.changed() {
            if question.written == Written::Number {
                let number = |letter: &char| {
                    letter.is_ascii_digit() || matches!(letter, '-' | '+' | '.' | ',' | 'e' | 'E')
                };
                reply.written = reply.written.chars().filter(number).collect();
            }
            if !question.multiple && !reply.written.is_empty() {
                reply.selected.clear();
            }
        }
        // egui takes the keyboard away from a field of one line at Enter.
        go = response.lost_focus() && gate.open && began(ui) && {
            ui.input(|input| input.key_pressed(Key::Enter))
        };
    }
    (go, focused)
}

struct OptionRow {
    number: usize,
    label: String,
    details: Option<String>,
    chosen: bool,
    multiple: bool,
}

impl OptionRow {
    fn show(&self, ui: &mut Ui, id: Id, gate: &Gate, cx: &mut Cx<'_>) -> Response {
        let left = 30.0;
        let width = ui.available_width();
        let room = (width - left - 34.0).max(60.0);
        let font = FontId::proportional(13.5);
        let label = ui
            .painter()
            .layout(self.label.clone(), font, theme::TEXT_PRIMARY, room);
        let details = self.details.as_ref().filter(|text| !text.is_empty());
        let details = details.map(|text| {
            let font = FontId::proportional(12.0);
            let color = theme::TEXT_TERTIARY;
            ui.painter().layout(text.clone(), font, color, room)
        });
        let mut height = label.size().y + 10.0;
        if let Some(details) = &details {
            height += details.size().y + 1.0;
        }
        let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), Sense::hover());
        let response = ui.interact(rect, id, Sense::click());
        cx.stop(id);
        if response.gained_focus() {
            response.scroll_to_me(None);
        }
        let radius = CornerRadius::same(6);
        let fill = if self.chosen {
            Some(theme::BG_SELECTED)
        } else if response.hovered() && gate.open {
            Some(theme::BG_HOVER)
        } else {
            None
        };
        if let Some(fill) = fill {
            ui.painter().rect_filled(rect, radius, fill);
        }
        let mark = egui::pos2(rect.left() + 14.0, rect.top() + 5.0 + label.size().y / 2.0);
        self.paint_mark(ui, mark);
        let mut at = egui::pos2(rect.left() + left, rect.top() + 5.0);
        let below = label.size().y + 1.0;
        ui.painter().galley(at, label, theme::TEXT_PRIMARY);
        if let Some(details) = details {
            at.y += below;
            ui.painter().galley(at, details, theme::TEXT_TERTIARY);
        }
        if self.number <= 9 {
            ui.painter().text(
                egui::pos2(rect.right() - 12.0, mark.y),
                egui::Align2::RIGHT_CENTER,
                self.number.to_string(),
                FontId::monospace(11.0),
                theme::TEXT_DISABLED,
            );
        }
        if response.has_focus() {
            theme::paint_inside_focus_ring(ui.painter(), rect, radius);
        }
        let role = if self.multiple {
            egui::Role::CheckBox
        } else {
            egui::Role::RadioButton
        };
        let name = match &self.details {
            Some(details) => format!("{}. {details}", self.label),
            None => self.label.clone(),
        };
        response.widget_info(|| egui::WidgetInfo::selected(role, true, self.chosen, &name));
        response
    }

    fn paint_mark(&self, ui: &Ui, center: egui::Pos2) {
        let painter = ui.painter();
        let color = if self.chosen {
            theme::ACCENT
        } else {
            theme::BORDER_CONTROL
        };
        let stroke = Stroke::new(1.5, color);
        if self.multiple {
            let slot = Rect::from_center_size(center, egui::Vec2::splat(13.0));
            let radius = CornerRadius::same(3);
            painter.rect_stroke(slot, radius, stroke, StrokeKind::Inside);
            if self.chosen {
                let glyph = theme::IconGlyph::Check;
                theme::paint_icon(painter, slot.shrink(1.0), glyph, color);
            }
        } else {
            painter.circle_stroke(center, 6.0, stroke);
            if self.chosen {
                painter.circle_filled(center, 3.0, color);
            }
        }
    }
}

/// A control of a request. All look the same: none is recommended.
fn button(ui: &mut Ui, id: Id, label: &str, name: &str, gate: &Gate, cx: &mut Cx<'_>) -> bool {
    let shown = if gate.open { 1.0 } else { 0.55 };
    let old = ui.opacity();
    ui.multiply_opacity(shown);
    let action = theme::secondary_action(ui, id, label, 28.0, true, theme::BG_ELEVATED);
    ui.set_opacity(old);
    action
        .response
        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, gate.open, name));
    cx.stop(id);
    gate.lets(ui, &action.response)
}

fn terminal_button(ui: &mut Ui, base: Id, cx: &mut Cx<'_>) -> bool {
    let id = base.with("terminal");
    let label = "Use terminal";
    let gap = theme::BG_ELEVATED;
    let action = theme::secondary_action(ui, id, label, 28.0, true, gap);
    named(action, label, cx).activated
}

/// A field of one line.
fn field(ui: &mut Ui, id: Id, text: &mut String, hint: &str, secret: bool) -> Response {
    let font = FontId::proportional(13.0);
    let focused = ui.memory(|memory| memory.has_focus(id));
    let line = if focused {
        theme::BORDER_CONTROL_HOVER
    } else {
        theme::BORDER
    };
    let frame = egui::Frame::new()
        .fill(theme::BG_DEEP)
        .stroke(Stroke::new(1.0, line))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::symmetric(10, 6));
    let hint_text = egui::RichText::new(hint)
        .font(font.clone())
        .color(theme::TEXT_TERTIARY);
    let response = ui.add(
        egui::TextEdit::singleline(text)
            .id(id)
            .font(font)
            .text_color(theme::TEXT_PRIMARY)
            .hint_text(hint_text)
            .password(secret)
            .desired_width(f32::INFINITY)
            .frame(frame),
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, hint));
    response
}
