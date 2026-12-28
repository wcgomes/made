//! Text editor for an open document.
//!
//! The editor is egui's multiline text edit over the [`Document`]'s edit text,
//! with the code typography and gutter of the read-only view, horizontal
//! scrolling, and syntax colors. egui provides the cursor, selection, undo and
//! redo; this module adds what the app needs around it:
//!
//! - Cut, copy and paste. The window does not turn Cmd/Ctrl+C/X/V into
//!   clipboard events (the terminal needs those keys), so the editor does it
//!   itself, and only while it has keyboard focus. The terminal's own clipboard
//!   and key handling are untouched.
//! - Escape moves keyboard focus from the text to the file view card instead of
//!   closing anything, and Tab inserts a tab character.
//! - Highlighting off the UI thread. Every keystroke is laid out at once with
//!   the colors of the last highlight, matched line by line to the new text, so
//!   untouched lines keep their colors; a worker thread highlights the new text
//!   and the colors catch up a moment later. Highlighting never blocks input.
//!
//! The editor reads and edits text only. Saving, version checks and prompts
//! belong to the file view that owns it.

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, OnceLock};
use std::thread;

use eframe::egui::text::LayoutJob;
use eframe::egui::{
    self, Align2, Event, EventFilter, FontId, Key, Modifiers, ScrollArea, Stroke, TextBuffer,
    TextFormat, Ui, UiBuilder,
};
use made_explorer::document::Document;
use made_explorer::highlight::{Highlighter, HIGHLIGHT_SIZE_LIMIT};

use crate::explorer_view::{PreviewDocument, PreviewLine};
use crate::theme;

/// Height of one text row, in points. Shared with the read-only view.
pub(crate) const ROW_HEIGHT: f32 = 18.0;
/// Width of the line-number gutter, in points.
pub(crate) const GUTTER_WIDTH: f32 = 44.0;
/// Bytes of undo history one document may hold.
const UNDO_MEMORY_BUDGET: usize = 32 * 1024 * 1024;

fn code_font() -> FontId {
    FontId::monospace(13.0)
}

/// The syntax set and theme are large; every editor and rendered document
/// shares one.
pub fn shared_highlighter() -> &'static Highlighter {
    static HIGHLIGHTER: OnceLock<Highlighter> = OnceLock::new();
    HIGHLIGHTER.get_or_init(Highlighter::new)
}

/// What the editor needs from its owner for one frame.
pub(crate) struct EditorParams<'a> {
    /// Widget id of the text edit.
    pub id: egui::Id,
    /// Widget id of the file view card, which Escape moves focus to.
    pub card_focus: egui::Id,
    /// Whole body: line-number gutter and text.
    pub rect: egui::Rect,
    /// `false` while a dialog owns the keyboard: the text neither takes focus
    /// nor changes.
    pub interactive: bool,
    /// Reads the system clipboard text for a paste.
    pub paste: &'a dyn Fn() -> Option<String>,
}

/// What happened in the editor during one frame.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct EditorOutput {
    /// The text changed.
    pub changed: bool,
}

/// Highlight lines for one version of the text.
struct Highlight {
    lines: Vec<PreviewLine>,
    /// Number of text lines (one more than the line breaks) of the text the
    /// lines were made for. The highlighter omits the empty line after a
    /// final line break; the editor still has it.
    text_lines: usize,
    /// Revision of the text the lines were made for.
    revision: u64,
}

struct HighlightJob {
    revision: u64,
    path: PathBuf,
    text: String,
}

struct HighlightWorker {
    jobs: Sender<HighlightJob>,
    results: Receiver<Highlight>,
}

impl HighlightWorker {
    fn start() -> Option<Self> {
        let (jobs, job_rx) = mpsc::channel::<HighlightJob>();
        let (result_tx, results) = mpsc::channel::<Highlight>();
        let wake = crate::wake::ambient();
        thread::Builder::new()
            .name("made-editor-highlight".to_owned())
            .spawn(move || {
                while let Ok(mut job) = job_rx.recv() {
                    // Only the newest text is worth highlighting.
                    while let Ok(newer) = job_rx.try_recv() {
                        job = newer;
                    }
                    let size = job.text.len() as u64;
                    let text_lines = job.text.matches('\n').count() + 1;
                    let document = PreviewDocument::from_text(
                        job.path.clone(),
                        &job.text,
                        size,
                        shared_highlighter(),
                    );
                    let sent = result_tx.send(Highlight {
                        lines: document.lines,
                        text_lines,
                        revision: job.revision,
                    });
                    if sent.is_err() {
                        break;
                    }
                    wake.wake();
                }
            })
            .ok()?;
        Some(Self { jobs, results })
    }
}

struct GalleyCache {
    text: String,
    highlight_revision: u64,
    plain: bool,
    galley: Arc<egui::Galley>,
}

/// The editor of one open document.
pub struct EditorView {
    document: Document,
    path: PathBuf,
    /// Increases with every change of the text.
    revision: u64,
    /// Whether the text differs from the saved text, kept up to date as the
    /// text changes so no frame compares whole texts.
    modified: bool,
    /// Lines of text, counted as the meta line shows them.
    lines: usize,
    highlight: Highlight,
    /// Texts over the highlighter's size limit stay plain.
    plain: bool,
    worker: Option<HighlightWorker>,
    /// Revision the worker is highlighting, when it is.
    in_flight: Option<u64>,
    cache: Option<GalleyCache>,
    /// A fresh document starts with a fresh cursor, undo history and scroll.
    reset_pending: bool,
    /// Deferred editor action triggered from the context menu so `TextEdit`
    /// executes it through its native input, selection, and undoer pipeline.
    pending_action: Option<EditorMenuAction>,
    /// The line, counted from one, to put the cursor in and show.
    pending_line: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EditorMenuAction {
    Cut,
    Copy,
    Paste,
    SelectAll,
    Undo,
    Redo,
}

impl std::fmt::Debug for EditorView {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("EditorView")
            .field("path", &self.path)
            .field("revision", &self.revision)
            .field("modified", &self.modified)
            .finish_non_exhaustive()
    }
}

impl EditorView {
    /// Opens `document` for editing. `lines` are the highlighted lines the
    /// loader already built for its text.
    pub(crate) fn new(document: Document, path: PathBuf, lines: Vec<PreviewLine>) -> Self {
        let text_lines = document.text().matches('\n').count() + 1;
        let plain = document.text().len() as u64 > HIGHLIGHT_SIZE_LIMIT;
        let line_count = display_lines(document.text());
        Self {
            document,
            path,
            revision: 0,
            modified: false,
            lines: line_count,
            highlight: Highlight {
                lines,
                text_lines,
                revision: 0,
            },
            plain,
            worker: None,
            in_flight: None,
            cache: None,
            reset_pending: true,
            pending_action: None,
            pending_line: None,
        }
    }

    /// Put the cursor in `line`, counted from one, and bring it into view.
    pub(crate) fn go_to_line(&mut self, line: usize) {
        self.pending_line = Some(line);
    }

    /// The document being edited.
    #[must_use]
    pub fn document(&self) -> &Document {
        &self.document
    }

    /// The document being edited, for saving and discarding.
    pub(crate) fn document_mut(&mut self) -> &mut Document {
        &mut self.document
    }

    /// The edit text: LF line breaks, no byte-order mark.
    #[must_use]
    pub fn text(&self) -> &str {
        self.document.text()
    }

    /// Whether the text differs from what was last read or saved.
    #[must_use]
    pub fn is_modified(&self) -> bool {
        self.modified
    }

    /// Recomputes [`EditorView::is_modified`] and invalidates the colors after
    /// the document was changed other than by typing.
    pub(crate) fn note_document_changed(&mut self) {
        self.modified = self.document.is_modified();
        self.touch();
    }

    /// Forgets the undo history, cursor and scroll: the edits they belong to
    /// were thrown away, and undo must not bring them back.
    pub(crate) fn reset_history(&mut self) {
        self.reset_pending = true;
    }

    /// Recomputes [`EditorView::is_modified`] after a save, which changes what
    /// "saved" means but not the text on screen.
    pub(crate) fn refresh_modified(&mut self) {
        self.modified = self.document.is_modified();
    }

    /// Number of lines, as the meta line counts them.
    #[must_use]
    pub fn line_count(&self) -> usize {
        self.lines
    }

    /// Makes the editor follow a file that moved to `path`.
    pub(crate) fn set_path(&mut self, path: PathBuf) {
        self.path = path;
        self.touch();
    }

    /// Whether the colors on screen belong to the current text.
    #[must_use]
    pub fn highlight_is_current(&self) -> bool {
        self.plain || self.highlight.revision == self.revision
    }

    fn touch(&mut self) {
        self.revision += 1;
        self.plain = self.document.text().len() as u64 > HIGHLIGHT_SIZE_LIMIT;
        self.lines = display_lines(self.document.text());
    }

    /// Takes finished highlights and starts the next one when the text moved
    /// on. Cheap enough for every frame; called by the owner's tick.
    pub(crate) fn poll(&mut self) {
        if let Some(worker) = &self.worker {
            while let Ok(result) = worker.results.try_recv() {
                if self.in_flight == Some(result.revision) {
                    self.in_flight = None;
                }
                if result.revision >= self.highlight.revision {
                    self.highlight = result;
                }
            }
        }
        if self.plain || self.in_flight.is_some() || self.highlight.revision == self.revision {
            return;
        }
        if self.worker.is_none() {
            self.worker = HighlightWorker::start();
        }
        let Some(worker) = &self.worker else {
            return;
        };
        let job = HighlightJob {
            revision: self.revision,
            path: self.path.clone(),
            text: self.document.text().to_owned(),
        };
        if worker.jobs.send(job).is_ok() {
            self.in_flight = Some(self.revision);
        }
    }

    /// Paints and runs the editor inside `params.rect`.
    pub(crate) fn show(&mut self, ui: &mut Ui, params: &EditorParams<'_>) -> EditorOutput {
        let ctx = ui.ctx().clone();
        if self.reset_pending {
            self.reset_pending = false;
            let mut state = egui::text_edit::TextEditState::default();
            // Every undo point holds the whole text: keep the history of a
            // large document inside a fixed budget.
            let budget = (UNDO_MEMORY_BUDGET / self.document.text().len().max(1)).clamp(8, 100);
            state.set_undoer(egui::util::undoer::Undoer::with_settings(
                egui::util::undoer::Settings {
                    max_undos: budget,
                    ..Default::default()
                },
            ));
            egui::TextEdit::store_state(&ctx, params.id, state);
        }
        let popup_id = params.id.with("made-editor-menu");
        let menu_open = egui::Popup::is_id_open(&ctx, popup_id);
        let pending_action = self.pending_action.take();
        if let Some(action) = pending_action {
            ctx.memory_mut(|memory| memory.request_focus(params.id));
            let event = match action {
                EditorMenuAction::Cut => Some(Event::Cut),
                EditorMenuAction::Copy => Some(Event::Copy),
                EditorMenuAction::Paste => (params.paste)().map(|raw| Event::Paste(lf(&raw))),
                EditorMenuAction::SelectAll => Some(Event::Key {
                    key: Key::A,
                    physical_key: Some(Key::A),
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::COMMAND,
                }),
                EditorMenuAction::Undo => Some(Event::Key {
                    key: Key::Z,
                    physical_key: Some(Key::Z),
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::COMMAND,
                }),
                EditorMenuAction::Redo => Some(Event::Key {
                    key: Key::Z,
                    physical_key: Some(Key::Z),
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::COMMAND | Modifiers::SHIFT,
                }),
            };
            if let Some(event) = event {
                ctx.input_mut(|input| input.events.push(event));
            }
        }
        let focused = params.interactive && ctx.memory(|memory| memory.has_focus(params.id));
        if focused && !menu_open {
            prepare_events(&ctx, params.paste);
        }
        let mut escape = false;
        if (menu_open || focused)
            && ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape))
        {
            if menu_open {
                egui::Popup::close_id(&ctx, popup_id);
            } else {
                escape = true;
            }
        }

        let body = params.rect;
        if body.width() <= GUTTER_WIDTH || body.height() <= 0.0 {
            return EditorOutput::default();
        }
        let gutter_rect = egui::Rect::from_min_max(
            body.min,
            egui::pos2(body.left() + GUTTER_WIDTH, body.bottom()),
        );
        let code_rect =
            egui::Rect::from_min_max(egui::pos2(gutter_rect.right(), body.top()), body.max);
        let mut code_ui = ui.new_child(UiBuilder::new().max_rect(code_rect));

        let Self {
            document,
            highlight,
            plain,
            cache,
            pending_line,
            ..
        } = self;
        let plain = *plain;
        let mut layouter = |ui: &Ui, buffer: &dyn TextBuffer, _wrap_width: f32| {
            layout_galley(ui, buffer.as_str(), highlight, plain, cache)
        };
        let filter = EventFilter {
            horizontal_arrows: !menu_open,
            vertical_arrows: !menu_open,
            tab: !menu_open,
            escape: true,
        };
        let preserve_selection = pending_action.is_none()
            && (menu_open
                || ctx.input(|input| {
                    input.pointer.secondary_pressed()
                        || input.pointer.secondary_released()
                        || input.pointer.secondary_clicked()
                }));
        let (preserved_selection, preserved_undoer) = if preserve_selection {
            let state = egui::TextEdit::load_state(&ctx, params.id);
            let selection = state.as_ref().and_then(|state| state.cursor.char_range());
            let undoer = state.map(|state| state.undoer().clone());
            (selection, undoer)
        } else {
            (None, None)
        };
        let scroll = ScrollArea::both()
            .id_salt(params.id.with("scroll"))
            .auto_shrink([false, false])
            .show_viewport(&mut code_ui, |ui, viewport| {
                let mut edit = egui::TextEdit::multiline(document.text_mut())
                    .id(params.id)
                    .font(code_font())
                    .frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(8, 0)))
                    .desired_width(0.0)
                    .min_size(code_rect.size())
                    .event_filter(filter)
                    .layouter(&mut layouter)
                    .interactive(params.interactive)
                    .show(ui);
                if let Some(line) = pending_line.take() {
                    let text = document.text();
                    let start = text
                        .split_inclusive('\n')
                        .take(line.saturating_sub(1))
                        .map(|line| line.chars().count())
                        .sum::<usize>();
                    let cursor = egui::text::CCursor::new(start);
                    let place = edit.galley.pos_from_cursor(cursor);
                    ui.scroll_to_rect(
                        place.translate(edit.galley_pos.to_vec2()),
                        Some(egui::Align::Center),
                    );
                    edit.state
                        .cursor
                        .set_char_range(Some(egui::text::CCursorRange::one(cursor)));
                    edit.state.clone().store(ui.ctx(), params.id);
                }
                // The offset the text was painted at, which the scroll area's
                // returned state is a step ahead of while it scrolls.
                (edit, viewport.min.y)
            });
        let (edit, painted_offset) = scroll.inner;
        let primary_clicked_editor = edit
            .response
            .response
            .clicked_by(egui::PointerButton::Primary);
        let restore_range = (!primary_clicked_editor)
            .then_some(preserved_selection)
            .flatten();
        let restore_undoer = (!primary_clicked_editor)
            .then_some(preserved_undoer)
            .flatten();
        if restore_range.is_some() || restore_undoer.is_some() {
            if let Some(mut state) = egui::TextEdit::load_state(&ctx, params.id) {
                if let Some(range) = restore_range {
                    state.cursor.set_char_range(Some(range));
                }
                if let Some(undoer) = restore_undoer {
                    state.set_undoer(undoer);
                }
                egui::TextEdit::store_state(&ctx, params.id, state);
            }
        }
        let changed = edit.response.response.changed();
        if params.interactive {
            self.context_menu(
                &ctx,
                &edit.response.response,
                restore_range.or(edit.cursor_range),
                &edit.galley,
                params,
            );
        }
        if changed {
            self.modified = self.document.is_modified();
            self.touch();
        }
        if escape {
            ctx.memory_mut(|memory| {
                memory.surrender_focus(params.id);
                memory.request_focus(params.card_focus);
            });
        }

        // The gutter is painted after the text and clipped to its own column,
        // so horizontal scrolling never moves the line numbers.
        let painter = ui.painter().with_clip_rect(gutter_rect);
        painter.rect_filled(gutter_rect, 0.0, theme::BG_DEEP);
        painter.line_segment(
            [
                egui::pos2(gutter_rect.right() - 0.5, gutter_rect.top()),
                egui::pos2(gutter_rect.right() - 0.5, gutter_rect.bottom()),
            ],
            Stroke::new(1.0, theme::BORDER_HEADER),
        );
        let offset = painted_offset;
        let lines = self.document.text().matches('\n').count() + 1;
        let first = ((offset / ROW_HEIGHT).floor() as isize - 1).max(0) as usize;
        let visible = (gutter_rect.height() / ROW_HEIGHT).ceil() as usize + 3;
        let last = (first + visible).min(lines);
        for index in first..last {
            let top = scroll.inner_rect.top() + index as f32 * ROW_HEIGHT - offset;
            if top + ROW_HEIGHT < gutter_rect.top() || top > gutter_rect.bottom() {
                continue;
            }
            painter.text(
                egui::pos2(gutter_rect.right() - 8.0, top + 2.0),
                Align2::RIGHT_TOP,
                format!("{:>5}", index + 1),
                FontId::monospace(10.5),
                theme::TEXT_TERTIARY,
            );
        }
        EditorOutput { changed }
    }

    fn context_menu(
        &mut self,
        ctx: &egui::Context,
        response: &egui::Response,
        cursor_range: Option<egui::text::CCursorRange>,
        galley: &egui::Galley,
        params: &EditorParams<'_>,
    ) {
        let keyboard = response.has_focus()
            && ctx.input(|input| {
                input.events.iter().any(|event| {
                    matches!(
                        event,
                        Event::Key {
                            key: Key::Menu,
                            pressed: true,
                            ..
                        } | Event::Key {
                            key: Key::F10,
                            pressed: true,
                            modifiers: Modifiers { shift: true, .. },
                            ..
                        }
                    )
                })
            });
        let pointer = response.secondary_clicked();
        let popup_id = params.id.with("made-editor-menu");
        let from_keyboard_id = popup_id.with("keyboard");
        if keyboard || pointer {
            ctx.data_mut(|data| data.insert_temp(from_keyboard_id, keyboard && !pointer));
        }
        let anchored_to_widget = ctx
            .data(|data| data.get_temp::<bool>(from_keyboard_id))
            .unwrap_or(false);
        let popup = egui::Popup::menu(response)
            .id(popup_id)
            .open_memory((keyboard || pointer).then_some(egui::SetOpenCommand::Bool(true)));
        let popup = if anchored_to_widget {
            popup.anchor(response.rect)
        } else {
            popup.at_pointer_fixed()
        };

        popup.show(|ui| {
            let menu_width = theme::context_menu_width(
                ui,
                &["Cut", "Copy", "Paste", "Select All", "Undo", "Redo"],
            );
            ui.set_width(menu_width);
            let state = egui::TextEdit::load_state(ctx, params.id).unwrap_or_default();
            let text = self.document.text();
            let cursor_range = state
                .cursor
                .char_range()
                .or(cursor_range)
                .or_else(|| state.cursor.range(galley))
                .unwrap_or_else(|| egui::text::CCursorRange::one(galley.begin()));
            let current_undo_state = (cursor_range, text.to_owned());
            let has_selection = state
                .cursor
                .char_range()
                .is_some_and(|range| range.primary.index != range.secondary.index);
            let has_text = !text.is_empty();
            let has_undo = state.undoer().has_undo(&current_undo_state);
            let has_redo = state.undoer().has_redo(&current_undo_state);

            let mut trigger = |ui: &mut Ui,
                               key: &str,
                               label: &str,
                               enabled: bool,
                               action: EditorMenuAction| {
                if theme::context_menu_action(ui, popup_id.with(key), label, enabled, menu_width)
                    .activated
                {
                    self.pending_action = Some(action);
                    ctx.memory_mut(|memory| memory.request_focus(params.id));
                    ctx.request_repaint();
                    ui.close();
                }
            };

            trigger(ui, "cut", "Cut", has_selection, EditorMenuAction::Cut);
            trigger(ui, "copy", "Copy", has_selection, EditorMenuAction::Copy);
            trigger(ui, "paste", "Paste", true, EditorMenuAction::Paste);
            trigger(
                ui,
                "select-all",
                "Select All",
                has_text,
                EditorMenuAction::SelectAll,
            );
            ui.separator();
            trigger(ui, "undo", "Undo", has_undo, EditorMenuAction::Undo);
            trigger(ui, "redo", "Redo", has_redo, EditorMenuAction::Redo);
        });
    }
}

/// Lines of `text` as a viewer counts them: a final line break does not start
/// another line.
fn display_lines(text: &str) -> usize {
    let breaks = text.bytes().filter(|byte| *byte == b'\n').count();
    if text.is_empty() || text.ends_with('\n') {
        breaks
    } else {
        breaks + 1
    }
}

/// Turns the clipboard keys into the events the text edit understands, and
/// normalizes line breaks of text that arrives from outside to LF.
///
/// Never called while a terminal has keyboard focus.
pub(crate) fn prepare_events(ctx: &egui::Context, paste: &dyn Fn() -> Option<String>) {
    let wants_paste = ctx.input(|input| {
        input.events.iter().any(|event| {
            matches!(event, Event::Key { key: Key::V, pressed: true, modifiers, .. }
                if is_plain_command(*modifiers))
        })
    });
    let clipboard = if wants_paste { paste() } else { None };
    ctx.input_mut(|input| {
        let events = std::mem::take(&mut input.events);
        input.events = events
            .into_iter()
            .filter_map(|event| match event {
                Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } if is_plain_command(modifiers) && matches!(key, Key::C | Key::X | Key::V) => {
                    match key {
                        Key::C => Some(Event::Copy),
                        Key::X => Some(Event::Cut),
                        _ => clipboard.as_deref().map(|text| Event::Paste(lf(text))),
                    }
                }
                Event::Paste(text) => Some(Event::Paste(lf(&text))),
                Event::Text(text) => Some(Event::Text(lf(&text))),
                other => Some(other),
            })
            .collect();
    });
}

fn is_plain_command(modifiers: Modifiers) -> bool {
    modifiers.command && !modifiers.shift && !modifiers.alt
}

/// The document keeps `\n` only; its own line endings come back on save.
fn lf(text: &str) -> String {
    text.replace("\r\n", "\n")
}

/// The galley for `text`, from the cache when neither the text nor the colors
/// changed.
fn layout_galley(
    ui: &Ui,
    text: &str,
    highlight: &Highlight,
    plain: bool,
    cache: &mut Option<GalleyCache>,
) -> Arc<egui::Galley> {
    if let Some(cached) = cache.as_ref() {
        if cached.highlight_revision == highlight.revision
            && cached.plain == plain
            && cached.text == text
        {
            return cached.galley.clone();
        }
    }
    let job = layout_job(text, highlight, plain);
    let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
    *cache = Some(GalleyCache {
        text: text.to_owned(),
        highlight_revision: highlight.revision,
        plain,
        galley: galley.clone(),
    });
    galley
}

fn text_format(color: egui::Color32) -> TextFormat {
    TextFormat {
        font_id: code_font(),
        color,
        line_height: Some(ROW_HEIGHT),
        ..Default::default()
    }
}

/// The text with the colors of `highlight`.
///
/// Lines the highlight was made for, found by comparing both texts from the
/// start and from the end, keep their spans; any other line is plain. Every
/// byte of `text` is in the job exactly once, as the text edit requires.
fn layout_job(text: &str, highlight: &Highlight, plain: bool) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.wrap.max_width = f32::INFINITY;
    job.keep_trailing_whitespace = true;
    let lines: Vec<&str> = text.split('\n').collect();
    let aligned = if plain {
        Aligned::default()
    } else {
        Aligned::new(highlight, &lines)
    };
    for (index, line) in lines.iter().enumerate() {
        match aligned.spans_for(index, highlight, lines.len()) {
            Some(spans) => {
                for span in spans {
                    let color =
                        egui::Color32::from_rgb(span.color[0], span.color[1], span.color[2]);
                    let mut format = text_format(color);
                    format.italics = span.italic;
                    if span.underline {
                        format.underline = Stroke::new(1.0, color);
                    }
                    job.append(&span.text, 0.0, format);
                }
            }
            None if !line.is_empty() => {
                job.append(line, 0.0, text_format(theme::TEXT_PRIMARY));
            }
            None => {}
        }
        if index + 1 < lines.len() {
            job.append("\n", 0.0, text_format(theme::TEXT_SECONDARY));
        }
    }
    job
}

/// How many leading and trailing lines of the text equal those the highlight
/// was made for.
#[derive(Default)]
struct Aligned {
    head: usize,
    tail: usize,
}

impl Aligned {
    fn new(highlight: &Highlight, lines: &[&str]) -> Self {
        let highlighted = highlight.text_lines;
        let shortest = lines.len().min(highlighted);
        let matches = |highlight_index: usize, line: &str| {
            highlight
                .lines
                .get(highlight_index)
                .map_or(line.is_empty(), |spans| line_is(spans, line))
        };
        let head = (0..shortest)
            .take_while(|index| matches(*index, lines[*index]))
            .count();
        let tail = (0..shortest - head)
            .take_while(|back| matches(highlighted - 1 - back, lines[lines.len() - 1 - back]))
            .count();
        Self { head, tail }
    }

    /// The spans of text line `index`, when the highlight covers it.
    fn spans_for<'a>(
        &self,
        index: usize,
        highlight: &'a Highlight,
        line_count: usize,
    ) -> Option<&'a [crate::explorer_view::PreviewSpan]> {
        let highlight_index = if index < self.head {
            index
        } else if index + self.tail >= line_count && self.tail > 0 {
            highlight.text_lines - (line_count - index)
        } else {
            return None;
        };
        highlight
            .lines
            .get(highlight_index)
            .map(|line| line.spans.as_slice())
    }
}

/// Whether the spans of `line` spell exactly `text`.
fn line_is(line: &PreviewLine, text: &str) -> bool {
    let mut rest = text;
    for span in &line.spans {
        match rest.strip_prefix(span.text.as_str()) {
            Some(remaining) => rest = remaining,
            None => return false,
        }
    }
    rest.is_empty()
}
