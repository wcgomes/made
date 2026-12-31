//! The sessions side of the Open workspace screen: a header with the filter
//! and Refresh, one row per active and per stored session, and the quiet lines
//! under them.

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontId, Sense, Stroke, Ui, UiBuilder,
};
use jiff::tz::TimeZone;

use crate::app::{AppModel, SessionDelete};
use crate::git_discard_view::{
    armed_row_button, fade_row_glyph, row_button, row_button_reveal, RowButton,
};
use made_remote::sessions::ActiveStatus;

use crate::recent_sessions::{
    age_text, full_time, now_ms, RecentSessions, SessionRow, HEADING_ROWS,
};
use crate::session_map::SessionActivity;
use crate::theme::{self, IconGlyph, Layout};
use crate::tooltip;
use crate::ui::{middle_ellipsized, paint_status_dot, picker_control_id};

/// Widest the filter field grows.
const FILTER_WIDTH: f32 = 200.0;
/// Height of the quiet lines: the end of a cut list and the failed programs.
const QUIET_LINE: f32 = 30.0;
/// Space kept between the parts of a row's lines.
const PART_GAP: f32 = 12.0;
/// Most of a row's second line a branch takes.
const BRANCH_SHARE: f32 = 0.4;
/// Side of a row's buttons.
const BUTTON: f32 = 24.0;
/// Size of a row's second line.
const DETAIL_SIZE: f32 = 10.5;

/// The list's single focusable container.
pub fn session_list_id() -> egui::Id {
    egui::Id::unique("made-session-list")
}

/// The filter field.
pub fn session_filter_id() -> egui::Id {
    egui::Id::unique("made-session-filter")
}

/// Stable id for the row at `index` of the filtered list.
pub fn session_row_id(index: usize) -> egui::Id {
    egui::Id::unique(("made-session-row", index))
}

/// The trash button of the row at `index` of the filtered list.
pub fn session_trash_id(index: usize) -> egui::Id {
    egui::Id::unique(("made-session-trash", index))
}

/// A control of the deletion confirmation in a session row: `confirm` or
/// `cancel`.
pub fn session_confirm_id(action: &str) -> egui::Id {
    egui::Id::unique(("made-session-confirm", action))
}

/// Height of one session row.
pub fn session_row_height(compact: bool) -> f32 {
    if compact {
        40.0
    } else {
        44.0
    }
}

/// What the sessions side asks of the screen.
#[derive(Default)]
pub(crate) struct SessionsOutput {
    /// Open the session in this row.
    pub open: Option<usize>,
    /// Ask whether to delete the session in this row.
    pub ask_delete: Option<usize>,
    /// The answer to that question.
    pub answer_delete: Option<bool>,
    /// Escape was used by the filter and must not close the screen.
    pub escape_used: bool,
}

/// Lay the side out in `rect` below a header `header` tall. `alone` tells that
/// the folder side is hidden, so keys nothing else has go to the list.
pub(crate) fn sessions_side_ui(
    model: &mut AppModel,
    ui: &mut Ui,
    layout: &Layout,
    rect: egui::Rect,
    header: f32,
    alone: bool,
) -> SessionsOutput {
    let mut output = SessionsOutput::default();
    let opening = model.screen_session_opening();
    let host = model
        .open_workspace()
        .map(crate::open_workspace::OpenWorkspace::selected_host);
    let mut delete = std::mem::take(model.session_delete());
    if let Some(sessions) = model.screen_sessions_mut() {
        let running = host.and_then(|host| {
            (0..sessions.len()).find(|index| {
                sessions
                    .row(*index)
                    .is_some_and(|row| delete.is_running(host, &row.key))
            })
        });
        let rows = RowStates {
            opening,
            running,
            delete: &mut delete,
        };
        side_ui(
            sessions,
            ui,
            layout,
            (rect, header),
            alone,
            rows,
            &mut output,
        );
    }
    *model.session_delete() = delete;
    output
}

/// What stands apart from the list and shows in its rows.
struct RowStates<'a> {
    /// The row whose session the server is checking.
    opening: Option<usize>,
    /// The row whose session is being deleted.
    running: Option<usize>,
    delete: &'a mut SessionDelete,
}

fn side_ui(
    sessions: &mut RecentSessions,
    ui: &mut Ui,
    layout: &Layout,
    (rect, header): (egui::Rect, f32),
    alone: bool,
    rows: RowStates<'_>,
    output: &mut SessionsOutput,
) {
    let (head, body) = rect.split_top_bottom_at_y(rect.top() + header);
    header_ui(sessions, ui, layout, head, output);
    ui.painter().line_segment(
        [
            egui::pos2(head.left(), head.bottom() - 0.5),
            egui::pos2(head.right(), head.bottom() - 0.5),
        ],
        Stroke::new(1.0, theme::BORDER_HEADER),
    );
    let pad_x = side_padding(layout);
    let mut list = body;
    if let Some(text) = sessions.failure_text() {
        // In place of the list when nothing else could be read, else at the
        // bottom of the side.
        let alone = sessions.is_empty() && sessions.state_text().is_none();
        let line = if alone {
            egui::Rect::from_min_size(body.min, egui::vec2(body.width(), QUIET_LINE))
        } else {
            let (above, line) = body.split_top_bottom_at_y(body.bottom() - QUIET_LINE);
            ui.painter().line_segment(
                [
                    egui::pos2(line.left(), line.top() + 0.5),
                    egui::pos2(line.right(), line.top() + 0.5),
                ],
                Stroke::new(1.0, theme::BORDER_HEADER),
            );
            list = above;
            line
        };
        failure_ui(ui, line, pad_x, &text, &sessions.failure_reasons());
        if alone {
            return;
        }
    }
    let inset = if layout.compact { 6.0 } else { 8.0 };
    let pad_y = if layout.compact { 2.0 } else { 4.0 };
    let list = list.shrink2(egui::vec2(inset, pad_y));
    if let Some(text) = sessions.state_text() {
        theme::paint_ellipsized_centered(
            ui.painter(),
            rect.left() + pad_x,
            list.top() + 14.0,
            text.as_str(),
            FontId::proportional(theme::BODY_SIZE),
            theme::TEXT_SECONDARY,
            rect.width() - 2.0 * pad_x,
        );
        let line = egui::Rect::from_min_size(list.min, egui::vec2(list.width(), 28.0));
        let response = ui.interact(line, picker_control_id("sessions-state"), Sense::hover());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, text.clone()));
    }
    list_ui(sessions, ui, layout, list, alone, rows, output);
}

fn side_padding(layout: &Layout) -> f32 {
    if layout.compact {
        10.0
    } else {
        12.0
    }
}

fn header_ui(
    sessions: &mut RecentSessions,
    ui: &mut Ui,
    layout: &Layout,
    rect: egui::Rect,
    output: &mut SessionsOutput,
) {
    let inner = rect.shrink2(egui::vec2(side_padding(layout), 0.0));
    let title = ui.painter().text(
        egui::pos2(inner.left(), inner.center().y),
        Align2::LEFT_CENTER,
        if sessions.has_active() {
            "Sessions"
        } else {
            "Recent sessions"
        },
        FontId::proportional(theme::BODY_SIZE),
        theme::TEXT_PRIMARY,
    );
    let action = theme::icon_action_extent(layout.button_height);
    let field_height = if layout.compact { 24.0 } else { 26.0 };
    let field_right = inner.right() - action - 8.0;
    let field = egui::Rect::from_min_max(
        egui::pos2(
            (field_right - FILTER_WIDTH).max(title.right() + PART_GAP),
            inner.center().y - field_height / 2.0,
        ),
        egui::pos2(field_right, inner.center().y + field_height / 2.0),
    );
    filter_ui(sessions, ui, field, output);
    let mut slot = ui.new_child(
        UiBuilder::new()
            .max_rect(egui::Rect::from_center_size(
                egui::pos2(inner.right() - action / 2.0, inner.center().y),
                egui::Vec2::splat(action),
            ))
            .layout(egui::Layout::left_to_right(Align::Center)),
    );
    // It keeps its focus while a read runs, and only looks busy.
    let reading = sessions.is_reading();
    if reading {
        slot.multiply_opacity(theme::LAUNCH_DISABLED_OPACITY);
    }
    let refresh = theme::icon_action(
        &mut slot,
        picker_control_id("refresh-sessions"),
        IconGlyph::Refresh,
        if reading {
            "Reading sessions…"
        } else {
            "Refresh sessions"
        },
        false,
        layout.button_height,
        theme::BG_CARD,
    );
    if refresh.activated {
        sessions.refresh();
    }
}

fn filter_ui(
    sessions: &mut RecentSessions,
    ui: &mut Ui,
    field: egui::Rect,
    output: &mut SessionsOutput,
) {
    let id = session_filter_id();
    ui.painter()
        .rect_filled(field, CornerRadius::same(4), theme::BG_SELECTED);
    theme::paint_icon(
        ui.painter(),
        egui::Rect::from_center_size(
            egui::pos2(field.left() + 14.0, field.center().y),
            egui::Vec2::splat(14.0),
        ),
        IconGlyph::Search,
        theme::TEXT_TERTIARY,
    );
    let text_rect = egui::Rect::from_min_max(
        egui::pos2(field.left() + 26.0, field.top()),
        egui::pos2(field.right() - 8.0, field.bottom()),
    );
    let mut field_ui = ui.new_child(
        UiBuilder::new()
            .max_rect(text_rect)
            .layout(egui::Layout::left_to_right(Align::Center)),
    );
    field_ui.spacing_mut().interact_size.y = field.height();
    let mut draft = sessions.filter().to_owned();
    let response = egui::TextEdit::singleline(&mut draft)
        .id(id)
        .frame(egui::Frame::NONE)
        .margin(egui::Margin::ZERO)
        .align(Align2::LEFT_CENTER)
        .font(FontId::proportional(theme::SECTION_SIZE))
        .text_color(theme::TEXT_PRIMARY)
        .hint_text(
            egui::RichText::new("Filter sessions")
                .font(FontId::proportional(theme::SECTION_SIZE))
                .color(theme::TEXT_TERTIARY),
        )
        .desired_width(text_rect.width())
        .clip_text(true)
        .show(&mut field_ui)
        .response
        .response;
    let (enter, escape) = ui.input(|input| {
        (
            input.key_pressed(egui::Key::Enter),
            input.key_pressed(egui::Key::Escape),
        )
    });
    if response.lost_focus() && escape {
        output.escape_used = true;
        if !draft.is_empty() {
            draft.clear();
            response.request_focus();
        }
    } else if response.lost_focus() && enter {
        response.request_focus();
    }
    sessions.set_filter(&draft);
    if response.has_focus() {
        theme::paint_focus_ring(ui, field, CornerRadius::same(4), theme::BG_CARD);
        // Taken here, or the list would move on with the same key.
        let down =
            ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown));
        if down && !sessions.is_empty() {
            sessions.select(0);
            ui.memory_mut(|memory| memory.request_focus(session_list_id()));
        }
    }
    let response = response.on_hover_text("Filter by title, folder, branch or program");
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Filter sessions"));
}

/// The line that names the programs whose sessions could not be read.
fn failure_ui(ui: &mut Ui, line: egui::Rect, pad_x: f32, text: &str, reasons: &str) {
    let icon = egui::Rect::from_center_size(
        egui::pos2(line.left() + pad_x + 8.0, line.center().y),
        egui::Vec2::splat(16.0),
    );
    theme::paint_icon(ui.painter(), icon, IconGlyph::Warning, theme::WARNING);
    let left = icon.right() + 6.0;
    theme::paint_ellipsized_centered(
        ui.painter(),
        left,
        line.center().y,
        text,
        FontId::proportional(theme::META_SIZE),
        theme::TEXT_SECONDARY,
        line.right() - pad_x - left,
    );
    let response = ui.interact(line, picker_control_id("sessions-failed"), Sense::hover());
    let label = format!("{text}\n{reasons}");
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, label.clone()));
    response.on_hover_ui(|ui| {
        tooltip::begin(ui);
        tooltip::title(ui, text, |ui, icon| {
            theme::paint_icon(ui.painter(), icon, IconGlyph::Warning, theme::WARNING);
        });
        for reason in reasons.lines() {
            tooltip::note(ui, reason);
        }
    });
}

/// The status of an active row as a tab's dot shows it.
fn row_activity(row: &SessionRow) -> Option<SessionActivity> {
    row.active.as_ref().map(|active| match active.status {
        ActiveStatus::Attention => SessionActivity::Attention,
        ActiveStatus::Running => SessionActivity::Busy,
        ActiveStatus::Idle | ActiveStatus::Open => SessionActivity::Idle,
    })
}

/// The mark of what runs the session of `row`.
fn paint_row_mark(ui: &Ui, rect: egui::Rect, row: &SessionRow) {
    match row.tui {
        Some(tui) => tooltip::paint_mark(ui, rect, tui.descriptor().mark),
        None => theme::paint_icon(
            ui.painter(),
            rect,
            IconGlyph::Terminal,
            theme::TEXT_SECONDARY,
        ),
    }
}

/// The tooltip of a row: everything it stands for.
fn row_tooltip_ui(ui: &mut Ui, row: &SessionRow) {
    let program = row.label();
    tooltip::begin(ui);
    tooltip::title(ui, &row.title, |ui, icon| paint_row_mark(ui, icon, row));
    let status = row_activity(row).zip(row.status_word());
    let note = match row.status_word() {
        Some(word) if status.is_none() => format!("{word} · {program}"),
        _ if row.in_background() => format!("{program} · in background"),
        _ => program.to_owned(),
    };
    tooltip::status(ui, status, Some(&note));
    tooltip::path(ui, &row.directory_text());
    if let Some(problem) = row.problem() {
        tooltip::warning(ui, problem);
    }
    if let Some(branch) = &row.branch {
        tooltip::branch(ui, branch);
    }
    if let Some(reason) = row.outside_made() {
        tooltip::warning(ui, reason);
    }
    if row.updated_ms != 0 {
        tooltip::time(ui, &full_time(row.updated_ms, &TimeZone::system()));
    }
}

/// What the row asks before it deletes its session or ends its terminal.
fn delete_question(row: &SessionRow, stops: bool) -> String {
    let what = match (row.is_terminal(), stops) {
        (true, _) => "Stop",
        (false, true) => "Stop and delete",
        (false, false) => "Delete",
    };
    format!("{what} “{}”?", row.title)
}

/// The tooltip of a row that asks whether to delete its session.
fn delete_tooltip_ui(ui: &mut Ui, row: &SessionRow, stops: bool) {
    let program = row.label();
    tooltip::begin(ui);
    let title = delete_question(row, stops);
    tooltip::title(ui, &title, |ui, icon| {
        theme::paint_icon(ui.painter(), icon, IconGlyph::Trash, theme::ERROR);
    });
    let what = if row.is_terminal() {
        "The terminal ends, with the command that it runs".to_owned()
    } else if stops {
        format!("Stopped and permanently deleted from {program}")
    } else {
        format!("Permanently deleted from {program}")
    };
    tooltip::text(ui, &what, theme::TEXT_SECONDARY, |ui, icon| {
        paint_row_mark(ui, icon, row);
    });
    if stops && !row.is_terminal() && row.active.as_ref().is_some_and(|active| active.in_tab) {
        tooltip::note(ui, "Its tab closes");
    }
    tooltip::warning(ui, "This cannot be undone");
}

fn list_ui(
    sessions: &mut RecentSessions,
    ui: &mut Ui,
    layout: &Layout,
    rect: egui::Rect,
    alone: bool,
    states: RowStates<'_>,
    output: &mut SessionsOutput,
) {
    let pointed = ui
        .input(|input| input.pointer.hover_pos())
        .is_some_and(|at| rect.contains(at));
    sessions.hold(pointed);
    if sessions.is_empty() || rect.height() < 1.0 {
        // No list to give the keyboard back to, now or later.
        states.delete.restore_focus = false;
        return;
    }
    let row_height = session_row_height(layout.compact);
    let focus = session_list_id();
    ui.memory_mut(|memory| {
        memory.set_focus_lock_filter(
            focus,
            egui::EventFilter {
                tab: false,
                horizontal_arrows: false,
                vertical_arrows: true,
                escape: false,
            },
        );
    });
    // The selected row's trash must exist for Tab to reach it.
    let keyboard_in_list = ui.memory(|memory| memory.has_focus(focus));
    let response = ui.interact(rect, focus, Sense::click());
    if std::mem::take(&mut states.delete.restore_focus) || response.clicked() {
        response.request_focus();
    }
    let name = if sessions.has_active() {
        "Sessions"
    } else {
        "Recent sessions"
    };
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::List, true, name));
    if response.has_focus() && sessions.selection().is_none() {
        // The fill of the selected row is what shows the keyboard is here.
        sessions.select(0);
    }
    if response.has_focus() || (alone && ui.memory(|memory| memory.focused().is_none())) {
        let page = ((rect.height() / row_height) as isize - 1).max(1);
        list_keys(sessions, ui, page, output);
    }

    let truncated = sessions.truncated_text();
    let rows = sessions.len();
    let end = sessions.row_position(rows) * row_height;
    let note = sessions.recent_note();
    let quiet = truncated.as_deref().or(note);
    let content = end + quiet.map_or(0.0, |_| QUIET_LINE);
    let mut offset = sessions
        .take_scroll_jump()
        .map(|position| position * row_height);
    if let Some(row) = sessions.take_reveal() {
        let at = offset.unwrap_or(sessions.scroll_position() * row_height);
        let row_top = sessions.row_position(row) * row_height;
        let bottom = if row + 1 == rows {
            // The last row brings the line under it along.
            content
        } else {
            row_top + row_height
        };
        // The first row of a section brings its heading along.
        let top = if row == 0 || row == sessions.active_len() {
            row_top - HEADING_ROWS * row_height
        } else {
            row_top
        }
        .max(0.0);
        offset = Some(at.min(top).max(bottom - rect.height()));
    }
    let mut scroll = egui::ScrollArea::vertical()
        .id_salt("made-session-list")
        .auto_shrink([false, false])
        .max_height(rect.height());
    if let Some(offset) = offset {
        scroll = scroll
            .animated(false)
            .vertical_scroll_offset(offset.clamp(0.0, (content - rect.height()).max(0.0)));
    }
    let now = now_ms();
    let zone = TimeZone::system();
    let mut clicked = None;
    let mut list = ui.new_child(UiBuilder::new().max_rect(rect));
    let shown = scroll.show_viewport(&mut list, |ui, viewport| {
        ui.set_height(content);
        let origin = ui.max_rect().min;
        let width = ui.available_width();
        // Two rows more than fit cover the headings above the first one.
        let first = ((viewport.top() / row_height).max(0.0) as usize).saturating_sub(2);
        let last = ((viewport.bottom() / row_height).ceil().max(0.0) as usize).min(rows);
        for (text, position) in ["Active sessions", "Recent sessions"]
            .into_iter()
            .zip(sessions.headings())
        {
            if let Some(position) = position {
                let top = origin.y + position * row_height;
                heading_ui(ui, origin.x, top, row_height, width, text);
            }
        }
        let selection = sessions.selection();
        for index in first..last {
            let Some(row) = sessions.row(index) else {
                break;
            };
            let at = egui::Rect::from_min_size(
                origin + egui::vec2(0.0, sessions.row_position(index) * row_height),
                egui::vec2(width, row_height),
            );
            let opening = states.opening == Some(index);
            let age = if opening {
                "Opening…".to_owned()
            } else if let Some(status) = row.status_text() {
                status
            } else {
                age_text(row.updated_ms, now, &zone)
            };
            let selected = selection == Some(index);
            let state = RowView {
                rect: at,
                index,
                row,
                age: &age,
                selected,
                keyboard: selected && keyboard_in_list,
                deletable: row.can_delete() && !opening && !states.delete.is_busy(),
                running: states.running == Some(index),
            };
            if row_ui(ui, state, states.delete, output) {
                clicked = Some(index);
            }
        }
        if let Some(text) = quiet {
            ui.painter().text(
                origin + egui::vec2(width / 2.0, end + QUIET_LINE / 2.0),
                Align2::CENTER_CENTER,
                text,
                FontId::proportional(theme::META_SIZE),
                theme::TEXT_TERTIARY,
            );
        }
    });
    sessions.set_scroll_position(shown.state.clamped_offset().y / row_height);
    if let Some(index) = clicked {
        sessions.select(index);
        ui.memory_mut(|memory| memory.request_focus(focus));
        output.open = Some(index);
    }
}

/// The quiet heading of a section.
fn heading_ui(ui: &Ui, left: f32, top: f32, row_height: f32, width: f32, text: &str) {
    let rect = egui::Rect::from_min_size(
        egui::pos2(left, top),
        egui::vec2(width, HEADING_ROWS * row_height),
    );
    ui.painter().text(
        egui::pos2(rect.left() + 14.0, rect.center().y),
        Align2::LEFT_CENTER,
        text,
        FontId::proportional(theme::META_SIZE),
        theme::TEXT_TERTIARY,
    );
    let response = ui.interact(rect, picker_control_id(text), Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, text));
}

/// Move the selection with the list's keys, and take the row that Enter opens
/// or Delete asks about.
fn list_keys(sessions: &mut RecentSessions, ui: &Ui, page: isize, output: &mut SessionsOutput) {
    let events = ui.input(|input| input.events.clone());
    for event in events {
        let egui::Event::Key {
            key,
            pressed: true,
            repeat,
            modifiers,
            ..
        } = event
        else {
            continue;
        };
        let delete = (key == egui::Key::Delete && modifiers.is_none())
            || (key == egui::Key::Backspace && modifiers.mac_cmd);
        if delete && !repeat {
            output.ask_delete = sessions.selection();
        }
        if modifiers.any() {
            continue;
        }
        match key {
            egui::Key::ArrowDown => sessions.move_selection(1),
            egui::Key::ArrowUp => sessions.move_selection(-1),
            egui::Key::PageDown => sessions.move_selection(page),
            egui::Key::PageUp => sessions.move_selection(-page),
            egui::Key::Home => sessions.select(0),
            egui::Key::End => sessions.select(usize::MAX),
            egui::Key::Enter if !repeat => output.open = sessions.selection(),
            _ => {}
        }
    }
}

/// One row and how it stands.
struct RowView<'a> {
    rect: egui::Rect,
    index: usize,
    row: &'a SessionRow,
    age: &'a str,
    selected: bool,
    /// It is selected and the list has the keyboard.
    keyboard: bool,
    /// Its session can be deleted now.
    deletable: bool,
    /// Its session is being deleted.
    running: bool,
}

/// One session. Returns whether it was clicked.
fn row_ui(
    ui: &mut Ui,
    state: RowView<'_>,
    delete: &mut SessionDelete,
    output: &mut SessionsOutput,
) -> bool {
    let RowView {
        rect,
        index,
        row,
        age,
        selected,
        ..
    } = state;
    let response = ui.interact(rect, session_row_id(index), Sense::CLICK);
    let usable = row.can_open();
    let stops = delete.stops();
    let confirming = delete.is_confirming(&row.key);
    // The buttons lie on the row and take its hover.
    let pointed = ui
        .input(|input| input.pointer.hover_pos())
        .is_some_and(|at| rect.contains(at) && ui.clip_rect().contains(at));
    let hovered = response.hovered() || pointed || confirming;
    let fill = rect.shrink2(egui::vec2(4.0, 0.0));
    let color = if selected {
        theme::BG_SELECTED
    } else if hovered {
        theme::BG_HOVER
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect_filled(fill, CornerRadius::same(6), color);

    // The right end holds the age, the trash, the confirmation or the busy mark.
    let slot = egui::Rect::from_center_size(
        egui::pos2(fill.right() - 4.0 - BUTTON / 2.0, fill.center().y),
        egui::Vec2::splat(BUTTON),
    );
    let check = slot.translate(egui::vec2(-BUTTON - 2.0, 0.0));
    let show_trash = state.deletable
        && !confirming
        && (pointed
            || state.keyboard
            || ui.memory(|memory| memory.has_focus(session_trash_id(index))));
    let buttons = egui::Id::unique(("made-session-buttons", &row.key));
    let trash_reveal = row_button_reveal(ui, buttons.with("trash"), show_trash);
    let confirm_reveal = row_button_reveal(ui, buttons.with("confirm"), confirming);

    let mut content = ui.new_child(UiBuilder::new().max_rect(fill));
    if !usable && row.problem().is_some() && !row.folder_missing() && !confirming {
        content.multiply_opacity(theme::LAUNCH_DISABLED_OPACITY);
    }
    let mark = egui::Rect::from_center_size(
        egui::pos2(fill.left() + 18.0, fill.center().y),
        egui::Vec2::splat(16.0),
    );
    paint_row_mark(&content, mark, row);
    let left = mark.right() + 10.0;
    if confirming {
        // The question sits right beside its check and x.
        let right = check.left() - 8.0;
        let question = content.painter().layout_job(theme::ellipsized_job(
            delete_question(row, stops),
            FontId::proportional(theme::BODY_SIZE),
            theme::TEXT_PRIMARY,
            (right - left).max(1.0),
        ));
        content.painter().galley(
            egui::pos2(
                (right - question.size().x).max(left),
                fill.center().y - question.size().y / 2.0,
            ),
            question,
            theme::TEXT_PRIMARY,
        );
    } else {
        let right = fill.right() - 10.0;
        let title_y = fill.center().y - 8.0;
        let covered = state.running || show_trash || trash_reveal > 0.0;
        let age = content.painter().layout_no_wrap(
            age.to_owned(),
            FontId::proportional(theme::META_SIZE),
            theme::TEXT_TERTIARY,
        );
        let age_left = right - age.size().x;
        // An active row's word follows its status dot, which stays when the
        // trash takes the word's place.
        let status = row_activity(row);
        let age_left = match status.filter(|_| !state.running) {
            Some(status) => {
                let dot = (age_left - 8.0).min(slot.left() - 6.0);
                paint_status_dot(&content, egui::pos2(dot, title_y), status, 1.0);
                dot - 2.0
            }
            None => age_left,
        };
        if !state.running && trash_reveal < 1.0 {
            content.painter().galley_with_override_text_color(
                egui::pos2(right - age.size().x, title_y - age.size().y / 2.0),
                age,
                theme::TEXT_TERTIARY.gamma_multiply(1.0 - trash_reveal),
            );
        }
        theme::paint_ellipsized_centered(
            content.painter(),
            left,
            title_y,
            row.title.as_str(),
            FontId::proportional(13.0),
            if selected || hovered {
                theme::TEXT_PRIMARY
            } else {
                theme::TEXT_SECONDARY
            },
            // It ends before the trash too, so it never moves for it.
            (age_left.min(slot.left()) - PART_GAP - left).max(1.0),
        );
        let detail_right = if covered { slot.left() - 8.0 } else { right };
        detail_ui(&content, left, detail_right, fill.center().y + 9.0, row);
    }

    if response.hovered() && usable && !confirming {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let clicked = response.clicked() && !confirming;
    let description = if confirming && row.is_terminal() {
        format!(
            "Stop the terminal “{}” and the command that it runs. This cannot be undone.",
            row.title
        )
    } else if confirming && stops {
        let tab = row.active.as_ref().is_some_and(|active| active.in_tab);
        format!(
            "Stop “{}” and permanently delete it from {}.{} This cannot be undone.",
            row.title,
            row.label(),
            if tab { " Its tab closes." } else { "" }
        )
    } else if confirming {
        format!(
            "Permanently delete “{}” from {}. This cannot be undone.",
            row.title,
            row.label()
        )
    } else {
        row.description()
    };
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::Role::Button,
            usable && !confirming,
            selected,
            description.clone(),
        )
    });
    response.on_hover_ui(|ui| {
        if confirming {
            delete_tooltip_ui(ui, row, stops);
        } else {
            row_tooltip_ui(ui, row);
        }
    });

    let trash = if row.is_terminal() {
        "Stop terminal"
    } else {
        "Delete session"
    };
    if !show_trash {
        fade_row_glyph(ui, slot, IconGlyph::Trash, trash_reveal);
    }
    if !confirming {
        fade_row_glyph(ui, check, IconGlyph::Check, confirm_reveal);
        fade_row_glyph(ui, slot, IconGlyph::Close, confirm_reveal);
    }
    if state.running {
        egui::Spinner::new().color(theme::ACCENT).paint_at(
            ui,
            egui::Rect::from_center_size(slot.center(), egui::Vec2::splat(12.0)),
        );
    } else if confirming {
        // Left to right, so Tab goes from check to x.
        let confirmed = armed_row_button(
            ui,
            RowButton {
                id: session_confirm_id("confirm"),
                rect: check,
                glyph: IconGlyph::Check,
                name: if row.is_terminal() {
                    "Confirm stop"
                } else {
                    "Confirm delete"
                },
                tooltip: None,
                tone: theme::ACCENT,
                enabled: true,
                reveal: confirm_reveal,
            },
            &row.key,
            &mut delete.arming,
        );
        let cancelled = row_button(
            ui,
            RowButton {
                id: session_confirm_id("cancel"),
                rect: slot,
                glyph: IconGlyph::Close,
                name: "Cancel",
                tooltip: None,
                tone: theme::ERROR,
                enabled: true,
                reveal: confirm_reveal,
            },
        );
        if std::mem::take(&mut delete.focus_pending) {
            ui.memory_mut(|memory| memory.request_focus(session_confirm_id("confirm")));
        }
        if confirmed || cancelled {
            output.answer_delete = Some(confirmed);
        }
    } else if show_trash
        && row_button(
            ui,
            RowButton {
                id: session_trash_id(index),
                rect: slot,
                glyph: IconGlyph::Trash,
                name: &format!("{trash} {}", row.title),
                tooltip: Some(trash),
                tone: theme::ERROR,
                enabled: true,
                reveal: trash_reveal,
            },
        )
    {
        output.ask_delete = Some(index);
    }
    clicked
}

/// The quiet second line: the folder, then the branch or what is wrong with
/// the folder. The folder gives way first. One that no longer exists has the
/// warning color, and a warning glyph before what is wrong.
fn detail_ui(ui: &Ui, left: f32, right: f32, y: f32, row: &SessionRow) {
    const ICON: f32 = 14.0;
    let color = if row.folder_missing() {
        theme::WARNING
    } else {
        theme::TEXT_TERTIARY
    };
    let icon_at = |x: f32| egui::Rect::from_center_size(egui::pos2(x, y), egui::Vec2::splat(10.0));
    let folder_font = FontId::monospace(DETAIL_SIZE);
    let width = right - left;
    let (text, font, icon, limit) = match (row.problem(), &row.branch) {
        (Some(problem), _) => {
            let icon = if row.folder_missing() { ICON } else { 0.0 };
            let font = FontId::proportional(DETAIL_SIZE);
            (problem, font, icon, width - icon)
        }
        (None, Some(branch)) => (
            branch.as_str(),
            folder_font.clone(),
            ICON,
            width * BRANCH_SHARE - ICON,
        ),
        (None, None) => ("", folder_font.clone(), 0.0, 0.0),
    };
    let trailing = (!text.is_empty()).then(|| {
        let natural = ui
            .painter()
            .layout_no_wrap(text.to_owned(), font.clone(), color)
            .size()
            .x;
        natural.ceil().min(limit)
    });
    let reserved = trailing.map_or(0.0, |text| PART_GAP + icon + text);
    let folder_width = (width - reserved).max(1.0);
    let folder = theme::paint_ellipsized_centered(
        ui.painter(),
        left,
        y,
        middle_ellipsized(ui, &row.folder, &folder_font, folder_width),
        folder_font,
        color,
        folder_width,
    );
    let Some(trailing) = trailing else {
        return;
    };
    let mut x = left + folder.size().x + PART_GAP;
    if icon > 0.0 {
        let glyph = if row.folder_missing() {
            IconGlyph::Warning
        } else {
            IconGlyph::Branch
        };
        theme::paint_icon(ui.painter(), icon_at(x + 5.0), glyph, color);
        x += icon;
    }
    theme::paint_ellipsized_centered(ui.painter(), x, y, text, font, color, trailing + 1.0);
}
