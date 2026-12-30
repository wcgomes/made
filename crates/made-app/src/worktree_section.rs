//! Collapsible `WORKTREES` section, `24px` peek strip, and dismissible
//! worktree-removal notice for the explorer card.
//!
//! Nothing here runs git or touches the filesystem. Callers feed
//! [`WorktreeSectionItem`] snapshots from [`crate::worktree`] (local or remote)
//! and receive [`WorktreePick`] / `return_to_session` intents back.

use std::path::{Path, PathBuf};

use eframe::egui::{
    self, Align, Color32, CornerRadius, FontId, Key, Pos2, Rect, ScrollArea, Sense, Stroke, Ui,
    UiBuilder,
};
use made_remote::git::ChangeCounts;

use crate::explorer_view::quiet_line;
use crate::open_workspace::CountsState;
use crate::sanitize::sanitize_display;
use crate::theme;
use crate::tooltip;
use crate::worktree::{find_containing_worktree, WorktreeSectionItem};

/// What tells the worktree that the session is in.
const CURRENT_SESSION: &str = "Current session";
/// Height of the `Worktrees unavailable` line above the rows.
const FAILURE_HEIGHT: f32 = 20.0;
/// Height of the `WORKTREES` section header row.
pub const HEADER_HEIGHT: f32 = 24.0;
/// Height of one worktree row.
pub const ROW_HEIGHT: f32 = 24.0;
/// Total vertical padding around rows inside the expanded section (`4px` top + `4px` bottom).
pub const VERTICAL_PADDING: f32 = 8.0;
/// Maximum rows fitted by the initial natural height before scrolling.
pub const MAX_INITIAL_ROWS: usize = 5;
/// Minimum height kept for the file tree above `WORKTREES`.
pub const MIN_TREE_HEIGHT: f32 = 60.0;
/// Minimum height kept for `WORKTREES` when expanded (including the `24px` header).
pub const MIN_SECTION_HEIGHT: f32 = 48.0;
/// Hit height of the hover-only divider between the tree and `WORKTREES`.
pub const DIVIDER_HEIGHT: f32 = 7.0;
/// Height of the worktree peek strip directly below the explorer card header.
pub const PEEK_STRIP_HEIGHT: f32 = 24.0;

/// Width of the bright edge at the left of the peek strip.
const PEEK_EDGE_WIDTH: f32 = 3.0;
/// Icon of a button in the peek strip, and the room around it and its word.
const PEEK_ICON: f32 = 14.0;
const PEEK_BUTTON_PAD: f32 = 6.0;
const PEEK_BUTTON_GAP: f32 = 4.0;
/// Minimum context-label width kept beside the `Session` button before the
/// button collapses to icon-only.
const PEEK_MIN_CONTEXT_WIDTH: f32 = 92.0;

/// User activation of a non-missing, non-active worktree row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreePick(pub PathBuf);

impl WorktreePick {
    /// Top-level path of the chosen worktree.
    pub fn path(&self) -> &Path {
        &self.0
    }
}

/// Stable widget ids for the `WORKTREES` section, peek strip, and removal notice.
#[derive(Debug, Clone, Copy)]
pub struct WorktreeSectionIds {
    scope: egui::Id,
}

impl WorktreeSectionIds {
    /// Ids scoped under the explorer card's `scope`.
    pub fn new(scope: egui::Id) -> Self {
        Self {
            scope: scope.with("worktree-section"),
        }
    }

    /// The `WORKTREES (N)` header control.
    pub fn title(&self) -> egui::Id {
        self.scope.with("title")
    }

    /// The hover-only resize divider above the header.
    pub fn divider(&self) -> egui::Id {
        self.scope.with("divider")
    }

    /// The single Tab-stop list container.
    pub fn list(&self) -> egui::Id {
        self.scope.with("list")
    }

    /// The worktree row at `index`.
    pub fn row(&self, index: usize) -> egui::Id {
        self.scope.with(("row", index))
    }

    /// The `24px` peek strip row.
    pub fn peek_strip(&self) -> egui::Id {
        self.scope.with("peek-strip")
    }

    /// The right-aligned `Session` return button in the peek strip.
    pub fn peek_return(&self) -> egui::Id {
        self.scope.with("peek-return")
    }

    /// The control in the peek strip that takes the terminal to the viewed worktree.
    pub fn peek_terminal_folder(&self) -> egui::Id {
        self.scope.with("peek-terminal-folder")
    }

    /// The dismissible `WARNING_TINT` worktree removal notice.
    pub fn notice(&self) -> egui::Id {
        self.scope.with("notice")
    }

    /// The dismiss control on the worktree removal notice.
    pub fn notice_dismiss(&self) -> egui::Id {
        self.scope.with("notice-dismiss")
    }
}

/// Context rendered in the `24px` peek strip while viewing a non-session worktree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeekInfo {
    /// Folder name of the currently viewed (peeked) worktree.
    pub viewed_folder: String,
    /// Root of the viewed worktree: a local path, or a remote display path.
    pub viewed_path: PathBuf,
    /// The tab belongs to an agent, in its TUI or as a chat, not to a shell.
    pub agent: bool,
    /// The strip offers `Set as terminal folder` for the viewed worktree.
    pub terminal_folder_offered: bool,
    /// Folder name of the session worktree (shown in `EXPLORER`).
    pub session_worktree_folder: String,
    /// Display name of the exact session root (used in the return tooltip).
    pub session_root_name: String,
    /// Full path of the session root.
    pub session_root_path: PathBuf,
    /// Whether `session_root_path` is a subdirectory of its worktree.
    pub session_is_subdirectory: bool,
}

impl PeekInfo {
    /// Left-side context copy shared by `EXPLORER` and `REPOS`, naming the
    /// worktree that owns the terminal/session.
    pub fn label(&self, _git_open: bool) -> String {
        format!(
            "Outside {} session ({})",
            if self.agent { "agent" } else { "terminal" },
            sanitize_display(&self.session_worktree_folder, 120)
        )
    }

    /// Tooltip and accessible name of the control that takes the terminal to the
    /// viewed worktree.
    pub fn terminal_folder_tooltip(&self) -> String {
        let name = sanitize_display(&self.viewed_folder, 120);
        format!("Set as terminal folder: {name}")
    }

    /// Tooltip and accessible name for the `Session` return button.
    pub fn return_tooltip(&self) -> String {
        let name = sanitize_display(&self.session_root_name, 120);
        if self.session_is_subdirectory {
            let full = sanitize_display(&self.session_root_path.display().to_string(), 600);
            format!("Return to session worktree: {name}\n{full}")
        } else {
            format!("Return to session worktree: {name}")
        }
    }
}

/// Per-workspace UI state for the collapsible `WORKTREES` section.
#[derive(Debug)]
pub struct WorktreeSection {
    open: bool,
    dragged_share: Option<f32>,
    items: Vec<WorktreeSectionItem>,
    failed: Option<String>,
    cursor: Option<PathBuf>,
    offset: f32,
    go_to: Option<f32>,
}

impl Default for WorktreeSection {
    fn default() -> Self {
        Self {
            open: true,
            dragged_share: None,
            items: Vec::new(),
            failed: None,
            cursor: None,
            offset: 0.0,
            go_to: None,
        }
    }
}

/// Total uncommitted changes of one working tree (`conflicted + staged + modified + untracked`).
pub const fn change_total(counts: &ChangeCounts) -> usize {
    counts.conflicted + counts.staged + counts.modified + counts.untracked
}

/// Sum of known change counts across `items`, ignoring pending/failed/missing rows.
fn sum_known_counts(items: &[WorktreeSectionItem]) -> ChangeCounts {
    let mut sum = ChangeCounts::default();
    for item in items.iter().filter(|item| !item.missing) {
        if let CountsState::Ready(counts) = item.counts {
            sum.conflicted += counts.conflicted;
            sum.staged += counts.staged;
            sum.modified += counts.modified;
            sum.untracked += counts.untracked;
        }
    }
    sum
}

/// Map a worktree's [`ChangeCounts`] onto the three-ring `SourceControl` icon
/// tints used by `REPOS` (green top for new/staged, amber right for modified,
/// red bottom for conflicts).
fn counts_source_control_rings(counts: ChangeCounts) -> theme::SourceControlRings {
    theme::SourceControlRings {
        highest: (counts.untracked > 0 || counts.staged > 0).then_some(theme::SUCCESS),
        middle: (counts.modified > 0).then_some(theme::WARNING),
        lowest: (counts.conflicted > 0).then_some(theme::ERROR),
    }
}

/// Sum of known nonzero change counts across `items`, ignoring pending/failed/missing rows.
pub fn total_known_changes(items: &[WorktreeSectionItem]) -> usize {
    change_total(&sum_known_counts(items))
}

/// Natural expanded height of `WORKTREES` for `row_count` rows, up to 5 visible rows.
pub fn natural_height(row_count: usize) -> f32 {
    HEADER_HEIGHT + (row_count.min(MAX_INITIAL_ROWS) as f32) * ROW_HEIGHT + VERTICAL_PADDING
}

/// Clamp an expanded `WORKTREES` height to `body_height` while protecting
/// `MIN_TREE_HEIGHT` and `MIN_SECTION_HEIGHT`.
pub fn clamp_section_height(desired: f32, body_height: f32) -> f32 {
    if body_height < MIN_SECTION_HEIGHT {
        (body_height / 2.0).max(0.0)
    } else if body_height < MIN_TREE_HEIGHT + MIN_SECTION_HEIGHT {
        (body_height - MIN_TREE_HEIGHT).max(HEADER_HEIGHT)
    } else {
        desired.clamp(MIN_SECTION_HEIGHT, body_height - MIN_TREE_HEIGHT)
    }
}

/// The tooltip of a worktree row: its path, its branch or commit, whether the
/// session is in it, and its changes, each with its mark.
fn row_tooltip_ui(ui: &mut Ui, item: &WorktreeSectionItem, is_session: bool) {
    tooltip::begin(ui);
    tooltip::path(ui, &sanitize_display(&item.path.display().to_string(), 900));
    if item.missing {
        tooltip::warning(ui, "Folder missing or not readable");
    } else if let Some(head) = &item.head {
        tooltip::branch(ui, &display_head(head, item.detached));
    }
    if is_session {
        tooltip::text(ui, CURRENT_SESSION, theme::ACCENT, |ui, icon| {
            let glyph = theme::IconGlyph::Terminal;
            theme::paint_icon(ui.painter(), icon, glyph, theme::ACCENT);
        });
    }
    if let Some((_, counts)) = nonzero_counts(item) {
        crate::ui::changes_tooltip_line(ui, &counts.nonzero());
    }
}

fn display_head(head: &str, detached: bool) -> String {
    let clean = sanitize_display(head, 80);
    if detached {
        clean.chars().take(8).collect()
    } else {
        clean
    }
}

fn nonzero_counts(item: &WorktreeSectionItem) -> Option<(usize, ChangeCounts)> {
    if item.missing {
        return None;
    }
    match item.counts {
        CountsState::Ready(counts) => {
            let total = change_total(&counts);
            (total > 0).then_some((total, counts))
        }
        CountsState::Pending | CountsState::Failed => None,
    }
}

impl WorktreeSection {
    /// Whether the section is expanded.
    pub const fn is_open(&self) -> bool {
        self.open
    }

    /// Collapse or expand the section.
    pub fn set_open(&mut self, open: bool) {
        self.open = open;
    }

    /// User-dragged share of the body height, if the user has dragged the divider.
    pub const fn dragged_share(&self) -> Option<f32> {
        self.dragged_share
    }

    /// Listed non-bare worktrees in repository order.
    pub fn items(&self) -> &[WorktreeSectionItem] {
        &self.items
    }

    /// Failure reason of the last list read, if any.
    pub fn failure(&self) -> Option<&str> {
        self.failed.as_deref()
    }

    /// Whether `WORKTREES` should be rendered in `EXPLORER` (`> 1` non-bare worktree).
    pub fn should_show(&self) -> bool {
        self.items.len() > 1
    }

    /// Replace the worktree list after a successful read, clearing any prior failure
    /// while preserving collapsed state and dragged height share.
    pub fn set_items(&mut self, items: Vec<WorktreeSectionItem>) {
        self.items = items;
        self.failed = None;
    }

    /// Record a worktree list read failure while retaining any previous list.
    pub fn set_failed(&mut self, reason: String) {
        self.failed = Some(reason);
    }

    /// Clear any recorded list read failure.
    pub fn clear_failed(&mut self) {
        self.failed = None;
    }

    /// Update whole-working-tree change counts for the worktree at `path`.
    pub fn apply_counts(&mut self, path: &Path, counts: CountsState) -> bool {
        if let Some(item) = self.items.iter_mut().find(|item| item.matches_path(path)) {
            item.counts = counts;
            true
        } else {
            false
        }
    }

    /// Clear the listed worktrees and failure while preserving `open` and `dragged_share`.
    pub fn clear_list(&mut self) {
        self.items.clear();
        self.failed = None;
        self.cursor = None;
        self.offset = 0.0;
        self.go_to = None;
    }

    /// Height currently occupied by the section inside `body_height`.
    pub fn section_height(&self, body_height: f32) -> f32 {
        if !self.open {
            return HEADER_HEIGHT.min(body_height.max(0.0));
        }
        let desired = match self.dragged_share {
            Some(share) => share * body_height,
            None => natural_height(self.items.len()) + self.failure_height(),
        };
        clamp_section_height(desired, body_height)
    }

    /// Portion of `body` left above `WORKTREES` for the file tree.
    pub fn tree_rect(&self, body: Rect) -> Rect {
        let height = self.section_height(body.height());
        let title_top = (body.bottom() - height).max(body.top());
        Rect::from_min_max(body.min, egui::pos2(body.right(), title_top))
    }

    /// Paint the `WORKTREES` section (header, optional hover-only divider, and
    /// scrollable list when expanded) at the bottom of `body`. Returns the
    /// remaining tree rect above and any activated worktree pick.
    pub(crate) fn section_ui(
        &mut self,
        ui: &mut Ui,
        body: Rect,
        ids: &WorktreeSectionIds,
        session_root: Option<&Path>,
        viewed_root: Option<&Path>,
    ) -> (Rect, Option<WorktreePick>) {
        let height = if self.open {
            self.divider_ui(ui, body, ids)
        } else {
            HEADER_HEIGHT.min(body.height().max(0.0))
        };
        let title_top = (body.bottom() - height).max(body.top());
        let title = Rect::from_min_max(
            egui::pos2(body.left(), title_top),
            egui::pos2(body.right(), (title_top + HEADER_HEIGHT).min(body.bottom())),
        );
        ui.painter().hline(
            title.x_range(),
            title_top,
            Stroke::new(1.0, theme::BORDER_HEADER),
        );
        self.title_ui(ui, title, ids);
        let tree_rect = Rect::from_min_max(body.min, egui::pos2(body.right(), title_top));
        let mut pick = None;
        if self.open {
            let list_rect = Rect::from_min_max(egui::pos2(body.left(), title.bottom()), body.max);
            if list_rect.height() > 0.0 {
                let mut list = ui.new_child(UiBuilder::new().max_rect(list_rect));
                list.set_clip_rect(list_rect.intersect(ui.clip_rect()));
                pick = self.body_ui(&mut list, ids, session_root, viewed_root);
            }
        }
        (tree_rect, pick)
    }

    /// Paint and drag the hover-only divider; returns the section's clamped height.
    fn divider_ui(&mut self, ui: &mut Ui, body: Rect, ids: &WorktreeSectionIds) -> f32 {
        let mut height = self.section_height(body.height());
        let divider_rect = |h: f32| {
            let y = (body.bottom() - h).max(body.top());
            Rect::from_min_size(
                egui::pos2(body.left(), (y - (DIVIDER_HEIGHT - 2.0)).max(body.top())),
                egui::vec2(body.width(), DIVIDER_HEIGHT),
            )
        };
        let response = ui.interact(divider_rect(height), ids.divider(), Sense::DRAG);
        if response.dragged() {
            if let Some(pointer) = ui.input(|input| input.pointer.interact_pos()) {
                height = clamp_section_height(body.bottom() - pointer.y, body.height());
                self.dragged_share = Some(height / body.height().max(1.0));
                ui.ctx().request_repaint();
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
            let y = (body.bottom() - height).max(body.top());
            ui.painter().rect_filled(
                Rect::from_center_size(egui::pos2(body.center().x, y), egui::vec2(size.y, size.x)),
                CornerRadius::same((size.x / 2.0) as u8),
                theme::splitter_capsule_color(fade, response.dragged()),
            );
        }
        response.on_hover_text("Drag to resize worktrees");
        height
    }

    fn title_ui(&mut self, ui: &mut Ui, rect: Rect, ids: &WorktreeSectionIds) {
        let open = self.open;
        let heading = format!("WORKTREES ({})", self.items.len());
        let response = ui.interact(rect, ids.title(), Sense::click());
        response.widget_info(|| {
            egui::WidgetInfo::selected(egui::Role::DisclosureTriangle, true, open, &heading)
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
        let heading_galley = ui.painter().layout_job(theme::section_job(&heading));
        let heading_left = rect.left() + 18.0;
        let heading_right = heading_left + heading_galley.size().x;
        ui.painter().galley(
            egui::pos2(
                heading_left,
                rect.center().y - heading_galley.size().y / 2.0,
            ),
            heading_galley,
            theme::TEXT_TERTIARY,
        );

        // Collapsed right-aligned summary (changes or list-read failure).
        let unavailable_tip = if !open {
            self.collapsed_summary_ui(ui, rect, heading_right + 8.0, response.hovered())
        } else {
            None
        };

        if response.has_focus() {
            theme::paint_inside_focus_ring(ui.painter(), rect, 6);
        }
        let keyboard = response.has_focus()
            && ui.input(|input| input.key_pressed(Key::Enter) || input.key_pressed(Key::Space));
        if response.clicked() || keyboard {
            self.open = !self.open;
            ui.ctx().request_repaint();
        }
        if response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if let Some((tip_rect, reason)) = unavailable_tip {
            if ui.rect_contains_pointer(tip_rect) {
                response.on_hover_text(reason);
            }
        }
    }

    fn collapsed_summary_ui(
        &self,
        ui: &mut Ui,
        rect: Rect,
        min_x: f32,
        hovered: bool,
    ) -> Option<(Rect, String)> {
        let right_edge = rect.right() - 6.0;
        if right_edge <= min_x {
            return None;
        }
        let font = FontId::proportional(10.5);
        if let Some(reason) = self.failed.as_deref() {
            let galley =
                ui.painter()
                    .layout_no_wrap("unavailable".to_owned(), font, theme::TEXT_TERTIARY);
            let width = galley.size().x;
            let left = (right_edge - width).max(min_x);
            let pos = egui::pos2(left, rect.center().y - galley.size().y / 2.0);
            let tip_rect = Rect::from_min_size(
                egui::pos2(left, rect.top()),
                egui::vec2((right_edge - left).max(1.0), rect.height()),
            );
            ui.painter().galley(pos, galley, theme::TEXT_TERTIARY);
            return Some((tip_rect, sanitize_display(reason, 600)));
        }
        let summed = sum_known_counts(&self.items);
        let total = change_total(&summed);
        if total == 0 {
            return None;
        }
        let text = if total == 1 {
            "1 change".to_owned()
        } else {
            format!("{total} changes")
        };
        let galley = ui
            .painter()
            .layout_no_wrap(text, font, theme::TEXT_TERTIARY);
        let icon_side = 14.0;
        let icon_gap = 4.0;
        let needed = icon_side + icon_gap + galley.size().x;
        if right_edge - needed < min_x {
            return None;
        }
        let text_left = right_edge - galley.size().x;
        let icon_rect = Rect::from_min_size(
            egui::pos2(
                text_left - icon_gap - icon_side,
                rect.center().y - icon_side / 2.0,
            ),
            egui::Vec2::splat(icon_side),
        );
        theme::paint_source_control_icon(
            ui.painter(),
            icon_rect,
            theme::TEXT_TERTIARY,
            counts_source_control_rings(summed),
            hovered,
            false,
        );
        ui.painter().galley(
            egui::pos2(text_left, rect.center().y - galley.size().y / 2.0),
            galley,
            theme::TEXT_TERTIARY,
        );
        None
    }

    /// The height of the line that says the list could not be read.
    fn failure_height(&self) -> f32 {
        if self.failed.is_some() {
            FAILURE_HEIGHT
        } else {
            0.0
        }
    }

    fn body_ui(
        &mut self,
        ui: &mut Ui,
        ids: &WorktreeSectionIds,
        session_root: Option<&Path>,
        viewed_root: Option<&Path>,
    ) -> Option<WorktreePick> {
        ui.spacing_mut().item_spacing.y = 0.0;
        if let Some(reason) = self.failed.as_deref() {
            let reason = sanitize_display(reason, 600);
            let mut banner = ui.new_child(
                UiBuilder::new()
                    .max_rect(Rect::from_min_size(
                        ui.cursor().min + egui::vec2(8.0, 2.0),
                        egui::vec2((ui.available_width() - 16.0).max(1.0), 18.0),
                    ))
                    .layout(egui::Layout::left_to_right(Align::Center)),
            );
            banner
                .add(egui::Label::new(quiet_line("Worktrees unavailable")).truncate())
                .on_hover_text(reason);
            ui.advance_cursor_after_rect(Rect::from_min_size(
                ui.cursor().min,
                egui::vec2(ui.available_width(), FAILURE_HEIGHT),
            ));
        }
        if self.items.is_empty() {
            return None;
        }
        let pad = VERTICAL_PADDING / 2.0;
        let available = ui.available_rect_before_wrap();
        let padded = Rect::from_min_max(
            egui::pos2(
                available.left(),
                (available.top() + pad).min(available.bottom()),
            ),
            egui::pos2(
                available.right(),
                (available.bottom() - pad).max((available.top() + pad).min(available.bottom())),
            ),
        );
        if padded.height() <= 0.0 {
            return None;
        }
        let mut inner = ui.new_child(UiBuilder::new().max_rect(padded));
        inner.set_clip_rect(padded.intersect(ui.clip_rect()));
        self.rows_ui(&mut inner, ids, session_root, viewed_root)
    }

    fn rows_ui(
        &mut self,
        ui: &mut Ui,
        ids: &WorktreeSectionIds,
        session_root: Option<&Path>,
        viewed_root: Option<&Path>,
    ) -> Option<WorktreePick> {
        let session_idx = session_root.and_then(|root| find_containing_worktree(&self.items, root));
        let viewed_idx = viewed_root
            .or(session_root)
            .and_then(|root| find_containing_worktree(&self.items, root));

        let area = ui.available_rect_before_wrap();
        let list_id = ids.list();
        ui.memory_mut(|memory| {
            memory.set_focus_lock_filter(
                list_id,
                egui::EventFilter {
                    tab: false,
                    horizontal_arrows: false,
                    vertical_arrows: true,
                    escape: false,
                },
            );
        });
        let container = ui.interact(area, list_id, Sense::click());
        container.widget_info(|| egui::WidgetInfo::labeled(egui::Role::List, true, "Worktrees"));

        let mut pick = None;
        let focused = container.has_focus();
        if focused {
            let valid = self
                .cursor
                .as_deref()
                .is_some_and(|path| self.items.iter().any(|item| item.matches_path(path)));
            if !valid {
                let default_idx = viewed_idx.unwrap_or(0);
                self.cursor = self.items.get(default_idx).map(|item| item.path.clone());
            }
            pick = self.keys(ui, area.height(), viewed_idx);
        }

        let mut scroll = ScrollArea::vertical()
            .id_salt(list_id.with("scroll"))
            .auto_shrink([false, false]);
        if let Some(offset) = self.go_to.take() {
            scroll = scroll.vertical_scroll_offset(offset);
        }
        let total = self.items.len();
        let mut clicked = None;
        let shown = scroll.show_rows(ui, ROW_HEIGHT, total, |ui, range| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for index in range {
                let (rect, _) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), ROW_HEIGHT),
                    Sense::hover(),
                );
                if self.row_ui(
                    ui,
                    rect,
                    ids.row(index),
                    index,
                    session_idx,
                    viewed_idx,
                    focused,
                ) {
                    clicked = Some(index);
                }
            }
        });
        self.offset = shown.state.clamped_offset().y;

        if let Some(index) = clicked {
            if let Some(item) = self.items.get(index) {
                ui.memory_mut(|memory| memory.request_focus(list_id));
                self.cursor = Some(item.path.clone());
                if !item.missing && Some(index) != viewed_idx {
                    pick = Some(WorktreePick(item.path.clone()));
                }
                ui.ctx().request_repaint();
            }
        }
        pick
    }

    fn keys(&mut self, ui: &Ui, height: f32, viewed_idx: Option<usize>) -> Option<WorktreePick> {
        let mut pick = None;
        let events = ui.input(|input| input.events.clone());
        let last = self.items.len().saturating_sub(1);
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
            let at = self
                .cursor
                .as_deref()
                .and_then(|path| self.items.iter().position(|item| item.matches_path(path)));
            let next = match (key, at) {
                (Key::ArrowDown, Some(at)) => (at + 1).min(last),
                (Key::ArrowUp, Some(at)) => at.saturating_sub(1),
                (Key::ArrowDown | Key::ArrowUp, None) => viewed_idx.unwrap_or(0).min(last),
                (Key::Home, _) => 0,
                (Key::End, _) => last,
                (Key::Enter | Key::Space, Some(at)) => {
                    if let Some(item) = self.items.get(at) {
                        if !item.missing && Some(at) != viewed_idx {
                            pick = Some(WorktreePick(item.path.clone()));
                        }
                    }
                    continue;
                }
                _ => continue,
            };
            self.cursor = self.items.get(next).map(|item| item.path.clone());
            let top = next as f32 * ROW_HEIGHT;
            let from = self.go_to.unwrap_or(self.offset);
            let to = from.min(top).max(top + ROW_HEIGHT - height).max(0.0);
            if (to - from).abs() > 0.5 {
                self.go_to = Some(to);
            }
        }
        pick
    }

    #[allow(clippy::too_many_arguments)]
    fn row_ui(
        &self,
        ui: &mut Ui,
        rect: Rect,
        id: egui::Id,
        index: usize,
        session_idx: Option<usize>,
        viewed_idx: Option<usize>,
        focused: bool,
    ) -> bool {
        let Some(item) = self.items.get(index) else {
            return false;
        };
        let row_rect = rect.shrink2(egui::vec2(4.0, 0.0));
        // Rows are not Tab stops: the list container is the single Tab stop.
        let sense = if item.missing {
            Sense::hover()
        } else {
            Sense::CLICK
        };
        let response = ui.interact(row_rect, id, sense);

        let is_viewed = Some(index) == viewed_idx && !item.missing;
        let is_session = Some(index) == session_idx;
        let is_cursor = focused
            && self
                .cursor
                .as_deref()
                .is_some_and(|path| item.matches_path(path));

        let fill = if is_viewed {
            theme::BG_SELECTED
        } else if !item.missing && (response.hovered() || is_cursor) {
            theme::BG_HOVER
        } else {
            Color32::TRANSPARENT
        };
        if fill != Color32::TRANSPARENT {
            ui.painter()
                .rect_filled(row_rect, CornerRadius::same(6), fill);
        }

        let folder = sanitize_display(&item.folder, 120);
        response.widget_info(|| {
            let name = if is_session {
                format!("{folder}, {}", CURRENT_SESSION.to_lowercase())
            } else {
                folder.clone()
            };
            egui::WidgetInfo::selected(egui::Role::ListItem, !item.missing, is_viewed, name)
        });

        // Leading repository / linked-worktree icon.
        let icon_rect = Rect::from_min_size(
            egui::pos2(row_rect.left() + 6.0, row_rect.center().y - 8.0),
            egui::Vec2::splat(16.0),
        );
        let glyph = if item.is_main {
            theme::IconGlyph::GitRepository
        } else {
            theme::IconGlyph::LinkedWorktree
        };
        let icon_color = if is_session {
            theme::ACCENT
        } else if is_viewed {
            theme::INFO
        } else {
            theme::TEXT_TERTIARY
        };
        theme::paint_icon(ui.painter(), icon_rect, glyph, icon_color);

        // Right-aligned change indicator (total + REPOS SourceControl rings). The
        // icon is last, so it stays in line whatever the width of the total.
        let mut right_x = row_rect.right() - 8.0;
        if let Some((total, counts)) = nonzero_counts(item) {
            let count_text = total.to_string();
            let galley = ui.painter().layout_no_wrap(
                count_text,
                FontId::proportional(theme::SMALL_SIZE),
                theme::TEXT_TERTIARY,
            );
            let icon_side = 14.0;
            let icon_gap = 3.0;
            let icon_rect = Rect::from_min_size(
                egui::pos2(right_x - icon_side, row_rect.center().y - icon_side / 2.0),
                egui::Vec2::splat(icon_side),
            );
            let text_left = icon_rect.left() - icon_gap - galley.size().x;
            theme::paint_source_control_icon(
                ui.painter(),
                icon_rect,
                theme::TEXT_TERTIARY,
                counts_source_control_rings(counts),
                response.hovered(),
                is_viewed,
            );
            ui.painter().galley(
                egui::pos2(text_left, row_rect.center().y - galley.size().y / 2.0),
                galley,
                theme::TEXT_TERTIARY,
            );
            right_x = text_left - 6.0;
        }

        // Left-to-right folder name + secondary branch/commit/missing text.
        let text_left = icon_rect.right() + 6.0;
        let avail = (right_x - text_left).max(0.0);
        if avail >= 8.0 {
            let folder_font = FontId::proportional(theme::BODY_SIZE);
            let folder_color = if item.missing {
                theme::TEXT_DISABLED
            } else if is_viewed {
                theme::TEXT_PRIMARY
            } else {
                theme::TEXT_SECONDARY
            };
            let secondary = if item.missing {
                Some(("missing".to_owned(), theme::TEXT_DISABLED))
            } else {
                item.head
                    .as_deref()
                    .map(|head| (display_head(head, item.detached), theme::TEXT_TERTIARY))
            };
            paint_row_labels(
                ui,
                text_left,
                row_rect.center().y,
                avail,
                &folder,
                folder_font,
                folder_color,
                secondary
                    .as_ref()
                    .map(|(text, color)| (text.as_str(), *color)),
            );
        }

        if !item.missing && response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        let clicked = !item.missing && response.clicked();
        response.on_hover_ui(|ui| row_tooltip_ui(ui, item, is_session));
        clicked
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_row_labels(
    ui: &Ui,
    left: f32,
    center_y: f32,
    avail: f32,
    folder: &str,
    folder_font: FontId,
    folder_color: Color32,
    secondary: Option<(&str, Color32)>,
) {
    let Some((meta, meta_color)) = secondary.filter(|(text, _)| !text.is_empty()) else {
        theme::paint_ellipsized_centered(
            ui.painter(),
            left,
            center_y,
            folder,
            folder_font,
            folder_color,
            avail,
        );
        return;
    };
    let meta_font = FontId::proportional(11.0);
    let gap = 6.0;
    let folder_full = ui
        .painter()
        .layout_no_wrap(folder.to_owned(), folder_font.clone(), folder_color)
        .size()
        .x;
    let meta_full = ui
        .painter()
        .layout_no_wrap(meta.to_owned(), meta_font.clone(), meta_color)
        .size()
        .x;
    if folder_full + gap + meta_full <= avail {
        let g = theme::paint_ellipsized_centered(
            ui.painter(),
            left,
            center_y,
            folder,
            folder_font,
            folder_color,
            folder_full + 1.0,
        );
        theme::paint_ellipsized_centered(
            ui.painter(),
            left + g.size().x + gap,
            center_y,
            meta,
            meta_font,
            meta_color,
            (avail - g.size().x - gap).max(1.0),
        );
    } else if avail < 36.0 {
        theme::paint_ellipsized_centered(
            ui.painter(),
            left,
            center_y,
            folder,
            folder_font,
            folder_color,
            avail,
        );
    } else {
        let folder_budget = folder_full.min((avail - gap) * 0.58).max(20.0);
        let g = theme::paint_ellipsized_centered(
            ui.painter(),
            left,
            center_y,
            folder,
            folder_font,
            folder_color,
            folder_budget,
        );
        let meta_left = left + g.size().x + gap;
        let meta_budget = (left + avail - meta_left).max(0.0);
        if meta_budget >= 12.0 {
            theme::paint_ellipsized_centered(
                ui.painter(),
                meta_left,
                center_y,
                meta,
                meta_font,
                meta_color,
                meta_budget,
            );
        }
    }
}

/// What the user asked for in the peek strip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PeekAction {
    /// Back to the worktree of the session.
    Return,
    /// The shell is to go to the root of the viewed worktree.
    SetTerminalFolder,
}

/// Paint the `24px` peek strip into `rect`. Returns what the user activated
/// there by pointer, Enter or Space.
pub(crate) fn peek_strip_ui(
    ui: &mut Ui,
    rect: Rect,
    peek: &PeekInfo,
    git_open: bool,
    ids: &WorktreeSectionIds,
) -> Option<PeekAction> {
    let mut strip = ui.new_child(UiBuilder::new().max_rect(rect));
    let _ = strip.allocate_exact_size(rect.size(), Sense::hover());
    strip
        .painter()
        .rect_filled(rect, CornerRadius::ZERO, theme::INFO_BAND);
    strip.painter().hline(
        rect.x_range(),
        rect.bottom() - 0.5,
        Stroke::new(1.0, theme::BORDER_HEADER),
    );
    let edge = Rect::from_min_size(rect.min, egui::vec2(PEEK_EDGE_WIDTH, rect.height()));
    strip
        .painter()
        .rect_filled(edge, CornerRadius::ZERO, theme::INFO);

    // Leading monochrome linked-worktree icon.
    let icon_rect = Rect::from_min_size(
        egui::pos2(rect.left() + 8.0, rect.center().y - 7.0),
        egui::Vec2::splat(14.0),
    );
    theme::paint_icon(
        strip.painter(),
        icon_rect,
        theme::IconGlyph::LinkedWorktree,
        theme::INFO,
    );
    let context_left = icon_rect.right() + 6.0;

    // Right-aligned return button (`Session` + return-arrow glyph, collapsing to icon-only).
    let btn_font = FontId::proportional(10.5);
    let label_galley = strip
        .painter()
        .layout_no_wrap("Session".to_owned(), btn_font, theme::INFO);
    let full_btn_w = 2.0 * PEEK_BUTTON_PAD + PEEK_ICON + PEEK_BUTTON_GAP + label_galley.size().x;
    let icon_only_w = 24.0;
    let right_margin = 6.0;
    let context_gap = 8.0;
    let folder_width = 24.0;
    let folder_room = if peek.terminal_folder_offered {
        folder_width + 4.0
    } else {
        0.0
    };
    let taken = right_margin + full_btn_w + folder_room + context_gap;
    let icon_only = (rect.right() - taken - context_left) < PEEK_MIN_CONTEXT_WIDTH;
    let btn_w = if icon_only { icon_only_w } else { full_btn_w };
    let btn_rect = Rect::from_min_size(
        egui::pos2(
            (rect.right() - right_margin - btn_w).max(context_left),
            rect.top(),
        ),
        egui::vec2(btn_w.min(rect.width()), rect.height()),
    );

    // Left-side context text eliding cleanly before the return button.
    let context_text = peek.label(git_open);
    let context_right = btn_rect.left() - folder_room;
    let context_width = (context_right - context_gap - context_left).max(0.0);
    if context_width >= 4.0 {
        theme::paint_ellipsized_centered(
            strip.painter(),
            context_left,
            rect.center().y,
            &context_text,
            FontId::proportional(10.5),
            theme::TEXT_PRIMARY,
            context_width,
        );
    }
    let context_rect = Rect::from_min_max(
        rect.min,
        egui::pos2(context_right.max(rect.left()), rect.bottom()),
    );
    strip
        .interact(context_rect, ids.peek_strip(), Sense::hover())
        .on_hover_text(context_text);

    let mut action = None;
    if peek.terminal_folder_offered {
        let place = Rect::from_min_size(
            egui::pos2(context_right, rect.top()),
            egui::vec2(folder_width, rect.height()),
        );
        let id = ids.peek_terminal_folder();
        let glyph = theme::IconGlyph::Terminal;
        if peek_button(
            &strip,
            place,
            id,
            glyph,
            None,
            &peek.terminal_folder_tooltip(),
        ) {
            action = Some(PeekAction::SetTerminalFolder);
        }
    }
    let words = (!icon_only).then_some("Session");
    let id = ids.peek_return();
    let glyph = theme::IconGlyph::Undo;
    if peek_button(&strip, btn_rect, id, glyph, words, &peek.return_tooltip()) {
        action = Some(PeekAction::Return);
    }
    action
}

/// A button of the peek strip as high as that, which lights up clear of its
/// edges. Returns whether it was activated by pointer, Enter or Space.
fn peek_button(
    ui: &Ui,
    rect: Rect,
    id: egui::Id,
    glyph: theme::IconGlyph,
    words: Option<&str>,
    name: &str,
) -> bool {
    let response = ui.interact(rect, id, Sense::click());
    let pill = rect.shrink2(egui::vec2(0.0, 3.0));
    let radius = CornerRadius::same(5);
    let color = if response.hovered() || response.is_pointer_button_down_on() {
        ui.painter()
            .rect_filled(pill, radius, theme::INFO.gamma_multiply(0.25));
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        theme::TEXT_PRIMARY
    } else {
        theme::INFO
    };
    let icon = match words {
        Some(_) => rect.left_center() + egui::vec2(PEEK_BUTTON_PAD + PEEK_ICON / 2.0, 0.0),
        None => rect.center(),
    };
    let icon = Rect::from_center_size(icon, egui::Vec2::splat(PEEK_ICON));
    theme::paint_icon(ui.painter(), icon, glyph, color);
    if let Some(words) = words {
        ui.painter().text(
            icon.right_center() + egui::vec2(PEEK_BUTTON_GAP, 0.0),
            egui::Align2::LEFT_CENTER,
            words,
            FontId::proportional(10.5),
            color,
        );
    }
    if response.has_focus() {
        theme::paint_inside_focus_ring(ui.painter(), pill, radius);
    }
    let keyboard = response.has_focus()
        && ui.input(|input| input.key_pressed(Key::Enter) || input.key_pressed(Key::Space));
    let activated = response.clicked() || keyboard;
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
    response.on_hover_text(name);
    activated
}

/// Paint a dismissible `WARNING_TINT` worktree removal notice at the top of the
/// explorer body. Returns `true` when dismissed.
pub(crate) fn worktree_notice_ui(ui: &mut Ui, ids: &WorktreeSectionIds, text: &str) -> bool {
    let clean = sanitize_display(text, 600);
    let width = ui.available_width();
    let close = HEADER_HEIGHT;
    let text_width = (width - 10.0 - close - 6.0).max(40.0);
    let mut job = egui::text::LayoutJob::simple(
        clean.clone(),
        FontId::proportional(10.5),
        theme::WARNING,
        text_width,
    );
    job.wrap.max_rows = 2;
    job.wrap.break_anywhere = true;
    let galley = ui.painter().layout_job(job);
    let height = (galley.size().y + 8.0).max(close);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), Sense::hover());
    ui.painter()
        .rect_filled(rect, CornerRadius::same(4), theme::WARNING_TINT);
    ui.painter().rect_filled(
        Rect::from_min_size(rect.min, egui::vec2(2.0, rect.height())),
        CornerRadius::same(2),
        theme::WARNING,
    );
    let top = rect.top() + (height - galley.size().y) / 2.0;
    ui.painter()
        .galley(Pos2::new(rect.left() + 10.0, top), galley, theme::WARNING);

    let text_rect = Rect::from_min_max(
        egui::pos2(rect.left() + 8.0, rect.top()),
        egui::pos2(
            (rect.right() - 4.0 - close).max(rect.left() + 12.0),
            rect.bottom(),
        ),
    );
    ui.interact(text_rect, ids.notice(), Sense::hover())
        .on_hover_text(clean);

    let mut right = ui.new_child(
        UiBuilder::new()
            .max_rect(Rect::from_min_size(
                egui::pos2(rect.right() - 4.0 - close, rect.top()),
                egui::vec2(close, close),
            ))
            .layout(egui::Layout::centered_and_justified(
                egui::Direction::LeftToRight,
            )),
    );
    let dismiss = theme::icon_action(
        &mut right,
        ids.notice_dismiss(),
        theme::IconGlyph::Close,
        "Dismiss",
        false,
        close,
        theme::WARNING_TINT,
    );
    ui.add_space(4.0);
    dismiss.activated
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme;

    fn make_item(
        path: &str,
        head: Option<&str>,
        detached: bool,
        is_main: bool,
        missing: bool,
        counts: CountsState,
    ) -> WorktreeSectionItem {
        let path = PathBuf::from(path);
        WorktreeSectionItem {
            folder: crate::worktree::worktree_folder_name(&path),
            head: head.map(str::to_owned),
            detached,
            is_main,
            missing,
            counts,
            path,
        }
    }

    fn dirty(conflicted: usize, staged: usize, modified: usize, untracked: usize) -> CountsState {
        CountsState::Ready(ChangeCounts {
            conflicted,
            staged,
            modified,
            untracked,
        })
    }

    fn clean() -> CountsState {
        dirty(0, 0, 0, 0)
    }

    fn collect_texts(output: &egui::FullOutput) -> Vec<(String, egui::Pos2)> {
        fn visit(shape: &egui::Shape, out: &mut Vec<(String, egui::Pos2)>) {
            match shape {
                egui::Shape::Text(text) => out.push((text.galley.job.text.clone(), text.pos)),
                egui::Shape::Vec(shapes) => {
                    for s in shapes {
                        visit(s, out);
                    }
                }
                _ => {}
            }
        }
        let mut out = Vec::new();
        for clipped in &output.shapes {
            visit(&clipped.shape, &mut out);
        }
        out
    }

    fn collect_rects(output: &egui::FullOutput) -> Vec<(Rect, egui::Color32, egui::Stroke)> {
        fn visit(shape: &egui::Shape, out: &mut Vec<(Rect, egui::Color32, egui::Stroke)>) {
            match shape {
                egui::Shape::Rect(rect) => out.push((rect.rect, rect.fill, rect.stroke)),
                egui::Shape::Vec(shapes) => {
                    for s in shapes {
                        visit(s, out);
                    }
                }
                _ => {}
            }
        }
        let mut out = Vec::new();
        for clipped in &output.shapes {
            visit(&clipped.shape, &mut out);
        }
        out
    }

    fn collect_circles(
        output: &egui::FullOutput,
    ) -> Vec<(egui::Pos2, f32, egui::Color32, egui::Stroke)> {
        fn visit(
            shape: &egui::Shape,
            out: &mut Vec<(egui::Pos2, f32, egui::Color32, egui::Stroke)>,
        ) {
            match shape {
                egui::Shape::Circle(c) => out.push((c.center, c.radius, c.fill, c.stroke)),
                egui::Shape::Vec(shapes) => {
                    for s in shapes {
                        visit(s, out);
                    }
                }
                _ => {}
            }
        }
        let mut out = Vec::new();
        for clipped in &output.shapes {
            visit(&clipped.shape, &mut out);
        }
        out
    }

    fn output_text(output: &egui::FullOutput) -> String {
        collect_texts(output)
            .into_iter()
            .map(|(t, _)| t)
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn run_section(
        ctx: &egui::Context,
        size: egui::Vec2,
        events: Vec<egui::Event>,
        section: &mut WorktreeSection,
        ids: &WorktreeSectionIds,
        session_root: Option<&Path>,
        viewed_root: Option<&Path>,
    ) -> (egui::FullOutput, Rect, Option<WorktreePick>) {
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, size)),
            events,
            ..Default::default()
        };
        let mut tree_rect = Rect::NOTHING;
        let mut pick = None;
        let mut output = ctx.run_ui(raw, |ui| {
            let (body, _) = ui.allocate_exact_size(ui.available_size(), Sense::hover());
            let (tr, p) = section.section_ui(ui, body, ids, session_root, viewed_root);
            tree_rect = tr;
            pick = p;
        });
        output.textures_delta.clear();
        (output, tree_rect, pick)
    }

    #[test]
    fn single_and_empty_lists_omit_section_while_multi_shows() {
        let mut section = WorktreeSection::default();
        assert!(!section.should_show());

        section.set_items(vec![make_item(
            "/work/made",
            Some("main"),
            false,
            true,
            false,
            clean(),
        )]);
        assert!(!section.should_show());

        section.set_items(vec![
            make_item("/work/made", Some("main"), false, true, false, clean()),
            make_item(
                "/work/wt/auth",
                Some("feat/auth"),
                false,
                false,
                false,
                dirty(0, 1, 2, 1),
            ),
        ]);
        assert!(section.should_show());
    }

    #[test]
    fn natural_height_and_clamp_bounds_follow_spec() {
        assert_eq!(natural_height(2), 24.0 + 2.0 * 24.0 + 8.0);
        assert_eq!(natural_height(5), 24.0 + 5.0 * 24.0 + 8.0);
        assert_eq!(natural_height(7), 24.0 + 5.0 * 24.0 + 8.0);

        // Body >= 108: clamp to [48, body - 60].
        assert_eq!(clamp_section_height(152.0, 400.0), 152.0);
        assert_eq!(clamp_section_height(152.0, 180.0), 120.0); // tree keeps 60px
        assert_eq!(clamp_section_height(10.0, 300.0), 48.0);
        assert_eq!(clamp_section_height(290.0, 300.0), 240.0);

        // Body below 108: (body - 60).max(24).
        assert_eq!(clamp_section_height(80.0, 100.0), 40.0);
        assert_eq!(clamp_section_height(80.0, 70.0), 24.0);
        assert_eq!(clamp_section_height(80.0, 48.0), 24.0);

        // Body below 48: body / 2.
        assert_eq!(clamp_section_height(80.0, 40.0), 20.0);
    }

    #[test]
    fn the_change_icons_stay_in_line_whatever_the_count() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let ids = WorktreeSectionIds::new(egui::Id::unique("wt-aligned"));
        let mut section = WorktreeSection::default();
        section.set_items(vec![
            make_item(
                "/work/made",
                Some("main"),
                false,
                true,
                false,
                dirty(0, 0, 5, 0),
            ),
            make_item(
                "/work/wt/chat",
                Some("feat/chat"),
                false,
                false,
                false,
                dirty(0, 0, 100, 0),
            ),
        ]);
        let size = egui::vec2(360.0, 500.0);
        let (output, _, _) = run_section(&ctx, size, Vec::new(), &mut section, &ids, None, None);

        let icons: Vec<f32> = collect_circles(&output)
            .into_iter()
            .filter(|(_, _, _, stroke)| stroke.color == theme::WARNING)
            .map(|(center, ..)| center.x)
            .collect();
        assert_eq!(icons.len(), 2);
        assert!((icons[0] - icons[1]).abs() < 0.01, "{icons:?}");
        for count in ["5", "100"] {
            let texts = collect_texts(&output);
            let (_, at) = texts.iter().find(|(text, _)| text == count).unwrap();
            assert!(at.x < icons[0], "{count} is left of its icon");
        }
    }

    #[test]
    fn multi_worktree_rows_render_icons_counts_unborn_detached_and_missing() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let ids = WorktreeSectionIds::new(egui::Id::unique("wt-rows"));
        let mut section = WorktreeSection::default();
        section.set_items(vec![
            make_item("/work/made", Some("main"), false, true, false, clean()),
            make_item(
                "/work/wt/subagent-auth",
                Some("feat/subagent-auth"),
                false,
                false,
                false,
                dirty(0, 1, 2, 1),
            ),
            make_item(
                "/work/wt/subagent-tests",
                Some("a1b2c3d0"),
                true,
                false,
                false,
                dirty(0, 0, 1, 0),
            ),
            make_item(
                "/work/wt/pending-wt",
                Some("draft"),
                false,
                false,
                false,
                CountsState::Pending,
            ),
            make_item(
                "/work/wt/failed-wt",
                Some("fix/err"),
                false,
                false,
                false,
                CountsState::Failed,
            ),
            make_item(
                "/work/wt/gone-wt",
                Some("old"),
                false,
                false,
                true,
                CountsState::Failed,
            ),
        ]);

        let session = PathBuf::from("/work/made/crates/made-app");
        let viewed = PathBuf::from("/work/made/crates/made-app");
        let (output, tree_rect, pick) = run_section(
            &ctx,
            egui::vec2(360.0, 500.0),
            Vec::new(),
            &mut section,
            &ids,
            Some(&session),
            Some(&viewed),
        );
        assert!(pick.is_none());
        // Natural initial height for 6 rows caps at 5 visible rows: 24 + 5*24 + 8 = 152.
        assert!((tree_rect.height() - (500.0 - 152.0)).abs() < 0.5);

        let text = output_text(&output);
        assert!(text.contains("WORKTREES (6)"), "text={text}");
        assert!(text.contains("made"), "text={text}");
        assert!(text.contains("main"), "text={text}");
        assert!(!text.contains("session"), "no badge in the row: {text}");
        assert!(text.contains("subagent-auth"), "text={text}");
        assert!(text.contains("feat/subagent-auth"), "text={text}");
        assert!(text.contains("4"), "dirty count 4: {text}");
        assert!(text.contains("subagent-tests"), "text={text}");
        assert!(text.contains("a1b2c3d0"), "detached 8-char id: {text}");
        assert!(
            !text.contains("Detached HEAD"),
            "never Detached HEAD: {text}"
        );
        assert!(text.contains("draft"), "unborn branch shown: {text}");

        // Clean, pending, failed rows show no "0" count.
        let standalone_zeros = collect_texts(&output)
            .into_iter()
            .filter(|(t, _)| t.trim() == "0")
            .count();
        assert_eq!(standalone_zeros, 0, "clean/pending/failed must not show 0");

        // Active row uses BG_SELECTED, dirty dots use WARNING.
        let rects = collect_rects(&output);
        assert!(
            rects.iter().any(|(_, fill, _)| *fill == theme::BG_SELECTED),
            "active row must paint BG_SELECTED"
        );
        let circles = collect_circles(&output);
        assert!(
            circles
                .iter()
                .any(|(_, _, _, stroke)| stroke.color == theme::WARNING),
            "dirty worktree row must paint SourceControl WARNING ring for modified changes"
        );
        assert!(
            circles
                .iter()
                .any(|(_, _, _, stroke)| stroke.color == theme::SUCCESS),
            "dirty worktree row must paint SourceControl SUCCESS ring for staged/untracked changes"
        );

        // Missing worktree renders `missing` and is non-selectable.
        section.set_items(vec![
            make_item("/work/made", Some("main"), false, true, false, clean()),
            make_item(
                "/work/wt/gone-wt",
                Some("old"),
                false,
                false,
                true,
                CountsState::Failed,
            ),
        ]);
        let (output, _, _) = run_section(
            &ctx,
            egui::vec2(360.0, 500.0),
            Vec::new(),
            &mut section,
            &ids,
            Some(&session),
            Some(&viewed),
        );
        let text = output_text(&output);
        assert!(
            text.contains("missing"),
            "missing row must show missing: {text}"
        );
        let gone_pos = collect_texts(&output)
            .into_iter()
            .find(|(t, _)| t.contains("gone-wt"))
            .expect("gone-wt row rendered")
            .1
            + egui::vec2(4.0, 4.0);
        let _ = run_section(
            &ctx,
            egui::vec2(360.0, 500.0),
            vec![egui::Event::PointerMoved(gone_pos)],
            &mut section,
            &ids,
            Some(&session),
            Some(&viewed),
        );
        let mut clicked_pick = None;
        for pressed in [true, false] {
            let (_, _, p) = run_section(
                &ctx,
                egui::vec2(360.0, 500.0),
                vec![egui::Event::PointerButton {
                    pos: gone_pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                }],
                &mut section,
                &ids,
                Some(&session),
                Some(&viewed),
            );
            if p.is_some() {
                clicked_pick = p;
            }
        }
        assert!(
            clicked_pick.is_none(),
            "clicking a missing worktree must not emit a pick"
        );
    }

    #[test]
    fn auto_grows_before_drag_and_preserves_ratio_and_bounds_after_drag() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let ids = WorktreeSectionIds::new(egui::Id::unique("wt-resize"));
        let mut section = WorktreeSection::default();
        let make_n = |n: usize| {
            (0..n)
                .map(|i| {
                    make_item(
                        &format!("/work/wt-{i}"),
                        Some("main"),
                        false,
                        i == 0,
                        false,
                        clean(),
                    )
                })
                .collect::<Vec<_>>()
        };

        // Starts with 2 rows: natural height = 24 + 48 + 8 = 80.
        section.set_items(make_n(2));
        let (_, tree2, _) = run_section(
            &ctx,
            egui::vec2(300.0, 400.0),
            Vec::new(),
            &mut section,
            &ids,
            None,
            None,
        );
        assert!((tree2.height() - 320.0).abs() < 0.5);

        // Auto-grows to 4 rows: natural height = 24 + 96 + 8 = 128.
        section.set_items(make_n(4));
        let (_, tree4, _) = run_section(
            &ctx,
            egui::vec2(300.0, 400.0),
            Vec::new(),
            &mut section,
            &ids,
            None,
            None,
        );
        assert!((tree4.height() - 272.0).abs() < 0.5);

        // Auto-shrinks back to 3 rows: natural height = 24 + 72 + 8 = 104.
        section.set_items(make_n(3));
        let (_, tree3, _) = run_section(
            &ctx,
            egui::vec2(300.0, 400.0),
            Vec::new(),
            &mut section,
            &ids,
            None,
            None,
        );
        assert!((tree3.height() - 296.0).abs() < 0.5);

        // Drag divider from y = 296 upward to y = 200 (section height = 200, ratio = 0.5).
        let divider_pos = egui::pos2(150.0, 296.0);
        let _ = run_section(
            &ctx,
            egui::vec2(300.0, 400.0),
            vec![
                egui::Event::PointerMoved(divider_pos),
                egui::Event::PointerButton {
                    pos: divider_pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            &mut section,
            &ids,
            None,
            None,
        );
        let drag_to = egui::pos2(150.0, 200.0);
        let (_, tree_dragged, _) = run_section(
            &ctx,
            egui::vec2(300.0, 400.0),
            vec![egui::Event::PointerMoved(drag_to)],
            &mut section,
            &ids,
            None,
            None,
        );
        let _ = run_section(
            &ctx,
            egui::vec2(300.0, 400.0),
            vec![egui::Event::PointerButton {
                pos: drag_to,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
            &mut section,
            &ids,
            None,
            None,
        );
        assert!(section.dragged_share().is_some(), "drag must record share");
        assert!(
            (tree_dragged.height() - 200.0).abs() < 5.0,
            "dragged tree height={}",
            tree_dragged.height()
        );

        // Resizing body to 600px preserves the ~50% share.
        let (_, tree_resized, _) = run_section(
            &ctx,
            egui::vec2(300.0, 600.0),
            Vec::new(),
            &mut section,
            &ids,
            None,
            None,
        );
        assert!(
            (tree_resized.height() - 300.0).abs() < 8.0,
            "ratio preserved on resize: tree={}",
            tree_resized.height()
        );

        // Dragging past top edge clamps tree >= 60px; past bottom edge clamps section >= 48px.
        let cur_div = egui::pos2(150.0, tree_resized.bottom());
        let _ = run_section(
            &ctx,
            egui::vec2(300.0, 600.0),
            vec![
                egui::Event::PointerMoved(cur_div),
                egui::Event::PointerButton {
                    pos: cur_div,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            &mut section,
            &ids,
            None,
            None,
        );
        let (_, tree_top_clamped, _) = run_section(
            &ctx,
            egui::vec2(300.0, 600.0),
            vec![egui::Event::PointerMoved(egui::pos2(150.0, 5.0))],
            &mut section,
            &ids,
            None,
            None,
        );
        assert!(
            tree_top_clamped.height() >= MIN_TREE_HEIGHT - 0.5,
            "tree must stay >= 60px, got {}",
            tree_top_clamped.height()
        );
        let (_, tree_bottom_clamped, _) = run_section(
            &ctx,
            egui::vec2(300.0, 600.0),
            vec![egui::Event::PointerMoved(egui::pos2(150.0, 595.0))],
            &mut section,
            &ids,
            None,
            None,
        );
        assert!(
            600.0 - tree_bottom_clamped.height() >= MIN_SECTION_HEIGHT - 0.5,
            "section must stay >= 48px, got {}",
            600.0 - tree_bottom_clamped.height()
        );
        let _ = run_section(
            &ctx,
            egui::vec2(300.0, 600.0),
            vec![egui::Event::PointerButton {
                pos: egui::pos2(150.0, 595.0),
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
            &mut section,
            &ids,
            None,
            None,
        );

        // Collapsing and restoring preserves the dragged height share.
        let saved_share = section.dragged_share().expect("dragged share recorded");
        section.set_open(false);
        let (_, tree_collapsed, _) = run_section(
            &ctx,
            egui::vec2(300.0, 600.0),
            Vec::new(),
            &mut section,
            &ids,
            None,
            None,
        );
        assert!((tree_collapsed.height() - (600.0 - HEADER_HEIGHT)).abs() < 0.5);
        section.set_open(true);
        assert_eq!(section.dragged_share(), Some(saved_share));

        // More than 5 rows scrolls vertically inside the 5-row initial height when navigating with End.
        let mut scrolling = WorktreeSection::default();
        scrolling.set_items(make_n(7));
        let scroll_ids = WorktreeSectionIds::new(egui::Id::unique("wt-scroll-7"));
        let (out_top, tree_7, _) = run_section(
            &ctx,
            egui::vec2(300.0, 400.0),
            Vec::new(),
            &mut scrolling,
            &scroll_ids,
            None,
            None,
        );
        assert!((tree_7.height() - (400.0 - natural_height(5))).abs() < 0.5);
        assert!(output_text(&out_top).contains("wt-0"));
        ctx.memory_mut(|m| m.request_focus(scroll_ids.list()));
        let _ = run_section(
            &ctx,
            egui::vec2(300.0, 400.0),
            vec![egui::Event::Key {
                key: egui::Key::End,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            &mut scrolling,
            &scroll_ids,
            None,
            None,
        );
        let (out_bottom, _, _) = run_section(
            &ctx,
            egui::vec2(300.0, 400.0),
            Vec::new(),
            &mut scrolling,
            &scroll_ids,
            None,
            None,
        );
        assert!(
            output_text(&out_bottom).contains("wt-6"),
            "scrolling to End must bring row 6 into view"
        );
        assert!(
            scrolling.offset > 0.0,
            "scroll offset must advance for >5 rows"
        );
    }

    #[test]
    fn the_session_row_is_told_by_color_and_name_while_another_is_viewed() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        ctx.enable_accesskit();
        let ids = WorktreeSectionIds::new(egui::Id::unique("wt-session"));
        let mut section = WorktreeSection::default();
        let auth = Some("feat/auth");
        section.set_items(vec![
            make_item("/work/made", Some("main"), false, true, false, clean()),
            make_item("/work/wt/auth", auth, false, false, false, clean()),
            make_item("/work/wt/tests", auth, false, false, false, clean()),
        ]);
        let (output, _, _) = run_section(
            &ctx,
            egui::vec2(360.0, 500.0),
            Vec::new(),
            &mut section,
            &ids,
            Some(Path::new("/work/wt/auth")),
            Some(Path::new("/work/made")),
        );
        let name = |index| {
            let update = output.platform_output.accesskit_update.as_ref().unwrap();
            let id = ids.row(index).accesskit_id();
            let node = update.nodes.iter().find(|(node, _)| *node == id);
            node.unwrap().1.label().unwrap().to_owned()
        };
        assert_eq!(
            [name(0), name(1), name(2)],
            ["made", "auth, current session", "tests"]
        );
        // The dots of the linked-worktree mark have its color.
        let texts = collect_texts(&output);
        let color = |folder: &str| {
            let (_, at) = texts.iter().find(|(text, _)| text == folder).unwrap();
            let circles = collect_circles(&output);
            let mut circles = circles.into_iter();
            let beside = |center: egui::Pos2| {
                center.x < at.x && (at.y - 4.0..at.y + ROW_HEIGHT - 4.0).contains(&center.y)
            };
            circles.find(|circle| beside(circle.0)).unwrap().2
        };
        assert_eq!(color("auth"), theme::ACCENT);
        assert_eq!(color("tests"), theme::TEXT_TERTIARY);
    }

    #[test]
    fn row_tooltips_tell_path_branch_session_and_changes() {
        let session = PathBuf::from("/work/made/crates");
        let viewed = PathBuf::from("/work/wt/auth");
        let expected: [&[&str]; 4] = [
            &["/work/made", "main", "Current session"],
            &[
                "/work/wt/auth",
                "feat/auth",
                "Changes: 1 staged \u{b7} 2 modified",
            ],
            &["/work/wt/tests", "a1b2c3d0"],
            &["/work/wt/gone", "Folder missing or not readable"],
        ];
        for (index, expected) in expected.iter().enumerate() {
            let ctx = egui::Context::default();
            theme::install(&ctx);
            ctx.style_mut_of(egui::Theme::Dark, |style| {
                style.interaction.tooltip_delay = 0.0;
                style.interaction.show_tooltips_only_when_still = false;
            });
            let ids = WorktreeSectionIds::new(egui::Id::unique("wt-tooltips"));
            let mut section = WorktreeSection::default();
            let failed = CountsState::Failed;
            section.set_items(vec![
                make_item("/work/made", Some("main"), false, true, false, clean()),
                make_item(
                    "/work/wt/auth",
                    Some("feat/auth"),
                    false,
                    false,
                    false,
                    dirty(0, 1, 2, 0),
                ),
                make_item(
                    "/work/wt/tests",
                    Some("a1b2c3d0e5"),
                    true,
                    false,
                    false,
                    failed,
                ),
                make_item("/work/wt/gone", Some("old"), false, false, true, failed),
            ]);
            let mut run = |events| {
                let size = egui::vec2(700.0, 500.0);
                let section = &mut section;
                run_section(
                    &ctx,
                    size,
                    events,
                    section,
                    &ids,
                    Some(&session),
                    Some(&viewed),
                )
                .0
            };
            let rows = run(Vec::new());
            let folder = ["made", "auth", "tests", "gone"][index];
            let texts = collect_texts(&rows);
            let (_, at) = texts.iter().find(|(text, _)| text == folder).unwrap();
            let at = *at + egui::vec2(4.0, 4.0);
            for _ in 0..3 {
                run(vec![egui::Event::PointerMoved(at)]);
            }
            let hovered = collect_texts(&run(Vec::new()));
            // What the rows show without the tooltip is no part of it.
            let told: Vec<&str> = hovered
                .iter()
                .skip_while(|(text, _)| !text.starts_with("/work"))
                .map(|(text, _)| text.as_str())
                .collect();
            assert_eq!(told, *expected);
        }
    }

    #[test]
    fn collapsed_summary_shows_singular_plural_omits_zero_and_shows_unavailable_on_failure() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        ctx.style_mut_of(egui::Theme::Dark, |style| {
            style.interaction.tooltip_delay = 0.0;
            style.interaction.show_tooltips_only_when_still = false;
        });
        let ids = WorktreeSectionIds::new(egui::Id::unique("wt-collapsed"));
        let mut section = WorktreeSection::default();
        section.set_open(false);

        // 1 change across worktrees (with a failed and pending sibling not suppressing it).
        section.set_items(vec![
            make_item(
                "/work/a",
                Some("main"),
                false,
                true,
                false,
                dirty(0, 0, 1, 0),
            ),
            make_item(
                "/work/b",
                Some("b"),
                false,
                false,
                false,
                CountsState::Pending,
            ),
            make_item(
                "/work/c",
                Some("c"),
                false,
                false,
                false,
                CountsState::Failed,
            ),
        ]);
        let (output, tree_rect, _) = run_section(
            &ctx,
            egui::vec2(300.0, 400.0),
            Vec::new(),
            &mut section,
            &ids,
            None,
            None,
        );
        assert!((tree_rect.height() - (400.0 - HEADER_HEIGHT)).abs() < 0.5);
        let text = output_text(&output);
        assert!(text.contains("WORKTREES (3)"), "{text}");
        assert!(text.contains("1 change"), "{text}");
        assert!(!text.contains("1 changes"), "{text}");
        assert!(
            collect_circles(&output)
                .iter()
                .any(|(_, _, _, stroke)| stroke.color == theme::WARNING),
            "collapsed summary must paint SourceControl WARNING ring for modified changes"
        );

        // Plural changes (7 changes).
        section.set_items(vec![
            make_item(
                "/work/a",
                Some("main"),
                false,
                true,
                false,
                dirty(1, 2, 0, 0),
            ),
            make_item("/work/b", Some("b"), false, false, false, dirty(0, 0, 3, 1)),
        ]);
        let (output, _, _) = run_section(
            &ctx,
            egui::vec2(300.0, 400.0),
            Vec::new(),
            &mut section,
            &ids,
            None,
            None,
        );
        assert!(output_text(&output).contains("7 changes"));

        // Zero / unknown omits summary completely.
        section.set_items(vec![
            make_item("/work/a", Some("main"), false, true, false, clean()),
            make_item(
                "/work/b",
                Some("b"),
                false,
                false,
                false,
                CountsState::Pending,
            ),
        ]);
        let (output, _, _) = run_section(
            &ctx,
            egui::vec2(300.0, 400.0),
            Vec::new(),
            &mut section,
            &ids,
            None,
            None,
        );
        let text = output_text(&output);
        assert!(!text.contains("change"), "zero must omit summary: {text}");
        assert!(!text.contains("unavailable"), "{text}");

        // List read failed while collapsed shows `unavailable` with failure tooltip,
        // and expanded shows `Worktrees unavailable` above the retained list.
        section.set_failed("git worktree list timed out".to_owned());
        let (output, _, _) = run_section(
            &ctx,
            egui::vec2(300.0, 400.0),
            Vec::new(),
            &mut section,
            &ids,
            None,
            None,
        );
        let text = output_text(&output);
        assert!(text.contains("unavailable"), "collapsed failed: {text}");
        let unavail_pos = collect_texts(&output)
            .into_iter()
            .find(|(t, _)| t == "unavailable")
            .expect("unavailable label painted")
            .1
            + egui::vec2(4.0, 4.0);
        let _ = run_section(
            &ctx,
            egui::vec2(300.0, 400.0),
            vec![egui::Event::PointerMoved(unavail_pos)],
            &mut section,
            &ids,
            None,
            None,
        );
        let (hover_out, _, _) = run_section(
            &ctx,
            egui::vec2(300.0, 400.0),
            vec![egui::Event::PointerMoved(unavail_pos)],
            &mut section,
            &ids,
            None,
            None,
        );
        assert!(
            output_text(&hover_out).contains("git worktree list timed out"),
            "hovering unavailable must show failure reason tooltip"
        );

        // Clicking the collapsed header restores the section.
        let header_pos = collect_texts(&output)
            .into_iter()
            .find(|(t, _)| t.contains("WORKTREES"))
            .expect("header painted")
            .1
            + egui::vec2(4.0, 4.0);
        let _ = run_section(
            &ctx,
            egui::vec2(300.0, 400.0),
            vec![egui::Event::PointerMoved(header_pos)],
            &mut section,
            &ids,
            None,
            None,
        );
        for pressed in [true, false] {
            let _ = run_section(
                &ctx,
                egui::vec2(300.0, 400.0),
                vec![egui::Event::PointerButton {
                    pos: header_pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                }],
                &mut section,
                &ids,
                None,
                None,
            );
        }
        assert!(
            section.is_open(),
            "clicking collapsed header restores section"
        );
        let (output, _, _) = run_section(
            &ctx,
            egui::vec2(300.0, 400.0),
            Vec::new(),
            &mut section,
            &ids,
            None,
            None,
        );
        let text = output_text(&output);
        assert!(
            text.contains("Worktrees unavailable"),
            "expanded failed must show quiet line: {text}"
        );
        assert!(
            text.contains('a') && text.contains('b'),
            "retained list must remain visible under failure: {text}"
        );
    }

    #[test]
    fn keyboard_navigation_header_toggle_single_tab_stop_and_no_row_focus_outline() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let ids = WorktreeSectionIds::new(egui::Id::unique("wt-keys"));
        let mut section = WorktreeSection::default();
        section.set_items(vec![
            make_item("/work/made", Some("main"), false, true, false, clean()),
            make_item(
                "/work/wt/auth",
                Some("feat/auth"),
                false,
                false,
                false,
                clean(),
            ),
            make_item(
                "/work/wt/tests",
                Some("feat/tests"),
                false,
                false,
                false,
                clean(),
            ),
        ]);
        let session = PathBuf::from("/work/made");
        let viewed = PathBuf::from("/work/made");

        // Initial render so widgets exist.
        let _ = run_section(
            &ctx,
            egui::vec2(300.0, 400.0),
            Vec::new(),
            &mut section,
            &ids,
            Some(&session),
            Some(&viewed),
        );

        // Header toggled by Enter and Space when focused.
        ctx.memory_mut(|m| m.request_focus(ids.title()));
        let _ = run_section(
            &ctx,
            egui::vec2(300.0, 400.0),
            vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            &mut section,
            &ids,
            Some(&session),
            Some(&viewed),
        );
        assert!(!section.is_open(), "Enter on header collapses section");

        let _ = run_section(
            &ctx,
            egui::vec2(300.0, 400.0),
            vec![egui::Event::Key {
                key: egui::Key::Space,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            &mut section,
            &ids,
            Some(&session),
            Some(&viewed),
        );
        assert!(section.is_open(), "Space on header restores section");

        // Focus list container: Enter on already-viewed row 0 is a no-op.
        ctx.memory_mut(|m| m.request_focus(ids.list()));
        let (output, _, pick_same) = run_section(
            &ctx,
            egui::vec2(300.0, 400.0),
            vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            &mut section,
            &ids,
            Some(&session),
            Some(&viewed),
        );
        assert!(
            pick_same.is_none(),
            "activating already-viewed row must be a no-op"
        );
        // Rows paint no focus outline (no FOCUS stroke anywhere in the list).
        assert!(
            !collect_rects(&output)
                .iter()
                .any(|(_, _, stroke)| stroke.color == theme::FOCUS && stroke.width > 0.0),
            "worktree rows must not paint a FOCUS outline"
        );

        // Down -> row 1 -> Enter emits WorktreePick("/work/wt/auth").
        let (_, _, pick_auth) = run_section(
            &ctx,
            egui::vec2(300.0, 400.0),
            vec![
                egui::Event::Key {
                    key: egui::Key::ArrowDown,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::Key {
                    key: egui::Key::Enter,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            &mut section,
            &ids,
            Some(&session),
            Some(&viewed),
        );
        assert_eq!(
            pick_auth,
            Some(WorktreePick(PathBuf::from("/work/wt/auth")))
        );

        // End -> row 2 -> Space emits WorktreePick("/work/wt/tests").
        let (_, _, pick_tests) = run_section(
            &ctx,
            egui::vec2(300.0, 400.0),
            vec![
                egui::Event::Key {
                    key: egui::Key::End,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::Key {
                    key: egui::Key::Space,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            &mut section,
            &ids,
            Some(&session),
            Some(&viewed),
        );
        assert_eq!(
            pick_tests,
            Some(WorktreePick(PathBuf::from("/work/wt/tests")))
        );

        // Home -> row 0 (currently viewing auth) -> Enter emits WorktreePick("/work/made").
        let viewed_auth = PathBuf::from("/work/wt/auth");
        let (_, _, pick_home) = run_section(
            &ctx,
            egui::vec2(300.0, 400.0),
            vec![
                egui::Event::Key {
                    key: egui::Key::Home,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::Key {
                    key: egui::Key::Enter,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            &mut section,
            &ids,
            Some(&session),
            Some(&viewed_auth),
        );
        assert_eq!(pick_home, Some(WorktreePick(PathBuf::from("/work/made"))));

        // ArrowUp from row 2 moves to row 1; Enter on a missing row is a no-op.
        section.set_items(vec![
            make_item("/work/made", Some("main"), false, true, false, clean()),
            make_item(
                "/work/wt/auth",
                Some("feat/auth"),
                false,
                false,
                false,
                clean(),
            ),
            make_item(
                "/work/wt/gone",
                Some("old"),
                false,
                false,
                true,
                CountsState::Failed,
            ),
        ]);
        let (_, _, pick_missing) = run_section(
            &ctx,
            egui::vec2(300.0, 400.0),
            vec![
                egui::Event::Key {
                    key: egui::Key::End,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::Key {
                    key: egui::Key::Enter,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            &mut section,
            &ids,
            Some(&session),
            Some(&viewed),
        );
        assert!(
            pick_missing.is_none(),
            "Enter on a missing row must not emit a pick"
        );
        let (_, _, pick_up) = run_section(
            &ctx,
            egui::vec2(300.0, 400.0),
            vec![
                egui::Event::Key {
                    key: egui::Key::ArrowUp,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::Key {
                    key: egui::Key::Enter,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            &mut section,
            &ids,
            Some(&session),
            Some(&viewed),
        );
        assert_eq!(pick_up, Some(WorktreePick(PathBuf::from("/work/wt/auth"))));

        // Single Tab stop: Tab from header lands on list container, not individual rows,
        // and Tab from list container leaves the list without stopping on rows.
        ctx.memory_mut(|m| m.request_focus(ids.title()));
        let _ = run_section(
            &ctx,
            egui::vec2(300.0, 400.0),
            vec![egui::Event::Key {
                key: egui::Key::Tab,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            &mut section,
            &ids,
            Some(&session),
            Some(&viewed),
        );
        assert_eq!(
            ctx.memory(|m| m.focused()),
            Some(ids.list()),
            "Tab from header must focus the single list container"
        );
        let _ = run_section(
            &ctx,
            egui::vec2(300.0, 400.0),
            vec![egui::Event::Key {
                key: egui::Key::Tab,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            &mut section,
            &ids,
            Some(&session),
            Some(&viewed),
        );
        for index in 0..3 {
            assert_ne!(
                ctx.memory(|m| m.focused()),
                Some(ids.row(index)),
                "individual rows must not be Tab stops"
            );
        }
    }

    #[test]
    fn peek_strip_renders_copy_narrows_to_icon_only_and_activates_by_click_and_keyboard() {
        let peek = PeekInfo {
            viewed_folder: "subagent-auth".to_owned(),
            viewed_path: PathBuf::from("/work/subagent-auth"),
            agent: true,
            terminal_folder_offered: false,
            session_worktree_folder: "made".to_owned(),
            session_root_name: "made".to_owned(),
            session_root_path: PathBuf::from("/work/made"),
            session_is_subdirectory: false,
        };
        assert_eq!(peek.label(true), "Outside agent session (made)");
        assert_eq!(peek.label(false), "Outside agent session (made)");
        assert_eq!(peek.return_tooltip(), "Return to session worktree: made");

        let sub_peek = PeekInfo {
            viewed_folder: "subagent-auth".to_owned(),
            viewed_path: PathBuf::from("/work/subagent-auth"),
            agent: true,
            terminal_folder_offered: false,
            session_worktree_folder: "made".to_owned(),
            session_root_name: "made-app".to_owned(),
            session_root_path: PathBuf::from("/work/made/crates/made-app"),
            session_is_subdirectory: true,
        };
        assert_eq!(
            sub_peek.return_tooltip(),
            "Return to session worktree: made-app\n/work/made/crates/made-app"
        );

        let ctx = egui::Context::default();
        theme::install(&ctx);
        let ids = WorktreeSectionIds::new(egui::Id::unique("wt-peek"));

        let run_peek = |width: f32, git_open: bool, events: Vec<egui::Event>| {
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(width, PEEK_STRIP_HEIGHT),
                )),
                events,
                ..Default::default()
            };
            let mut returned = false;
            let mut output = ctx.run_ui(raw, |ui| {
                let rect =
                    Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, PEEK_STRIP_HEIGHT));
                returned =
                    peek_strip_ui(ui, rect, &peek, git_open, &ids) == Some(PeekAction::Return);
            });
            output.textures_delta.clear();
            (output, returned)
        };

        // Wide REPOS strip shows `Outside agent session (made)` + `Session` button on INFO_BAND.
        let (wide_repos, returned) = run_peek(300.0, true, Vec::new());
        assert!(!returned);
        let text = output_text(&wide_repos);
        assert!(text.contains("Outside agent session (made)"), "{text}");
        assert!(
            text.contains("Session"),
            "wide strip shows Session label: {text}"
        );
        assert!(
            collect_rects(&wide_repos)
                .iter()
                .any(|(_, fill, _)| *fill == theme::INFO_BAND),
            "peek strip must use INFO_BAND surface"
        );

        // Wide EXPLORER strip shows `Outside agent session (made)` + `Session`.
        let (wide_exp, _) = run_peek(300.0, false, Vec::new());
        let text = output_text(&wide_exp);
        assert!(text.contains("Outside agent session (made)"), "{text}");
        assert!(text.contains("Session"), "{text}");

        assert!(
            ctx.read_response(ids.peek_terminal_folder()).is_none(),
            "an agent's tab does not take its terminal elsewhere"
        );
        let shell = PeekInfo {
            agent: false,
            terminal_folder_offered: true,
            ..peek.clone()
        };
        assert_eq!(shell.label(false), "Outside terminal session (made)");
        assert_eq!(
            shell.terminal_folder_tooltip(),
            "Set as terminal folder: subagent-auth"
        );
        for width in [300.0, 200.0, 150.0] {
            let own = egui::Context::default();
            theme::install(&own);
            for _ in 0..2 {
                let size = egui::vec2(width, PEEK_STRIP_HEIGHT);
                let rect = Rect::from_min_size(egui::Pos2::ZERO, size);
                let raw = egui::RawInput {
                    screen_rect: Some(rect),
                    ..Default::default()
                };
                let mut output = own.run_ui(raw, |ui| {
                    peek_strip_ui(ui, rect, &shell, false, &ids);
                });
                output.textures_delta.clear();
            }
            let place = |id| own.read_response(id).unwrap().rect;
            let (folder, back) = (place(ids.peek_terminal_folder()), place(ids.peek_return()));
            assert!(
                folder.left() > 30.0 && folder.right() < back.left(),
                "{width}"
            );
            assert!(back.right() <= width, "{width}");
        }

        // Narrow strip collapses return button to icon-only (no `Session` label text).
        let (narrow, _) = run_peek(150.0, true, Vec::new());
        let narrow_text = output_text(&narrow);
        assert!(
            !narrow_text.contains("Session"),
            "narrow strip must collapse button to icon-only: {narrow_text}"
        );
        // Settle one more frame at 150px so `ctx.read_response` reflects the narrow rect.
        let _ = run_peek(150.0, true, Vec::new());
        let btn_rect = ctx
            .read_response(ids.peek_return())
            .expect("return button must exist when narrow")
            .rect;
        assert!(
            btn_rect.width() <= 24.5,
            "narrow icon-only button: {btn_rect:?}"
        );

        // Clicking return button emits true.
        let _ = run_peek(
            150.0,
            true,
            vec![egui::Event::PointerMoved(btn_rect.center())],
        );
        let mut clicked = false;
        for pressed in [true, false] {
            let (_, r) = run_peek(
                150.0,
                true,
                vec![egui::Event::PointerButton {
                    pos: btn_rect.center(),
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
            clicked |= r;
        }
        assert!(
            clicked,
            "clicking return button must emit return_to_session"
        );

        // Enter / Space on focused return button also emits true.
        ctx.memory_mut(|m| m.request_focus(ids.peek_return()));
        let (_, enter_ret) = run_peek(
            300.0,
            false,
            vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(enter_ret, "Enter on focused return button must emit true");

        let (_, space_ret) = run_peek(
            300.0,
            false,
            vec![egui::Event::Key {
                key: egui::Key::Space,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(space_ret, "Space on focused return button must emit true");
    }

    #[test]
    fn worktree_removal_notice_renders_warning_tint_and_dismisses() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let ids = WorktreeSectionIds::new(egui::Id::unique("wt-notice"));
        let msg = "Worktree subagent-auth was removed — returned to session.";

        let run_notice = |events: Vec<egui::Event>| {
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(280.0, 80.0),
                )),
                events,
                ..Default::default()
            };
            let mut dismissed = false;
            let mut output = ctx.run_ui(raw, |ui| {
                dismissed = worktree_notice_ui(ui, &ids, msg);
            });
            output.textures_delta.clear();
            (output, dismissed)
        };

        let (output, dismissed) = run_notice(Vec::new());
        assert!(!dismissed);
        assert!(output_text(&output).contains("subagent-auth"));
        assert!(
            collect_rects(&output)
                .iter()
                .any(|(_, fill, _)| *fill == theme::WARNING_TINT),
            "removal notice must use WARNING_TINT"
        );

        let dismiss_rect = ctx
            .read_response(ids.notice_dismiss())
            .expect("dismiss control must exist")
            .rect;
        let _ = run_notice(vec![egui::Event::PointerMoved(dismiss_rect.center())]);
        let mut clicked = false;
        for pressed in [true, false] {
            let (_, d) = run_notice(vec![egui::Event::PointerButton {
                pos: dismiss_rect.center(),
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            }]);
            clicked |= d;
        }
        assert!(clicked, "clicking dismiss must dismiss the notice");
    }
}
