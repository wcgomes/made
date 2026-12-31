//! The panel while the user comments on a frozen page.

use std::path::{Path, PathBuf};

use eframe::egui::{
    self, Align, CornerRadius, EventFilter, FontId, Key, PointerButton, Pos2, Rect, Sense, Stroke,
    StrokeKind, Ui, UiBuilder,
};

use super::feedback::{
    badge_center, Feedback, FittedImage, Saving, BADGE, CASING, MARK, MARK_CASING, MARK_EDGE,
    OUTLINE,
};
use super::view::{band, button, cut_to, image_rect, paint_page, BUTTON_INSET};
use super::{BrowserLayout, PageState};
use crate::terminal_view::TerminalPane;
use crate::theme::{self, Layout};
use crate::workbench::{CommentImage, Workbench};

/// A pointer that moved less than this while it was down clicked.
const DRAG_FROM: f32 = 4.0;
/// `Done` and `Remove`.
const COMMENT_ICONS: f32 = 50.0;
/// Without a text; it grows with it.
const COMMENT_SIZE: egui::Vec2 = egui::vec2(300.0, 62.0);
/// Between the edge of the comment and its field, and around the field's text.
const COMMENT_PAD: f32 = 7.0;
const COMMENT_MARGIN: i8 = 2;
/// In a panel narrower than this a page that waits says so over the page.
const WAITS_BELOW: f32 = 560.0;
const WAITS: &str = "The page waits for an answer: finish here first";
/// Below this the hint has no room beside the actions.
const HINT_FROM: f32 = 60.0;

const ADD: &str = "Add to message";

const REFUSED: &str = "The agent's message did not take the comments.";

/// The picture, where it went.
enum Drawn {
    File(PathBuf),
    Image(FittedImage),
}

/// What the user chose in this frame.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Choice {
    Leave,
    Discard,
    Add,
}

impl Workbench {
    /// In place of the navigation, which would act on a page that is not seen.
    pub(super) fn feedback_toolbar(
        &mut self,
        ui: &mut Ui,
        toolbar: Rect,
        layout: &Layout,
        page: &PageState,
    ) {
        let ready = self.takes_feedback();
        let Some(mut feedback) = self.browser_mut().feedback.take() else {
            return;
        };
        let content = toolbar.shrink2(egui::vec2(layout.header_padding_x, 0.0));
        let row = |ui: &mut Ui, room: Rect, layout| {
            ui.new_child(UiBuilder::new().max_rect(room).layout(layout))
        };
        // Where the navigation begins, so the pages and the panel's own close
        // button stay apart from it.
        let mut left = row(ui, content, egui::Layout::left_to_right(Align::Center));
        let cancel = theme::icon_action_toned(
            &mut left,
            self.browser_id("cancel-comments"),
            theme::IconGlyph::Close,
            "Cancel",
            theme::ERROR,
            24.0,
            theme::BG_HEADER,
        );
        let mut choice = None;
        let saving = feedback.saving.is_some();
        let why = if saving {
            "Saving the image"
        } else if feedback.marks.is_empty() {
            "Click an element or drag over an area first"
        } else {
            "No agent takes a message in this tab"
        };
        let enabled = ready && !feedback.marks.is_empty() && !saving;
        let ends = content.with_max_x(toolbar.right() - BUTTON_INSET);
        let mut right = row(ui, ends, egui::Layout::right_to_left(Align::Center));
        let add = theme::primary_action(
            &mut right,
            self.browser_id("add-comments"),
            ADD,
            24.0,
            enabled,
            theme::BG_HEADER,
        );
        add.response
            .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, ADD));
        if add.activated {
            choice = Some(Choice::Add);
        }
        if std::mem::take(&mut feedback.focus_cancel) {
            cancel.response.request_focus();
        }
        feedback.controls.clear();
        feedback.controls.push(cancel.response.id);
        feedback.controls.push(add.response.id);
        let escaped = holds_escape(ui, &add.response) | holds_escape(ui, &cancel.response);
        if cancel.activated || escaped {
            choice = Some(Choice::Leave);
        }
        if !enabled {
            if add.response.has_focus() {
                let radius = CornerRadius::same(6);
                theme::paint_focus_ring(ui, add.response.rect, radius, theme::BG_HEADER);
                add.response.show_tooltip_text(why);
            }
            add.response.on_hover_text(why);
        }
        let room = Rect::from_min_max(
            egui::pos2(left.min_rect().right() + 6.0, content.top()),
            egui::pos2(right.min_rect().left() - 8.0, content.bottom()),
        );
        if room.width() >= HINT_FROM {
            let hint = if page.dialog.is_some() && toolbar.width() >= WAITS_BELOW {
                WAITS
            } else {
                "Click an element or drag over an area"
            };
            let mut text = row(ui, room, egui::Layout::left_to_right(Align::Center));
            let hint = egui::RichText::new(hint)
                .size(12.5)
                .color(theme::TEXT_SECONDARY);
            text.add(egui::Label::new(hint).truncate());
        }
        self.browser_mut().feedback = Some(feedback);
        self.choose_feedback(ui.ctx(), choice);
    }

    /// Whether an agent is there to get a message.
    fn takes_feedback(&self) -> bool {
        if self.is_outside_terminal() {
            self.chat_takes_comments()
        } else if self.terminal_target.agent().is_some() {
            self.terminal().is_some_and(TerminalPane::is_running)
        } else {
            !self.displayed_conversations().is_empty()
        }
    }

    fn choose_feedback(&mut self, ctx: &egui::Context, choice: Option<Choice>) {
        let (Some(choice), Some(feedback)) = (choice, &mut self.browser_mut().feedback) else {
            return;
        };
        if choice == Choice::Leave {
            feedback.saving = None;
        }
        match choice {
            Choice::Leave if !feedback.marks.is_empty() => {
                feedback.open = None;
                feedback.leaving = true;
                feedback.focus = true;
            }
            Choice::Leave | Choice::Discard => {
                self.browser_mut().feedback = None;
                self.browser_mut().view.page_focus_pending = true;
            }
            Choice::Add => self.save_feedback(),
        }
        ctx.request_repaint();
    }

    /// Draw and save the picture off the UI thread: it can have millions of
    /// pixels.
    fn save_feedback(&mut self) {
        let folder = self.paths.as_ref().map(|paths| paths.temp_dir.clone());
        let wake = self.wake.clone();
        let on_server = self.terminal_target.is_remote();
        let in_chat = self.is_outside_terminal();
        let limit = self.chat_image_bytes().unwrap_or(usize::MAX);
        let Some(feedback) = &mut self.browser_mut().feedback else {
            return;
        };
        feedback.problem = None;
        feedback.open = None;
        feedback.leaving = false;
        let picture = feedback.picture();
        if in_chat {
            let (sender, receiver) = std::sync::mpsc::channel();
            feedback.saving = Some(Saving::Memory(receiver));
            std::thread::spawn(move || {
                let _ = sender.send(picture.fitted(limit));
                wake.wake();
            });
            return;
        }
        let (sender, receiver) = std::sync::mpsc::channel();
        if on_server {
            // The agent reads it there, as it does a pasted image.
            feedback.saving = Some(Saving::File(receiver));
            let (done, drawn) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let png = picture.draw().and_then(|image| image.to_png());
                let _ = done.send(png.map_err(|error| error.to_string()));
                wake.wake();
            });
            self.upload_comment_image(CommentImage {
                drawn,
                answer: sender,
            });
            return;
        }
        let Some(folder) = folder else {
            feedback.problem = Some("There is no folder for the image.".to_owned());
            return;
        };
        feedback.saving = Some(Saving::File(receiver));
        std::thread::spawn(move || {
            let saved = picture
                .draw()
                .and_then(|image| made_platform::save_clipboard_image_png(&folder, &image));
            let _ = sender.send(saved.map_err(|error| error.to_string()));
            wake.wake();
        });
    }

    /// Put the picture, once it is ready, and the text into the message.
    pub(crate) fn finish_feedback(&mut self, ctx: &egui::Context) {
        let Some(feedback) = &mut self.browser_mut().feedback else {
            return;
        };
        let saved = match &feedback.saving {
            None => return,
            Some(Saving::File(path)) => path.try_recv().map(|path| path.map(Drawn::File)),
            Some(Saving::Memory(image)) => image.try_recv().map(|image| image.map(Drawn::Image)),
        };
        let saved = match saved {
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Ok(saved) => saved,
            Err(_) => Err("Saving stopped.".to_owned()),
        };
        feedback.saving = None;
        let added = saved
            .map_err(|error| format!("The image could not be saved: {error}"))
            .and_then(|drawn| match drawn {
                Drawn::File(path) => self.paste_feedback(&path),
                Drawn::Image(image) => self.attach_feedback(image),
            });
        match added {
            Ok(()) => {
                self.browser_mut().feedback = None;
                if self.browser().layout() == BrowserLayout::Full {
                    self.browser_mut().set_layout(BrowserLayout::Split);
                }
                self.sync_terminal_visibility(ctx);
                if self.visible && self.terminal_on_screen() {
                    self.request_terminal_focus(ctx);
                }
            }
            Err(problem) => {
                self.browser_mut().view.page_focus_pending = true;
                if let Some(feedback) = &mut self.browser_mut().feedback {
                    feedback.problem = Some(problem);
                }
            }
        }
        ctx.request_repaint();
    }

    /// Into the chat's field, at its cursor.
    fn attach_feedback(&mut self, image: FittedImage) -> Result<(), String> {
        if !self.takes_feedback() {
            return Err(REFUSED.to_owned());
        }
        let feedback = self.browser().feedback.as_ref();
        let text = feedback
            .map(|feedback| feedback.text(true))
            .ok_or(REFUSED)?;
        self.put_comments(image, &text)
    }

    fn paste_feedback(&mut self, path: &Path) -> Result<(), String> {
        if self.is_outside_terminal() || !self.takes_feedback() {
            return Err(REFUSED.to_owned());
        }
        let path = path.to_str().ok_or("The image has an unusable path.")?;
        // Agents attach a pasted path with a space only in quotes.
        let path = if path.contains(' ') {
            format!("\"{path}\"")
        } else {
            path.to_owned()
        };
        let lines = self.terminal().is_some_and(TerminalPane::takes_paste_lines);
        let feedback = self.browser().feedback.as_ref();
        let text = feedback.map(|feedback| feedback.text(lines));
        let pasted = text.is_some_and(|text| self.paste_image_and_text(&path, &text));
        pasted.then_some(()).ok_or_else(|| REFUSED.to_owned())
    }

    /// The frozen page with the user's marks.
    pub(super) fn feedback_page(&mut self, ui: &mut Ui, body: Rect, radius: u8, blocked: bool) {
        let answer = self.browser().take_elements();
        let Some(mut feedback) = self.browser_mut().feedback.take() else {
            return;
        };
        feedback.learn(answer);
        if feedback.waits() {
            let soon = std::time::Duration::from_millis(100);
            ui.ctx().request_repaint_after(soon);
        }
        let texture = feedback.texture.get_or_insert_with(|| {
            ui.ctx().load_texture(
                "made-browser-comments",
                std::sync::Arc::clone(&feedback.image),
                egui::TextureOptions::LINEAR,
            )
        });
        let density = ui.ctx().pixels_per_point();
        let image = image_rect(body, feedback.size, texture.size(), density);
        let (seen, part) = cut_to(body, image);
        paint_page(ui, body, radius, texture.id(), seen, part);

        let mut choice = None;
        if blocked {
            self.paint_marks(ui, &feedback, image);
        } else {
            choice = self.feedback_input(ui, &mut feedback, body, image, seen);
        }
        self.browser_mut().feedback = Some(feedback);
        self.choose_feedback(ui.ctx(), choice);
    }

    fn paint_marks(&self, ui: &Ui, feedback: &Feedback, image: Rect) {
        for mark in &feedback.marks {
            let rect = on_screen(mark.rect, feedback.size, image);
            ui.painter().add(outline(rect));
        }
        for (index, mark) in feedback.marks.iter().enumerate() {
            let center = badge_center(mark.rect, feedback.size);
            let center = to_screen(center, feedback.size, image);
            badge(ui, center, index + 1, feedback.open == Some(index));
        }
    }

    fn feedback_input(
        &mut self,
        ui: &mut Ui,
        feedback: &mut Feedback,
        body: Rect,
        image: Rect,
        seen: Rect,
    ) -> Option<Choice> {
        // First, so that all else lies over it.
        let page = self.page_response(ui, seen);
        if std::mem::take(&mut self.browser_mut().view.address_focus_pending) {
            feedback.focus_cancel = true;
        }
        let escape = ui.input(|input| input.key_pressed(Key::Escape));
        // Escape takes the keyboard from the panel's other controls first.
        let in_panel = page.has_focus() || ui.memory(|memory| memory.focused().is_none());
        let mut leaves = escape && in_panel;
        holds_escape(ui, &page);

        let mut choice = None;
        // What the pointer is on goes under the marks and the comment.
        let under = ui.painter().add(egui::Shape::Noop);
        self.paint_marks(ui, feedback, image);
        let mut opened = None;
        for (index, mark) in feedback.marks.iter().enumerate() {
            let center = badge_center(mark.rect, feedback.size);
            let center = to_screen(center, feedback.size, image);
            let area = Rect::from_center_size(center, egui::Vec2::splat(BADGE * 2.0));
            let id = self.browser_id("mark").with(index);
            let response = ui.interact(area, id, Sense::click());
            let name = match mark.comment.as_str() {
                "" => format!("Mark {}: no comment", index + 1),
                comment => format!("Mark {}: {comment}", index + 1),
            };
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
            if response.has_focus() {
                let ring = Stroke::new(2.0, theme::ACCENT);
                ui.painter().circle_stroke(center, BADGE + 3.0, ring);
            }
            feedback.controls.push(id);
            leaves |= holds_escape(ui, &response);
            if response.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if response.clicked() {
                opened = Some(index);
            }
        }

        let mut covered = body.top();
        if feedback.leaving {
            leaves = false;
            let count = feedback.marks.len();
            let text = match count {
                1 => "Discard this comment?".to_owned(),
                count => format!("Discard these {count} comments?"),
            };
            let mut keep = escape && in_panel;
            let focus = std::mem::take(&mut feedback.focus);
            covered = notice(ui, body, &text, theme::TEXT_PRIMARY, 2, |ui, last| {
                if last {
                    return;
                }
                let discard = button(ui, "Discard");
                if discard.clicked() {
                    choice = Some(Choice::Discard);
                }
                let stays = button(ui, "Keep");
                if focus {
                    stays.request_focus();
                }
                feedback.controls.extend([discard.id, stays.id]);
                keep |= holds_escape(ui, &discard) | holds_escape(ui, &stays) | stays.clicked();
            });
            if keep && choice.is_none() {
                feedback.leaving = false;
                page.request_focus();
            }
        } else if let Some(problem) = feedback.problem.clone() {
            let mut dismissed = false;
            covered = notice(ui, body, &problem, theme::ERROR, 0, |ui, last| {
                dismissed |= last
                    && theme::icon_action(
                        ui,
                        self.browser_id("dismiss-comment-error"),
                        theme::IconGlyph::Close,
                        "Dismiss",
                        false,
                        24.0,
                        theme::BG_CARD,
                    )
                    .activated;
            });
            feedback
                .controls
                .push(self.browser_id("dismiss-comment-error"));
            if dismissed {
                feedback.problem = None;
                page.request_focus();
            }
        } else if body.width() < WAITS_BELOW && self.browser().page().dialog.is_some() {
            covered = notice(ui, body, WAITS, theme::TEXT_PRIMARY, 0, |_, _| {});
        }

        if feedback.leaving {
            self.hold_keyboard(ui, feedback);
            return choice;
        }
        if feedback.saving.is_some() {
            self.hold_keyboard(ui, feedback);
            return leaves.then_some(Choice::Leave);
        }
        let field = feedback.open.map(|index| {
            leaves = false;
            self.comment_field(ui, feedback, index, body, image, &page)
        });
        self.hold_keyboard(ui, feedback);
        let pointed = self.place_marks(ui, feedback, &page, image, covered, field);
        if let Some(rect) = pointed {
            ui.painter().set(under, outline(rect));
        }
        if let Some(index) = opened {
            feedback.open_comment(index);
            ui.ctx().request_repaint();
        }
        leaves.then_some(Choice::Leave)
    }

    /// After the last control of the mode: Tab goes on with the first one
    /// instead of the terminal, which would take every further Tab, and F6
    /// leaves from each control as it does from the page.
    fn hold_keyboard(&mut self, ui: &Ui, feedback: &mut Feedback) {
        let end = self.browser_id("comment-controls-end");
        let end = ui.interact(
            Rect::from_min_size(ui.min_rect().min, egui::Vec2::ZERO),
            end,
            Sense::focusable_noninteractive(),
        );
        if end.has_focus() {
            if let Some(first) = feedback.controls.first() {
                ui.memory_mut(|memory| memory.request_focus(*first));
                ui.ctx().request_repaint();
            }
        }
        let focused = ui.memory(|memory| memory.focused());
        let here = focused.is_some_and(|id| feedback.controls.contains(&id));
        if here && ui.input(|input| input.key_pressed(Key::F6)) {
            if self.terminal_on_screen() {
                self.request_terminal_focus(ui.ctx());
            } else {
                feedback.focus_cancel = true;
            }
            ui.ctx().request_repaint();
        }
    }

    /// The comment of a mark, near it. Returns where it is.
    fn comment_field(
        &mut self,
        ui: &mut Ui,
        feedback: &mut Feedback,
        index: usize,
        body: Rect,
        image: Rect,
        page: &egui::Response,
    ) -> Rect {
        let Some(mark) = feedback.marks.get_mut(index) else {
            feedback.open = None;
            return Rect::NOTHING;
        };
        let rect = on_screen(mark.rect, feedback.size, image).intersect(body);
        let most = body.size() - egui::Vec2::splat(16.0);
        let least = COMMENT_SIZE.min(most);
        let font = FontId::proportional(12.5);
        let field_width = least.x - 2.0 * COMMENT_PAD - COMMENT_ICONS - 6.0;
        let around = 2.0 * f32::from(COMMENT_MARGIN);
        let text = ui.painter().layout(
            mark.comment.clone(),
            font.clone(),
            theme::TEXT_PRIMARY,
            field_width - around,
        );
        let height = text.size().y + around + 2.0 * COMMENT_PAD;
        let size = egui::vec2(least.x, height.clamp(least.y, most.y));
        // On the side where an empty one fits, so that it does not jump while
        // it grows.
        let below = rect.bottom() + 8.0;
        let above = rect.top() - 8.0 - BADGE;
        let top = if below + least.y + 8.0 <= body.bottom() || above - least.y < body.top() + 8.0 {
            below
        } else {
            above - size.y
        };
        let room = body.shrink(8.0);
        let corner = egui::pos2(
            rect.left()
                .clamp(room.left(), (room.right() - size.x).max(room.left())),
            top.clamp(room.top(), (room.bottom() - size.y).max(room.top())),
        );
        let card = Rect::from_min_size(corner, size);
        // Its clicks are not for the page under it.
        let id = self.browser_id("comment-card");
        ui.interact(card, id, Sense::CLICK | Sense::DRAG);
        let radius = CornerRadius::same(6);
        let shadow = egui::epaint::Shadow {
            offset: [0, 2],
            blur: 12,
            spread: 0,
            color: egui::Color32::from_black_alpha(120),
        };
        ui.painter().add(shadow.as_shape(card, radius));
        ui.painter().rect_filled(card, radius, theme::BG_CARD);

        let inner = card.shrink(COMMENT_PAD);
        let area = Rect::from_min_max(
            inner.min,
            egui::pos2(inner.right() - COMMENT_ICONS - 6.0, inner.bottom()),
        );
        let mut inside = ui.new_child(UiBuilder::new().max_rect(area));
        inside.set_clip_rect(area.expand(2.0).intersect(inside.clip_rect()));
        let id = self.browser_id("comment-field");
        // It scrolls only when the whole panel is too low for the text.
        let shown = egui::ScrollArea::vertical()
            .id_salt(id)
            .max_height(area.height())
            .show(&mut inside, |ui| {
                ui.add(
                    egui::TextEdit::multiline(&mut mark.comment)
                        .id(id)
                        .frame(egui::Frame::NONE)
                        .margin(egui::Margin::same(COMMENT_MARGIN))
                        .hint_text("What is wrong here? (optional)")
                        .text_color(theme::TEXT_PRIMARY)
                        .desired_width(field_width - around)
                        .desired_rows(2)
                        // Enter closes it.
                        .return_key(None)
                        .font(font),
                )
            });
        let field = shown.inner;
        if field.changed() {
            mark.comment = mark.comment.replace(['\r', '\n'], " ");
        }
        let (text, name) = (mark.comment.clone(), format!("Comment {}", index + 1));
        field.widget_info(|| egui::WidgetInfo::text_edit(true, "", text.clone(), &name));
        if std::mem::take(&mut feedback.focus) {
            field.request_focus();
        }
        let ring = if field.has_focus() {
            Stroke::new(1.5, theme::ACCENT)
        } else {
            Stroke::new(1.0, theme::BORDER)
        };
        ui.painter()
            .rect_stroke(card, radius, ring, StrokeKind::Inside);
        feedback.controls.push(field.id);
        // Its arrows move the cursor.
        let mut done = holds_keys(ui, field.id, true)
            || field.has_focus() && ui.input(|input| input.key_pressed(Key::Enter));
        let beside = Rect::from_min_max(egui::pos2(area.right() + 6.0, inner.top()), inner.max);
        let mut side = ui.new_child(
            UiBuilder::new()
                .max_rect(beside)
                .layout(egui::Layout::left_to_right(Align::Min)),
        );
        side.spacing_mut().item_spacing.x = 2.0;
        let mut icon = |part, glyph, label, tone| {
            let id = self.browser_id(part);
            feedback.controls.push(id);
            let action =
                theme::icon_action_toned(&mut side, id, glyph, label, tone, 24.0, theme::BG_CARD);
            done |= holds_keys(&side, id, false);
            action.activated
        };
        let closed = icon(
            "close-comment",
            theme::IconGlyph::Check,
            "Done",
            theme::ACCENT,
        );
        let removed = icon(
            "remove-mark",
            theme::IconGlyph::Trash,
            "Remove",
            theme::ERROR,
        );
        done |= closed;
        if removed {
            feedback.remove(index);
        } else if done {
            feedback.open = None;
        }
        if removed || done {
            page.request_focus();
            ui.ctx().request_repaint();
        }
        card
    }

    /// Mark what is clicked or dragged over. Returns what the pointer is on.
    fn place_marks(
        &self,
        ui: &Ui,
        feedback: &mut Feedback,
        page: &egui::Response,
        image: Rect,
        covered: f32,
        field: Option<Rect>,
    ) -> Option<Rect> {
        let size = feedback.size;
        let free = |at: Pos2| at.y >= covered && !field.is_some_and(|field| field.contains(at));
        let to_page = |at: Pos2| {
            let at = (at - image.min) / image.size() * size;
            egui::pos2(at.x.clamp(0.0, size.x), at.y.clamp(0.0, size.y))
        };
        if page.drag_started_by(PointerButton::Primary) {
            let from = ui.input(|input| input.pointer.press_origin());
            feedback.drag = from.filter(|at| free(*at)).map(to_page);
        }
        if let (Some(from), Some(at)) = (feedback.drag, page.interact_pointer_pos()) {
            let to = to_page(at);
            let area = on_screen(Rect::from_two_pos(from, to), size, image);
            if page.drag_stopped_by(PointerButton::Primary) {
                feedback.drag = None;
                if area.width().max(area.height()) < DRAG_FROM {
                    feedback.mark_at(from);
                } else {
                    feedback.mark_area(from, to);
                }
                ui.ctx().request_repaint();
                return None;
            }
            return Some(area);
        }
        feedback.drag = None;
        if page.clicked_by(PointerButton::Primary) {
            if let Some(at) = page.interact_pointer_pos().filter(|at| free(*at)) {
                feedback.mark_at(to_page(at));
                ui.ctx().request_repaint();
            }
            return None;
        }
        let at = page.hover_pos().filter(|at| free(*at))?;
        ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
        let element = feedback.element_at(to_page(at))?;
        Some(on_screen(element.rect, size, image).intersect(image))
    }
}

/// Escape stays with `response` while that has the keyboard. Returns whether
/// it was pressed there.
fn holds_escape(ui: &Ui, response: &egui::Response) -> bool {
    holds_keys(ui, response.id, false)
}

/// As [`holds_escape`], for the arrows too.
fn holds_keys(ui: &Ui, id: egui::Id, arrows: bool) -> bool {
    let focused = ui.memory(|memory| memory.has_focus(id));
    if focused {
        let filter = EventFilter {
            escape: true,
            horizontal_arrows: arrows,
            vertical_arrows: arrows,
            ..Default::default()
        };
        ui.memory_mut(|memory| memory.set_focus_lock_filter(id, filter));
    }
    focused && ui.input(|input| input.key_pressed(Key::Escape))
}

fn to_screen(at: Pos2, page: egui::Vec2, image: Rect) -> Pos2 {
    image.min + at.to_vec2() / page * image.size()
}

fn on_screen(rect: Rect, page: egui::Vec2, image: Rect) -> Rect {
    Rect::from_min_max(
        to_screen(rect.min, page, image),
        to_screen(rect.max, page, image),
    )
}

fn outline(rect: Rect) -> egui::Shape {
    let line = |width, color| {
        let stroke = Stroke::new(width, color);
        egui::Shape::rect_stroke(rect, CornerRadius::ZERO, stroke, StrokeKind::Middle)
    };
    let casing = line(OUTLINE + 2.0 * CASING, MARK_CASING);
    egui::Shape::Vec(vec![casing, line(OUTLINE, MARK)])
}

fn badge(ui: &Ui, center: Pos2, number: usize, open: bool) {
    let fill = if open { MARK_EDGE } else { MARK };
    ui.painter()
        .circle_filled(center, BADGE + CASING, MARK_CASING);
    ui.painter().circle_filled(center, BADGE, fill);
    ui.painter().text(
        center,
        egui::Align2::CENTER_CENTER,
        number.to_string(),
        FontId::proportional(if number < 100 { 12.5 } else { 9.5 }),
        egui::Color32::WHITE,
    );
}

/// A [`band`] over the page instead of beside it: the marks stay in place.
fn notice(
    ui: &mut Ui,
    body: Rect,
    text: &str,
    color: egui::Color32,
    actions: usize,
    add: impl FnMut(&mut Ui, bool),
) -> f32 {
    let back = ui.painter().add(egui::Shape::Noop);
    let bottom = band(ui, body, text, color, actions, add);
    let area = Rect::from_min_max(body.min, egui::pos2(body.right(), bottom));
    ui.painter().set(
        back,
        egui::epaint::RectShape::filled(area, CornerRadius::ZERO, theme::BG_CARD),
    );
    bottom
}
