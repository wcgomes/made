//! The message field with what belongs to it: attachments, the lists behind
//! `/` and `@`, the waiting messages, and the controls to send and to stop.

use std::ops::Range;
use std::path::{Path, PathBuf};

use eframe::egui::text::{CCursor, CCursorRange};
use eframe::egui::{
    self, Color32, CornerRadius, EventFilter, Id, Key, KeyboardShortcut, Margin, Modifiers, Rect,
    Sense, Shape, Stroke, StrokeKind, TextFormat, Ui,
};
use made_chat::{
    Activity, CommandKind, Conversation, Image, ImageSource, Mention, Prompt, Queued, QueuedState,
};

use super::escape::one_line;
use super::images::Look;
use super::item::{row_button, Cx};
use super::kit::{self, icon_button};
use super::options::Options;
use super::request::note;
use super::{words, ChatIntent};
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
    text: String,
    images: Vec<Image>,
    named: Vec<Named>,
    inserts: Vec<Insert>,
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
    pub(super) options: Options,
}

enum Insert {
    Text(String),
    /// In lines of its own.
    Lines(String),
    File(PathBuf),
}

/// What the tab gives the field.
pub(super) struct Given<'a> {
    pub(super) agent: &'static str,
    pub(super) files: &'a [PathBuf],
    pub(super) files_for: &'a str,
}

impl Composer {
    pub(super) fn insert_text(&mut self, text: &str) {
        self.inserts.push(Insert::Text(text.to_owned()));
    }

    pub(super) fn insert_lines(&mut self, text: &str) {
        self.inserts.push(Insert::Lines(text.to_owned()));
    }

    pub(super) fn image_count(&self) -> usize {
        self.images.len()
    }

    pub(super) fn insert_file(&mut self, path: PathBuf) {
        self.inserts.push(Insert::File(path));
    }

    pub(super) fn attach(&mut self, image: Image) {
        self.images.push(image);
        self.wants_focus = true;
    }

    pub(super) fn focus(&mut self) {
        self.wants_focus = true;
    }

    pub(super) fn has_draft(&self) -> bool {
        !self.text.trim().is_empty() || !self.images.is_empty() || !self.inserts.is_empty()
    }

    /// A list is open, which Escape closes.
    pub(super) fn holds_escape(&self) -> bool {
        self.list.is_some()
    }

    pub(super) fn is_composing(&self) -> bool {
        self.composing
    }

    #[cfg(test)]
    pub(super) fn text(&self) -> &str {
        &self.text
    }

    #[cfg(test)]
    pub(super) fn draft(&self) -> (&str, &[Image]) {
        (&self.text, &self.images)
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
        self.check_images(cx.conversation);
        let focused = ui.memory(|memory| memory.has_focus(field));
        let line = if focused {
            theme::ACCENT.gamma_multiply(0.5)
        } else {
            kit::LINE
        };
        let ground = ui.painter().add(Shape::Noop);
        let strip = ui.painter().add(Shape::Noop);
        let top = ui.cursor().min;
        let width = ui.available_width();
        ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
        for queued in cx.conversation.queue() {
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
                self.show_controls(ui, field, cx);
            });
        let card = Rect::from_min_max(top, egui::pos2(top.x + width, ui.cursor().top()));
        ui.painter().set(ground, kit::card(card, line));
        if !cx.conversation.queue().is_empty() {
            let part = kit::card_part(card, waiting, false);
            ui.painter().set(strip, part);
        }
        self.options.show_refusals(ui, cx);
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
        if !prompt.images.is_empty() {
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
            let may = may
                && matches!(
                    cx.conversation.activity(),
                    Activity::Idle(_) | Activity::Working
                );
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
                self.take_back(prompt, cx.conversation);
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

    /// Puts a message that was not sent back into the field.
    fn take_back(&mut self, prompt: &Prompt, conversation: &Conversation) {
        let mut text = String::new();
        if let Some(command) = &prompt.command {
            text = format!("/{} ", command_name(conversation, command));
        }
        text.push_str(&prompt.text);
        if !self.text.trim().is_empty() {
            text.push('\n');
            text.push_str(&self.text);
        }
        self.text = text;
        for mention in &prompt.mentions {
            if let Some(token) = prompt.text.get(mention.at.clone()) {
                self.named.push(Named {
                    token: token.to_owned(),
                    path: mention.path.to_path_buf(),
                    folder: mention.folder,
                });
            }
        }
        self.images.extend(prompt.images.iter().cloned());
        self.wants_focus = true;
    }

    /// Keeps the images within what the agent takes.
    fn check_images(&mut self, conversation: &Conversation) {
        if self.images.is_empty() {
            return;
        }
        // Before the agent answered, nothing is known about it.
        if matches!(conversation.activity(), Activity::Connecting) {
            return;
        }
        let Some(limits) = &conversation.capabilities().images else {
            self.images.clear();
            self.note = Some("This agent takes no images.".to_owned());
            return;
        };
        let before = self.images.len();
        let mut why = None;
        self.images.retain(|image| match &image.source {
            ImageSource::Data { media_type, bytes } => {
                if bytes.len() > limits.bytes {
                    let most = theme::format_bytes(limits.bytes as u64);
                    why = Some(format!("The image is larger than {most}."));
                    return false;
                }
                let known = limits.media_types.iter();
                let known = known.copied().any(|known| known == media_type.as_str());
                if !known {
                    why = Some("The agent does not take this kind of image.".to_owned());
                }
                known
            }
            _ => true,
        });
        if self.images.len() > limits.per_prompt {
            self.images.truncate(limits.per_prompt);
            why = Some(format!(
                "A message takes at most {} images.",
                limits.per_prompt
            ));
        }
        if self.images.len() != before {
            self.note = why;
        }
    }

    fn show_images(&mut self, ui: &mut Ui, field: Id, cx: &mut Cx<'_>) {
        if self.images.is_empty() {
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
                for (index, image) in self.images.iter().enumerate() {
                    let (rect, _) =
                        ui.allocate_exact_size(egui::Vec2::splat(THUMB), Sense::hover());
                    let radius = CornerRadius::same(10);
                    ui.painter().rect_filled(rect, radius, kit::CODE);
                    match cx.images.look(ui.ctx(), &image.source) {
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
                    let stroke = Stroke::new(1.0, Color32::from_white_alpha(20));
                    ui.painter()
                        .rect_stroke(rect, radius, stroke, StrokeKind::Inside);
                    let id = field.with(("image", index));
                    let name = image.name.as_ref().map(|name| one_line(name, 60));
                    let name =
                        name.map_or("the image".to_owned(), |name| format!("the image {name}"));
                    if remove_button(ui, rect, id, &format!("Remove {name}"), cx) {
                        gone = Some(index);
                    }
                }
            })
        });
        ui.add_space(12.0);
        if let Some(index) = gone {
            self.images.remove(index);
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
        self.insert(ui, field, cx.folder);
        let focused = cx.active && ui.memory(|memory| memory.has_focus(field));
        let before = self.text.len();
        if focused {
            self.take_keys(ui, field, given, cx);
        }
        let empty = "The conversation has ended";
        let hint = match cx.conversation.activity() {
            Activity::Ended(_) => empty.to_owned(),
            Activity::Working => "Write the next message".to_owned(),
            _ => format!("Message {}", given.agent),
        };
        let font = kit::font(15.0);
        let filter = EventFilter {
            tab: self.list.is_some(),
            horizontal_arrows: true,
            vertical_arrows: true,
            escape: true,
        };
        let line = KeyboardShortcut::new(Modifiers::SHIFT, Key::Enter);
        let hint_text = egui::RichText::new(&hint).font(font.clone()).color(HINT);
        // What was found at the last look, as the text may change in this one.
        let typed = self.list.clone();
        let named = &self.named;
        let row = 23.0;
        let mut layouter = |ui: &Ui, text: &dyn egui::TextBuffer, width: f32| {
            let mut job = lay_out_text(text.as_str(), named, typed.as_ref(), &font, row);
            job.wrap.max_width = width;
            ui.fonts_mut(|fonts| fonts.layout_job(job))
        };
        let output = egui::ScrollArea::vertical()
            .id_salt(field.with("scroll"))
            .auto_shrink([false, true])
            .max_height(most)
            .show(ui, |ui| {
                ui.visuals_mut().text_cursor.stroke = Stroke::new(2.0, theme::ACCENT);
                let under = ui.painter().add(Shape::Noop);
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
                paint_named(ui, under, text, &self.named, &output);
                output
            })
            .inner;
        cx.stop(field);
        let response = &output.response.response;
        response.widget_info(|| egui::WidgetInfo {
            label: Some(hint.clone()),
            ..egui::WidgetInfo::text_edit(true, "", self.text.as_str(), "")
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
        for insert in std::mem::take(&mut self.inserts) {
            let text = match insert {
                Insert::Text(text) => text.replace("\r\n", "\n").replace('\r', "\n"),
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
            };
            self.text.replace_range(at.clone(), &text);
            let end = at.start + text.len();
            at = end..end;
        }
        self.set_cursor(ui, field, at.start);
        self.wants_focus = true;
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
                if key(Key::Enter) || key(Key::Tab) {
                    let row = self.row;
                    self.pick(ui, field, &found[row], cx);
                    return;
                }
            }
        }
        // Enter that ends a composition is the input method's.
        if composed {
            return;
        }
        let enter = ui.input_mut(|input| {
            let mut sent = false;
            input.events.retain(|event| {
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
                sent |= !repeat;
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
            let before = &self.text[..at];
            let start = before.rfind(char::is_whitespace).map_or(0, |space| {
                space + before[space..].chars().next().map_or(1, char::len_utf8)
            });
            let word = &before[start..];
            let kind = if start == 0 && word.starts_with('/') {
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
        let mut found: Vec<((bool, usize), &made_chat::Command)> = conversation
            .commands()
            .iter()
            .filter_map(|command| {
                let name = command.name.trim_start_matches('/').to_lowercase();
                let skill = command.kind == CommandKind::Skill;
                name.find(&query).map(|at| ((skill, at.min(1)), command))
            })
            .collect();
        found.sort_by_key(|(rank, _)| *rank);
        let found = found.into_iter().take(MOST_FOUND);
        found
            .map(|(_, command)| {
                let name = command.name.trim_start_matches('/');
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
            })
            .collect()
    }

    fn pick(&mut self, ui: &Ui, field: Id, found: &Found, cx: &mut Cx<'_>) {
        let Some(word) = self.list.take() else { return };
        self.row = 0;
        let mut text = match &found.path {
            Some(path) => {
                let takes = cx.conversation.capabilities().images.is_some();
                if takes && is_image(path) {
                    // It goes as an image, not as a name.
                    self.text.replace_range(word.at.clone(), "");
                    self.set_cursor(ui, field, word.at.start);
                    let path = cx.folder.join(path);
                    cx.intents.push(ChatIntent::AttachFiles(vec![path]));
                    return;
                }
                self.name(path, cx.folder)
            }
            None => {
                let end = found.label.find(' ').unwrap_or(found.label.len());
                found.label[..end].to_owned()
            }
        };
        if !self.text[word.at.end..].starts_with(' ') {
            text.push(' ');
        }
        self.text.replace_range(word.at.clone(), &text);
        self.set_cursor(ui, field, word.at.start + text.len());
    }

    /// Whether there is something to send, and the agent may take it.
    fn can_send(&self, conversation: &Conversation) -> bool {
        let any = !self.text.trim().is_empty() || !self.images.is_empty();
        any && !matches!(conversation.activity(), Activity::Ended(_))
    }

    fn send(&mut self, cx: &mut Cx<'_>) {
        if !self.can_send(cx.conversation) {
            return;
        }
        let prompt = self.prompt(cx.conversation);
        self.text.clear();
        self.images.clear();
        self.named.clear();
        self.note = None;
        self.list = None;
        self.closed = None;
        cx.intents.push(ChatIntent::Send(prompt));
    }

    /// The message as it is in the field.
    fn prompt(&mut self, conversation: &Conversation) -> Prompt {
        // It goes exactly as it was written, unless it names a command.
        let mut text = self.text.as_str();
        let mut command = None;
        if let Some(rest) = text.strip_prefix('/') {
            let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
            let known = conversation.commands().iter();
            let mut known =
                known.filter(|known| known.name.trim_start_matches('/') == &rest[..end]);
            if let Some(known) = known.next() {
                command = Some(known.id.clone());
                text = rest[end..].trim_start();
            }
        }
        let mentions = mentions(text, &self.named);
        Prompt {
            text: text.into(),
            command,
            mentions,
            images: std::mem::take(&mut self.images),
        }
    }

    fn show_controls(&mut self, ui: &mut Ui, field: Id, cx: &mut Cx<'_>) {
        let working = *cx.conversation.activity() == Activity::Working;
        let can_send = self.can_send(cx.conversation);
        // While there is nothing to send, stopping is all there is to do.
        let sends = can_send || !working;
        let count = f32::from(u8::from(working) + u8::from(sends));
        let width = ui.available_width();
        let right = count * (BUTTON + 6.0);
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
        self.options.show(&mut left, field, cx);
        let height = (left.min_rect().height() + 2.0).max(BUTTON);
        ui.allocate_space(egui::vec2(width, height));
        let mut at = egui::pos2(start + width - BUTTON, top + height - BUTTON);
        let mut place = || {
            let rect = Rect::from_min_size(at, egui::Vec2::splat(BUTTON));
            at.x -= BUTTON + 6.0;
            rect
        };
        if sends {
            let name = if working {
                "Send when the answer ends"
            } else {
                "Send"
            };
            let rect = place();
            if square_button(ui, rect, field.with("send"), name, can_send, true, cx) {
                self.send(cx);
                self.wants_focus = true;
            }
        }
        if working {
            let id = field.with("stop");
            if square_button(ui, place(), id, "Stop the answer", true, false, cx) {
                cx.intents.push(ChatIntent::Stop);
            }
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
            Kind::Command if cx.conversation.commands().is_empty() => "No commands",
            Kind::Command => "No command matches",
        };
        self.row = self.row.min(found.len().saturating_sub(1));
        let screen = ui.ctx().content_rect();
        let above = anchor.top() - screen.top() - 12.0;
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

/// The text of the field with the files that it names, and the word that a
/// list is open for, in their color.
fn lay_out_text(
    text: &str,
    named: &[Named],
    typed: Option<&Word>,
    font: &egui::FontId,
    row: f32,
) -> egui::text::LayoutJob {
    let mut plain = TextFormat::simple(font.clone(), theme::TEXT_PRIMARY);
    plain.line_height = Some(row);
    let mut file = plain.clone();
    file.color = theme::INFO;
    // The icon of the file stands there.
    let mut sign = plain.clone();
    sign.color = Color32::TRANSPARENT;
    let mut job = egui::text::LayoutJob::default();
    let mut at = 0;
    for mention in mentions(text, named) {
        let range = mention.at;
        job.append(&text[at..range.start], 0.0, plain.clone());
        job.append(&text[range.start..range.start + 1], 4.0, sign.clone());
        job.append(&text[range.start + 1..range.end], 7.0, file.clone());
        at = range.end;
    }
    let after = if at > 0 { AFTER_FILE } else { 0.0 };
    let word = typed.filter(|word| word.kind == Kind::File && word.at.start >= at);
    let word = word.and_then(|word| {
        let end = text[word.at.start.min(text.len())..].find(char::is_whitespace);
        let end = end.map_or(text.len(), |end| word.at.start + end);
        let word = text.get(word.at.start..end)?;
        word.starts_with('@').then_some(end - word.len()..end)
    });
    match word {
        Some(word) => {
            job.append(&text[at..word.start], after, plain.clone());
            job.append(&text[word.clone()], 0.0, file);
            job.append(&text[word.end..], 0.0, plain);
        }
        None => job.append(&text[at..], after, plain),
    }
    job
}

/// Room between the name of a file and what follows it.
const AFTER_FILE: f32 = 7.0;

/// Puts the files that the text names on a ground of their own, with their
/// icons.
fn paint_named(
    ui: &Ui,
    under: egui::layers::ShapeIdx,
    text: &str,
    named: &[Named],
    output: &egui::text_edit::TextEditOutput,
) {
    if named.is_empty() {
        return;
    }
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
    ui.painter().set(under, Shape::Vec(grounds));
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

/// The controls at the end of the field: an arrow up sends, a square stops.
fn square_button(
    ui: &Ui,
    rect: Rect,
    id: Id,
    name: &str,
    enabled: bool,
    send: bool,
    cx: &mut Cx<'_>,
) -> bool {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let response = ui.interact(rect, id, sense).on_hover_text(name);
    let radius = CornerRadius::same(10);
    let (fill, color) = match (send, enabled) {
        (true, true) if response.is_pointer_button_down_on() => {
            (theme::ACCENT_PRESSED, theme::ACCENT_TEXT)
        }
        (true, true) if response.hovered() => (theme::ACCENT_HOVER, theme::ACCENT_TEXT),
        (true, true) => (theme::ACCENT, theme::ACCENT_TEXT),
        (true, false) => (kit::SOFT, theme::TEXT_DISABLED),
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

const STOP: Color32 = Color32::from_rgb(0x2F, 0x36, 0x42);
