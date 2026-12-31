//! What the agent asks the user: permissions, questions and plans.
//!
//! A decision must be one that the user took about what is on screen. So the
//! controls of a request take only a press or a key that began after they had
//! been visible for a while, none is chosen beforehand, and the request never
//! takes the keyboard.

use std::time::Duration;

use std::sync::mpsc::{Receiver, TryRecvError};

use eframe::egui::{
    self, Color32, CornerRadius, Id, Key, Margin, PointerButton, Rangef, Rect, Response, Sense,
    Shape, Stroke, StrokeKind, Ui,
};
use made_chat::{
    Access, Answer, Choice, Conversation, Cover, Diff, Effect, FileChange, FileChangeKind, Lasts,
    OptionId, Permission, PlanApproval, Question, Questions, Reply, Request, RequestKind, Subject,
    Ticket, Written,
};

use super::changes;
use super::escape::{is_hidden, one_line, reveal, whole_path, Shown};
use super::item::{paint_block, scroll_by_keyboard, Cx, Doc};
use super::kit::{self, Button, Kind};
use super::text_block::{Colors, Style, TextBlock};
use super::{words, ChatIntent};
use crate::theme::{self, paint_line_icon, LineIcon};
use made_explorer::markup;

/// Time that the controls are on screen before they work.
const SEEN: f64 = 0.5;
/// Between the edge of the card and what is in it.
const SIDE: f32 = 16.0;
/// Room inside the box of what is asked for.
const BOX: egui::Vec2 = egui::vec2(13.0, 11.0);
/// The line below it that tells how much is left.
const MORE: f32 = 19.0;
/// A path or a folder that is longer stands in the box, complete.
const BESIDE: usize = 48;
/// So much of the box has to be in sight at least.
const FIRST: f32 = 30.0;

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
        if !self.open && active && left.is_finite() {
            let left = Duration::from_secs_f64(left.max(0.0) + 0.005);
            ui.ctx().request_repaint_after(left);
        }
    }

    /// The controls became others, which have to be seen as well.
    fn again(&mut self, now: f64) {
        self.since = now;
        self.open = false;
    }

    /// What is asked for was in sight for long enough. The controls answer
    /// from the next frame on, which shows them open.
    fn ready(&mut self, now: f64) {
        self.since = now - SEEN + 0.001;
        self.open = false;
    }

    /// What is asked for was not in sight yet, for however long that takes.
    fn wait(&mut self) {
        self.since = f64::INFINITY;
        self.open = false;
    }

    /// Whether the user activated the control, which has to be in sight.
    fn lets(&self, ui: &Ui, response: &Response) -> bool {
        let sight = ui.clip_rect().y_range();
        if !self.open || !sight.contains(response.rect.center().y) {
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

/// A part of the line below the title.
enum Piece {
    Words(String, Color32),
    Code(String),
    File(String),
    Counts(usize, usize),
}

/// The top of the card.
struct Head {
    icon: LineIcon,
    tone: Color32,
    title: String,
    pieces: Vec<Piece>,
}

struct Current {
    ticket: Ticket,
    head: Head,
    content: Option<Content>,
    /// The colors of the texts that are still looked for, by their place.
    colors: Vec<Coloring>,
    /// What the agent says about it, as its own words.
    words: Option<TextBlock>,
    replies: Vec<Draft>,
    step: usize,
    /// The user wants to refuse, and may say why.
    refusing: bool,
    reason: String,
    sent: bool,
    /// The user wants to see as much of it as fits.
    whole: bool,
    /// Height of the content at the last look.
    height: f32,
    /// The part of it that shows at once.
    shown: f32,
    /// How many lines are below the visible ones.
    more: usize,
    seen: Seen,
    /// How many texts of the content say what it is about, such as the path,
    /// and their height. They get room before anything else.
    lead: usize,
    first: f32,
    /// The most that these may take.
    most: f32,
    /// There is little room for it.
    tight: bool,
}

/// Which parts were in sight. Where there is little room, the user may have to
/// scroll from what is asked for to the controls.
#[derive(Default)]
struct Seen {
    top: Part,
    title: Part,
    content: Part,
}

/// One part has to stay in sight for a moment: a glimpse while the
/// conversation moves does not count.
#[derive(Default)]
struct Part {
    since: Option<f64>,
    seen: bool,
}

impl Part {
    /// Gives the time that is still missing, while it is in sight.
    fn look(&mut self, shows: bool, now: f64) -> Option<f64> {
        if self.seen {
            return None;
        }
        if !shows {
            self.since = None;
            return None;
        }
        let left = *self.since.get_or_insert(now) + SEEN - now;
        self.seen = left <= 0.0;
        (!self.seen).then_some(left)
    }
}

impl Seen {
    fn all(&self) -> bool {
        self.top.seen && self.title.seen && self.content.seen
    }

    /// The card was covered or away.
    fn interrupt(&mut self) {
        for part in [&mut self.top, &mut self.title, &mut self.content] {
            part.since = None;
        }
    }

    /// Takes in what shows of the head and of the box.
    fn look(&mut self, ui: &Ui, head: Rect, content: Option<Rect>, first: f32, now: f64) {
        let clip = ui.clip_rect().y_range();
        let shows = |y: f32| y >= clip.min - 0.5 && y <= clip.max + 0.5;
        let content = content.is_none_or(|content| {
            shows(content.top()) && shows((content.top() + BOX.y + first).min(content.bottom()))
        });
        let left = [
            self.top.look(shows(head.top()), now),
            self.title.look(shows(head.bottom()), now),
            self.content.look(content, now),
        ];
        if let Some(left) = left.into_iter().flatten().reduce(f64::min) {
            let left = Duration::from_secs_f64(left + 0.005);
            ui.ctx().request_repaint_after(left);
        }
    }
}

/// What decides where the card stands in its place.
#[derive(Default, PartialEq)]
struct Stand {
    ticket: Option<Ticket>,
    height: f32,
    room: f32,
}

#[derive(Default)]
pub(super) struct Requests {
    gate: Gate,
    current: Option<Current>,
    shown: f32,
    stand: Stand,
    /// Where it stands when this frame is shown.
    next: Stand,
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

    /// Whether the user is at the second step of refusing the open request.
    pub(super) fn is_refusing(&self, conversation: &Conversation) -> bool {
        let first = conversation.requests().first().map(Request::ticket);
        self.current
            .as_ref()
            .is_some_and(|open| open.refusing && first == Some(open.ticket))
    }

    /// The frame ends. One that is done again did not scroll.
    pub(super) fn settle(&mut self, ctx: &egui::Context) {
        if !ctx.will_discard() {
            self.stand = std::mem::take(&mut self.next);
        }
    }

    /// Goes back from there to the choices.
    pub(super) fn step_back(&mut self, now: f64) {
        if let Some(open) = &mut self.current {
            open.refusing = false;
        }
        self.gate.again(now);
    }

    /// The height that the content of the request had, which may be less.
    pub(super) fn content_height(&self) -> f32 {
        self.shown
    }

    /// Draws the first request into `ui`, with its content at most `most`
    /// high, or `whole` when the user wants to see all of it. `tight` saves
    /// room where there is little: the view is `tall`.
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        most: f32,
        whole: f32,
        tall: f32,
        tight: bool,
        cx: &mut Cx<'_>,
    ) {
        self.shown = 0.0;
        let requests = cx.conversation.requests();
        let Some(request) = requests.first() else {
            self.current = None;
            self.gate.ticket = None;
            self.next = Stand::default();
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
        let heard = cx.active && cx.away.is_none();
        self.gate.see(ui, ticket, cx.now, heard);
        let Some(current) = &mut self.current else {
            return;
        };
        current.tight = tight;
        current.most = tall * 0.4;
        let most = if current.whole { whole } else { most };
        let base = Id::unique(("made-chat-request", cx.serial, ticket));
        let ground = ui.painter().add(Shape::Noop);
        let foot = ui.painter().add(Shape::Noop);
        let top = ui.cursor().min;
        let width = ui.available_width();
        ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
        let head = show_head(ui, request, requests.len(), current, tight, cx);
        let below = ui.cursor().top();
        let content = (current.shown > 0.0).then(|| {
            let height = current.shown + 2.0 * BOX.y;
            Rect::from_min_size(egui::pos2(head.left(), below), egui::vec2(1.0, height))
        });
        if !current.seen.all() {
            if self.gate.since == cx.now {
                current.seen.interrupt();
            }
            // The box has its height after it was drawn once. Without anything
            // in it there is none.
            let empty = match &current.content {
                None => true,
                Some(Content::Texts(texts)) => texts.is_empty(),
                Some(Content::Plan(_)) => false,
            };
            if cx.active && (empty || content.is_some()) {
                current.seen.look(ui, head, content, current.first, cx.now);
            }
            if current.seen.all() {
                self.gate.ready(cx.now);
                ui.ctx().request_repaint();
            } else {
                self.gate.wait();
            }
        }
        let gate = &self.gate;
        let was = (current.refusing, current.step);
        let mut told = None;
        egui::Frame::new()
            .inner_margin(Margin {
                left: SIDE as i8,
                right: SIDE as i8,
                top: 0,
                bottom: if tight { 8 } else { 14 },
            })
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing = egui::vec2(6.0, if tight { 6.0 } else { 11.0 });
                match &request.kind {
                    RequestKind::Permission(asked) => {
                        current.show_content(ui, base, most, asked.incomplete, cx);
                        current.show_words(ui, base, cx);
                        current.show_reason(ui, base, "Tell the agent why (optional)");
                    }
                    RequestKind::Plan(plan) => {
                        current.show_content(ui, base, most, plan.incomplete, cx);
                        current.show_reason(ui, base, "What should change? (optional)");
                    }
                    RequestKind::Questions(questions) => {
                        told = Some(current.show_question(ui, base, questions, most, gate, cx));
                    }
                    RequestKind::Unknown { .. } => {
                        let words = "The chat cannot show this request. The terminal can.";
                        note(ui, words, theme::TEXT_SECONDARY);
                    }
                }
            });
        let edge = ui.cursor().top();
        let answer = egui::Frame::new()
            .inner_margin(Margin {
                left: SIDE as i8,
                right: 12,
                top: if tight { 8 } else { 11 },
                bottom: if tight { 8 } else { 12 },
            })
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let incomplete = match &request.kind {
                    RequestKind::Permission(asked) => asked.incomplete.is_some(),
                    RequestKind::Plan(plan) => plan.incomplete.is_some(),
                    RequestKind::Questions(_) => false,
                    RequestKind::Unknown { .. } => true,
                };
                match (&request.kind, told) {
                    (RequestKind::Questions(questions), Some(told)) => {
                        current.show_steps(ui, base, questions, told, gate, cx)
                    }
                    _ => current.show_choices(ui, base, request, incomplete, gate, cx),
                }
            })
            .inner;
        let card = Rect::from_min_max(top, egui::pos2(top.x + width, ui.cursor().top()));
        ui.painter().set(ground, kit::card(card, kit::LINE));
        ui.painter().set(foot, kit::card_part(card, edge, true));
        if let Some(answer) = answer {
            if !current.sent {
                current.sent = true;
                // A written secret is not kept.
                current.replies.clear();
                cx.intents.push(ChatIntent::Answer { ticket, answer });
            }
        }
        if was != (current.refusing, current.step) {
            self.gate.again(cx.now);
            ui.ctx().request_repaint();
        }
        self.shown = current.shown;
        // What is asked for comes before the message field when both have no
        // room at once.
        let stand = Stand {
            ticket: Some(ticket),
            height: if current.refusing {
                self.stand.height
            } else {
                card.height().round()
            },
            room: ui.clip_rect().height().round(),
        };
        let moved = stand != self.stand;
        self.next = stand;
        if moved {
            let top = card.with_max_y(card.top() + 1.0);
            let still = egui::style::ScrollAnimation::none();
            ui.scroll_to_rect_animation(top, Some(egui::Align::TOP), still);
            ui.ctx().request_repaint();
        }
        ui.add_space(10.0);
    }
}

/// The mark, the question and who asks it.
fn show_head(
    ui: &mut Ui,
    request: &Request,
    count: usize,
    current: &Current,
    tight: bool,
    cx: &Cx<'_>,
) -> Rect {
    const TILE: f32 = 34.0;
    let (above, below) = if tight { (8.0, 8.0) } else { (14.0, 12.0) };
    let head = &current.head;
    let width = ui.available_width();
    let left = SIDE + TILE + 12.0;
    let place = (count > 1).then(|| format!("1 of {count}"));
    let side = if place.is_some() { 60.0 } else { 0.0 };
    let room = (width - left - SIDE - side).max(40.0);
    let title = ui.painter().layout(
        head.title.clone(),
        kit::bold(15.0),
        theme::TEXT_PRIMARY,
        room,
    );
    let task = request.task.as_ref().map(|id| cx.conversation.task(id));
    let who = task.map(|task| task.map_or("a subagent".to_owned(), words::task_title));
    // A path that has no room in the line stands below it, complete.
    let apart = Apart::of(ui, &head.pieces, who.as_deref(), room);
    let line = head.pieces.len() > usize::from(apart.is_some()) || who.is_some();
    let words = title.size().y
        + if line { 19.0 } else { 0.0 }
        + apart
            .as_ref()
            .map_or(0.0, |apart| apart.galley.size().y + 3.0);
    let height = words.max(TILE);
    let size = egui::vec2(width, above + height + below);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    let tile = Rect::from_min_size(rect.min + egui::vec2(SIDE, above), egui::Vec2::splat(TILE));
    kit::tile(ui, tile, head.icon, head.tone);
    let middle = tile.center().y;
    if let Some(place) = &place {
        let at = egui::pos2(rect.right() - SIDE, middle);
        kit::text_before(ui, at, place, kit::font(12.5), theme::TEXT_TERTIARY);
    }
    let at = egui::pos2(
        rect.left() + left,
        rect.top() + above + (height - words) / 2.0,
    );
    let mut line = egui::pos2(at.x, at.y + title.size().y + 10.0);
    ui.painter().galley(at, title, theme::TEXT_PRIMARY);
    let end = at.x + room;
    let small = || kit::font(12.5);
    let quiet = theme::TEXT_TERTIARY;
    let mut name = head.title.clone();
    if let Some(who) = who {
        let color = kit::color_of(&who);
        line.x = kit::text(ui, line, "Asked by", small(), quiet, end - line.x) + 8.0;
        let mark = egui::pos2(line.x + 7.0, line.y);
        paint_line_icon(ui.painter(), mark, 14.0, LineIcon::Agent, color);
        line.x += 21.0;
        line.x = kit::text(ui, line, &who, kit::bold(12.5), color, end - line.x) + 6.0;
        name.push_str(&format!(" Asked by the subagent {who}"));
    }
    let apart_at = apart.as_ref().map(|apart| apart.index);
    if let Some(Apart { galley, icon, .. }) = apart {
        let top = rect.top() + above + (height - words) / 2.0 + words - galley.size().y;
        let mut place = egui::pos2(at.x, top);
        if let Some(path) = icon {
            kit::file_icon(ui, place + egui::vec2(7.5, 8.0), 15.0, &path);
            place.x += 21.0;
        }
        ui.painter().galley(place, galley, theme::TEXT_SECONDARY);
    }
    for (index, piece) in head.pieces.iter().enumerate() {
        if apart_at == Some(index) {
            let (Piece::File(words) | Piece::Code(words) | Piece::Words(words, _)) = piece else {
                continue;
            };
            name.push(' ');
            name.push_str(words);
            continue;
        }
        let room = end - line.x;
        match piece {
            Piece::Words(words, color) => {
                line.x = kit::text(ui, line, words, small(), *color, room) + 6.0;
                name.push(' ');
                name.push_str(words);
            }
            Piece::Code(words) => {
                let color = theme::TEXT_SECONDARY;
                line.x = kit::text(ui, line, words, kit::mono(12.0), color, room) + 6.0;
                name.push(' ');
                name.push_str(words);
            }
            Piece::File(path) => {
                let mark = egui::pos2(line.x + 7.5, line.y);
                kit::file_icon(ui, mark, 15.0, path);
                line.x += 21.0;
                let color = theme::TEXT_SECONDARY;
                let room = room - 21.0;
                line.x = kit::text(ui, line, path, kit::mono(12.5), color, room) + 7.0;
                name.push(' ');
                name.push_str(path);
            }
            Piece::Counts(added, removed) => line.x = paint_counts(ui, line, *added, *removed),
        }
    }
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &name));
    rect
}

/// The path or the folder of the head, when the line has no room for it.
struct Apart {
    index: usize,
    galley: std::sync::Arc<egui::Galley>,
    /// The path whose icon stands before it.
    icon: Option<String>,
}

impl Apart {
    fn of(ui: &Ui, pieces: &[Piece], who: Option<&str>, room: f32) -> Option<Self> {
        let wide = |words: &str, font| {
            let color = theme::TEXT_SECONDARY;
            ui.painter()
                .layout_no_wrap(words.to_owned(), font, color)
                .size()
                .x
        };
        let mut whole = who.map_or(0.0, |who| {
            wide("Asked by", kit::font(12.5)) + 8.0 + 21.0 + wide(who, kit::bold(12.5)) + 6.0
        });
        let mut found = None;
        for (index, piece) in pieces.iter().enumerate() {
            whole += match piece {
                Piece::Words(words, _) => wide(words, kit::font(12.5)) + 6.0,
                Piece::Code(words) => {
                    found = Some((index, words, kit::mono(12.0), false));
                    wide(words, kit::mono(12.0)) + 6.0
                }
                Piece::File(path) => {
                    found = Some((index, path, kit::mono(12.5), true));
                    21.0 + wide(path, kit::mono(12.5)) + 7.0
                }
                Piece::Counts(..) => 60.0,
            };
        }
        let (index, words, font, is_file) = found.filter(|_| whole > room)?;
        let icon = is_file.then(|| words.clone());
        let width = room - if is_file { 21.0 } else { 0.0 };
        let color = theme::TEXT_SECONDARY;
        let mut job = egui::text::LayoutJob::simple(words.clone(), font, color, width);
        job.wrap.break_anywhere = true;
        Some(Self {
            index,
            galley: ui.painter().layout_job(job),
            icon,
        })
    }
}

/// Lines added and removed, from `left` on. Returns where they end.
pub(super) fn paint_counts(ui: &Ui, left: egui::Pos2, added: usize, removed: usize) -> f32 {
    fade_counts(ui, left, added, removed, 1.0)
}

/// The same, of which only `shown` shows.
pub(super) fn fade_counts(
    ui: &Ui,
    left: egui::Pos2,
    added: usize,
    removed: usize,
    shown: f32,
) -> f32 {
    let mut at = left;
    for (sign, count, color) in [
        ('+', added, theme::SUCCESS),
        ('\u{2212}', removed, theme::ERROR),
    ] {
        if count > 0 || added + removed == 0 {
            let words = format!("{sign}{count}");
            let color = color.gamma_multiply(shown);
            at.x = kit::text(ui, at, &words, kit::bold(12.5), color, 80.0) + 7.0;
        }
    }
    at.x
}

pub(super) fn note(ui: &mut Ui, words: &str, color: egui::Color32) {
    let words = egui::RichText::new(words)
        .font(kit::font(12.5))
        .color(color);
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

/// Finds the words of a command line that name a program, to tell them from
/// what they are given. It only helps to read: nothing depends on it.
fn command_colors(text: &str) -> Colors {
    let mut colors = Colors::new();
    let mut quote = None;
    let mut starts = true;
    let mut before = ' ';
    let mut at = 0;
    while let Some(character) = text[at..].chars().next() {
        let next = at + character.len_utf8();
        if let Some(open) = quote {
            if character == open && before != '\\' {
                quote = None;
            }
        } else if matches!(character, '"' | '\'' | '`') && before != '\\' {
            quote = Some(character);
            starts = false;
        } else if matches!(character, ';' | '|' | '\n')
            || (character == '&' && !matches!(before, '>' | '<'))
        {
            starts = true;
        } else if starts && !character.is_whitespace() && character != '(' {
            let rest = &text[at..];
            let ends = |letter: char| {
                letter.is_whitespace() || matches!(letter, ';' | '|' | '&' | '(' | ')')
            };
            let end = at + rest.find(ends).unwrap_or(rest.len()).max(1);
            let word = &text[at..end];
            // A variable that is set comes before the program.
            if !word.contains('=') {
                colors.push((at..end, theme::ACCENT));
                starts = false;
            }
            before = 'a';
            at = end;
            continue;
        }
        before = character;
        at = next;
    }
    colors
}

/// The block at this place gets its colors when they are found.
type Coloring = (usize, Receiver<Colors>);

/// The top of the card for a permission, and everything that is asked for,
/// complete. What the top says completely is not said again.
///
/// The last number is how many of the texts say what it is about.
fn permission(asked: &Permission, cx: &Cx<'_>) -> (Head, Vec<TextBlock>, Vec<Coloring>, usize) {
    let mut lead = None;
    let mut texts = Vec::new();
    let mut colors = Vec::new();
    let mut pieces = Vec::new();
    let mut title = words::permission(asked).to_owned();
    let (mut icon, mut tone) = (LineIcon::Shield, theme::WARNING);
    let one = asked.subjects.len() == 1;
    for subject in &asked.subjects {
        match subject {
            Subject::Command { command, directory } => {
                (icon, tone) = (LineIcon::Prompt, theme::INFO);
                let mut block = revealed(reveal(command));
                let tones = command_colors(block.text());
                block.color(tones);
                if block.has_marks() && one {
                    (icon, tone) = (LineIcon::Warning, theme::WARNING);
                    title = "Check this command".to_owned();
                    let words = "It has characters that change how it reads";
                    pieces.push(Piece::Words(words.to_owned(), theme::WARNING));
                }
                texts.push(block);
                lead.get_or_insert(texts.len());
                if let Some(at) = directory.as_ref().filter(|at| at.as_path() != cx.folder) {
                    let at = reveal(&whole_path(at, cx.folder));
                    if one && at.marks.is_empty() && at.text.chars().count() <= BESIDE {
                        pieces.push(Piece::Words("in".to_owned(), theme::TEXT_TERTIARY));
                        pieces.push(Piece::Code(at.text));
                    } else {
                        texts.push(headline("In"));
                        texts.push(revealed(at));
                    }
                }
            }
            Subject::Changes(changes) => {
                (icon, tone) = (LineIcon::Pen, theme::SUCCESS);
                let alone = one && changes.len() == 1;
                for change in changes {
                    let shown = reveal(&whole_path(&change.path, cx.folder));
                    let moved = matches!(change.kind, FileChangeKind::Moved { .. });
                    let short = shown.text.chars().count() <= BESIDE;
                    if alone && !moved && shown.marks.is_empty() && short {
                        pieces.push(Piece::File(shown.text));
                        lead.get_or_insert(0);
                        if let Some((added, removed)) = changes::counts(&change.diff) {
                            pieces.push(Piece::Counts(added, removed));
                        }
                    } else {
                        let verb = match &change.kind {
                            FileChangeKind::Added => "New file",
                            FileChangeKind::Modified => "Edit",
                            FileChangeKind::Deleted => "Delete",
                            FileChangeKind::Moved { from } => {
                                texts.push(headline("Move from"));
                                texts.push(revealed(reveal(&whole_path(from, cx.folder))));
                                "To"
                            }
                        };
                        texts.push(headline(verb));
                        texts.push(revealed(shown));
                        lead.get_or_insert(texts.len());
                    }
                    change_texts(change, &mut texts, &mut colors);
                }
            }
            Subject::Files { access, paths } => {
                icon = match access {
                    Access::Read => LineIcon::Search,
                    Access::Write => LineIcon::Pen,
                };
                tone = theme::SUCCESS;
                if !one {
                    texts.push(headline(match access {
                        Access::Read => "Read",
                        Access::Write => "Write",
                    }));
                }
                for file in paths {
                    texts.push(revealed(reveal(&file.to_string_lossy())));
                }
            }
            Subject::Address(address) => {
                (icon, tone) = (LineIcon::Globe, theme::INFO);
                texts.push(revealed(reveal(address)));
            }
            Subject::Tool { name, input } => {
                (icon, tone) = (LineIcon::Bolt, theme::VIOLET);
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
    let lead = lead.unwrap_or(1);
    if !one {
        (icon, tone) = (LineIcon::Shield, theme::WARNING);
    }
    let head = Head {
        icon,
        tone,
        title,
        pieces,
    };
    (head, texts, colors, lead)
}

fn change_texts(change: &FileChange, texts: &mut Vec<TextBlock>, colors: &mut Vec<Coloring>) {
    match changes::build(&change.diff) {
        Some(changed) => {
            let found = changes::color(&changed.block, &change.path);
            colors.extend(found.map(|found| (texts.len(), found)));
            texts.push(changed.block);
        }
        None if change.diff == Diff::Unknown => {
            texts.push(headline("The agent did not say what changes in it."));
        }
        None => {}
    }
}

/// A plan with parts that a page of it would leave out, all of it as text:
/// what is approved has to be in sight.
fn as_written(plan: &str) -> Option<Shown> {
    let plan = plan.replace("\r\n", "\n");
    let shown = reveal(&plan);
    // The two that emoji are written with change no words.
    let emoji = |mark: &std::ops::Range<usize>| {
        matches!(&shown.text[mark.clone()], "\\u{FE0F}" | "\\u{200D}")
    };
    let lower = plan.to_lowercase();
    // A definition that nothing uses is a comment for who knows the trick.
    let defined = |line: &str| line.trim_start().starts_with('[') && line.contains("]:");
    let hides = |rest: &str| {
        let end = rest.find(|letter: char| !letter.is_ascii_alphanumeric());
        let name = &rest[..end.unwrap_or(rest.len())];
        rest.starts_with(['!', '?']) || name == "details" || markup::leaves_out(name)
    };
    let unseen = lower.split('<').skip(1).any(hides)
        || plan.split('&').skip(1).any(names_unseen)
        || (lower.contains('<') && lower.contains(" hidden"))
        || plan.lines().any(defined);
    (unseen || !shown.marks.iter().all(emoji)).then_some(shown)
}

/// Whether what follows a `&` stands for a character that does not show, or for
/// one that is not known here.
fn names_unseen(rest: &str) -> bool {
    const KNOWN: [&str; 14] = [
        "amp", "lt", "gt", "quot", "apos", "nbsp", "ndash", "mdash", "hellip", "copy", "rarr",
        "larr", "middot", "bull",
    ];
    if let Some(number) = rest.strip_prefix('#') {
        let (digits, radix) = match number.strip_prefix(['x', 'X']) {
            Some(digits) => (digits, 16),
            None => (number, 10),
        };
        let end = digits.find(|letter: char| !letter.is_digit(radix));
        let digits = &digits[..end.unwrap_or(digits.len())];
        return !digits.is_empty()
            && u32::from_str_radix(digits, radix)
                .ok()
                .and_then(char::from_u32)
                .is_none_or(is_hidden);
    }
    let end = rest.find(|letter: char| !letter.is_ascii_alphanumeric());
    let (name, after) = rest.split_at(end.unwrap_or(rest.len()));
    // This one needs no semicolon.
    name.starts_with("shy")
        || (!name.is_empty() && after.starts_with(';') && !KNOWN.contains(&name))
}

/// The steps of a plan: the numbered lines outside of its code.
fn steps(plan: &str) -> usize {
    let mut code = false;
    let numbered = |line: &&str| {
        if line.trim_start().starts_with("```") {
            code = !code;
        }
        let rest = line.trim_start_matches(|letter: char| letter.is_ascii_digit());
        !code && rest.len() < line.len() && (rest.starts_with(". ") || rest.starts_with(") "))
    };
    plan.lines().filter(numbered).count()
}

/// Where a question stands: above its answers, or with them when it is long.
fn is_title(question: &str) -> bool {
    question.chars().count() <= 200 && !question.trim().contains('\n')
}

/// The top of the card for the question at `step`.
fn question_head(questions: &Questions, step: usize) -> Head {
    let count = questions.questions.len();
    let mut pieces = Vec::new();
    let mut title = "Questions".to_owned();
    if let Some(question) = questions.questions.get(step) {
        let header = question.header.as_ref().map(|header| one_line(header, 80));
        let text = question.text.trim();
        if is_title(text) {
            title = super::escape::readable(text);
        } else {
            "A question".clone_into(&mut title);
        }
        let mut words = header.unwrap_or_default();
        if count > 1 {
            if !words.is_empty() {
                words.push_str(" \u{b7} ");
            }
            words.push_str(&format!("{} of {count}", step + 1));
        }
        if question.multiple {
            if !words.is_empty() {
                words.push_str(" \u{b7} ");
            }
            words.push_str("Choose any number");
        }
        if !words.is_empty() {
            pieces.push(Piece::Words(words, theme::TEXT_TERTIARY));
        }
    }
    Head {
        icon: LineIcon::Ask,
        tone: theme::VIOLET,
        title,
        pieces,
    }
}

impl Current {
    fn new(request: &Request, cx: &Cx<'_>) -> Self {
        let mut words = None;
        let mut replies = Vec::new();
        let mut colors = Vec::new();
        let mut lead = 0;
        let plain = |icon, tone, title: &str| Head {
            icon,
            tone,
            title: title.to_owned(),
            pieces: Vec::new(),
        };
        let (head, content) = match &request.kind {
            RequestKind::Permission(asked) => {
                words = asked.reason.as_ref();
                let (head, texts, found, first) = permission(asked, cx);
                lead = first;
                colors = found;
                (head, Some(Content::Texts(texts)))
            }
            RequestKind::Plan(PlanApproval { text, .. }) => {
                let mut head = plain(LineIcon::List, theme::VIOLET, "Ready to start?");
                let what = match steps(text) {
                    0 => "Plan".to_owned(),
                    1 => "Plan \u{b7} 1 step".to_owned(),
                    count => format!("Plan \u{b7} {count} steps"),
                };
                head.pieces.push(Piece::Words(what, theme::TEXT_TERTIARY));
                let content = if text.is_empty() {
                    None
                } else if let Some(written) = as_written(text) {
                    let words = "Parts of this plan would not show, so it is as it was written:";
                    let note = TextBlock::of(Style::small(theme::WARNING), words);
                    Some(Content::Texts(vec![note, revealed(written)]))
                } else {
                    Some(Content::Plan(Box::new(Doc::of(text))))
                };
                (head, content)
            }
            RequestKind::Questions(questions) => {
                words = questions.text.as_ref();
                replies.resize_with(questions.questions.len(), Draft::default);
                (question_head(questions, 0), None)
            }
            RequestKind::Unknown { name, .. } => {
                let title = format!("The agent asks for {}", one_line(name, 80));
                (plain(LineIcon::Ask, theme::WARNING, &title), None)
            }
        };
        let words = words.filter(|words| !words.trim().is_empty());
        let words = words.map(|words| {
            let style = Style {
                font: kit::font(13.5),
                row: 20.0,
                ..Style::small(theme::TEXT_SECONDARY)
            };
            TextBlock::revealed(style, reveal(words.trim()))
        });
        Self {
            ticket: request.ticket(),
            head,
            content,
            colors,
            words,
            replies,
            step: 0,
            refusing: false,
            reason: String::new(),
            sent: false,
            whole: false,
            height: 0.0,
            shown: 0.0,
            more: 0,
            seen: Seen::default(),
            lead,
            first: 0.0,
            most: 0.0,
            tight: false,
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
        let margin = BOX;
        let width = ui.available_width() - 2.0 * margin.x;
        if let Content::Texts(texts) = content {
            self.colors
                .retain(|(index, colors)| match colors.try_recv() {
                    Ok(found) => {
                        texts[*index].color(found);
                        false
                    }
                    Err(error) => error == TryRecvError::Empty,
                });
            self.height = -4.0;
            self.first = 0.0;
            for (index, text) in texts.iter_mut().enumerate() {
                self.height += text.lay_out(ui, width) + 4.0;
                if index + 1 == self.lead {
                    self.first = self.height;
                }
            }
        }
        self.first = self.first.clamp(FIRST, self.most.max(FIRST));
        let rest = if self.height > self.first { MORE } else { 0.0 };
        let most = most.max(self.first + rest);
        if self.height > 0.0 || matches!(content, Content::Plan(_)) {
            // The line that tells of the rest keeps its room at the end.
            let long = self.height > most;
            let most = if long { (most - MORE).max(33.0) } else { most };
            let height = self.height.clamp(20.0, most);
            let below = if long { MORE } else { 0.0 };
            self.shown = height + below;
            let size = egui::vec2(ui.available_width(), height + below + 2.0 * margin.y);
            let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
            let radius = CornerRadius::same(10);
            ui.painter().rect_filled(rect, radius, kit::CODE);
            let mut inner = rect.shrink2(egui::vec2(0.0, margin.y));
            inner.max.y -= below;
            if self.more > 0 && long {
                let at = egui::pos2(rect.left() + margin.x, inner.bottom() + MORE / 2.0 + 1.0);
                let lines = if self.more == 1 { "line" } else { "lines" };
                let words = format!("… {} more {lines}", self.more);
                let color = theme::TEXT_TERTIARY;
                kit::text(ui, at, &words, kit::mono(12.5), color, width);
            }
            let mut place = ui.new_child(egui::UiBuilder::new().max_rect(inner));
            place.set_clip_rect(
                ui.clip_rect()
                    .intersect(rect.with_max_y(inner.bottom() + 2.0)),
            );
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
            if (self.height > most + below) != long
                || (self.height.clamp(20.0, most) - height).abs() > 0.5
            {
                ui.ctx().request_discard("a plan was laid out");
            }
            let left = output.content_size.y
                - output.inner_rect.height()
                - output.state.clamped_offset().y;
            let more = if left > 1.0 {
                (left / 19.0).ceil() as usize
            } else {
                0
            };
            if more != self.more {
                self.more = more;
                ui.ctx().request_repaint();
            }
        }
        if let Some(why) = incomplete {
            note(ui, words::incomplete(why), theme::WARNING);
        }
    }

    /// The lines of what is asked for, when not all of them show at once.
    fn hidden_lines(&self) -> Option<usize> {
        if self.whole || self.height <= self.shown + 0.5 {
            return None;
        }
        match &self.content {
            Some(Content::Texts(texts)) => Some(texts.iter().map(TextBlock::lines).sum()),
            Some(Content::Plan(_)) => Some(0),
            None => None,
        }
    }

    /// The agent's words, apart from what it asks for.
    fn show_words(&mut self, ui: &mut Ui, base: Id, cx: &mut Cx<'_>) {
        let Some(words) = &mut self.words else { return };
        let label = ui.painter().layout_no_wrap(
            "The agent says".to_owned(),
            kit::font(12.5),
            theme::TEXT_TERTIARY,
        );
        let indent = label.size().x + 8.0;
        let width = ui.available_width() - indent;
        let whole = words.lay_out(ui, width);
        let rows = if self.tight { 2.0 } else { 5.0 };
        let most = rows * words.row_height();
        let size = egui::vec2(ui.available_width(), whole.min(most));
        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
        let middle = rect.top() + words.row_height() / 2.0;
        let at = egui::pos2(rect.left(), middle - label.size().y / 2.0 + 0.5);
        ui.painter().galley(at, label, theme::TEXT_TERTIARY);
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

    /// The field for the reason, once the user wants to refuse.
    fn show_reason(&mut self, ui: &mut Ui, base: Id, hint: &str) {
        if self.refusing {
            field(ui, base.with("reason"), &mut self.reason, hint, false);
        }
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
        let edits = matches!(&request.kind, RequestKind::Permission(asked)
            if asked.subjects.iter().all(|subject| matches!(subject, Subject::Changes(_))));
        let choices = request.choices().map(|choice| {
            let words = ChoiceWords::of(choice, plan, edits);
            (choice, words)
        });
        let (allow, refuse): (Vec<_>, Vec<_>) =
            choices.partition(|(choice, _)| choice.effect == Effect::Allow);
        let takes_reason = refuse.iter().any(|(choice, _)| choice.takes_reason);
        // Refusing takes a second step when there is something to add or to
        // choose there.
        let steps = takes_reason || refuse.len() > 1;
        self.refusing &= steps;
        let mut chosen: Option<&Choice> = None;
        let mut details = Vec::new();
        let mut flow = Flow::new(ui);
        if self.refusing {
            for (choice, words) in &refuse {
                let told = choice.takes_reason && !self.reason.trim().is_empty();
                let label = if told && !plan && choice.effect == Effect::Refuse {
                    "Refuse and tell the agent"
                } else {
                    words.label.as_str()
                };
                let mut button = words.button(label, Kind::Danger);
                if words.label != label {
                    button.name = label;
                }
                let id = base.with(("choice", choice.id.as_str()));
                if flow.gated(ui, &button, id, gate, cx) {
                    chosen = Some(choice);
                }
                details.extend(words.line());
            }
            let back = Button::new("Back", Kind::Ghost);
            if flow.gated(ui, &back, base.with("back"), gate, cx) {
                self.refusing = false;
            }
        } else {
            let main = allow
                .iter()
                .position(|(choice, _)| plan || choice.lasts == Lasts::Once);
            for (index, (choice, words)) in allow.iter().enumerate() {
                let button = if Some(index) == main {
                    words.button(&words.label, Kind::Main).icon(LineIcon::Check)
                } else {
                    words.button(&words.label, Kind::Soft)
                };
                let id = base.with(("choice", choice.id.as_str()));
                if flow.gated(ui, &button, id, gate, cx) {
                    chosen = Some(choice);
                }
                details.extend(words.line());
            }
            if let Some(lines) = self.hidden_lines() {
                let label = match lines {
                    0 | 1 => "Read all of it".to_owned(),
                    lines => format!("Read all {lines} lines"),
                };
                let rect = flow.place(Button::new(&label, Kind::Soft).width(ui));
                if Button::new(&label, Kind::Soft).press(ui, rect, base.with("all"), cx) {
                    self.whole = true;
                    let id = base.with("keys");
                    ui.memory_mut(|memory| memory.request_focus(id));
                    ui.ctx().request_repaint();
                }
            }
            if terminal {
                let button = Button::new("Open terminal", Kind::Soft);
                let rect = flow.place(button.width(ui));
                if button.press(ui, rect, base.with("terminal"), cx) {
                    cx.intents.push(ChatIntent::UseTerminal);
                }
            }
            if steps {
                let label = if plan {
                    "Keep planning…"
                } else {
                    "Refuse…"
                };
                let kind = if plan { Kind::Soft } else { Kind::Ghost };
                flow.at_end = !plan;
                let button = Button::new(label, kind);
                if flow.gated(ui, &button, base.with("refuse"), gate, cx) {
                    self.refusing = true;
                    if takes_reason {
                        let id = base.with("reason");
                        ui.memory_mut(|memory| memory.request_focus(id));
                    }
                }
            } else if let Some((choice, words)) = refuse.first() {
                let kind = if plan { Kind::Soft } else { Kind::Ghost };
                flow.at_end = !plan;
                let button = words.button(&words.label, kind);
                let id = base.with(("choice", choice.id.as_str()));
                if flow.gated(ui, &button, id, gate, cx) {
                    chosen = Some(choice);
                }
                details.extend(words.line());
            }
        }
        flow.end(ui);
        for line in &details {
            ui.add_space(7.0);
            note(ui, line, theme::TEXT_TERTIARY);
        }
        let choice = chosen?;
        let reason = self.reason.trim();
        let told = self.refusing && choice.takes_reason && !reason.is_empty();
        Some(Answer::Choice {
            choice: choice.id.clone(),
            reason: told.then(|| reason.into()),
        })
    }

    /// Draws the question that the user is at. Returns whether Enter was
    /// pressed in the own answer, and whether an option has the keyboard.
    fn show_question(
        &mut self,
        ui: &mut Ui,
        base: Id,
        questions: &Questions,
        most: f32,
        gate: &Gate,
        cx: &mut Cx<'_>,
    ) -> (bool, bool) {
        if self.sent {
            return (false, false);
        }
        let count = questions.questions.len();
        self.step = self.step.min(count.saturating_sub(1));
        if self.step == 0 {
            self.show_words(ui, base, cx);
        }
        let mut told = (false, false);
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
                    told = show_question(ui, id, question, reply, gate, cx);
                });
            self.shown = shown.inner_rect.height();
        }
        told
    }

    /// Draws the controls below a question.
    fn show_steps(
        &mut self,
        ui: &mut Ui,
        base: Id,
        questions: &Questions,
        (go, focused): (bool, bool),
        gate: &Gate,
        cx: &mut Cx<'_>,
    ) -> Option<Answer> {
        if self.sent {
            return None;
        }
        let count = questions.questions.len();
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
        let mut flow = Flow::new(ui);
        let step = self.step;
        let label = if last { "Answer" } else { "Next" };
        let next = Button {
            waits: !ready,
            ..Button::new(label, Kind::Main)
        };
        let next = flow.gated(ui, &next, base.with("next"), gate, cx);
        if (next || go) && ready {
            if last {
                answer = Some(Answer::Replies(self.replies(questions)));
            } else {
                self.step += 1;
            }
        }
        if step > 0 {
            let back = Button::new("Back", Kind::Ghost);
            if flow.gated(ui, &back, base.with("back"), gate, cx) {
                self.step = step - 1;
            }
        }
        if questions.can_skip {
            flow.at_end = true;
            let skip = Button::new("Skip", Kind::Ghost);
            if flow.gated(ui, &skip, base.with("skip"), gate, cx) {
                answer = Some(Answer::Skip);
            }
        }
        flow.end(ui);
        if step != self.step {
            self.head = question_head(questions, self.step);
            return answer;
        }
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

/// What a choice says on its button and below it.
struct ChoiceWords {
    label: String,
    /// The rule that it is about, in code letters on the button.
    code: String,
    details: String,
    name: String,
}

impl ChoiceWords {
    fn of(choice: &Choice, plan: bool, edits: bool) -> Self {
        let (mut label, mut details) = words::choice(choice, plan);
        let mut code = String::new();
        match choice.covers.as_slice() {
            [Cover::Rule(rule)] if choice.lasts != Lasts::Once => {
                code = one_line(&reveal(rule).text, 80);
            }
            [Cover::Mode {
                name,
                skips_approvals: false,
            }] if edits
                && choice.effect == Effect::Allow
                && name.to_lowercase().contains("edit") =>
            {
                "Allow all edits".clone_into(&mut label);
                if choice.lasts == Lasts::Conversation {
                    details.push("Until the conversation is closed".to_owned());
                }
            }
            _ => {}
        }
        let details = details.join(". ");
        let name = if details.is_empty() {
            label.clone()
        } else {
            format!("{label}. {details}")
        };
        Self {
            label,
            code,
            details,
            name,
        }
    }

    fn button<'a>(&'a self, label: &'a str, kind: Kind) -> Button<'a> {
        Button {
            code: &self.code,
            name: &self.name,
            ..Button::new(label, kind)
        }
    }

    /// What it allows, for how long and where that is kept.
    fn line(&self) -> Option<String> {
        (!self.details.is_empty()).then(|| format!("{}: {}", self.label, self.details))
    }
}

/// Places buttons in rows, one of them at the right end.
struct Flow {
    whole: Rect,
    at: egui::Pos2,
    /// The next one stands at the right end.
    at_end: bool,
}

impl Flow {
    const GAP: f32 = 6.0;

    fn new(ui: &Ui) -> Self {
        let whole = ui.available_rect_before_wrap();
        Self {
            whole,
            at: whole.min,
            at_end: false,
        }
    }

    fn place(&mut self, width: f32) -> Rect {
        if self.at.x > self.whole.left() && self.at.x + width > self.whole.right() {
            self.at.x = self.whole.left();
            self.at.y += Button::HEIGHT + Self::GAP;
        }
        if std::mem::take(&mut self.at_end) {
            self.at.x = self.at.x.max(self.whole.right() - width);
        }
        let rect = Rect::from_min_size(self.at, egui::vec2(width, Button::HEIGHT));
        self.at.x = rect.right() + Self::GAP;
        rect
    }

    /// Draws a control of a request, which works once it was seen.
    fn gated(
        &mut self,
        ui: &Ui,
        button: &Button<'_>,
        id: Id,
        gate: &Gate,
        cx: &mut Cx<'_>,
    ) -> bool {
        let button = Button {
            waits: button.waits || !gate.open,
            icon: button.icon,
            ..*button
        };
        let rect = self.place(button.width(ui));
        let response = button.paint(ui, rect, id, true);
        cx.stop(id);
        gate.lets(ui, &response)
    }

    fn end(self, ui: &mut Ui) {
        let height = self.at.y + Button::HEIGHT - self.whole.top();
        ui.allocate_space(egui::vec2(self.whole.width(), height));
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
    if !is_title(&question.text) {
        let words = super::escape::readable(&question.text);
        let text = egui::RichText::new(words)
            .font(kit::font(14.0))
            .color(theme::TEXT_PRIMARY);
        ui.add(egui::Label::new(text).wrap().selectable(false));
    }
    let mut focused = false;
    ui.spacing_mut().item_spacing.y = 6.0;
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
        let hint = match question.written {
            Written::Number => "A number",
            Written::Secret => "Hidden while you type",
            _ if question.options.is_empty() => "Your answer",
            _ => "Something else…",
        };
        let secret = question.written == Written::Secret;
        let id = base.with("written");
        let response = own_answer(ui, id, &mut reply.written, hint, secret);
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
        const PAD: egui::Vec2 = egui::vec2(12.0, 10.0);
        let left = PAD.x + 30.0;
        let width = ui.available_width();
        let room = (width - left - 44.0).max(60.0);
        let label = ui.painter().layout(
            self.label.clone(),
            kit::font(14.0),
            theme::TEXT_PRIMARY,
            room,
        );
        let details = self.details.as_ref().filter(|text| !text.is_empty());
        let details = details.map(|text| {
            let color = theme::TEXT_TERTIARY;
            ui.painter()
                .layout(text.clone(), kit::font(12.5), color, room)
        });
        let words = label.size().y + details.as_ref().map_or(0.0, |it| it.size().y + 3.0);
        let height = (words + 2.0 * PAD.y).max(42.0);
        let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), Sense::hover());
        let response = ui.interact(rect, id, Sense::click());
        cx.stop(id);
        if response.gained_focus() {
            response.scroll_to_me(None);
        }
        let radius = CornerRadius::same(11);
        let lit = response.hovered() && gate.open;
        let (fill, line) = if self.chosen {
            let accent = theme::ACCENT;
            (accent.gamma_multiply(0.08), accent.gamma_multiply(0.5))
        } else if lit {
            (kit::SOFT, kit::LINE)
        } else {
            (kit::FOOT, kit::LINE)
        };
        let line = Stroke::new(1.0, line);
        ui.painter()
            .rect(rect, radius, fill, line, StrokeKind::Inside);
        let center = rect.center().y;
        self.paint_mark(ui, egui::pos2(rect.left() + PAD.x + 9.0, center));
        let mut at = egui::pos2(rect.left() + left, center - words / 2.0);
        let below = label.size().y + 3.0;
        ui.painter().galley(at, label, theme::TEXT_PRIMARY);
        if let Some(details) = details {
            at.y += below;
            ui.painter().galley(at, details, theme::TEXT_TERTIARY);
        }
        if self.number <= 9 {
            let at = egui::pos2(rect.right() - PAD.x - 18.5, center);
            kit::key(ui, at, &self.number.to_string());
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
        let ring = Stroke::new(1.5, theme::BORDER_CONTROL);
        if self.multiple {
            let slot = Rect::from_center_size(center, egui::Vec2::splat(17.0));
            let radius = CornerRadius::same(5);
            if self.chosen {
                painter.rect_filled(slot, radius, theme::ACCENT);
                let color = theme::ACCENT_TEXT;
                paint_line_icon(painter, center, 14.0, LineIcon::Check, color);
            } else {
                painter.rect_stroke(slot, radius, ring, StrokeKind::Inside);
            }
        } else if self.chosen {
            painter.circle_filled(center, 9.0, theme::ACCENT);
            painter.circle_filled(center, 3.5, kit::CARD);
        } else {
            painter.circle_stroke(center, 8.25, ring);
        }
    }
}

/// The row for an answer in own words.
fn own_answer(ui: &mut Ui, id: Id, text: &mut String, hint: &str, secret: bool) -> Response {
    let focused = ui.memory(|memory| memory.has_focus(id));
    let lit = focused || !text.is_empty();
    let line = if lit {
        theme::ACCENT.gamma_multiply(0.5)
    } else {
        kit::LINE
    };
    let shown = egui::Frame::new()
        .fill(kit::FOOT)
        .stroke(Stroke::new(1.0, line))
        .corner_radius(CornerRadius::same(11))
        .inner_margin(Margin {
            left: 41,
            right: 12,
            top: 11,
            bottom: 11,
        })
        .show(ui, |ui| edit(ui, id, text, hint, secret, 14.0));
    let mark = egui::pos2(
        shown.response.rect.left() + 21.0,
        shown.response.rect.center().y,
    );
    let color = theme::TEXT_TERTIARY;
    paint_line_icon(ui.painter(), mark, 16.0, LineIcon::Pen, color);
    shown.inner
}

/// A field of one line, apart from what is around it.
fn field(ui: &mut Ui, id: Id, text: &mut String, hint: &str, secret: bool) -> Response {
    let focused = ui.memory(|memory| memory.has_focus(id));
    let line = if focused {
        theme::ACCENT.gamma_multiply(0.45)
    } else {
        kit::MENU_LINE
    };
    egui::Frame::new()
        .fill(kit::CODE)
        .stroke(Stroke::new(1.0, line))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(13, 10))
        .show(ui, |ui| edit(ui, id, text, hint, secret, 14.0))
        .inner
}

fn edit(ui: &mut Ui, id: Id, text: &mut String, hint: &str, secret: bool, size: f32) -> Response {
    let font = kit::font(size);
    let hint_text = egui::RichText::new(hint)
        .font(font.clone())
        .color(theme::TEXT_TERTIARY);
    ui.visuals_mut().text_cursor.stroke = Stroke::new(2.0, theme::ACCENT);
    ui.spacing_mut().interact_size.y = 0.0;
    let response = ui.add(
        egui::TextEdit::singleline(text)
            .id(id)
            .font(font)
            .text_color(theme::TEXT_PRIMARY)
            .hint_text(hint_text)
            .password(secret)
            .desired_width(f32::INFINITY)
            .margin(Margin::ZERO)
            .frame(egui::Frame::NONE),
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, hint));
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_of_the_head_and_the_start_of_the_box_have_to_be_in_sight() {
        let mut seen = Seen::default();
        egui::__run_test_ui(|ui| {
            ui.set_clip_rect(Rect::from_min_max(
                egui::pos2(0.0, 100.0),
                egui::pos2(300.0, 200.0),
            ));
            let rect =
                |top, bottom| Rect::from_min_max(egui::pos2(0.0, top), egui::pos2(300.0, bottom));
            // Only the end of the box shows, as with the controls below it.
            let look = |seen: &mut Seen, head, content| {
                for now in [1.0, 1.1, 1.1 + SEEN] {
                    seen.look(ui, head, Some(content), FIRST, now);
                }
                seen.interrupt();
            };
            look(&mut seen, rect(-60.0, 0.0), rect(0.0, 150.0));
            assert!(!seen.all() && !seen.content.seen);
            // The end of the head, then its top: a tall one takes two looks.
            look(&mut seen, rect(50.0, 170.0), rect(170.0, 400.0));
            assert!(!seen.all());
            // A glimpse is not enough.
            seen.look(ui, rect(110.0, 190.0), Some(rect(150.0, 400.0)), FIRST, 5.0);
            assert!(!seen.all());
            seen.interrupt();
            look(&mut seen, rect(110.0, 190.0), rect(150.0, 400.0));
            assert!(seen.all());
        });
    }
}
