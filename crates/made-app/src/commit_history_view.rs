//! The `COMMITS` section of the git view: the commit list with its graph, and
//! the files of the commits the user expanded.
//!
//! [`CommitHistory`] is the state of one workspace, local or remote. It says
//! which read is due ([`CommitHistory::take_request`]) and takes the answer
//! ([`CommitHistory::apply`]); the workbench runs the reads, off the UI thread
//! or on the server. One read runs at a time. Opening a file is returned to
//! the pane, which shows it in the file view.

use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

use eframe::egui::{
    self, epaint::CubicBezierShape, Align, Color32, CornerRadius, FontId, Pos2, Rect, ScrollArea,
    Sense, Shape, Stroke, StrokeKind, Ui, UiBuilder,
};
use made_remote::git_history::{
    Commit, CommitFiles, CommitId, CommitList, CommitRef, CommittedFile, HistoryQuery, HistoryRead,
    HISTORY_PAGE, MAX_COMMIT_FILES, MAX_HISTORY_COMMITS,
};

use crate::commit_graph::{self, GraphRow, NodeShape, SegmentPart, HEAD_LANE};
use crate::explorer_icons;
use crate::explorer_view::{change_kind_color, paint_entry_icon, paint_status_dot, quiet_line};
use crate::sanitize::sanitize_display;
use crate::theme;

/// Height of a commit, file or message row.
const ROW: f32 = 24.0;
/// Height of the `COMMITS` title.
const TITLE_HEIGHT: f32 = 24.0;
/// Height of the area that drags the section's size.
const DIVIDER_HEIGHT: f32 = 7.0;
/// Least height of the changes and of the section.
pub const MIN_PART: f32 = 60.0;
/// Share of the body the section starts with.
pub const DEFAULT_SHARE: f32 = 1.0 / 3.0;
/// Wait after a failed read before the list is read again.
pub const RETRY_AFTER: Duration = Duration::from_secs(30);
/// Distance between two lanes.
const LANE_PITCH: f32 = 12.0;
/// Center of the first lane, from the row's left edge.
const FIRST_LANE: f32 = 10.0;
/// Most of a row's width the graph may take.
const GRAPH_SHARE: f32 = 0.4;
/// Widest reference label.
const MAX_LABEL: f32 = 112.0;

const VIOLET: Color32 = Color32::from_rgb(0xC3, 0xA2, 0xE8);
const PINK: Color32 = Color32::from_rgb(0xE5, 0x8A, 0xB5);
const CYAN: Color32 = Color32::from_rgb(0x5C, 0xCA, 0xD0);

/// The color of a lane of [`commit_graph`].
fn lane_color(lane: u8) -> Color32 {
    match lane {
        HEAD_LANE => theme::ACCENT,
        1 => theme::INFO,
        2 => theme::WARNING,
        3 => VIOLET,
        4 => PINK,
        _ => CYAN,
    }
}

/// A file of a commit the user activated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitFileOpen {
    /// The commit.
    pub commit: CommitId,
    /// Its first parent.
    pub parent: Option<CommitId>,
    /// The file.
    pub file: CommittedFile,
}

/// What a row stands for. It names the same thing in the next list, whatever
/// its index there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum RowKey {
    Commit(CommitId),
    File(CommitId, usize),
    /// The line under a commit that is no file: reading, none, failed.
    Note(CommitId),
    /// Files left out: outside the root.
    Outside(CommitId),
    /// Files left out: too many.
    Truncated(CommitId),
    /// The line below the last commit.
    End,
}

#[derive(Debug, Clone, Copy)]
struct Row {
    key: RowKey,
    /// Index of the commit it belongs to.
    commit: usize,
}

#[derive(Debug)]
enum FilesState {
    Reading,
    Ready(CommitFiles),
    Failed(String),
}

/// The commit list of one workspace.
#[derive(Debug)]
pub struct CommitHistory {
    open: bool,
    /// The section's part of the body height.
    share: f32,
    list: Option<CommitList>,
    graph: Vec<GraphRow>,
    /// Commits asked for by the last list.
    listed_limit: u32,
    /// Commits to ask for next.
    limit: u32,
    /// Why the last list read failed.
    failed: Option<String>,
    /// The server cannot read the history at all.
    unsupported: Option<String>,
    /// The list is to be read again.
    due: bool,
    /// The section was painted since the last look for a read.
    shown: bool,
    /// No list read before this moment.
    rest_until: Option<Instant>,
    in_flight: Option<HistoryQuery>,
    /// There is someone to ask: always locally, over SSH while connected.
    reachable: bool,
    status_serial: Option<u64>,
    expanded: HashSet<CommitId>,
    files: HashMap<CommitId, FilesState>,
    files_due: VecDeque<CommitId>,
    rows: Vec<Row>,
    rows_stale: bool,
    cursor: Option<RowKey>,
    /// The cursor was moved by keyboard, so its details show.
    details_by_key: bool,
    /// Scroll offset of the last frame, and one to go to.
    offset: f32,
    go_to: Option<f32>,
}

impl Default for CommitHistory {
    fn default() -> Self {
        Self {
            open: true,
            share: DEFAULT_SHARE,
            list: None,
            graph: Vec::new(),
            listed_limit: 0,
            limit: HISTORY_PAGE,
            failed: None,
            unsupported: None,
            due: true,
            shown: false,
            rest_until: None,
            in_flight: None,
            reachable: true,
            status_serial: None,
            expanded: HashSet::new(),
            files: HashMap::new(),
            files_due: VecDeque::new(),
            rows: Vec::new(),
            rows_stale: true,
            cursor: None,
            details_by_key: false,
            offset: 0.0,
            go_to: None,
        }
    }
}

/// The widget ids of the section.
#[derive(Debug, Clone, Copy)]
pub struct CommitHistoryIds {
    scope: egui::Id,
}

impl CommitHistoryIds {
    /// The ids under the explorer card's `scope`.
    pub fn new(scope: egui::Id) -> Self {
        Self {
            scope: scope.with("commit-history"),
        }
    }

    /// The `COMMITS` title.
    pub fn title(&self) -> egui::Id {
        self.scope.with("title")
    }

    /// The divider.
    pub fn divider(&self) -> egui::Id {
        self.scope.with("divider")
    }

    /// The list, its one Tab stop.
    pub fn list(&self) -> egui::Id {
        self.scope.with("list")
    }

    /// The row at `index`.
    pub fn row(&self, index: usize) -> egui::Id {
        self.scope.with(("row", index))
    }
}

impl CommitHistory {
    /// Whether the section is expanded.
    pub const fn is_open(&self) -> bool {
        self.open
    }

    /// Collapse or restore the section.
    pub fn set_open(&mut self, open: bool) {
        self.open = open;
    }

    /// The commits shown.
    pub fn commits(&self) -> &[Commit] {
        self.list.as_ref().map_or(&[], |list| &list.commits)
    }

    /// Whether the files of `commit` show.
    pub fn is_expanded(&self, commit: &CommitId) -> bool {
        self.expanded.contains(commit)
    }

    /// Why the list is not up to date, when a read failed or none can be made.
    pub fn failure(&self) -> Option<&str> {
        self.unsupported.as_deref().or(self.failed.as_deref())
    }

    /// The explorer root changed: nothing of the earlier one stays but the
    /// section's size and whether it is expanded.
    pub fn reset(&mut self) {
        *self = Self {
            open: self.open,
            share: self.share,
            reachable: self.reachable,
            unsupported: self.unsupported.take(),
            ..Self::default()
        };
    }

    /// The status was read; `serial` tells finished reads apart.
    pub fn note_status(&mut self, serial: u64) {
        if self.status_serial.replace(serial) != Some(serial) {
            self.due = true;
        }
    }

    /// Whether the server can be asked. With a new connection the list is read
    /// again, and so is what the last one did not answer.
    pub fn set_reachable(&mut self, reachable: bool) {
        if reachable && !self.reachable {
            self.lost();
            self.unsupported = None;
            self.rest_until = None;
            self.due = true;
        }
        self.reachable = reachable;
    }

    /// The read in flight went without an answer and may be asked again.
    pub fn lost(&mut self) {
        match self.in_flight.take() {
            Some(HistoryQuery::Log { .. }) => self.due = true,
            Some(HistoryQuery::Files { commit, .. }) => self.files_due.push_front(commit),
            None => {}
        }
    }

    /// The read in flight ended without a usable answer.
    pub fn fail(&mut self, reason: &str, now: Instant) {
        if let Some(query) = self.in_flight {
            self.apply(&query, HistoryRead::unavailable(reason), now);
        }
    }

    /// The server's helper predates the history.
    pub fn needs_updated_helper(&mut self, reason: &str) {
        self.in_flight = None;
        self.unsupported = Some(reason.to_owned());
    }

    /// A read may start.
    const fn idle(&self) -> bool {
        self.reachable && self.in_flight.is_none() && self.unsupported.is_none()
    }

    /// The read in flight.
    #[cfg(test)]
    pub(crate) const fn reading(&self) -> Option<HistoryQuery> {
        self.in_flight
    }

    /// The section is on screen, so its reads may run.
    pub fn note_shown(&mut self) {
        self.shown = true;
    }

    /// The read to run now, if any. A section that is collapsed, or was not on
    /// screen since the last call, asks for nothing.
    pub fn take_request(&mut self, now: Instant) -> Option<HistoryQuery> {
        let shown = std::mem::take(&mut self.shown);
        if !shown || !self.open || !self.idle() {
            return None;
        }
        while let Some(commit) = self.files_due.pop_front() {
            if !self.expanded.contains(&commit) {
                self.files.remove(&commit);
                continue;
            }
            let parent = self.commits().iter().find(|listed| listed.id == commit);
            if let Some(parent) = parent.map(|listed| listed.parents.first().copied()) {
                self.in_flight = Some(HistoryQuery::Files { commit, parent });
                return self.in_flight;
            }
        }
        if !self.due || self.rest_until.is_some_and(|until| now < until) {
            return None;
        }
        self.due = false;
        let known = self
            .list
            .as_ref()
            .filter(|_| self.failed.is_none() && self.listed_limit == self.limit)
            .map(|list| list.refs);
        self.in_flight = Some(HistoryQuery::Log {
            limit: self.limit,
            known,
        });
        self.in_flight
    }

    /// Take the answer to `query`. An answer to anything but the read in
    /// flight is dropped.
    pub fn apply(&mut self, query: &HistoryQuery, read: HistoryRead, now: Instant) {
        if self.in_flight.as_ref() != Some(query) {
            return;
        }
        self.in_flight = None;
        match *query {
            HistoryQuery::Log { limit, known } => match read {
                HistoryRead::Log(list) => {
                    self.settled();
                    self.listed_limit = limit;
                    self.show_list(list);
                }
                HistoryRead::Unchanged if known.is_some() => self.settled(),
                other => {
                    self.failed = Some(failure_reason(other));
                    self.rest_until = Some(now + RETRY_AFTER);
                    self.due = true;
                }
            },
            HistoryQuery::Files { commit, .. } => {
                let state = match read {
                    HistoryRead::Files(files) => FilesState::Ready(files),
                    other => FilesState::Failed(failure_reason(other)),
                };
                let anchor = self.anchor();
                self.files.insert(commit, state);
                self.rows_stale = true;
                self.restore(anchor);
            }
        }
    }

    fn settled(&mut self) {
        self.failed = None;
        self.rest_until = None;
    }

    fn show_list(&mut self, list: CommitList) {
        let anchor = self.anchor();
        self.graph = commit_graph::layout(&list.commits);
        let listed: HashSet<CommitId> = list.commits.iter().map(|commit| commit.id).collect();
        self.expanded.retain(|commit| listed.contains(commit));
        self.files.retain(|commit, _| listed.contains(commit));
        self.list = Some(list);
        self.rows_stale = true;
        self.restore(anchor);
    }

    /// The first row in view and those after it, with how far it is scrolled
    /// out. `None` at the top, where the newest commits are to show.
    fn anchor(&mut self) -> Option<(Vec<RowKey>, f32)> {
        self.ensure_rows();
        let first = (self.offset / ROW).floor();
        (self.offset > 0.5).then(|| {
            let after = self.rows.iter().skip(first as usize);
            (
                after.map(|row| row.key).collect(),
                self.offset - first * ROW,
            )
        })
    }

    /// Put the first row of `anchor` that still exists back where it was.
    fn restore(&mut self, anchor: Option<(Vec<RowKey>, f32)>) {
        self.ensure_rows();
        let Some((keys, within)) = anchor else {
            return;
        };
        let places: HashMap<RowKey, usize> = self
            .rows
            .iter()
            .enumerate()
            .map(|(index, row)| (row.key, index))
            .collect();
        if let Some(index) = keys.iter().find_map(|key| places.get(key)) {
            self.offset = *index as f32 * ROW + within;
            self.go_to = Some(self.offset);
        }
    }

    fn ensure_rows(&mut self) {
        if !std::mem::take(&mut self.rows_stale) {
            return;
        }
        self.rows.clear();
        let Some(list) = &self.list else {
            return;
        };
        for (index, commit) in list.commits.iter().enumerate() {
            let id = commit.id;
            let mut push = |key| self.rows.push(Row { key, commit: index });
            push(RowKey::Commit(id));
            if !self.expanded.contains(&id) {
                continue;
            }
            match self.files.get(&id) {
                Some(FilesState::Ready(files)) => {
                    (0..files.files.len()).for_each(|file| push(RowKey::File(id, file)));
                    if files.truncated {
                        push(RowKey::Truncated(id));
                    }
                    if files.outside > 0 {
                        push(RowKey::Outside(id));
                    }
                    if files.files.is_empty() && files.outside == 0 {
                        push(RowKey::Note(id));
                    }
                }
                _ => push(RowKey::Note(id)),
            }
        }
        if list.more {
            self.rows.push(Row {
                key: RowKey::End,
                commit: list.commits.len().saturating_sub(1),
            });
        }
    }

    fn toggle(&mut self, commit: CommitId) {
        if !self.expanded.remove(&commit) {
            self.expanded.insert(commit);
            if !matches!(
                self.files.get(&commit),
                Some(FilesState::Ready(_) | FilesState::Reading)
            ) {
                self.files.insert(commit, FilesState::Reading);
                self.files_due.push_back(commit);
            }
        }
        self.rows_stale = true;
    }

    /// The end of the list came into view: read the next page.
    fn reach_end(&mut self) {
        if self.limit == self.listed_limit && self.limit < MAX_HISTORY_COMMITS {
            self.limit = (self.limit + HISTORY_PAGE).min(MAX_HISTORY_COMMITS);
            self.due = true;
        }
    }

    fn file(&self, commit: &CommitId, file: usize) -> Option<&CommittedFile> {
        match self.files.get(commit) {
            Some(FilesState::Ready(files)) => files.files.get(file),
            _ => None,
        }
    }

    /// Do what activating the row does.
    fn activate(&mut self, row: Row) -> Option<CommitFileOpen> {
        match row.key {
            RowKey::Commit(id) => {
                self.toggle(id);
                None
            }
            RowKey::File(id, file) => Some(CommitFileOpen {
                commit: id,
                parent: self.commits().get(row.commit)?.parents.first().copied(),
                file: self.file(&id, file)?.clone(),
            }),
            _ => None,
        }
    }

    /// Paint the section and its divider at the bottom of `body`, and return
    /// what is left above for the changes, with the file the user opened.
    pub(crate) fn section_ui(
        &mut self,
        ui: &mut Ui,
        body: Rect,
        ids: &CommitHistoryIds,
    ) -> (Rect, Option<CommitFileOpen>) {
        let title_top = if self.open {
            let height = self.divider_ui(ui, body, ids);
            body.bottom() - height
        } else {
            (body.bottom() - TITLE_HEIGHT).max(body.top())
        };
        let title = Rect::from_min_max(
            egui::pos2(body.left(), title_top),
            egui::pos2(body.right(), (title_top + TITLE_HEIGHT).min(body.bottom())),
        );
        ui.painter().hline(
            title.x_range(),
            title_top - DIVIDER_HEIGHT / 2.0,
            Stroke::new(1.0, theme::BORDER_HEADER),
        );
        self.title_ui(ui, title, ids);
        let changes = Rect::from_min_max(
            body.min,
            egui::pos2(body.right(), (title_top - DIVIDER_HEIGHT).max(body.top())),
        );
        let mut opened = None;
        if self.open {
            self.note_shown();
            let rect = Rect::from_min_max(egui::pos2(body.left(), title.bottom()), body.max);
            if rect.height() > 0.0 {
                let mut list = ui.new_child(UiBuilder::new().max_rect(rect));
                list.set_clip_rect(rect.intersect(ui.clip_rect()));
                opened = self.body_ui(&mut list, ids);
            }
            // The next frame starts the read this one found due.
            if self.idle() {
                let rest = self
                    .rest_until
                    .map(|until| until.saturating_duration_since(Instant::now()))
                    .unwrap_or_default();
                if !self.files_due.is_empty() {
                    ui.ctx().request_repaint();
                } else if self.due {
                    ui.ctx().request_repaint_after(rest);
                }
            }
        }
        (changes, opened)
    }

    /// Paint and drag the divider; returns the section's height.
    fn divider_ui(&mut self, ui: &mut Ui, body: Rect, ids: &CommitHistoryIds) -> f32 {
        let room = (body.height() - DIVIDER_HEIGHT).max(1.0);
        // Too low for both parts: they share what there is.
        let bound = |height: f32| {
            if room >= 2.0 * MIN_PART {
                height.clamp(MIN_PART, room - MIN_PART)
            } else {
                room / 2.0
            }
        };
        let at = |height: f32| {
            Rect::from_min_size(
                egui::pos2(body.left(), body.bottom() - height - DIVIDER_HEIGHT),
                egui::vec2(body.width(), DIVIDER_HEIGHT),
            )
        };
        let mut height = bound(self.share * body.height());
        let response = ui.interact(at(height), ids.divider(), Sense::DRAG);
        if response.dragged() {
            if let Some(pointer) = ui.input(|input| input.pointer.interact_pos()) {
                height = bound(body.bottom() - pointer.y - DIVIDER_HEIGHT / 2.0);
                self.share = height / body.height().max(1.0);
            }
        }
        let active = response.hovered() || response.dragged();
        if active {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
        }
        let fade = ui.ctx().animate_bool_with_time_and_easing(
            ids.divider().with("fade"),
            active,
            theme::SPLITTER_FADE_TIME,
            egui::emath::easing::quadratic_out,
        );
        if theme::splitter_opacity(fade, response.dragged()) > 0.001 {
            let size = theme::SPLITTER_CAPSULE_SIZE;
            ui.painter().rect_filled(
                Rect::from_center_size(at(height).center(), egui::vec2(size.y, size.x)),
                CornerRadius::same((size.x / 2.0) as u8),
                theme::splitter_capsule_color(fade, response.dragged()),
            );
        }
        response.on_hover_text("Drag to resize commits");
        height
    }

    fn title_ui(&mut self, ui: &mut Ui, rect: Rect, ids: &CommitHistoryIds) {
        let response = ui.interact(rect, ids.title(), Sense::click());
        let open = self.open;
        response.widget_info(|| {
            egui::WidgetInfo::selected(egui::Role::DisclosureTriangle, true, open, "COMMITS")
        });
        let color = if response.hovered() || response.has_focus() {
            theme::TEXT_SECONDARY
        } else {
            theme::TEXT_TERTIARY
        };
        ui.painter().extend(theme::disclosure_shapes(
            egui::pos2(rect.left() + 8.0, rect.center().y),
            open,
            color,
        ));
        let mut label = ui.new_child(
            UiBuilder::new()
                .max_rect(rect.with_min_x(rect.left() + 18.0))
                .layout(egui::Layout::left_to_right(Align::Center)),
        );
        label.add(egui::Label::new(theme::section_job("COMMITS")).selectable(false));
        if response.has_focus() {
            theme::paint_inside_focus_ring(ui.painter(), rect, 6);
        }
        if response.clicked() {
            self.open = !self.open;
            // What changed while it was collapsed is noticed now.
            self.due |= self.open;
            ui.ctx().request_repaint();
        }
        if response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
    }

    fn body_ui(&mut self, ui: &mut Ui, ids: &CommitHistoryIds) -> Option<CommitFileOpen> {
        ui.spacing_mut().item_spacing.y = 0.0;
        let failure = self.failure().map(|reason| sanitize_display(reason, 600));
        let has_list = self.list.is_some();
        if let Some(reason) = failure {
            let line = if has_list {
                "Commit history unavailable — showing the last list"
            } else {
                "Commit history unavailable"
            };
            ui.add(egui::Label::new(quiet_line(line)).truncate())
                .on_hover_text(&reason);
            if !has_list {
                ui.label(quiet_line(&reason));
            }
        } else if !has_list {
            ui.label(quiet_line("Reading commits…"));
        }
        if !has_list {
            return None;
        }
        if self.commits().is_empty() {
            ui.label(quiet_line("No commits yet"));
            return None;
        }
        self.rows_ui(ui, ids)
    }

    fn rows_ui(&mut self, ui: &mut Ui, ids: &CommitHistoryIds) -> Option<CommitFileOpen> {
        self.ensure_rows();
        let area = ui.available_rect_before_wrap();
        let list_id = ids.list();
        ui.memory_mut(|memory| {
            memory.set_focus_lock_filter(
                list_id,
                egui::EventFilter {
                    tab: false,
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    escape: false,
                },
            );
        });
        let container = ui.interact(area, list_id, Sense::click());
        container.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Tree, true, "Commits"));
        let mut opened = None;
        if container.has_focus() {
            // Focus is always seen: without a row reached, the first in view is.
            let reached = |rows: &[Row], cursor| rows.iter().any(|row| Some(row.key) == cursor);
            if !reached(&self.rows, self.cursor) {
                let first = (self.offset / ROW).ceil() as usize;
                self.cursor = self.rows.get(first).or(self.rows.last()).map(|row| row.key);
            }
            opened = self.keys(ui, area.height());
        }
        self.ensure_rows();

        let mut scroll = ScrollArea::vertical()
            .id_salt(list_id.with("scroll"))
            .auto_shrink([false, false]);
        if let Some(offset) = self.go_to.take() {
            scroll = scroll.vertical_scroll_offset(offset);
        }
        let total = self.rows.len();
        let focused = container.has_focus();
        let mut clicked = None;
        let mut end_seen = false;
        let shown = scroll.show_rows(ui, ROW, total, |ui, range| {
            for index in range {
                let row = self.rows[index];
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(ui.available_width(), ROW), Sense::hover());
                end_seen |= row.key == RowKey::End;
                if self.row_ui(ui, rect, ids.row(index), row, focused) {
                    clicked = Some(row);
                }
            }
        });
        self.offset = shown.state.clamped_offset().y;
        if end_seen {
            self.reach_end();
        }
        if let Some(row) = clicked {
            ui.memory_mut(|memory| memory.request_focus(list_id));
            self.cursor = Some(row.key);
            self.details_by_key = false;
            opened = self.activate(row);
            ui.ctx().request_repaint();
        }
        opened
    }

    /// Follow the keyboard: move the cursor, expand, collapse, activate.
    fn keys(&mut self, ui: &Ui, height: f32) -> Option<CommitFileOpen> {
        use egui::Key;
        let mut opened = None;
        let events = ui.input(|input| input.events.clone());
        let page = ((height / ROW).floor() as usize).max(1);
        for event in events {
            let egui::Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } = event
            else {
                continue;
            };
            if modifiers.any() {
                continue;
            }
            self.ensure_rows();
            let last = self.rows.len().saturating_sub(1);
            let at = self
                .cursor
                .and_then(|cursor| self.rows.iter().position(|row| row.key == cursor));
            let row = at.map(|at| self.rows[at]);
            let next = match (key, at) {
                (Key::ArrowDown, Some(at)) => (at + 1).min(last),
                (Key::ArrowUp, Some(at)) => at.saturating_sub(1),
                (Key::PageDown, Some(at)) => (at + page).min(last),
                (Key::PageUp, Some(at)) => at.saturating_sub(page),
                (Key::ArrowDown | Key::ArrowUp | Key::PageDown | Key::PageUp, None) => {
                    // The first row in view.
                    ((self.offset / ROW).ceil() as usize).min(last)
                }
                (Key::Home, _) => 0,
                (Key::End, _) => last,
                (Key::ArrowRight, Some(at)) => match self.rows[at].key {
                    RowKey::Commit(id) if !self.expanded.contains(&id) => {
                        self.toggle(id);
                        at
                    }
                    RowKey::Commit(_) => (at + 1).min(last),
                    _ => continue,
                },
                (Key::ArrowLeft, Some(at)) => match self.rows[at].key {
                    RowKey::Commit(id) if self.expanded.contains(&id) => {
                        self.toggle(id);
                        at
                    }
                    RowKey::Commit(_) => continue,
                    // From a file to its commit.
                    _ => (0..at)
                        .rev()
                        .find(|above| matches!(self.rows[*above].key, RowKey::Commit(_)))
                        .unwrap_or(at),
                },
                (Key::Enter | Key::Space, _) => {
                    if let Some(row) = row {
                        opened = self.activate(row);
                    }
                    continue;
                }
                _ => continue,
            };
            self.ensure_rows();
            self.cursor = self.rows.get(next).map(|row| row.key);
            self.details_by_key = true;
            // Scroll only as far as it takes to show the row whole.
            let top = next as f32 * ROW;
            let from = self.go_to.unwrap_or(self.offset);
            let to = from.min(top).max(top + ROW - height);
            if to != from {
                self.go_to = Some(to);
            }
        }
        opened
    }

    /// Paint one row; whether it was clicked.
    fn row_ui(&self, ui: &mut Ui, rect: Rect, id: egui::Id, row: Row, focused: bool) -> bool {
        let Some(commit) = self.commits().get(row.commit) else {
            return false;
        };
        let graph = &self.graph[row.commit];
        let rect = rect.shrink2(egui::vec2(4.0, 0.0));
        let active = matches!(row.key, RowKey::Commit(_) | RowKey::File(..));
        let sense = if active { Sense::CLICK } else { Sense::hover() };
        let response = ui.interact(rect, id, sense);
        let selected = self.cursor == Some(row.key);
        let expanded = matches!(row.key, RowKey::Commit(_)) && self.expanded.contains(&commit.id);
        let fill = if selected {
            theme::BG_SELECTED
        } else if active && response.hovered() {
            theme::BG_HOVER
        } else if expanded {
            theme::BG_ELEVATED
        } else {
            Color32::TRANSPARENT
        };
        if fill != Color32::TRANSPARENT {
            ui.painter().rect_filled(rect, CornerRadius::same(6), fill);
        }
        let label = match row.key {
            RowKey::Commit(_) => commit.subject.clone(),
            RowKey::File(id, file) => self
                .file(&id, file)
                .map(|file| file.native_path().display().to_string())
                .unwrap_or_default(),
            other => self.note(other),
        };
        response.widget_info(|| {
            egui::WidgetInfo::selected(egui::Role::TreeItem, active, selected, &label)
        });
        let color = if selected || (graph.shape == NodeShape::Head && active) {
            theme::TEXT_PRIMARY
        } else {
            theme::TEXT_SECONDARY
        };
        match row.key {
            RowKey::Commit(_) => {
                let backdrop = if fill == Color32::TRANSPARENT {
                    theme::BG_CARD
                } else {
                    fill
                };
                let left = paint_graph(ui, rect, graph, backdrop);
                let right = paint_references(ui, rect, left, commit, lane_color(graph.color));
                paint_text(ui, rect, left + 4.0, right, &label, color);
                if response.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                let clicked = response.clicked();
                if focused && selected && self.details_by_key {
                    egui::Tooltip::always_open(
                        ui.ctx().clone(),
                        ui.layer_id(),
                        id,
                        egui::PopupAnchor::ParentRect(rect),
                    )
                    .show(|ui| details_ui(ui, commit));
                } else {
                    response.on_hover_ui(|ui| details_ui(ui, commit));
                }
                clicked
            }
            RowKey::File(id_of, at) => {
                let left = paint_lanes(ui, rect, graph);
                let Some(file) = self.file(&id_of, at) else {
                    return false;
                };
                let name = label.rsplit(['/', '\\']).next().unwrap_or(&label);
                if let Some(icon) =
                    explorer_icons::resolve(name, made_explorer::tree::EntryKind::File, false)
                {
                    paint_entry_icon(ui, egui::pos2(left + 12.0, rect.center().y), icon);
                }
                let dot = egui::pos2(rect.right() - 7.0, rect.center().y);
                let on_dot = paint_status_dot(
                    ui,
                    id.with("status-dot"),
                    rect,
                    dot,
                    change_kind_color(file.kind),
                    file.kind.label(),
                );
                paint_text(
                    ui,
                    rect,
                    left + 24.0,
                    dot.x - 9.0,
                    &sanitize_display(&label, 240),
                    color,
                );
                if response.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                let clicked = response.clicked();
                if !on_dot {
                    let mut tip = sanitize_display(&label, 600);
                    if let Some(from) = file.native_original() {
                        let from = sanitize_display(&from.display().to_string(), 400);
                        tip = format!("{tip}\nrenamed from {from}");
                    }
                    response.on_hover_text(tip);
                }
                clicked
            }
            other => {
                let left = if other == RowKey::End {
                    rect.left()
                } else {
                    paint_lanes(ui, rect, graph)
                };
                paint_text(
                    ui,
                    rect,
                    left + 6.0,
                    rect.right() - 6.0,
                    &label,
                    theme::TEXT_TERTIARY,
                );
                if let (RowKey::Note(id), true) = (other, response.hovered()) {
                    if let Some(FilesState::Failed(reason)) = self.files.get(&id) {
                        response.on_hover_text(sanitize_display(reason, 600));
                    }
                }
                false
            }
        }
    }

    /// The words of a row that is neither a commit nor a file.
    fn note(&self, key: RowKey) -> String {
        match key {
            RowKey::Note(id) => match self.files.get(&id) {
                Some(FilesState::Ready(_)) => "No changed files",
                Some(FilesState::Failed(_)) => "Files unavailable",
                _ => "Reading files…",
            }
            .to_owned(),
            RowKey::Outside(id) => match self.files.get(&id) {
                Some(FilesState::Ready(CommitFiles { outside: 1, .. })) => {
                    "1 file outside this folder".to_owned()
                }
                Some(FilesState::Ready(files)) => {
                    format!("{} files outside this folder", files.outside)
                }
                _ => String::new(),
            },
            RowKey::Truncated(_) => {
                format!("Only the first {MAX_COMMIT_FILES} files are shown")
            }
            RowKey::End if self.listed_limit >= MAX_HISTORY_COMMITS => {
                "Older commits are not shown".to_owned()
            }
            RowKey::End => "Reading older commits…".to_owned(),
            RowKey::Commit(_) | RowKey::File(..) => String::new(),
        }
    }
}

fn failure_reason(read: HistoryRead) -> String {
    match read {
        HistoryRead::Unavailable { reason } => reason,
        _ => "git answered something else".to_owned(),
    }
}

fn paint_text(ui: &Ui, row: Rect, left: f32, right: f32, text: &str, color: Color32) {
    if right - left >= 1.0 {
        theme::paint_ellipsized_centered(
            ui.painter(),
            left,
            row.center().y,
            text,
            FontId::proportional(12.5),
            color,
            right - left,
        );
    }
}

/// Width of the graph of `columns` lanes in a row.
fn graph_width(row: Rect, columns: u16) -> f32 {
    let lanes = f32::from(columns.max(1)) - 1.0;
    (2.0 * FIRST_LANE + lanes * LANE_PITCH).min(row.width() * GRAPH_SHARE)
}

fn lane_x(row: Rect, column: u16) -> f32 {
    row.left() + FIRST_LANE + f32::from(column) * LANE_PITCH
}

/// Paint the lines and the node of a commit; returns the graph's right edge.
fn paint_graph(ui: &Ui, row: Rect, graph: &GraphRow, backdrop: Color32) -> f32 {
    let right = row.left() + graph_width(row, graph.width);
    let clip = Rect::from_min_max(row.min, egui::pos2(right, row.bottom()));
    let painter = ui.painter().with_clip_rect(clip.intersect(ui.clip_rect()));
    // A node past the room there is stays in view at its edge.
    let node = egui::pos2(
        lane_x(row, graph.column).min(right - FIRST_LANE / 2.0 - 2.0),
        row.center().y,
    );
    for segment in &graph.segments {
        let from = lane_x(row, segment.from);
        let to = lane_x(row, segment.to);
        let (start, end) = match segment.part {
            SegmentPart::Pass => (egui::pos2(from, row.top()), egui::pos2(to, row.bottom())),
            SegmentPart::In => (egui::pos2(from, row.top()), node),
            SegmentPart::Out => (node, egui::pos2(to, row.bottom())),
        };
        painter.add(line(start, end, lane_color(segment.color)));
    }
    let color = lane_color(graph.color);
    let ring = |radius: f32| {
        painter.circle(node, radius, backdrop, Stroke::new(1.8, color));
    };
    match graph.shape {
        NodeShape::Plain => {
            painter.circle_filled(node, 3.6, color);
        }
        NodeShape::Merge => {
            ring(4.6);
            painter.circle_filled(node, 1.8, color);
        }
        NodeShape::Head => {
            ring(5.4);
            painter.rect_filled(
                Rect::from_center_size(node, egui::Vec2::splat(4.0)),
                CornerRadius::ZERO,
                color,
            );
        }
    }
    right
}

/// A lane's line between two heights, bent when it changes column.
fn line(start: Pos2, end: Pos2, color: Color32) -> Shape {
    let stroke = Stroke::new(1.6, color);
    if (start.x - end.x).abs() < 0.5 {
        return Shape::line_segment([start, end], stroke);
    }
    let middle = f32::midpoint(start.y, end.y);
    Shape::CubicBezier(CubicBezierShape::from_points_stroke(
        [
            start,
            egui::pos2(start.x, middle),
            egui::pos2(end.x, middle),
            end,
        ],
        false,
        Color32::TRANSPARENT,
        stroke,
    ))
}

/// Paint the lanes that run beside a commit's files; returns their right edge.
fn paint_lanes(ui: &Ui, row: Rect, graph: &GraphRow) -> f32 {
    let columns = u16::try_from(graph.below.len()).unwrap_or(u16::MAX);
    let right = row.left() + graph_width(row, columns.max(graph.column + 1));
    let clip = Rect::from_min_max(row.min, egui::pos2(right, row.bottom()));
    let painter = ui.painter().with_clip_rect(clip.intersect(ui.clip_rect()));
    for (column, color) in graph.below.iter().enumerate() {
        let x = lane_x(row, u16::try_from(column).unwrap_or(u16::MAX));
        painter.vline(x, row.y_range(), Stroke::new(1.6, lane_color(*color)));
    }
    right
}

/// The kind of a reference label, told apart by its icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LabelIcon {
    Head,
    Branch,
    Remote,
    Tag,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RefLabel {
    icon: LabelIcon,
    text: String,
    current: bool,
}

/// The labels of a commit, the current branch first. A remote-tracking branch
/// at the same commit as the local branch of its name is one short label with
/// the remote's name beside it.
fn labels(refs: &[CommitRef]) -> Vec<RefLabel> {
    let label = |icon, text: &str, current| RefLabel {
        icon,
        text: text.to_owned(),
        current,
    };
    let mut labels = Vec::new();
    let mut paired = HashSet::new();
    if refs.contains(&CommitRef::Head) {
        labels.push(label(LabelIcon::Head, "HEAD", true));
    }
    for wanted in [true, false] {
        for reference in refs {
            let CommitRef::Local { name, current } = reference else {
                continue;
            };
            if *current != wanted {
                continue;
            }
            labels.push(label(LabelIcon::Branch, name, *current));
            for other in refs {
                if let CommitRef::Remote { name: full } = other {
                    let remote = full
                        .strip_suffix(name.as_str())
                        .and_then(|rest| rest.strip_suffix('/'))
                        // `origin/fix/a` is not the remote branch of `a`.
                        .filter(|remote| !remote.is_empty() && !remote.contains('/'));
                    if let Some(remote) = remote {
                        labels.push(label(LabelIcon::Remote, remote, false));
                        paired.insert(full);
                    }
                }
            }
        }
    }
    for reference in refs {
        match reference {
            CommitRef::Remote { name } if !paired.contains(name) => {
                labels.push(label(LabelIcon::Remote, name, false));
            }
            CommitRef::Tag { name } => labels.push(label(LabelIcon::Tag, name, false)),
            _ => {}
        }
    }
    labels
}

/// How many labels of `widths` fit into `room` with `gap` before each, when
/// those left out need a counter `counter` wide.
fn fitting(widths: &[f32], room: f32, gap: f32, counter: f32) -> usize {
    let total: f32 = widths.iter().map(|width| width + gap).sum();
    if total <= room {
        return widths.len();
    }
    let mut left = room - counter - gap;
    widths
        .iter()
        .take_while(|width| {
            left -= *width + gap;
            left >= 0.0
        })
        .count()
}

/// Paint the references at the right end of a commit's row; returns where the
/// subject must end.
fn paint_references(ui: &Ui, row: Rect, left: f32, commit: &Commit, lane: Color32) -> f32 {
    const GAP: f32 = 4.0;
    const ICON: f32 = 10.0;
    const PAD: f32 = 6.0;
    let labels = labels(&commit.refs);
    let end = row.right() - 4.0;
    if labels.is_empty() {
        return end;
    }
    let font = FontId::proportional(10.5);
    let galleys: Vec<_> = labels
        .iter()
        .map(|label| {
            let color = if label.current {
                theme::ACCENT_TEXT
            } else {
                theme::TEXT_SECONDARY
            };
            ui.painter().layout_job(theme::ellipsized_job(
                label.text.clone(),
                font.clone(),
                color,
                MAX_LABEL - 2.0 * PAD - ICON - GAP,
            ))
        })
        .collect();
    let widths: Vec<f32> = galleys
        .iter()
        .map(|galley| galley.size().x + 2.0 * PAD + ICON + GAP)
        .collect();
    // The subject keeps at least two fifths of the room.
    let room = (end - left) * 0.6;
    let shown = fitting(&widths, room, GAP, 26.0);
    let hidden = labels.len() - shown;
    let mut x = end;
    let height = 16.0;
    let mut place = |width: f32| {
        x -= width;
        let rect = Rect::from_min_size(
            egui::pos2(x, row.center().y - height / 2.0),
            egui::vec2(width, height),
        );
        x -= GAP;
        rect
    };
    if hidden > 0 {
        let galley = ui
            .painter()
            .layout_no_wrap(format!("+{hidden}"), font, theme::TEXT_SECONDARY);
        let rect = place(galley.size().x + 2.0 * GAP);
        ui.painter()
            .rect_filled(rect, CornerRadius::same(8), theme::BG_ELEVATED);
        let at = rect.center() - galley.size() / 2.0;
        ui.painter().galley(at, galley, theme::TEXT_SECONDARY);
    }
    for index in (0..shown).rev() {
        let rect = place(widths[index]);
        let (fill, tone) = if labels[index].current {
            (lane, theme::ACCENT_TEXT)
        } else {
            (theme::BG_ELEVATED, lane)
        };
        ui.painter().rect_filled(rect, CornerRadius::same(8), fill);
        if !labels[index].current {
            ui.painter().rect_stroke(
                rect,
                CornerRadius::same(8),
                Stroke::new(1.0, theme::BORDER),
                StrokeKind::Inside,
            );
        }
        paint_label_icon(
            ui,
            egui::pos2(rect.left() + PAD, rect.center().y - ICON / 2.0),
            labels[index].icon,
            tone,
        );
        let galley = galleys[index].clone();
        let at = egui::pos2(
            rect.left() + PAD + ICON + GAP,
            rect.center().y - galley.size().y / 2.0,
        );
        ui.painter().galley(at, galley, theme::TEXT_SECONDARY);
    }
    x
}

/// Paint a 10-point icon with its top left corner at `at`.
fn paint_label_icon(ui: &Ui, at: Pos2, icon: LabelIcon, color: Color32) {
    let painter = ui.painter();
    let stroke = Stroke::new(1.1, color);
    let points = |list: &[(f32, f32)]| -> Vec<Pos2> {
        list.iter().map(|(x, y)| at + egui::vec2(*x, *y)).collect()
    };
    match icon {
        LabelIcon::Head => {
            let center = at + egui::vec2(5.0, 5.0);
            painter.circle_stroke(center, 3.8, stroke);
            painter.circle_filled(center, 1.4, color);
        }
        LabelIcon::Branch => {
            painter.add(Shape::line(points(&[(3.0, 3.0), (3.0, 7.2)]), stroke));
            painter.add(Shape::line(
                points(&[(3.0, 6.4), (5.6, 5.6), (7.0, 4.4), (7.0, 3.6)]),
                stroke,
            ));
            for center in points(&[(3.0, 1.9), (3.0, 8.2), (7.0, 2.5)]) {
                painter.circle_stroke(center, 1.2, stroke);
            }
        }
        LabelIcon::Remote => {
            painter.add(Shape::closed_line(
                points(&[
                    (2.4, 7.8),
                    (0.9, 6.9),
                    (0.8, 5.4),
                    (2.3, 4.4),
                    (3.1, 2.7),
                    (5.0, 2.1),
                    (6.8, 3.0),
                    (7.4, 4.5),
                    (8.9, 5.2),
                    (9.1, 6.9),
                    (7.8, 7.8),
                ]),
                stroke,
            ));
        }
        LabelIcon::Tag => {
            painter.add(Shape::closed_line(
                points(&[(1.4, 1.4), (5.0, 1.4), (8.8, 5.2), (5.2, 8.8), (1.4, 5.0)]),
                stroke,
            ));
            painter.circle_filled(at + egui::vec2(3.5, 3.5), 0.8, color);
        }
    }
}

/// The details of a commit: all it says, with every reference.
/// Most references the details name: what fits a window.
const MAX_DETAILS: usize = 20;

fn details_ui(ui: &mut Ui, commit: &Commit) {
    ui.set_max_width(360.0);
    ui.spacing_mut().item_spacing.y = 4.0;
    ui.label(theme::body(commit.subject.clone()).color(theme::TEXT_PRIMARY));
    ui.label(quiet_line(&format!("{} · {}", commit.author, commit.date)));
    ui.label(theme::mono(
        commit.id.as_str().to_owned(),
        10.5,
        theme::INFO,
    ));
    for reference in commit.refs.iter().take(MAX_DETAILS) {
        let text = match reference {
            CommitRef::Head => "HEAD (detached)".to_owned(),
            CommitRef::Local {
                name,
                current: true,
            } => format!("Current branch {name}"),
            CommitRef::Local { name, .. } => format!("Branch {name}"),
            CommitRef::Remote { name } => format!("Remote branch {name}"),
            CommitRef::Tag { name } => format!("Tag {name}"),
        };
        ui.label(theme::body(text));
    }
    if commit.refs.len() > MAX_DETAILS {
        let rest = commit.refs.len() - MAX_DETAILS;
        ui.label(quiet_line(&format!("+{rest} more")));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn references_are_told_apart_by_icon_and_a_remote_joins_its_local_branch() {
        let local = |name: &str, current| CommitRef::Local {
            name: name.to_owned(),
            current,
        };
        let remote = |name: &str| CommitRef::Remote {
            name: name.to_owned(),
        };
        let shown: Vec<_> = labels(&[
            remote("origin/a"),
            CommitRef::Tag {
                name: "v1".to_owned(),
            },
            remote("origin/fix/a"),
            local("a", false),
            local("main", true),
        ])
        .into_iter()
        .map(|label| (label.icon, label.text, label.current))
        .collect();
        let expected = [
            (LabelIcon::Branch, "main", true),
            (LabelIcon::Branch, "a", false),
            (LabelIcon::Remote, "origin", false),
            (LabelIcon::Tag, "v1", false),
            (LabelIcon::Remote, "origin/fix/a", false),
        ];
        assert_eq!(shown.len(), expected.len());
        for ((icon, text, current), expected) in shown.iter().zip(expected) {
            assert_eq!((*icon, text.as_str(), *current), expected);
        }
    }
}
