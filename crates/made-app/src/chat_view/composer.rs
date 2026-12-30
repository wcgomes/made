//! The message field with what belongs to it: attachments, the lists behind
//! `/` and `@`, the waiting messages, and the controls to send and to stop.

use std::ops::Range;
use std::path::{Path, PathBuf};

use eframe::egui::text::{CCursor, CCursorRange};
use eframe::egui::{
    self, Color32, CornerRadius, EventFilter, FontId, Id, Key, KeyboardShortcut, Margin, Modifiers,
    Rect, Sense, Shape, Stroke, StrokeKind, TextFormat, Ui,
};
use made_chat::{
    Activity, CommandKind, ContextUse, Conversation, Function, Image, ImageSource, Mention, Prompt,
    Queued, QueuedState, TaskId, Typed, UserMessage,
};

use super::code::{self, Code};
use super::escape::one_line;
use super::images::Look;
use super::item::{row_button, Cx};
use super::kit::{self, icon_button};
use super::meters::Meters;
use super::numbered::{self, Attachments, Marks};
use super::options::Options;
use super::request::note;
use super::rewind::Wants;
use super::servers::{self, Servers};
use super::{usage, words, ChatIntent};
use crate::theme::{self, paint_line_icon, LineIcon};

/// Most of a list that shows at once.
const LIST: f32 = 380.0;
const LIST_FOOT: f32 = 38.0;
const MOST_FOUND: usize = 200;
const THUMB: f32 = 64.0;
const CONTROL: f32 = 30.0;
const BUTTON: f32 = 32.0;
const QUEUED: f32 = 42.0;
/// Color of the words that stand in an empty field.
pub(super) const HINT: Color32 = Color32::from_rgb(0x8A, 0x93, 0xA2);

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Command,
    File,
}

/// The word at the cursor that a list belongs to, in bytes of the text.
#[derive(Clone, PartialEq)]
struct Word {
    kind: Kind,
    at: Range<usize>,
}

/// One row of a list.
struct Found {
    group: Group,
    label: String,
    /// The part of the label that was typed.
    typed: Range<usize>,
    details: String,
    path: Option<PathBuf>,
}

impl Found {
    /// The label without what may follow it.
    fn name(&self) -> &str {
        self.label.split(' ').next().unwrap_or_default()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Group {
    Commands,
    Skills,
    Files,
}

impl Group {
    fn row(self) -> f32 {
        match self {
            Self::Commands | Self::Skills => 52.0,
            Self::Files => 36.0,
        }
    }

    /// The words above the rows, and the room they take.
    fn head(self) -> Option<&'static str> {
        match self {
            Self::Commands => Some("Commands"),
            Self::Skills => Some("Skills"),
            Self::Files => None,
        }
    }
}

const GROUP: f32 = 29.0;

/// How high all of `found` is.
fn list_height(found: &[Found]) -> f32 {
    let mut height = 0.0;
    let mut group = None;
    for item in found {
        if group != Some(item.group) && item.group.head().is_some() {
            height += GROUP;
        }
        group = Some(item.group);
        height += item.group.row() + 2.0;
    }
    height
}

/// A file that was put into the text, as it stands there.
struct Named {
    token: String,
    path: PathBuf,
    folder: bool,
}

#[derive(Default)]
pub(super) struct Composer {
    /// Each attached image is one character in it.
    text: String,
    images: Attachments,
    /// What the agent calls an image, before its number.
    form: &'static str,
    /// The image that the pointer or the keyboard is on.
    lit: Option<char>,
    /// The last text that was cut, as others get it and as it was here.
    cut: Option<(String, String)>,
    named: Vec<Named>,
    inserts: Vec<Insert>,
    /// Messages that come back into the field with the next frame.
    returned: Vec<UserMessage>,
    /// Where the field was drawn last.
    card: Option<Rect>,
    wants_focus: bool,
    /// An input method holds letters that are not part of the text yet.
    composing: bool,
    /// The list was closed for this word.
    closed: Option<Word>,
    list: Option<Word>,
    row: usize,
    /// The last question for files.
    asked: Option<String>,
    note: Option<String>,
    /// The subagent that this field is for, as last told.
    to: Option<Recipient>,
    pub(super) options: Options,
    meters: Meters,
    servers: Servers,
}

enum Insert {
    Text(String),
    /// In lines of its own.
    Lines(String),
    File(PathBuf),
    Image(Image),
}

/// What the tab gives the field.
pub(super) struct Given<'a> {
    pub(super) agent: &'static str,
    pub(super) files: &'a [PathBuf],
    pub(super) files_for: &'a str,
    pub(super) form: &'static str,
    pub(super) viewport: Rect,
    /// The subagent that gets the message instead of the main agent.
    pub(super) to: Option<Recipient>,
}

/// A subagent that the user writes to.
#[derive(Clone)]
pub(super) struct Recipient {
    pub(super) task: TaskId,
    pub(super) name: String,
    pub(super) color: Color32,
    /// It takes a message now. One that was written before may still be here.
    pub(super) takes: bool,
    /// The agent lets this subagent be stopped while it runs.
    pub(super) can_stop: bool,
}

impl Composer {
    pub(super) fn insert_text(&mut self, text: &str) {
        self.inserts.push(Insert::Text(text.to_owned()));
    }

    pub(super) fn insert_lines(&mut self, text: &str) {
        self.inserts.push(Insert::Lines(text.to_owned()));
    }

    pub(super) fn image_count(&self) -> usize {
        let waiting = self.inserts.iter();
        let waiting = waiting.filter(|insert| matches!(insert, Insert::Image(_)));
        self.images.of(&self.text).count() + waiting.count()
    }

    pub(super) fn insert_file(&mut self, path: PathBuf) {
        self.inserts.push(Insert::File(path));
    }

    pub(super) fn attach(&mut self, image: Image) {
        self.inserts.push(Insert::Image(image));
        self.wants_focus = true;
    }

    pub(super) fn focus(&mut self) {
        self.wants_focus = true;
    }

    pub(super) fn has_draft(&self) -> bool {
        !self.text.trim().is_empty() || !self.inserts.is_empty() || !self.returned.is_empty()
    }

    pub(super) fn card(&self) -> Option<Rect> {
        self.card
    }

    /// A list is open, which Escape closes.
    pub(super) fn holds_escape(&self) -> bool {
        self.list.is_some()
    }

    pub(super) fn is_composing(&self) -> bool {
        self.composing
    }

    fn hint_to(&self) -> String {
        match &self.to {
            Some(to) if to.takes => format!("Message {}", to.name),
            Some(to) => format!("{} takes no more messages", to.name),
            None => String::new(),
        }
    }

    /// The text as the agent gets it.
    fn written(&self) -> String {
        self.images.written(&self.text, self.form)
    }

    #[cfg(test)]
    pub(super) fn text(&self) -> String {
        self.written()
    }

    #[cfg(test)]
    pub(super) fn draft(&self) -> (String, Vec<Image>) {
        let images = self.images.of(&self.text);
        (self.written(), images.map(|(_, one)| one.clone()).collect())
    }

    /// Draws the waiting messages and the field into `ui`. The text is at most
    /// `most` high.
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        field: Id,
        most: f32,
        given: &Given<'_>,
        cx: &mut Cx<'_>,
    ) {
        self.form = given.form;
        self.to.clone_from(&given.to);
        for message in std::mem::take(&mut self.returned) {
            self.put_back(ui, field, &message, cx.conversation);
        }
        self.insert(ui, field, cx.folder);
        self.check_images(ui, field, cx.conversation);
        let focused = ui.memory(|memory| memory.has_focus(field));
        let line = match &self.to {
            Some(to) => to.color.gamma_multiply(if focused { 0.85 } else { 0.45 }),
            None if focused => theme::ACCENT.gamma_multiply(0.5),
            None => kit::LINE,
        };
        let ground = ui.painter().add(Shape::Noop);
        let strip = ui.painter().add(Shape::Noop);
        let top = ui.cursor().min;
        let width = ui.available_width();
        ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
        let conversation = cx.conversation;
        let queue: Vec<&Queued> = match &given.to {
            Some(to) => conversation.told(&to.task).collect(),
            None => conversation.queue().iter().collect(),
        };
        for queued in &queue {
            let id = field.with(("queued", queued.id().number()));
            self.show_queued(ui, id, queued, cx);
        }
        let waiting = ui.cursor().top();
        egui::Frame::new()
            .inner_margin(Margin {
                left: 10,
                right: 10,
                top: 14,
                bottom: 10,
            })
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                self.show_images(ui, field, cx);
                egui::Frame::new()
                    .inner_margin(Margin {
                        left: 8,
                        right: 4,
                        top: 0,
                        bottom: 12,
                    })
                    .show(ui, |ui| self.show_field(ui, field, most, given, cx));
                self.show_controls(ui, field, given, cx);
            });
        let card = Rect::from_min_max(top, egui::pos2(top.x + width, ui.cursor().top()));
        ui.painter().set(ground, kit::card(card, line));
        self.card = Some(card);
        if !queue.is_empty() {
            let part = kit::card_part(card, waiting, false);
            ui.painter().set(strip, part);
        }
        if self.to.is_none() {
            self.options.show_refusals(ui, cx);
        }
        self.show_list(ui, card, field, given, cx);
        if let Some(words) = &self.note {
            ui.add_space(6.0);
            note(ui, words, theme::WARNING);
        }
    }

    fn show_queued(&mut self, ui: &mut Ui, id: Id, queued: &Queued, cx: &mut Cx<'_>) {
        let (note, color) = match queued.state() {
            QueuedState::Waiting => ("Queued".to_owned(), theme::TEXT_TERTIARY),
            QueuedState::Held => ("Not sent".to_owned(), theme::WARNING),
            QueuedState::Sending => ("Sending…".to_owned(), theme::TEXT_TERTIARY),
            QueuedState::Refused(error) => {
                let why = words::refusal(error);
                (format!("Not sent: {why}"), theme::ERROR)
            }
        };
        let prompt = queued.prompt();
        let mut text = one_line(&prompt.text, 200);
        if let Some(command) = &prompt.command {
            let name = command_name(cx.conversation, command);
            text = format!("/{name} {text}");
        }
        // The text tells of them where it refers to them.
        let told = prompt.text.contains(&numbered::label(self.form, 1));
        if !prompt.images.is_empty() && !told {
            let count = prompt.images.len();
            let images = if count == 1 { "image" } else { "images" };
            text = format!("{text} [{count} {images}]").trim_start().to_owned();
        }
        let width = ui.available_width();
        let (rect, response) = ui.allocate_exact_size(egui::vec2(width, QUEUED), Sense::hover());
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::ListItem, true, format!("{note}. {text}"))
        });
        let center = rect.center().y;
        let mut right = rect.right() - 10.0;
        if *queued.state() != QueuedState::Sending {
            let now = matches!(queued.state(), QueuedState::Waiting);
            let may = !now || cx.conversation.capabilities().prompt_during_answer;
            let may = match &self.to {
                Some(to) => to.takes,
                None => may && may_go(cx.conversation),
            };
            let mut control = |icon, name: &str, part: &str, cx: &mut Cx<'_>| {
                let place = Rect::from_min_size(
                    egui::pos2(right - 26.0, center - 13.0),
                    egui::Vec2::splat(26.0),
                );
                right -= 36.0;
                icon_button(ui, place, id.with(part), icon, name, cx)
            };
            if control(LineIcon::Close, "Remove the message", "remove", cx) {
                cx.intents.push(ChatIntent::RemoveQueued(queued.id()));
            }
            if may {
                let label = if now { "Send now" } else { "Send" };
                if control(LineIcon::Up, label, "send", cx) {
                    cx.intents.push(ChatIntent::SendQueued(queued.id()));
                }
            }
            if control(LineIcon::Pen, "Edit", "edit", cx) {
                self.returned.push(UserMessage {
                    text: prompt.text.clone(),
                    command: prompt.command.clone(),
                    mentions: prompt.mentions.clone(),
                    images: prompt.images.clone(),
                });
                ui.ctx().request_repaint();
                cx.intents.push(ChatIntent::RemoveQueued(queued.id()));
            }
        }
        let mark = egui::pos2(rect.left() + 23.5, center);
        paint_line_icon(
            ui.painter(),
            mark,
            15.0,
            LineIcon::Queue,
            theme::TEXT_TERTIARY,
        );
        let left = rect.left() + 41.0;
        // Why it was not sent is worth more room than the message.
        let share = (right - left) * 0.5;
        let font = kit::font(12.5);
        let job = theme::ellipsized_job(note.as_str(), font, color, share);
        let galley = ui.painter().layout_job(job);
        right -= galley.size().x;
        let at = egui::pos2(right, center - galley.size().y / 2.0);
        ui.painter().galley(at, galley, color);
        let at = egui::pos2(left, center);
        let room = right - 12.0 - left;
        kit::text(ui, at, &text, kit::font(13.5), theme::TEXT_SECONDARY, room);
    }

    /// A message that was taken back, in the field again.
    pub(super) fn bring_back(&mut self, message: UserMessage) {
        self.returned.push(message);
    }

    /// Takes a message out that is in the conversation again, unless it was
    /// changed here.
    pub(super) fn leave(&mut self, message: &UserMessage, conversation: &Conversation) {
        let command = message.command.as_ref();
        let command = command.map(|command| command_name(conversation, command));
        let text = with_command(command, &message.text);
        if self.written().trim() == text.trim() {
            self.clear();
        }
    }

    /// Puts a message that is not in the conversation back into the field,
    /// before what is there.
    fn put_back(&mut self, ui: &Ui, field: Id, message: &UserMessage, conversation: &Conversation) {
        let text = message.text.as_str();
        let (read, whole) = self.images.read(text, &message.images, self.form);
        let command = message.command.as_ref();
        let command = command.map(|command| command_name(conversation, command));
        let mut all = with_command(command, &read);
        if self.text.trim().is_empty() {
            self.text = all;
            self.set_cursor(ui, field, self.text.len());
        } else {
            all.push('\n');
            let more = all.chars().count();
            self.text.insert_str(0, &all);
            // Who is writing goes on in the same place.
            if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), field) {
                if let Some(mut cursor) = state.cursor.char_range() {
                    cursor.primary.index.0 += more;
                    cursor.secondary.index.0 += more;
                    state.cursor.set_char_range(Some(cursor));
                    egui::TextEdit::store_state(ui.ctx(), field, state);
                }
            }
        }
        for mention in &message.mentions {
            if let Some(token) = text.get(mention.at.clone()) {
                self.named.push(Named {
                    token: token.to_owned(),
                    path: mention.path.to_path_buf(),
                    folder: mention.folder,
                });
            }
        }
        if !whole {
            let words = "An image of the message is not here any more.";
            self.note = Some(words.to_owned());
        }
        self.wants_focus = true;
    }

    fn clear(&mut self) {
        self.text.clear();
        self.images.clear();
        self.named.clear();
        self.note = None;
        self.list = None;
        self.closed = None;
    }

    /// Takes the character for an image out of the text, with the space that
    /// it needed.
    fn remove_image(&mut self, ui: &Ui, field: Id, mark: char) {
        // One that is not taken does not come back.
        if self.is_shown(mark) {
            remember(ui, field, &self.text);
        }
        while let Some(at) = self.text.find(mark) {
            let mut range = at..at + mark.len_utf8();
            let before = self.text[..at].chars().next_back();
            let after = self.text[range.end..].chars().next();
            if after == Some(' ') && before.is_none_or(char::is_whitespace) {
                range.end += 1;
            } else if after.is_none() && before == Some(' ') {
                range.start -= 1;
            }
            let from = self.text[..range.start].chars().count();
            let gone = self.text[range.clone()].chars().count();
            self.text.replace_range(range, "");
            let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), field) else {
                continue;
            };
            if let Some(mut cursor) = state.cursor.char_range() {
                for end in [&mut cursor.primary, &mut cursor.secondary] {
                    if end.index.0 > from {
                        end.index.0 = end.index.0.saturating_sub(gone).max(from);
                    }
                }
                state.cursor.set_char_range(Some(cursor));
                egui::TextEdit::store_state(ui.ctx(), field, state);
            }
        }
    }

    /// Keeps the images within what the agent takes.
    fn check_images(&mut self, ui: &Ui, field: Id, conversation: &Conversation) {
        // Undoing can bring back the place of one that was sent.
        while let Some(mark) = self.images.lost(&self.text) {
            self.remove_image(ui, field, mark);
        }
        if self.images.is_empty() {
            return;
        }
        // Before the agent answered, nothing is known about it.
        if matches!(conversation.activity(), Activity::Connecting) {
            return;
        }
        let Some(limits) = &conversation.capabilities().images else {
            let marks: Vec<char> = self.images.of(&self.text).map(|(mark, _)| mark).collect();
            for mark in marks {
                self.images.forget(mark);
                self.remove_image(ui, field, mark);
            }
            self.note = Some("This agent takes no images.".to_owned());
            return;
        };
        let mut why = None;
        let mut taken = 0;
        let mut gone = Vec::new();
        for (mark, image) in self.images.of(&self.text) {
            if let ImageSource::Data { media_type, bytes } = &image.source {
                if bytes.len() > limits.bytes {
                    let most = theme::format_bytes(limits.bytes as u64);
                    why = Some(format!("The image is larger than {most}."));
                    gone.push(mark);
                    continue;
                }
                if !limits.media_types.contains(&media_type.as_str()) {
                    why = Some("The agent does not take this kind of image.".to_owned());
                    gone.push(mark);
                    continue;
                }
            }
            taken += 1;
            if taken > limits.per_prompt {
                let most = limits.per_prompt;
                why = Some(format!("A message takes at most {most} images."));
                gone.push(mark);
            }
        }
        for mark in gone {
            self.images.forget(mark);
            self.remove_image(ui, field, mark);
        }
        if why.is_some() {
            self.note = why;
        }
    }

    fn show_images(&mut self, ui: &mut Ui, field: Id, cx: &mut Cx<'_>) {
        // The keyboard may still be on the control of one that is gone.
        let pointed = self.images.pointed(ui);
        let mut lit = None;
        if self.images.of(&self.text).next().is_none() {
            self.lit = None;
            return;
        }
        let mut gone = None;
        // The controls to remove them stand out over their corners.
        ui.add_space(4.0);
        let margin = Margin {
            left: 8,
            ..Margin::ZERO
        };
        let place = egui::Frame::new().inner_margin(margin);
        place.show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(12.0, 12.0);
                for (index, (mark, image)) in self.images.of(&self.text).enumerate() {
                    let (rect, thumb) =
                        ui.allocate_exact_size(egui::Vec2::splat(THUMB), Sense::hover());
                    let radius = CornerRadius::same(10);
                    ui.painter().rect_filled(rect, radius, kit::CODE);
                    match cx.image(&image.source, false) {
                        Look::Shown(texture, size) => {
                            // The middle of it, in a square.
                            let share = size / size.min_elem();
                            let uv = Rect::from_center_size(
                                egui::pos2(0.5, 0.5),
                                egui::vec2(1.0 / share.x, 1.0 / share.y),
                            );
                            egui::Image::new((texture, rect.size()))
                                .uv(uv)
                                .corner_radius(radius)
                                .paint_at(ui, rect);
                        }
                        Look::Missing | Look::Unasked => {
                            let icon = LineIcon::Warning;
                            paint_line_icon(
                                ui.painter(),
                                rect.center(),
                                20.0,
                                icon,
                                theme::WARNING,
                            );
                        }
                        Look::Waiting => {}
                    }
                    let id = field.with(("image", mark));
                    let focused = ui.memory(|memory| memory.has_focus(id));
                    if thumb.contains_pointer() || focused || pointed == Some(mark) {
                        lit = Some(mark);
                    }
                    let stroke = if lit == Some(mark) {
                        Stroke::new(2.0, theme::INFO)
                    } else {
                        Stroke::new(1.0, Color32::from_white_alpha(20))
                    };
                    ui.painter()
                        .rect_stroke(rect, radius, stroke, StrokeKind::Inside);
                    numbered::paint_number(ui, rect, index + 1);
                    let name = image.name.as_ref().map(|name| one_line(name, 60));
                    let name = name.map_or(String::new(), |name| format!(", {name}"));
                    let name = format!("Remove image {}{name}", index + 1);
                    if remove_button(ui, rect, id, &name, cx) {
                        gone = Some(mark);
                    }
                }
            })
        });
        ui.add_space(12.0);
        self.lit = lit;
        if let Some(mark) = gone {
            // Undoing brings both back.
            self.remove_image(ui, field, mark);
            self.wants_focus = true;
        }
    }

    fn show_field(
        &mut self,
        ui: &mut Ui,
        field: Id,
        most: f32,
        given: &Given<'_>,
        cx: &mut Cx<'_>,
    ) {
        let focused = cx.active && ui.memory(|memory| memory.has_focus(field));
        let before = self.text.len();
        let next = self.suggested(cx.conversation);
        if let Some(next) = next.as_ref().filter(|_| focused && !self.composing) {
            self.take_suggestion(ui, field, next, cx.folder);
        }
        if focused {
            self.take_keys(ui, field, given, cx);
        }
        // It may have been taken, or a letter come before it.
        let next = next.filter(|_| self.text.is_empty());
        let empty = "The conversation has ended";
        let hint = match cx.conversation.activity() {
            Activity::Ended(_) => empty.to_owned(),
            _ if self.to.is_some() => self.hint_to(),
            Activity::Working => "Write the next message".to_owned(),
            _ => format!("Message {}", given.agent),
        };
        let font = kit::font(15.0);
        let filter = EventFilter {
            tab: self.list.is_some() || next.is_some(),
            horizontal_arrows: true,
            vertical_arrows: true,
            escape: true,
        };
        let line = KeyboardShortcut::new(Modifiers::SHIFT, Key::Enter);
        let shown_hint = if next.is_some() { "" } else { &hint };
        let hint_text = egui::RichText::new(shown_hint)
            .font(font.clone())
            .color(HINT);
        // What was found at the last look, as the text may change in this one.
        let typed = self.list.clone();
        let shown = self.images.of(&self.text).count();
        let was = (shown > 0).then(|| self.text.clone());
        let (named, images, form) = (&self.named, &self.images, self.form);
        let apart = self.to.is_some();
        let conversation = cx.conversation;
        let accent = self.to.as_ref().map_or(theme::ACCENT, |to| to.color);
        let row = 23.0;
        let mut layouter = |ui: &Ui, text: &dyn egui::TextBuffer, width: f32| {
            let mut plain = TextFormat::simple(font.clone(), theme::TEXT_PRIMARY);
            plain.line_height = Some(row);
            let marks = images.measure(ui, text.as_str(), form, &plain);
            let command = command_in(text.as_str(), conversation).filter(|_| !apart);
            let mut job = lay_out_text(
                text.as_str(),
                (named, command),
                &marks,
                typed.as_ref(),
                plain,
            );
            job.wrap.max_width = width;
            ui.fonts_mut(|fonts| fonts.layout_job(job))
        };
        let output = egui::ScrollArea::vertical()
            .id_salt(field.with("scroll"))
            .auto_shrink([false, true])
            .max_height(most)
            .show(ui, |ui| {
                ui.visuals_mut().text_cursor.stroke = Stroke::new(2.0, accent);
                // The ground of lines of code reaches beside the text.
                let clip = ui.clip_rect().expand2(egui::vec2(BESIDE, 0.0));
                let wide = ui.painter().with_clip_rect(clip);
                let under = wide.add(Shape::Noop);
                let output = egui::TextEdit::multiline(&mut self.text)
                    .id(field)
                    .text_color(theme::TEXT_PRIMARY)
                    .layouter(&mut layouter)
                    .hint_text(hint_text)
                    .frame(egui::Frame::NONE)
                    .margin(Margin {
                        left: 0,
                        right: 6,
                        top: 0,
                        bottom: 0,
                    })
                    .desired_rows(1)
                    .desired_width(f32::INFINITY)
                    .return_key(line)
                    .event_filter(filter)
                    .show(ui);
                let text = self.text.as_str();
                let mut grounds = paint_code(ui, text, &output);
                grounds.extend(paint_named(ui, text, &self.named, &output));
                let (marks, places) = images.paint(ui, text, form, self.lit, &output);
                grounds.extend(marks);
                wide.set(under, Shape::Vec(grounds));
                (output, places)
            })
            .inner;
        let (output, places) = output;
        self.images.places = places;
        // A letter that came in this frame takes its place.
        let next = next.filter(|_| self.text.is_empty() && !self.composing);
        if let Some(next) = &next {
            let at = output.galley_pos + egui::vec2(3.0, row / 2.0);
            let room = ui.max_rect().right() - at.x - 44.0;
            let end = kit::text(ui, at, &one_line(next, 400), font.clone(), HINT, room);
            kit::key(ui, egui::pos2(end + 9.0, at.y), "Tab");
        }
        if let Some(was) = was.filter(|_| self.images.of(&self.text).count() < shown) {
            // One step back brings an image, however soon it went.
            remember(ui, field, &was);
        }
        cx.stop(field);
        self.give_words(ui);
        let response = &output.response.response;
        let written = self.written();
        let label = match &next {
            Some(next) => format!("{hint}. Tab writes: {next}"),
            None => hint,
        };
        response.widget_info(|| egui::WidgetInfo {
            label: Some(label.clone()),
            ..egui::WidgetInfo::text_edit(true, "", written.as_str(), "")
        });
        if response.changed() || self.text.len() != before {
            self.note = None;
        }
        if self.wants_focus && cx.active {
            self.wants_focus = false;
            response.request_focus();
        }
        let cursor = output.cursor_range.filter(|range| range.is_empty());
        let cursor = cursor.filter(|_| response.has_focus());
        self.find_word(cursor.map(|range| range.primary.index.0), cx);
    }

    /// What was copied or cut has the words for its images, not the characters
    /// that stand for them here.
    fn give_words(&mut self, ui: &Ui) {
        if self.images.is_empty() {
            return;
        }
        ui.output_mut(|output| {
            for command in &mut output.commands {
                let egui::OutputCommand::CopyText(text) = command else {
                    continue;
                };
                // Those that were cut are not in the text any more. Their
                // numbers are the ones that they had.
                let whole = format!("{}{text}", self.text);
                let words = self.images.written_among(text, &whole, self.form);
                if words != *text {
                    self.cut = Some((words.clone(), std::mem::replace(text, words)));
                }
            }
        });
    }

    /// Writes into the text what was put into the field from outside.
    fn insert(&mut self, ui: &Ui, field: Id, folder: &Path) {
        if self.inserts.is_empty() {
            return;
        }
        let state = egui::TextEdit::load_state(ui.ctx(), field);
        let count = self.text.chars().count();
        let range = state.as_ref().and_then(|state| state.cursor.char_range());
        let range = range.map_or(count..count, |range| {
            let range = range.as_sorted_char_range();
            range.start.0.min(count)..range.end.0.min(count)
        });
        let mut at = byte(&self.text, range.start)..byte(&self.text, range.end);
        self.note = None;
        let mut inserts = std::mem::take(&mut self.inserts).into_iter().peekable();
        while let Some(insert) = inserts.next() {
            let text = match insert {
                Insert::Text(text) => {
                    let text = text.replace("\r\n", "\n").replace('\r', "\n");
                    match &self.cut {
                        // What was cut here and is put back has its images.
                        Some((words, own))
                            if *words == text && !own.chars().any(|mark| self.is_shown(mark)) =>
                        {
                            own.clone()
                        }
                        _ => text,
                    }
                }
                Insert::Lines(mut text) => {
                    let (before, after) = (&self.text[..at.start], &self.text[at.end..]);
                    if !before.is_empty() && !before.ends_with('\n') {
                        text.insert(0, '\n');
                    }
                    if !after.is_empty() && !after.starts_with('\n') {
                        text.push('\n');
                    }
                    text
                }
                Insert::File(path) => {
                    let mut text = self.name(&path, folder);
                    let before = self.text[..at.start].chars().next_back();
                    if before.is_some_and(|letter| !letter.is_whitespace()) {
                        text.insert(0, ' ');
                    }
                    text.push(' ');
                    text
                }
                Insert::Image(image) => {
                    let mut text = String::new();
                    let before = self.text[..at.start].chars().next_back();
                    if before.is_some_and(|letter| !letter.is_whitespace()) {
                        text.push(' ');
                    }
                    text.push(self.images.add(image));
                    // Who goes on writing needs no space first.
                    let after = self.text[at.end..].chars().next();
                    if inserts.peek().is_none()
                        && after.is_none_or(|letter| !letter.is_whitespace())
                    {
                        text.push(' ');
                    }
                    text
                }
            };
            self.text.replace_range(at.clone(), &text);
            let end = at.start + text.len();
            at = end..end;
        }
        self.set_cursor(ui, field, at.start);
        self.wants_focus = true;
    }

    /// Whether `mark` stands for an image that the text has.
    fn is_shown(&self, mark: char) -> bool {
        self.images.of(&self.text).any(|(known, _)| known == mark)
    }

    /// The words that stand for a file in the text.
    fn name(&mut self, path: &Path, folder: &Path) -> String {
        let whole = folder.join(path);
        let shown = whole.strip_prefix(folder).unwrap_or(&whole);
        let ends = path.as_os_str().to_string_lossy().ends_with(['/', '\\']);
        let mut token = format!("@{}", super::escape::readable(&shown.to_string_lossy()));
        if ends && !token.ends_with('/') {
            token.push('/');
        }
        if self.named.iter().all(|known| known.token != token) {
            self.named.push(Named {
                token: token.clone(),
                path: whole,
                folder: ends,
            });
        }
        token
    }

    fn set_cursor(&self, ui: &Ui, field: Id, at: usize) {
        let mut state = egui::TextEdit::load_state(ui.ctx(), field).unwrap_or_default();
        let index = self.text[..at].chars().count();
        let range = CCursorRange::one(CCursor::new(index));
        state.cursor.set_char_range(Some(range));
        egui::TextEdit::store_state(ui.ctx(), field, state);
    }

    /// What the agent thinks that the user may want to write into the empty
    /// field.
    fn suggested(&self, conversation: &Conversation) -> Option<String> {
        let free = self.to.is_none()
            && self.text.is_empty()
            && matches!(conversation.activity(), Activity::Idle(_))
            && !conversation.is_working()
            && conversation.queue().is_empty()
            && conversation.requests().is_empty();
        let next = conversation.suggestion().filter(|_| free)?;
        Some(super::escape::readable(next.trim()))
    }

    /// Writes it into the field, where it can be changed before it is sent.
    fn take_suggestion(&mut self, ui: &mut Ui, field: Id, next: &str, folder: &Path) {
        let key = |modifiers, key| ui.input_mut(|input| input.consume_key(modifiers, key));
        if key(Modifiers::SHIFT, Key::Tab) {
            // The field holds this one too.
            ui.memory_mut(|memory| memory.move_focus(egui::FocusDirection::Previous));
        } else if key(Modifiers::NONE, Key::Tab) || key(Modifiers::NONE, Key::ArrowRight) {
            self.insert_text(next);
            self.insert(ui, field, folder);
        }
        drop_tabs(ui);
    }

    /// The code around the cursor.
    fn code_at(&self, cursor: usize) -> Option<Code> {
        let mut found = code::find(&self.text).into_iter();
        found.find(|code| {
            code.has_line_at(cursor) || code.whole.start < cursor && cursor < code.whole.end
        })
    }

    /// Whether the cursor is in lines of code, where Enter begins another.
    fn is_in_lines(&self, ui: &Ui, field: Id) -> bool {
        let state = egui::TextEdit::load_state(ui.ctx(), field);
        let range = state.and_then(|state| state.cursor.char_range());
        range.is_some_and(|range| {
            let at = byte(&self.text, range.primary.index.0);
            self.code_at(at).is_some_and(|code| code.has_line_at(at))
        })
    }

    fn take_keys(&mut self, ui: &mut Ui, field: Id, given: &Given<'_>, cx: &mut Cx<'_>) {
        let composed = self.follow_input_method(ui);
        self.take_clipboard_keys(ui, cx);
        if self.list.is_some() && !composed {
            let found = self.find(given, cx.conversation);
            let key = |key| ui.input_mut(|input| input.consume_key(Modifiers::NONE, key));
            if key(Key::Escape) {
                self.closed = self.list.take();
                return;
            }
            let count = found.len();
            if count > 0 {
                self.row = self.row.min(count - 1);
                if key(Key::ArrowDown) {
                    self.row = (self.row + 1) % count;
                }
                if key(Key::ArrowUp) {
                    self.row = (self.row + count - 1) % count;
                }
                let row = &found[self.row];
                // Nothing is left to complete: Enter sends it, as in the
                // agent's own interface.
                let whole = row.path.is_none() && row.name() == self.text.trim_end();
                if (!whole && key(Key::Enter)) || key(Key::Tab) {
                    self.pick(ui, field, row, cx);
                    return;
                }
            } else {
                // It completes, and has nothing to.
                key(Key::Tab);
            }
            drop_tabs(ui);
        }
        // Enter that ends a composition is the input method's.
        if composed {
            return;
        }
        let in_lines = self.is_in_lines(ui, field);
        let enter = ui.input_mut(|input| {
            let mut sent = false;
            input.events.retain_mut(|event| {
                let egui::Event::Key {
                    key: Key::Enter,
                    pressed: true,
                    repeat,
                    modifiers,
                    ..
                } = event
                else {
                    return true;
                };
                if modifiers.shift || modifiers.alt {
                    return true;
                }
                if in_lines && !(modifiers.command || modifiers.ctrl) {
                    // As the field knows it.
                    *modifiers = Modifiers::SHIFT;
                    return true;
                }
                sent |= !*repeat;
                false
            });
            sent
        });
        if enter {
            self.send(cx);
        }
    }

    /// Returns whether an input method had a part in this frame.
    fn follow_input_method(&mut self, ui: &Ui) -> bool {
        let mut any = self.composing;
        ui.input(|input| {
            for event in &input.events {
                match event {
                    egui::Event::Ime(egui::ImeEvent::Preedit { text, .. }) => {
                        any = true;
                        self.composing = !text.is_empty();
                    }
                    egui::Event::Ime(_) => {
                        any = true;
                        self.composing = false;
                    }
                    _ => {}
                }
            }
        });
        any
    }

    /// The field knows no clipboard: the tab looks for an image first.
    fn take_clipboard_keys(&self, ui: &mut Ui, cx: &mut Cx<'_>) {
        let mut paste = false;
        ui.input_mut(|input| {
            // One that the window made of the chord, without text when the
            // clipboard has only an image.
            input.events.retain(|event| {
                let pasted = matches!(event, egui::Event::Paste(_));
                paste |= pasted;
                !pasted
            });
            for event in &mut input.events {
                let egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } = event
                else {
                    continue;
                };
                if modifiers.alt || !(modifiers.command || modifiers.ctrl) {
                    continue;
                }
                match key {
                    Key::V => {
                        paste = true;
                        // Nothing is left of it for the field.
                        *event = egui::Event::PointerGone;
                    }
                    Key::C if !modifiers.shift && modifiers.command => *event = egui::Event::Copy,
                    Key::X if !modifiers.shift && modifiers.command => *event = egui::Event::Cut,
                    _ => {}
                }
            }
            if paste {
                input
                    .events
                    .retain(|event| *event != egui::Event::PointerGone);
            }
        });
        if paste {
            cx.intents.push(ChatIntent::Paste);
        }
    }

    /// Looks for a word at the cursor that opens a list.
    fn find_word(&mut self, cursor: Option<usize>, cx: &mut Cx<'_>) {
        let word = cursor.and_then(|cursor| {
            let at = byte(&self.text, cursor);
            if self.code_at(at).is_some() {
                return None;
            }
            let before = &self.text[..at];
            let start = before.rfind(char::is_whitespace).map_or(0, |space| {
                space + before[space..].chars().next().map_or(1, char::len_utf8)
            });
            let word = &before[start..];
            // Commands are for the main agent.
            let commands = self.to.is_none();
            let kind = if commands && start == 0 && word.starts_with('/') {
                Kind::Command
            } else if word.starts_with('@') {
                Kind::File
            } else {
                return None;
            };
            let at = start..at;
            Some(Word { kind, at })
        });
        // One that was closed stays closed while the same word goes on.
        let same = |known: &Option<Word>, word: &Word| {
            let known = known.as_ref();
            known.is_some_and(|known| known.kind == word.kind && known.at.start == word.at.start)
        };
        let word = match word {
            None => {
                self.closed = None;
                None
            }
            Some(word) if same(&self.closed, &word) => None,
            // What was chosen from the list needs none.
            Some(word) if self.is_named(&word) => None,
            Some(word) => Some(word),
        };
        if word != self.list {
            self.row = 0;
        }
        self.list = word;
        match &self.list {
            Some(word) if word.kind == Kind::File => {
                let query = self.text[word.at.start + 1..word.at.end].to_owned();
                if self.asked.as_ref() != Some(&query) {
                    cx.intents.push(ChatIntent::FindFiles(query.clone()));
                    self.asked = Some(query);
                }
            }
            _ => self.asked = None,
        }
    }

    fn is_named(&self, word: &Word) -> bool {
        let text = &self.text[word.at.clone()];
        word.kind == Kind::File && self.named.iter().any(|known| known.token == text)
    }

    /// What the open list shows.
    fn find(&self, given: &Given<'_>, conversation: &Conversation) -> Vec<Found> {
        let Some(word) = &self.list else {
            return Vec::new();
        };
        let query = self.text[word.at.start + 1..word.at.end].to_lowercase();
        if word.kind == Kind::File {
            let files = given.files.iter().take(MOST_FOUND);
            return files
                .map(|path| {
                    let whole = path.to_string_lossy();
                    let trimmed = whole.trim_end_matches(['/', '\\']);
                    let split = trimmed.rfind(['/', '\\']).map_or(0, |at| at + 1);
                    let label = one_line(&whole[split..], 160);
                    Found {
                        group: Group::Files,
                        typed: typed_part(&label, &query),
                        label,
                        details: one_line(&whole[..split], 200),
                        path: Some(path.clone()),
                    }
                })
                .collect();
        }
        let own = conversation.own_commands().filter_map(|own| {
            // Under another of its names only when that is what was typed.
            let names = std::iter::once(&own.name).chain(own.aliases);
            let name = names.copied().find(|name| name.starts_with(&query))?;
            let hint = if own.takes_name { " [name]" } else { "" };
            let label = format!("/{name}{hint}");
            Some(Found {
                group: Group::Commands,
                typed: 0..query.len() + 1,
                label,
                details: own_details(conversation, own.function).to_owned(),
                path: None,
            })
        });
        let mut all: Vec<Found> = own.collect();
        let is_own = |name: &str| {
            let mut own = conversation.own_commands();
            own.any(|own| own.name == name || own.aliases.contains(&name))
        };
        let mut found: Vec<((bool, usize), &made_chat::Command, &str)> = Vec::new();
        for command in conversation.commands() {
            let name = command.name.trim_start_matches('/');
            if is_own(name) {
                continue;
            }
            let lower = name.to_lowercase();
            let matched = lower.find(&query).map(|at| (name, at)).or_else(|| {
                command.aliases.iter().find_map(|alias| {
                    let alias = alias.trim_start_matches('/');
                    alias.to_lowercase().find(&query).map(|at| (alias, at))
                })
            });
            let Some((name, at)) = matched else {
                continue;
            };
            let skill = command.kind == CommandKind::Skill;
            found.push(((skill, at.min(1)), command, name));
        }
        found.sort_by_key(|(rank, ..)| *rank);
        let found = found.into_iter().take(MOST_FOUND);
        all.extend(found.map(|(_, command, name)| {
            let hint = command.hint.as_ref().map_or("", |hint| hint.as_str());
            let label = one_line(format!("/{name} {hint}").trim_end(), 120);
            let mut typed = typed_part(&label, &query);
            if typed.start <= 1 {
                // With the mark that opened the list.
                typed.start = 0;
                typed.end = typed.end.max(1);
            }
            Found {
                group: match command.kind {
                    CommandKind::Command => Group::Commands,
                    CommandKind::Skill => Group::Skills,
                },
                label,
                typed,
                details: one_line(&command.description, 300),
                path: None,
            }
        }));
        all
    }

    fn pick(&mut self, ui: &Ui, field: Id, found: &Found, cx: &mut Cx<'_>) {
        let Some(word) = self.list.take() else { return };
        self.row = 0;
        let mut text = match &found.path {
            Some(path) => {
                let takes = cx.conversation.capabilities().images.is_some();
                // The agent reads one of its own server by the name.
                if takes && is_image(path) && cx.files.local() {
                    // It goes as an image, not as a name.
                    self.text.replace_range(word.at.clone(), "");
                    self.set_cursor(ui, field, word.at.start);
                    let path = cx.folder.join(path);
                    cx.intents.push(ChatIntent::AttachFiles(vec![path]));
                    return;
                }
                self.name(path, cx.folder)
            }
            None => found.name().to_owned(),
        };
        if !self.text[word.at.end..].starts_with(' ') {
            text.push(' ');
        }
        self.text.replace_range(word.at.clone(), &text);
        self.set_cursor(ui, field, word.at.start + text.len());
    }

    /// Whether there is something to send, and the agent may take it.
    fn can_send(&self, conversation: &Conversation) -> bool {
        let any = !self.text.trim().is_empty();
        let takes = self.to.as_ref().is_none_or(|to| to.takes);
        any && takes && !matches!(conversation.activity(), Activity::Ended(_))
    }

    fn send(&mut self, cx: &mut Cx<'_>) {
        if !self.can_send(cx.conversation) {
            return;
        }
        // What comes of it shows where the list is.
        if self.list.is_some() {
            self.closed = self.list.take();
        }
        // It stays written until it can go. The line above says why.
        if cx.away.is_some() {
            return;
        }
        if let Some(to) = &self.to {
            let task = to.task.clone();
            let prompt = self.prompt(cx.conversation);
            self.clear();
            cx.intents.push(ChatIntent::SendTask { task, prompt });
            return;
        }
        match cx.conversation.typed(&self.written()) {
            Typed::Own {
                function: Function::Servers,
                ..
            } => {
                self.clear();
                if cx.conversation.servers().is_some() {
                    self.servers.open();
                } else {
                    self.note = Some("The agent has not told its MCP servers.".to_owned());
                }
                return;
            }
            Typed::Own { function, name } => {
                if may_change(cx.conversation) {
                    self.clear();
                    cx.wants = Some(Wants::Own(function, name));
                } else {
                    self.note = Some("This works when the agent has finished.".to_owned());
                }
                return;
            }
            Typed::OnlyThere => {
                let typed = self.written().trim().to_owned();
                cx.wants = Some(Wants::OnlyThere(typed));
                return;
            }
            Typed::Message => {}
        }
        let prompt = self.prompt(cx.conversation);
        self.clear();
        cx.intents.push(ChatIntent::Send(prompt));
    }

    /// The message as it is in the field.
    fn prompt(&mut self, conversation: &Conversation) -> Prompt {
        // It goes exactly as it was written, unless it names a command.
        let written = self.written();
        let mut text = written.as_str();
        let mut command = None;
        if let (Some(rest), None) = (text.strip_prefix('/'), &self.to) {
            let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
            let typed = &rest[..end];
            if let Some(known) = known_command(typed, conversation) {
                command = Some(known.id.clone());
                text = rest[end..].trim_start();
            }
        }
        let mentions = mentions(text, &self.named);
        Prompt {
            text: text.into(),
            command,
            mentions,
            images: self.images.take(&self.text),
        }
    }

    fn show_controls(&mut self, ui: &mut Ui, field: Id, given: &Given<'_>, cx: &mut Cx<'_>) {
        let apart = self.to.is_some();
        let working = match &self.to {
            Some(to) => to.can_stop,
            None => *cx.conversation.activity() == Activity::Working,
        };
        let written = self.can_send(cx.conversation);
        let can_send = written && cx.away.is_none();
        // While there is nothing to send, stopping is all there is to do.
        let sends = written || !working;
        let count = f32::from(u8::from(working) + u8::from(sends));
        let width = ui.available_width();
        let context = cx
            .conversation
            .context()
            .filter(|context| context.total > 0 && !apart);
        let usage = cx
            .conversation
            .provider_usage()
            .filter(|told| !apart && usage::available(told));
        let compact = usage.is_some() && given.viewport.width() <= 360.0;
        let context_width = if usage.is_some() {
            usage::TARGET
        } else {
            BUTTON
        };
        let room = context.map_or(0.0, |_| context_width) + usage.map_or(0.0, |_| usage::TARGET);
        let right = count * (BUTTON + 6.0) + room;
        let top = ui.cursor().top();
        let start = ui.max_rect().left();
        let place = Rect::from_min_size(
            egui::pos2(start, top + 1.0),
            egui::vec2(width - right, CONTROL),
        );
        let layout = egui::Layout::left_to_right(egui::Align::Center).with_main_wrap(true);
        let mut left = ui.new_child(egui::UiBuilder::new().max_rect(place).layout(layout));
        left.spacing_mut().item_spacing = egui::vec2(2.0, 2.0);
        let (attach, _) = left.allocate_exact_size(egui::Vec2::splat(CONTROL), Sense::hover());
        let id = field.with("attach");
        if icon_button(&left, attach, id, LineIcon::Plus, "Add images or files", cx) {
            self.inserts.push(Insert::Text(self.opening(&left, field)));
            self.closed = None;
        }
        if !apart {
            let after = servers::width(&left, cx);
            self.options.show(&mut left, field, after, compact, cx);
            self.servers.show(&mut left, field, given.agent, cx);
        }
        let height = (left.min_rect().height() + 2.0).max(BUTTON);
        ui.allocate_space(egui::vec2(width, height));
        let mut edge = start + width;
        let action_top = if compact { top } else { top + height - BUTTON };
        let mut place = |wide: f32, gap: f32| {
            let left = edge - wide;
            let at = egui::pos2(left, action_top);
            edge = left - gap;
            Rect::from_min_size(at, egui::vec2(wide, BUTTON))
        };
        if sends {
            let name = match (&self.to, cx.away) {
                (_, Some(away)) => away.to_owned(),
                (Some(to), None) => format!("Send to {}", to.name),
                (None, None) if working => "Send when the answer ends".to_owned(),
                (None, None) => "Send".to_owned(),
            };
            let color = self.to.as_ref().map(|to| to.color);
            let look = Square::Send(color);
            let rect = place(BUTTON, 6.0);
            if square_button(ui, rect, field.with("send"), &name, can_send, look, cx) {
                self.send(cx);
                self.wants_focus = true;
            }
        }
        if working {
            let id = field.with("stop");
            let (name, enabled) = match (cx.away, &self.to) {
                (Some(away), _) => (away.to_owned(), false),
                (None, Some(to)) => (format!("Stop {}", to.name), true),
                (None, None) => ("Stop the answer".to_owned(), true),
            };
            if square_button(ui, place(BUTTON, 6.0), id, &name, enabled, Square::Stop, cx) {
                let intent = match &self.to {
                    Some(to) => ChatIntent::StopTask(to.task.clone()),
                    None => ChatIntent::Stop,
                };
                cx.intents.push(intent);
            }
        }
        let quota = usage.map(|_| place(usage::TARGET, 0.0));
        if let Some(context) = context {
            show_context(
                ui,
                place(context_width, 0.0),
                field.with("context"),
                context,
                &mut self.meters,
                cx,
            );
        }
        if let (Some(usage), Some(rect)) = (usage, quota) {
            let id = field.with("usage");
            usage::show(ui, rect, given.viewport, id, usage, &mut self.meters, cx);
        }
    }

    /// What opens the list of files at the cursor.
    fn opening(&self, ui: &Ui, field: Id) -> String {
        let state = egui::TextEdit::load_state(ui.ctx(), field);
        let range = state.and_then(|state| state.cursor.char_range());
        let start = range.map_or(self.text.chars().count(), |range| {
            range.as_sorted_char_range().start.0
        });
        let at = byte(&self.text, start);
        let before = self.text[..at].chars().next_back();
        if before.is_none_or(char::is_whitespace) {
            "@".to_owned()
        } else {
            " @".to_owned()
        }
    }

    fn show_list(
        &mut self,
        ui: &mut Ui,
        anchor: Rect,
        field: Id,
        given: &Given<'_>,
        cx: &mut Cx<'_>,
    ) {
        let Some(word) = &self.list else {
            return;
        };
        let kind = word.kind;
        let found = self.find(given, cx.conversation);
        let waiting = kind == Kind::File && self.asked.as_deref() != Some(given.files_for);
        let empty = match kind {
            _ if waiting => "Searching…",
            Kind::File => "No file matches",
            Kind::Command
                if cx.conversation.commands().is_empty()
                    && cx.conversation.own_commands().next().is_none() =>
            {
                "No commands"
            }
            Kind::Command => "No command matches",
        };
        self.row = self.row.min(found.len().saturating_sub(1));
        // The controls of the tab in the corner stay free.
        let above = anchor.top() - cx.corner - 12.0;
        let rows = list_height(&found).clamp(40.0, LIST);
        let rows = rows.min((above - 12.0 - LIST_FOOT).max(40.0));
        let height = rows + 12.0 + LIST_FOOT;
        let rect = Rect::from_min_size(
            egui::pos2(anchor.left(), anchor.top() - height - 8.0),
            egui::vec2(anchor.width(), height),
        );
        let mut picked = None;
        egui::Area::new(field.with("list"))
            .order(egui::Order::Foreground)
            .fixed_pos(rect.min)
            .constrain(false)
            .show(ui.ctx(), |ui| {
                ui.set_clip_rect(rect.expand(60.0));
                kit::paint_menu(ui.painter(), rect);
                let inner = rect.shrink(6.0);
                let foot = inner.bottom() - LIST_FOOT + 4.0;
                let line = Stroke::new(1.0, kit::LINE);
                ui.painter().hline(inner.x_range(), foot, line);
                let at = egui::pos2(inner.left() + 10.0, foot + 18.0);
                let hints = [("↑↓", "move"), ("Tab", "choose"), ("Esc", "close")];
                kit::keys(ui, at, &hints, 14.0);
                let inner = inner.with_max_y(inner.top() + rows);
                if found.is_empty() {
                    let at = inner.left_center() + egui::vec2(10.0, 0.0);
                    let color = theme::TEXT_TERTIARY;
                    kit::text(ui, at, empty, kit::font(13.0), color, inner.width());
                    return;
                }
                let mut place = ui.new_child(egui::UiBuilder::new().max_rect(inner));
                let row = self.row;
                let place = &mut place;
                place.spacing_mut().item_spacing = egui::vec2(0.0, 2.0);
                place.spacing_mut().scroll.kinetic.rubber_band = false;
                egui::ScrollArea::vertical()
                    .id_salt("rows")
                    .auto_shrink([false, false])
                    .show(place, |ui| {
                        let mut group = None;
                        for (index, item) in found.iter().enumerate() {
                            if let Some(head) =
                                item.group.head().filter(|_| group != Some(item.group))
                            {
                                show_group(ui, head);
                            }
                            group = Some(item.group);
                            let id = field.with(("found", index));
                            if show_found(ui, id, item, index == row) {
                                picked = Some(index);
                            }
                        }
                    });
            });
        if let Some(index) = picked {
            self.pick(ui, field, &found[index], cx);
            self.wants_focus = true;
            ui.ctx().request_repaint();
        }
    }
}

fn show_group(ui: &mut Ui, words: &str) {
    let size = egui::vec2(ui.available_width(), GROUP - 2.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let at = egui::pos2(rect.left() + 10.0, rect.center().y + 1.0);
    let color = theme::TEXT_TERTIARY;
    kit::text(ui, at, words, kit::font(12.0), color, rect.width());
}

/// One row of a list. The keyboard stays in the field, which moves the mark.
fn show_found(ui: &mut Ui, id: Id, found: &Found, marked: bool) -> bool {
    let size = egui::vec2(ui.available_width(), found.group.row());
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let response = ui.interact(rect, id, Sense::CLICK);
    let name = format!("{} {}", found.label, found.details);
    let role = egui::Role::MenuItem;
    response.widget_info(|| egui::WidgetInfo::selected(role, true, marked, &name));
    let radius = CornerRadius::same(9);
    if marked {
        ui.painter().rect_filled(rect, radius, kit::MARKED);
        let scrolled = ui.data(|data| data.get_temp::<Id>(Id::unique("made-chat-marked")));
        if scrolled != Some(id) {
            let none = egui::style::ScrollAnimation::none();
            ui.scroll_to_rect_animation(rect, None, none);
            ui.data_mut(|data| data.insert_temp(Id::unique("made-chat-marked"), id));
        }
    } else if response.hovered() {
        ui.painter()
            .rect_filled(rect, radius, kit::MARKED.gamma_multiply(0.5));
    }
    if !ui.is_rect_visible(rect) {
        return response.clicked();
    }
    let center = rect.center().y;
    let left = rect.left() + 10.0;
    let color = theme::TEXT_TERTIARY;
    let label = |font: egui::FontId, strong: egui::FontId, room: f32| {
        let mut job = egui::text::LayoutJob::default();
        let primary = TextFormat::simple(font, theme::TEXT_PRIMARY);
        let typed = TextFormat::simple(strong, theme::ACCENT);
        let (start, end) = (found.typed.start, found.typed.end);
        for (part, format) in [
            (0..start, &primary),
            (start..end, &typed),
            (end..found.label.len(), &primary),
        ] {
            job.append(&found.label[part], 0.0, format.clone());
        }
        job.wrap = egui::text::TextWrapping::truncate_at_width(room);
        ui.painter().layout_job(job)
    };
    if found.group == Group::Files {
        let icon = egui::pos2(left + 9.0, center);
        kit::file_icon(ui, icon, 18.0, &found.label);
        let left = left + 28.0;
        let room = rect.right() - 10.0 - left;
        let galley = label(kit::font(14.0), kit::bold(14.0), room);
        let end = left + galley.size().x;
        let at = egui::pos2(left, center - galley.size().y / 2.0);
        ui.painter().galley(at, galley, theme::TEXT_PRIMARY);
        let at = egui::pos2(end + 10.0, center);
        let room = rect.right() - 10.0 - at.x;
        kit::text(ui, at, &found.details, kit::font(12.5), color, room);
        return response.clicked();
    }
    let (icon, tone) = match found.group {
        Group::Skills => (LineIcon::Spark, theme::VIOLET),
        _ => (LineIcon::Slash, theme::INFO),
    };
    let place = Rect::from_center_size(egui::pos2(left + 14.0, center), egui::Vec2::splat(28.0));
    kit::tile(ui, place, icon, tone);
    let left = left + 39.0;
    let room = rect.right() - 10.0 - left;
    let galley = label(kit::mono(13.0), kit::mono(13.0), room);
    let mut first = center;
    if !found.details.is_empty() {
        first -= 9.5;
        let at = egui::pos2(left, center + 9.5);
        kit::text(ui, at, &found.details, kit::font(12.5), color, room);
    }
    let at = egui::pos2(left, first - galley.size().y / 2.0);
    ui.painter().galley(at, galley, theme::TEXT_PRIMARY);
    response.clicked()
}

/// Where `query`, in small letters, stands in `label`.
pub(super) fn typed_part(label: &str, query: &str) -> Range<usize> {
    let lower = label.to_lowercase();
    // The places are those of the label only while no letter changed its size.
    let same = lower.len() == label.len();
    let at = lower.find(query).filter(|_| same && !query.is_empty());
    let range = at.map_or(0..0, |at| at..at + query.len());
    if label.is_char_boundary(range.start) && label.is_char_boundary(range.end) {
        range
    } else {
        0..0
    }
}

/// The files that `text` names, in order.
fn mentions(text: &str, named: &[Named]) -> Vec<Mention> {
    let mut mentions = Vec::new();
    for named in named {
        for (at, _) in text.match_indices(&named.token) {
            let end = at + named.token.len();
            let before = text[..at].chars().next_back();
            let after = text[end..].chars().next();
            let apart = before.is_none_or(char::is_whitespace)
                && after.is_none_or(|letter| !letter.is_alphanumeric() && letter != '/');
            if apart {
                mentions.push(Mention {
                    path: named.path.clone().into(),
                    folder: named.folder,
                    at: at..end,
                });
            }
        }
    }
    mentions.sort_by_key(|mention| (mention.at.start, std::cmp::Reverse(mention.at.end)));
    // The longest name counts where one begins another.
    mentions.dedup_by(|later, earlier| later.at.start < earlier.at.end);
    mentions
}

/// The field holds the key while it completes something, also with others that
/// mean nothing here: no tab goes into the text.
fn drop_tabs(ui: &mut Ui) {
    ui.input_mut(|input| {
        let is_tab = |event: &egui::Event| matches!(event, egui::Event::Key { key: Key::Tab, .. });
        input.events.retain(|event| !is_tab(event));
    });
}

/// How far the ground of lines of code reaches beside the text.
const BESIDE: f32 = 8.0;

/// The command or skill of the agent that is typed as `name`.
fn known_command<'a>(name: &str, conversation: &'a Conversation) -> Option<&'a made_chat::Command> {
    let is_name = |text: &made_chat::Text| text.trim_start_matches('/') == name;
    let mut commands = conversation.commands().iter();
    let known = commands.find(|known| is_name(&known.name));
    known.or_else(|| {
        let mut commands = conversation.commands().iter();
        commands.find(|known| known.aliases.iter().any(is_name))
    })
}

/// How far the command or skill reaches that `text` begins with.
fn command_in(text: &str, conversation: &Conversation) -> Option<usize> {
    let rest = text.strip_prefix('/')?;
    let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
    let name = &rest[..end];
    let mut own = conversation.own_commands();
    let is_own = own.any(|own| own.name == name || own.aliases.contains(&name));
    (is_own || known_command(name, conversation).is_some()).then_some(end + 1)
}

/// The name of a command that is typed, beside its mark in the accent color.
const COMMAND: Color32 = Color32::from_rgb(0xB9, 0xE8, 0xCA);

/// The text of the field with the command that it begins with, the files that
/// it names and the word that a list is open for, in their color, and with its
/// code.
fn lay_out_text(
    text: &str,
    (named, command): (&[Named], Option<usize>),
    marks: &Marks,
    typed: Option<&Word>,
    plain: TextFormat,
) -> egui::text::LayoutJob {
    let mut file = plain.clone();
    file.color = theme::INFO;
    // The icon of the file stands there.
    let mut sign = plain.clone();
    sign.color = Color32::TRANSPARENT;
    let mut signs = plain.clone();
    signs.font_id = kit::mono(13.0);
    signs.color = theme::TEXT_TERTIARY;
    let mut inside = signs.clone();
    inside.color = theme::TEXT_PRIMARY;
    let codes = code::find(text);
    let append = |job: &mut egui::text::LayoutJob, range: Range<usize>, mut leading: f32| {
        let mut at = range.start;
        let parts = codes.iter().flat_map(|code| {
            [
                (code.whole.start, &plain),
                (code.inner.start, &signs),
                (code.inner.end, &inside),
                (code.whole.end, &signs),
            ]
        });
        for (end, format) in parts.chain([(range.end, &plain)]) {
            let end = end.min(range.end);
            if end > at {
                marks.append(job, &text[at..end], leading, format);
                leading = 0.0;
                at = end;
            }
        }
        if range.is_empty() {
            marks.append(job, "", leading, &plain);
        }
    };
    let mut job = egui::text::LayoutJob::default();
    let mut at = 0;
    if let Some(end) = command {
        let mut mark = plain.clone();
        mark.color = theme::ACCENT;
        let mut name = plain.clone();
        name.color = COMMAND;
        job.append(&text[..1], 0.0, mark);
        job.append(&text[1..end], 0.0, name);
        at = end;
    }
    let begin = at;
    for mention in mentions(text, named) {
        let range = mention.at;
        append(&mut job, at..range.start, 0.0);
        job.append(&text[range.start..range.start + 1], 4.0, sign.clone());
        job.append(&text[range.start + 1..range.end], 7.0, file.clone());
        at = range.end;
    }
    let after = if at > begin { AFTER_FILE } else { 0.0 };
    let word = typed.filter(|word| word.kind == Kind::File && word.at.start >= at);
    let word = word.and_then(|word| {
        let end = text[word.at.start.min(text.len())..].find(char::is_whitespace);
        let end = end.map_or(text.len(), |end| word.at.start + end);
        let word = text.get(word.at.start..end)?;
        word.starts_with('@').then_some(end - word.len()..end)
    });
    match word {
        Some(word) => {
            append(&mut job, at..word.start, after);
            job.append(&text[word.clone()], 0.0, file);
            append(&mut job, word.end..text.len(), 0.0);
        }
        None => append(&mut job, at..text.len(), after),
    }
    job
}

/// Room between the name of a file and what follows it.
const AFTER_FILE: f32 = 7.0;

/// The grounds of the code in the text.
fn paint_code(ui: &Ui, text: &str, output: &egui::text_edit::TextEditOutput) -> Vec<Shape> {
    let codes = code::find(text);
    let mut grounds = Vec::new();
    if codes.is_empty() {
        return grounds;
    }
    let moved = output.galley_pos.to_vec2();
    let clip = ui.clip_rect();
    let line = Stroke::new(1.0, kit::LINE);
    // Everything is in order, so one way through the text is enough.
    let (mut gone, mut count) = (0, 0);
    let mut letters = |at: usize| {
        count += text[gone..at].chars().count();
        gone = at;
        count
    };
    let mut rows = Vec::with_capacity(output.galley.rows.len());
    let mut first = 0;
    for row in &output.galley.rows {
        rows.push((first, row));
        first += row.glyphs.len() + usize::from(row.ends_with_newline);
    }
    let mut from = 0;
    for code in codes {
        // The line that begins a block may have words before its backticks.
        let block = code.block.is_some();
        let before = text[..code.whole.start].rsplit('\n').next();
        let alone = before.is_none_or(|words| words.trim().is_empty());
        if block && !alone && !text[..code.inner.start].ends_with('\n') {
            // It has no line of its own yet.
            continue;
        }
        let begins = if block && !alone {
            code.inner.start
        } else {
            code.whole.start
        };
        let (start, end) = (letters(begins), letters(code.whole.end));
        from += rows[from..].partition_point(|(first, _)| *first <= start);
        from = from.saturating_sub(1);
        let mut to = from + rows[from..].partition_point(|(first, _)| *first <= end);
        if !block && to > from + 1 && rows[to - 1].0 == end {
            // It ends where that row begins.
            to -= 1;
        }
        let part = &rows[from..to.max(from + 1)];
        if block {
            let place = |row: &(usize, &egui::epaint::text::PlacedRow)| row.1.rect();
            let (top, bottom) = (place(&part[0]).top(), place(&part[part.len() - 1]).bottom());
            let ground = Rect::from_min_max(
                egui::pos2(output.galley_pos.x - BESIDE, top + moved.y),
                egui::pos2(ui.max_rect().right(), bottom + moved.y),
            );
            if ground.intersects(clip) {
                let radius = CornerRadius::same(8);
                let kind = StrokeKind::Inside;
                let shape = egui::epaint::RectShape::new(ground, radius, kit::CODE, line, kind);
                grounds.push(shape.into());
            }
            continue;
        }
        for (first, row) in part {
            let place = row.rect().translate(moved);
            if !place.intersects(clip) {
                continue;
            }
            let x = |letter: usize| {
                let glyph = row.glyphs.get(letter.saturating_sub(*first));
                glyph.map_or(place.right(), |glyph| place.left() + glyph.pos.x)
            };
            let ground = Rect::from_min_max(
                egui::pos2(x(start) - 1.0, place.top() + 1.5),
                egui::pos2(x(end) + 1.0, place.bottom() - 1.5),
            );
            grounds.push(Shape::rect_filled(ground, CornerRadius::same(5), kit::CODE));
        }
    }
    grounds
}

/// Puts the files that the text names on a ground of their own, with their
/// icons.
fn paint_named(
    ui: &Ui,
    text: &str,
    named: &[Named],
    output: &egui::text_edit::TextEditOutput,
) -> Vec<Shape> {
    let mut grounds = Vec::new();
    let galley = &output.galley;
    let place = |at: usize| {
        let cursor = CCursor::new(text[..at].chars().count());
        galley.pos_from_cursor(cursor)
    };
    for mention in mentions(text, named) {
        let (from, to) = (place(mention.at.start), place(mention.at.end));
        for row in &galley.rows {
            let row = row.rect();
            if row.bottom() < from.top() + 1.0 || row.top() > to.bottom() - 1.0 {
                continue;
            }
            let first = row.top() < from.top() + 1.0;
            let last = row.bottom() > to.bottom() - 1.0;
            let left = if first { from.left() + 3.0 } else { row.left() };
            // What follows the name keeps away from it.
            let end = if mention.at.end < text.len() {
                to.left() - AFTER_FILE
            } else {
                to.left()
            };
            let right = if last { end + 5.0 } else { row.right() };
            let ground = Rect::from_min_max(
                egui::pos2(left - 3.0, row.top() + 0.5),
                egui::pos2(right, row.bottom() - 0.5),
            );
            grounds.push(Shape::rect_filled(
                ground.translate(output.galley_pos.to_vec2()),
                CornerRadius::same(6),
                theme::INFO.gamma_multiply(0.13),
            ));
        }
        let at = output.galley_pos + egui::vec2(from.left() + 11.0, from.center().y);
        let path = &text[mention.at.start + 1..mention.at.end];
        kit::file_icon(ui, at, 14.0, path);
    }
    grounds
}

/// Keeps `text` as a step that undoing goes back to.
fn remember(ui: &Ui, field: Id, text: &str) {
    let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), field) else {
        return;
    };
    let end = CCursorRange::one(CCursor::new(text.chars().count()));
    let cursor = state.cursor.char_range().unwrap_or(end);
    let mut undoer = state.undoer();
    undoer.add_undo(&(cursor, text.to_owned()));
    state.set_undoer(undoer);
    egui::TextEdit::store_state(ui.ctx(), field, state);
}

fn with_command(command: Option<String>, text: &str) -> String {
    match command {
        Some(command) => format!("/{command} {text}"),
        None => text.to_owned(),
    }
}

/// Whether the agent is there to take a message that waits.
fn may_go(conversation: &Conversation) -> bool {
    matches!(
        conversation.activity(),
        Activity::Idle(_) | Activity::Working
    )
}

/// Whether the agent can take messages back or copy the conversation now.
pub(super) fn may_change(conversation: &Conversation) -> bool {
    matches!(conversation.activity(), Activity::Idle(_))
        && !conversation.is_working()
        && conversation.changing().is_none()
}

/// What an own command of the agent does, in the list.
fn own_details(conversation: &Conversation, function: Function) -> &'static str {
    let own = &conversation.capabilities().own;
    match function {
        Function::TakeBack if own.take_back.is_some_and(|back| back.chosen) => {
            "Go back to before one of your messages"
        }
        Function::TakeBack => "Take back your last message and what came after it",
        Function::Restore => "Bring back the messages that were taken back",
        Function::Branch => "Continue in a copy of this conversation, in a new tab",
        Function::Servers => "Show the MCP servers",
    }
}

fn command_name(conversation: &Conversation, id: &made_chat::CommandId) -> String {
    let known = conversation.commands().iter().find(|known| known.id == *id);
    let name = known.map_or(id.as_str(), |known| known.name.as_str());
    name.trim_start_matches('/').to_owned()
}

fn byte(text: &str, character: usize) -> usize {
    text.char_indices()
        .nth(character)
        .map_or(text.len(), |(at, _)| at)
}

fn is_image(path: &Path) -> bool {
    let extension = path.extension().and_then(|extension| extension.to_str());
    extension.is_some_and(|extension| {
        ["png", "jpg", "jpeg", "gif", "webp"]
            .iter()
            .any(|known| extension.eq_ignore_ascii_case(known))
    })
}

/// The control over the corner of an attached image that takes it away.
fn remove_button(ui: &Ui, image: Rect, id: Id, name: &str, cx: &mut Cx<'_>) -> bool {
    let center = egui::pos2(image.right() - 4.0, image.top() + 4.0);
    let rect = Rect::from_center_size(center, egui::Vec2::splat(20.0));
    let (response, pressed) = row_button(ui, rect, id, name, cx);
    let response = response.on_hover_text(name);
    let lit = response.hovered() || response.has_focus();
    let painter = ui.painter();
    painter.circle_filled(center, 12.0, kit::CARD);
    painter.circle_filled(center, 10.0, kit::UNLIT);
    let color = if lit {
        theme::ACCENT
    } else {
        theme::TEXT_PRIMARY
    };
    paint_line_icon(painter, center, 13.0, LineIcon::Close, color);
    if response.has_focus() {
        theme::paint_inside_focus_ring(painter, rect.expand(2.0), CornerRadius::same(12));
    }
    pressed
}

/// A stop square in the place the composer's send and stop buttons take, for
/// a subagent whose view has no message field.
pub(super) fn show_stop_only(
    ui: &mut Ui,
    width: f32,
    field: Id,
    name: &str,
    enabled: bool,
    cx: &mut Cx<'_>,
) -> bool {
    ui.add_space(6.0);
    let top = ui.cursor().top();
    ui.allocate_space(egui::vec2(width, BUTTON + 10.0));
    let left = ui.max_rect().left();
    let at = egui::pos2(left + width - 10.0 - BUTTON, top);
    let rect = Rect::from_min_size(at, egui::Vec2::splat(BUTTON));
    square_button(
        ui,
        rect,
        field.with("stop"),
        name,
        enabled,
        Square::Stop,
        cx,
    )
}

/// The stop square used in the bar of a background command.
pub(super) fn stop_button(
    ui: &Ui,
    rect: Rect,
    id: Id,
    name: &str,
    enabled: bool,
    cx: &mut Cx<'_>,
) -> bool {
    square_button(ui, rect, id, name, enabled, Square::Stop, cx)
}

/// The controls at the end of the field: an arrow up sends, a square stops.
fn square_button(
    ui: &Ui,
    rect: Rect,
    id: Id,
    name: &str,
    enabled: bool,
    look: Square,
    cx: &mut Cx<'_>,
) -> bool {
    let (send, own) = match look {
        Square::Send(own) => (true, own),
        Square::Stop => (false, None),
    };
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let response = ui.interact(rect, id, sense).on_hover_text(name);
    let radius = CornerRadius::same(10);
    let (fill, color) = match (send, enabled) {
        (true, true) if own.is_some() => {
            let own = own.unwrap_or(theme::ACCENT);
            let share = if response.is_pointer_button_down_on() {
                0.75
            } else if response.hovered() {
                0.88
            } else {
                1.0
            };
            (own.gamma_multiply(share), theme::ACCENT_TEXT)
        }
        (true, true) if response.is_pointer_button_down_on() => {
            (theme::ACCENT_PRESSED, theme::ACCENT_TEXT)
        }
        (true, true) if response.hovered() => (theme::ACCENT_HOVER, theme::ACCENT_TEXT),
        (true, true) => (theme::ACCENT, theme::ACCENT_TEXT),
        (true, false) => (kit::SOFT, theme::TEXT_DISABLED),
        (false, false) => (kit::SOFT, theme::TEXT_DISABLED),
        (false, _) if response.hovered() => (kit::UNLIT, theme::TEXT_PRIMARY),
        (false, _) => (STOP, theme::TEXT_PRIMARY),
    };
    let painter = ui.painter();
    painter.rect_filled(rect, radius, fill);
    if send {
        paint_line_icon(painter, rect.center(), 17.0, LineIcon::Up, color);
    } else {
        let square = Rect::from_center_size(rect.center(), egui::Vec2::splat(10.0));
        painter.rect_filled(square, CornerRadius::same(2), color);
    }
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, name));
    if !enabled {
        return false;
    }
    cx.stop(id);
    if response.has_focus() {
        theme::paint_focus_ring(ui, rect, radius, kit::CARD);
    }
    response.clicked() || kit::pressed(ui, &response, cx)
}

/// What a square button does: it sends, in the color of who gets it, or stops.
#[derive(Clone, Copy)]
enum Square {
    Send(Option<Color32>),
    Stop,
}

const STOP: Color32 = Color32::from_rgb(0x2F, 0x36, 0x42);

/// How much of the model's context is in use: a ring that fills, and the words
/// for who asks.
fn show_context(
    ui: &mut Ui,
    rect: Rect,
    id: Id,
    context: &ContextUse,
    meters: &mut Meters,
    cx: &mut Cx<'_>,
) {
    let share = (context.used as f64 / context.total as f64).clamp(0.0, 1.0) as f32;
    let percent = (share * 100.0).round() as u32;
    let (used, total) = (words::tokens(context.used), words::tokens(context.total));
    let mut told = format!("{percent}% of the context is in use: {used} of {total} tokens");
    let cost = cx.conversation.cost().map(|cost| {
        let kind = if cost.estimate {
            "Estimated session cost"
        } else {
            "Session cost"
        };
        (kind, words::cost(cost.millionths))
    });
    if let Some((kind, cost)) = &cost {
        told.push_str(&format!(". {kind}: {cost}"));
    }
    let rect = Rect::from_center_size(rect.center(), egui::Vec2::splat(usage::TARGET));
    let (response, pressed) = row_button(ui, rect, id, &told, cx);
    let menu = id.with("menu");
    let open = meters.opens(&response, menu, pressed, cx.now);
    let lit = response.hovered() || response.has_focus() || open;
    if lit {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(9), kit::SOFT);
    }
    let color = match percent {
        95.. => theme::ERROR,
        80.. => theme::WARNING,
        _ if lit => theme::TEXT_PRIMARY,
        _ => theme::TEXT_TERTIARY,
    };
    let (center, radius) = (rect.center(), usage::HEIGHT / 2.0);
    ui.painter()
        .circle_stroke(center, radius, Stroke::new(usage::WEIGHT, kit::UNLIT));
    let steps = (share * 48.0).ceil().max(1.0) as usize;
    let points = (0..=steps)
        .map(|step| {
            let turn = share * step as f32 / steps as f32;
            let angle = std::f32::consts::TAU * (turn - 0.25);
            center + radius * egui::Vec2::angled(angle)
        })
        .collect();
    ui.painter()
        .add(Shape::line(points, Stroke::new(usage::WEIGHT, color)));
    if response.has_focus() {
        theme::paint_inside_focus_ring(ui.painter(), rect, CornerRadius::same(9));
    }
    let shown = meters
        .hold(egui::Popup::menu(&response).id(menu), open)
        .align(egui::RectAlign::TOP_END)
        .gap(8.0)
        .frame(kit::menu_frame().inner_margin(Margin::symmetric(14, 12)))
        .show(|ui| {
            ui.set_width(272.0);
            ui.spacing_mut().item_spacing.y = 0.0;
            let color = match percent {
                80.. => color,
                _ => theme::TEXT_PRIMARY,
            };
            let title = (kit::bold(13.5), theme::TEXT_PRIMARY);
            let value = (kit::bold(13.5), color);
            show_pair(
                ui,
                20.0,
                0.0,
                ("Context", title),
                (&format!("{percent}%"), value),
            );
            let quiet = (kit::font(12.5), theme::TEXT_SECONDARY);
            let words = format!("{used} of {total} tokens");
            show_pair(ui, 19.0, 0.0, (&words, quiet.clone()), ("", quiet.clone()));
            let parts = parts(context);
            show_parts(ui, context, &parts, color);
            if let Some((kind, cost)) = &cost {
                let value = (kit::bold(12.5), theme::TEXT_PRIMARY);
                show_pair(ui, 21.0, 0.0, (kind, quiet.clone()), (cost, value));
            }
            if let Some(cache) = &context.cache {
                let value = (kit::bold(12.5), theme::TEXT_PRIMARY);
                // Down, so that all of it means all.
                let share = 100 * cache.read / cache.input.max(1);
                let name = ("Last request from cache", quiet.clone());
                show_pair(ui, 21.0, 0.0, name, (&format!("{share}%"), value));
                let rest = cache.input - cache.read - cache.written;
                let told = [
                    (cache.read, "read"),
                    (cache.written, "written"),
                    (rest, "new"),
                ];
                let told = told.map(|(count, what)| format!("{} {what}", words::tokens(count)));
                let small = (kit::font(12.0), theme::TEXT_TERTIARY);
                let told = told.join("  \u{b7}  ");
                show_pair(ui, 17.0, 0.0, (&told, small.clone()), ("", small));
            }
            if parts.is_empty() {
                return;
            }
            let size = egui::vec2(ui.available_width(), 13.0);
            let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
            let line = Stroke::new(1.0, kit::LINE);
            ui.painter().hline(rect.x_range(), rect.center().y, line);
            for (name, tokens, color) in &parts {
                let share = 100.0 * *tokens as f64 / context.total as f64;
                let share = match share {
                    1.0.. => format!("{share:.0}%"),
                    0.1.. => format!("{share:.1}%"),
                    _ => "<0.1%".to_owned(),
                };
                let font = kit::font(12.0);
                let quiet_color = theme::TEXT_TERTIARY;
                let value = (font.clone(), quiet_color);
                let pair = (name.as_str(), (font.clone(), theme::TEXT_SECONDARY));
                let row = show_pair(ui, 20.0, 16.0, pair, (&share, value));
                // In a column of its own.
                let tokens = words::tokens(*tokens);
                say(&row, &format!("{name}: {tokens}, {share}"));
                let row = row.rect;
                let right = row.right_center() - egui::vec2(48.0, 0.0);
                kit::text_before(ui, right, &tokens, font, quiet_color);
                let mark = egui::pos2(row.left() + 4.0, row.center().y);
                let mark = Rect::from_center_size(mark, egui::Vec2::splat(8.0));
                ui.painter()
                    .rect_filled(mark, CornerRadius::same(2), *color);
            }
        });
    if let Some(shown) = shown {
        meters.drew(ui.ctx(), shown.response.rect, pressed);
    }
}

/// A line of words `inside` of the left edge, and a value at the right one.
pub(super) fn show_pair(
    ui: &mut Ui,
    height: f32,
    inside: f32,
    (name, (font, color)): (&str, (FontId, Color32)),
    (value, (value_font, value_color)): (&str, (FontId, Color32)),
) -> egui::Response {
    let size = egui::vec2(ui.available_width(), height);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    let told = [name, value].join(" ");
    say(&response, told.trim_end());
    let right = rect.right_center();
    let end = kit::text_before(ui, right, value, value_font, value_color);
    let left = rect.left_center() + egui::vec2(inside, 0.0);
    kit::text(ui, left, name, font, color, end - 8.0 - left.x);
    response
}

/// Tells words that are painted to who does not see them.
pub(super) fn say(response: &egui::Response, words: &str) {
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, words));
}

/// Apart from each other for the eyes of most, in this order.
const PARTS: [Color32; 8] = [
    Color32::from_rgb(0x5B, 0x9B, 0xE0),
    Color32::from_rgb(0xD9, 0x82, 0x4F),
    Color32::from_rgb(0x3F, 0xA5, 0x84),
    Color32::from_rgb(0xB9, 0x8F, 0x2B),
    Color32::from_rgb(0xCC, 0x73, 0x9F),
    Color32::from_rgb(0x64, 0xA0, 0x45),
    Color32::from_rgb(0x9A, 0x86, 0xDC),
    Color32::from_rgb(0xD9, 0x6C, 0x6C),
];

/// The parts of the context with a color for each. More than there are colors
/// become one.
fn parts(context: &ContextUse) -> Vec<(String, u64, Color32)> {
    let told = &context.parts;
    let own = if told.len() > PARTS.len() {
        PARTS.len() - 1
    } else {
        told.len()
    };
    let mut parts: Vec<_> = told[..own]
        .iter()
        .zip(PARTS)
        .map(|(part, color)| (one_line(&part.name, 60), part.tokens, color))
        .collect();
    let rest = told[own..].iter().map(|part| part.tokens).sum();
    if rest > 0 {
        parts.push(("Other".to_owned(), rest, theme::TEXT_DISABLED));
    }
    parts
}

/// Draws the whole context as a bar with what fills it: its parts, or `color`
/// where they are not known.
fn show_parts(ui: &mut Ui, context: &ContextUse, parts: &[(String, u64, Color32)], color: Color32) {
    const GAP: f32 = 2.0;
    let size = egui::vec2(ui.available_width(), 18.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let bar = rect.shrink2(egui::vec2(0.0, 5.0));
    let radius = CornerRadius::same(3);
    ui.painter().rect_filled(bar, radius, kit::UNLIT);
    let whole = [(String::new(), context.used, color)];
    let parts = if parts.is_empty() { &whole } else { parts };
    let ground = ui.painter().with_clip_rect(bar);
    let mut left = bar.left();
    for (_, tokens, color) in parts {
        let share = *tokens as f64 / context.total as f64;
        // Each can be seen, however small.
        let width = (share as f32 * bar.width()).max(GAP + 1.5);
        let part = Rect::from_x_y_ranges(left..=left + width - GAP, bar.y_range());
        let after = part.with_min_x(part.right()).with_max_x(left + width);
        ground.rect_filled(part, CornerRadius::same(2), *color);
        ground.rect_filled(after, CornerRadius::ZERO, kit::MENU);
        left += width;
    }
}

#[cfg(test)]
impl Composer {
    /// The number of the image that is marked in the text and above it.
    pub(super) fn lit_number(&self) -> Option<usize> {
        let lit = self.lit?;
        let mut images = self.images.of(&self.text);
        images.position(|(mark, _)| mark == lit).map(|at| at + 1)
    }
}
