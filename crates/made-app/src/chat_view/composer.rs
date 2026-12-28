//! The message field with what belongs to it: attachments, the lists behind
//! `/` and `@`, the waiting messages, and the controls to send and to stop.

use std::ops::Range;
use std::path::{Path, PathBuf};

use eframe::egui::text::{CCursor, CCursorRange};
use eframe::egui::{
    self, CornerRadius, EventFilter, FontId, Id, Key, KeyboardShortcut, Margin, Modifiers, Rect,
    Sense, Stroke, StrokeKind, Ui,
};
use made_chat::{Activity, Conversation, Image, ImageSource, Mention, Prompt, Queued, QueuedState};

use super::escape::one_line;
use super::images::Look;
use super::item::{named, row_button, Cx};
use super::options::Options;
use super::request::note;
use super::{words, ChatIntent};
use crate::theme::{self, IconGlyph};

const ROW: f32 = 28.0;
/// Rows of a list that show at once.
const ROWS: usize = 8;
const MOST_FOUND: usize = 200;
const THUMB: f32 = 56.0;
const BUTTON: f32 = 28.0;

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
    label: String,
    details: String,
    path: Option<PathBuf>,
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
        self.show_queue(ui, field, cx);
        self.check_images(cx.conversation);
        let focused = ui.memory(|memory| memory.has_focus(field));
        let line = if focused {
            theme::BORDER_CONTROL_HOVER
        } else {
            theme::BORDER_CONTROL
        };
        let frame = egui::Frame::new()
            .fill(theme::BG_ELEVATED)
            .stroke(Stroke::new(1.0, line))
            .corner_radius(CornerRadius::same(12))
            .inner_margin(Margin {
                left: 14,
                right: 8,
                top: 10,
                bottom: 8,
            });
        let shown = frame.show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
            self.show_images(ui, field, cx);
            self.show_field(ui, field, most, given, cx);
            self.show_controls(ui, field, cx);
        });
        self.options.show_refusals(ui, cx);
        self.show_list(ui, shown.response.rect, field, given, cx);
        if let Some(words) = &self.note {
            ui.add_space(4.0);
            note(ui, words, theme::WARNING);
        }
    }

    fn show_queue(&mut self, ui: &mut Ui, field: Id, cx: &mut Cx<'_>) {
        let queue = cx.conversation.queue();
        if queue.is_empty() {
            return;
        }
        for queued in queue {
            let id = field.with(("queued", queued.id().number()));
            self.show_queued(ui, id, queued, cx);
        }
        ui.add_space(6.0);
    }

    fn show_queued(&mut self, ui: &mut Ui, id: Id, queued: &Queued, cx: &mut Cx<'_>) {
        let (note, color) = match queued.state() {
            QueuedState::Waiting => ("Waiting".to_owned(), theme::TEXT_TERTIARY),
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
        let (rect, response) = ui.allocate_exact_size(egui::vec2(width, ROW), Sense::hover());
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::ListItem, true, format!("{note}. {text}"))
        });
        let mut right = rect.right();
        if *queued.state() != QueuedState::Sending {
            let now = matches!(queued.state(), QueuedState::Waiting);
            let may = !now || cx.conversation.capabilities().prompt_during_answer;
            let may = may
                && matches!(
                    cx.conversation.activity(),
                    Activity::Idle(_) | Activity::Working
                );
            let mut control = |glyph, name: &str, part: &str| {
                let place = Rect::from_min_size(
                    egui::pos2(right - 24.0, rect.center().y - 12.0),
                    egui::Vec2::splat(24.0),
                );
                right -= 28.0;
                icon_button(ui, place, id.with(part), glyph, name, cx)
            };
            if control(IconGlyph::Close, "Remove the message", "remove") {
                cx.intents.push(ChatIntent::RemoveQueued(queued.id()));
            }
            // The words of these stand below: an icon alone would not tell.
            let mut control = |label: &str, part: &str, cx: &mut Cx<'_>| {
                let id = id.with(part);
                let width = ui
                    .painter()
                    .layout_no_wrap(label.to_owned(), FontId::proportional(11.5), theme::BORDER)
                    .size()
                    .x
                    + 20.0;
                let at = egui::pos2(right - width, rect.center().y - 12.0);
                right -= width + 4.0;
                let place = Rect::from_min_size(at, egui::vec2(width, 24.0));
                let mut place = ui.new_child(egui::UiBuilder::new().max_rect(place));
                let gap = theme::BG_CARD;
                let action = theme::ghost_action(&mut place, id, label, false, 24.0, gap);
                named(action, label, cx).activated
            };
            if control("Edit", "edit", cx) {
                self.take_back(prompt, cx.conversation);
                cx.intents.push(ChatIntent::RemoveQueued(queued.id()));
            }
            if may {
                let label = if now { "Send now" } else { "Send" };
                if control(label, "send", cx) {
                    cx.intents.push(ChatIntent::SendQueued(queued.id()));
                }
            }
        }
        right -= 8.0;
        let center = rect.center().y;
        let left = rect.left() + 14.0;
        let room = right - left;
        let font = FontId::proportional(12.5);
        let primary = theme::TEXT_SECONDARY;
        let painter = ui.painter();
        let galley = theme::paint_ellipsized_centered(
            painter,
            left,
            center,
            text,
            font.clone(),
            primary,
            room * 0.6,
        );
        let from = left + galley.size().x + 10.0;
        let rest = right - from;
        theme::paint_ellipsized_centered(painter, from, center, note, font, color, rest);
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
        ui.horizontal_wrapped(|ui| {
            for (index, image) in self.images.iter().enumerate() {
                let (rect, _) = ui.allocate_exact_size(egui::Vec2::splat(THUMB), Sense::hover());
                let radius = CornerRadius::same(6);
                ui.painter().rect_filled(rect, radius, theme::BG_DEEP);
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
                        let slot = Rect::from_center_size(rect.center(), egui::Vec2::splat(16.0));
                        let glyph = IconGlyph::Warning;
                        theme::paint_icon(ui.painter(), slot, glyph, theme::WARNING);
                    }
                    Look::Waiting => {}
                }
                let stroke = Stroke::new(1.0, theme::BORDER);
                ui.painter()
                    .rect_stroke(rect, radius, stroke, StrokeKind::Inside);
                let id = field.with(("image", index));
                let name = image.name.as_ref().map(|name| one_line(name, 60));
                let name = name.map_or("the image".to_owned(), |name| format!("the image {name}"));
                let corner = Rect::from_min_size(
                    egui::pos2(rect.right() - 20.0, rect.top()),
                    egui::Vec2::splat(20.0),
                );
                let fill = theme::BG_CARD.gamma_multiply(0.9);
                ui.painter()
                    .rect_filled(corner, CornerRadius::same(6), fill);
                let remove = format!("Remove {name}");
                if icon_button(ui, corner, id, IconGlyph::Close, &remove, cx) {
                    gone = Some(index);
                }
            }
        });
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
        let font = crate::render::document_font(14.0, false, false);
        let filter = EventFilter {
            tab: self.list.is_some(),
            horizontal_arrows: true,
            vertical_arrows: true,
            escape: true,
        };
        let line = KeyboardShortcut::new(Modifiers::SHIFT, Key::Enter);
        let hint_text = egui::RichText::new(&hint)
            .font(font.clone())
            .color(theme::TEXT_TERTIARY);
        let output = egui::ScrollArea::vertical()
            .id_salt(field.with("scroll"))
            .auto_shrink([false, true])
            .max_height(most)
            .show(ui, |ui| {
                egui::TextEdit::multiline(&mut self.text)
                    .id(field)
                    .font(font)
                    .text_color(theme::TEXT_PRIMARY)
                    .hint_text(hint_text)
                    .frame(egui::Frame::NONE)
                    .margin(Margin {
                        left: 0,
                        right: 6,
                        top: 2,
                        bottom: 2,
                    })
                    .desired_rows(1)
                    .desired_width(f32::INFINITY)
                    .return_key(line)
                    .event_filter(filter)
                    .show(ui)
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
                    Found {
                        label: one_line(&whole[split..], 160),
                        details: one_line(&whole[..split], 200),
                        path: Some(path.clone()),
                    }
                })
                .collect();
        }
        let mut found: Vec<(usize, &made_chat::Command)> = conversation
            .commands()
            .iter()
            .filter_map(|command| {
                let name = command.name.trim_start_matches('/').to_lowercase();
                name.find(&query).map(|at| (at.min(1), command))
            })
            .collect();
        found.sort_by_key(|(rank, _)| *rank);
        let found = found.into_iter().take(MOST_FOUND);
        found
            .map(|(_, command)| {
                let name = command.name.trim_start_matches('/');
                let hint = command.hint.as_ref().map_or("", |hint| hint.as_str());
                Found {
                    label: one_line(format!("/{name} {hint}").trim_end(), 120),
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
        let mut mentions = Vec::new();
        for named in &self.named {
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
        Prompt {
            text: text.into(),
            command,
            mentions,
            images: std::mem::take(&mut self.images),
        }
    }

    fn show_controls(&mut self, ui: &mut Ui, field: Id, cx: &mut Cx<'_>) {
        let working = *cx.conversation.activity() == Activity::Working;
        let width = ui.available_width();
        let right = BUTTON + if working { BUTTON + 6.0 } else { 0.0 };
        let top = ui.cursor().top();
        let place = Rect::from_min_size(
            egui::pos2(ui.max_rect().left() - 6.0, top),
            egui::vec2(width - right, BUTTON),
        );
        let layout = egui::Layout::left_to_right(egui::Align::Center).with_main_wrap(true);
        let mut left = ui.new_child(egui::UiBuilder::new().max_rect(place).layout(layout));
        left.spacing_mut().item_spacing = egui::vec2(2.0, 2.0);
        let id = field.with("attach");
        let gap = theme::BG_ELEVATED;
        let label = "Add a file or an image";
        let attach = theme::icon_action(&mut left, id, IconGlyph::Plus, label, false, 26.0, gap);
        let attach = named(attach, label, cx);
        if attach.activated {
            self.inserts.push(Insert::Text(self.opening(&left, field)));
            self.closed = None;
        }
        self.options.show(&mut left, field, cx);
        let height = left.min_rect().height().max(BUTTON);
        ui.allocate_space(egui::vec2(width, height));
        let bottom = top + height;
        let mut at = ui.max_rect().left() + width - BUTTON;
        let can_send = self.can_send(cx.conversation);
        let place = |at: &mut f32| {
            let rect =
                Rect::from_min_size(egui::pos2(*at, bottom - BUTTON), egui::Vec2::splat(BUTTON));
            *at -= BUTTON + 6.0;
            rect
        };
        let rect = place(&mut at);
        let name = if working {
            "Send when the answer ends"
        } else {
            "Send"
        };
        if round_button(ui, rect, field.with("send"), name, can_send, true, cx) {
            self.send(cx);
            self.wants_focus = true;
        }
        if working {
            let rect = place(&mut at);
            let id = field.with("stop");
            if round_button(ui, rect, id, "Stop the answer", true, false, cx) {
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
        let rows = found.len().clamp(1, ROWS);
        let height = rows as f32 * ROW + 8.0;
        let screen = ui.ctx().content_rect();
        let height = height.min((anchor.top() - screen.top() - 12.0).max(ROW + 8.0));
        let rect = Rect::from_min_size(
            egui::pos2(anchor.left(), anchor.top() - height - 6.0),
            egui::vec2(anchor.width().min(620.0), height),
        );
        let mut picked = None;
        egui::Area::new(field.with("list"))
            .order(egui::Order::Foreground)
            .fixed_pos(rect.min)
            .constrain(false)
            .show(ui.ctx(), |ui| {
                ui.set_clip_rect(rect.expand(24.0));
                let radius = CornerRadius::same(10);
                let painter = ui.painter();
                painter.add(theme::SHADOW_POPUP.as_shape(rect, radius));
                painter.rect_filled(rect, radius, theme::BG_CARD);
                let stroke = Stroke::new(1.0, theme::BORDER_CONTROL);
                painter.rect_stroke(rect, radius, stroke, StrokeKind::Inside);
                let inner = rect.shrink(4.0);
                if found.is_empty() {
                    let font = FontId::proportional(12.5);
                    let color = theme::TEXT_TERTIARY;
                    let at = inner.left_center() + egui::vec2(10.0, 0.0);
                    let align = egui::Align2::LEFT_CENTER;
                    painter.text(at, align, empty, font, color);
                    return;
                }
                let mut place = ui.new_child(egui::UiBuilder::new().max_rect(inner));
                let row = self.row;
                let place = &mut place;
                place.spacing_mut().item_spacing = egui::Vec2::ZERO;
                place.spacing_mut().scroll.kinetic.rubber_band = false;
                egui::ScrollArea::vertical()
                    .id_salt("rows")
                    .auto_shrink([false, false])
                    .show(place, |ui| {
                        for (index, item) in found.iter().enumerate() {
                            let id = field.with(("found", index));
                            if show_found(ui, id, item, index == row, kind) {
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

/// One row of a list. The keyboard stays in the field, which moves the mark.
fn show_found(ui: &mut Ui, id: Id, found: &Found, marked: bool, kind: Kind) -> bool {
    let size = egui::vec2(ui.available_width(), ROW);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let response = ui.interact(rect, id, Sense::CLICK);
    let name = format!("{} {}", found.label, found.details);
    let role = egui::Role::MenuItem;
    response.widget_info(|| egui::WidgetInfo::selected(role, true, marked, &name));
    let radius = CornerRadius::same(6);
    if marked {
        ui.painter().rect_filled(rect, radius, theme::BG_SELECTED);
        let scrolled = ui.data(|data| data.get_temp::<Id>(Id::unique("made-chat-marked")));
        if scrolled != Some(id) {
            let none = egui::style::ScrollAnimation::none();
            ui.scroll_to_rect_animation(rect, None, none);
            ui.data_mut(|data| data.insert_temp(Id::unique("made-chat-marked"), id));
        }
    } else if response.hovered() {
        ui.painter().rect_filled(rect, radius, theme::BG_HOVER);
    }
    let center = rect.center().y;
    let left = rect.left() + 10.0;
    let whole = rect.width() - 20.0;
    let font = if kind == Kind::Command {
        FontId::monospace(12.0)
    } else {
        FontId::proportional(13.0)
    };
    let label = found.label.as_str();
    let color = theme::TEXT_PRIMARY;
    let share = if found.details.is_empty() { 1.0 } else { 0.6 };
    let painter = ui.painter();
    let galley =
        theme::paint_ellipsized_centered(painter, left, center, label, font, color, whole * share);
    let from = left + galley.size().x + 12.0;
    let font = FontId::proportional(12.0);
    let details = found.details.as_str();
    let rest = rect.right() - 10.0 - from;
    if rest > 10.0 {
        let color = theme::TEXT_TERTIARY;
        theme::paint_ellipsized_centered(painter, from, center, details, font, color, rest);
    }
    response.clicked()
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

/// A small icon that acts.
pub(super) fn icon_button(
    ui: &Ui,
    rect: Rect,
    id: Id,
    glyph: IconGlyph,
    name: &str,
    cx: &mut Cx<'_>,
) -> bool {
    let (response, pressed) = row_button(ui, rect, id, name, cx);
    let response = response.on_hover_text(name);
    let radius = CornerRadius::same(6);
    let lit = response.hovered() || response.has_focus();
    if lit {
        ui.painter().rect_filled(rect, radius, theme::BG_HOVER);
    }
    let color = if lit {
        theme::TEXT_PRIMARY
    } else {
        theme::TEXT_TERTIARY
    };
    let slot = Rect::from_center_size(rect.center(), egui::Vec2::splat(14.0));
    theme::paint_icon(ui.painter(), slot, glyph, color);
    if response.has_focus() {
        theme::paint_inside_focus_ring(ui.painter(), rect, radius);
    }
    pressed
}

/// The round controls of the field: an arrow up sends, a square stops.
fn round_button(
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
    let radius = CornerRadius::same((rect.height() / 2.0) as u8);
    let (fill, color) = match (send, enabled) {
        (true, true) if response.is_pointer_button_down_on() => {
            (theme::ACCENT_PRESSED, theme::ACCENT_TEXT)
        }
        (true, true) if response.hovered() => (theme::ACCENT_HOVER, theme::ACCENT_TEXT),
        (true, true) => (theme::ACCENT, theme::ACCENT_TEXT),
        (true, false) => (theme::BG_SELECTED, theme::TEXT_DISABLED),
        (false, _) if response.hovered() => (theme::BG_SELECTED, theme::TEXT_PRIMARY),
        (false, _) => (theme::BG_HOVER, theme::TEXT_PRIMARY),
    };
    let painter = ui.painter();
    painter.rect_filled(rect, radius, fill);
    if send {
        let slot = Rect::from_center_size(rect.center(), egui::Vec2::splat(16.0));
        theme::paint_icon(painter, slot, IconGlyph::Up, color);
    } else {
        let stroke = Stroke::new(1.0, theme::BORDER_CONTROL);
        painter.rect_stroke(rect, radius, stroke, StrokeKind::Inside);
        let square = Rect::from_center_size(rect.center(), egui::Vec2::splat(9.0));
        painter.rect_filled(square, CornerRadius::same(2), color);
    }
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, name));
    if !enabled {
        return false;
    }
    cx.stop(id);
    if response.has_focus() {
        theme::paint_focus_ring(ui, rect, radius, theme::BG_ELEVATED);
    }
    let pressed =
        |input: &egui::InputState| input.key_pressed(Key::Enter) || input.key_pressed(Key::Space);
    response.clicked() || (cx.active && response.has_focus() && ui.input(pressed))
}
